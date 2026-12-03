//! Runs a child process with a time limit: stdout and stderr are read together (neither blocks on a full pipe), a
//! timeout kills and reaps it, and output past the cap is still read and discarded, with the truncation reported.

use std::io::{self, Read};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// How long one call may take and how much of each stream it keeps.
#[derive(Clone, Copy, Debug)]
pub struct Limits {
    pub timeout: Duration,
    /// Bytes kept per stream; anything beyond is read and dropped, and the stream is marked truncated.
    pub max_bytes: usize,
    /// Start the child in its own process group and kill the whole group on timeout, so its descendants go too.
    /// Leave it off for a child that may need the terminal (an interactive login shell).
    pub own_group: bool,
}

#[derive(Debug)]
pub struct Captured {
    /// `None`: the timeout passed, and the child (its group, with `own_group`) was killed and reaped.
    pub status: Option<ExitStatus>,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    pub stdout_truncated: bool,
    pub stderr_truncated: bool,
}

impl Captured {
    pub fn timed_out(&self) -> bool {
        self.status.is_none()
    }
}

/// After the child exits, what it wrote is already in the pipes; a descendant that still holds one open
/// does not keep the caller waiting longer than this.
const DRAIN_GRACE: Duration = Duration::from_millis(500);
const POLL: Duration = Duration::from_millis(20);

/// Runs `cmd` (its stdin is the caller's choice) with both outputs captured under `limits`.
pub fn run(cmd: &mut Command, limits: &Limits) -> io::Result<Captured> {
    run_ticking(cmd, limits, || {})
}

/// [`run`], calling `tick` about every 20 ms while the child runs.
pub fn run_ticking(cmd: &mut Command, limits: &Limits, mut tick: impl FnMut()) -> io::Result<Captured> {
    cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
    if limits.own_group {
        crate::platform::own_process_group(cmd);
    }
    let mut child = cmd.spawn()?;
    let readers = (|| {
        let out = drain(child.stdout.take(), limits.max_bytes)?;
        let err = drain(child.stderr.take(), limits.max_bytes)?;
        Ok::<_, io::Error>((out, err))
    })();
    let (out, err) = match readers {
        Ok(readers) => readers,
        Err(e) => {
            kill_and_reap(&mut child, limits.own_group);
            return Err(e);
        }
    };
    let deadline = Instant::now() + limits.timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) if Instant::now() < deadline => {
                std::thread::sleep(POLL);
                tick();
            }
            Ok(None) => {
                kill_and_reap(&mut child, limits.own_group);
                break None;
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => {
                kill_and_reap(&mut child, limits.own_group);
                return Err(e);
            }
        }
    };
    let until = Instant::now() + DRAIN_GRACE;
    while !(lock(&out).done && lock(&err).done) && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(5));
    }
    let (stdout, stdout_truncated) = lock(&out).take();
    let (stderr, stderr_truncated) = lock(&err).take();
    Ok(Captured { status, stdout, stderr, stdout_truncated, stderr_truncated })
}

/// Kills `child` (with `group`, every process in the group it leads) and reaps it, so no zombie is left.
pub fn kill_and_reap(child: &mut Child, group: bool) {
    crate::platform::kill_tree(child, group);
    let _ = child.wait();
}

#[derive(Default)]
struct Sink {
    bytes: Vec<u8>,
    truncated: bool,
    done: bool,
}

impl Sink {
    fn take(&mut self) -> (Vec<u8>, bool) {
        (std::mem::take(&mut self.bytes), self.truncated)
    }
}

fn lock(sink: &Mutex<Sink>) -> MutexGuard<'_, Sink> {
    sink.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Reads `reader` to its end on a thread, keeping the first `max` bytes.
fn drain(reader: Option<impl Read + Send + 'static>, max: usize) -> io::Result<Arc<Mutex<Sink>>> {
    let sink = Arc::new(Mutex::new(Sink::default()));
    let Some(mut reader) = reader else {
        lock(&sink).done = true;
        return Ok(sink);
    };
    let shared = sink.clone();
    std::thread::Builder::new().name("subprocess-drain".into()).spawn(move || {
        let mut chunk = vec![0u8; 64 * 1024];
        loop {
            match reader.read(&mut chunk) {
                Ok(0) => break,
                Ok(n) => {
                    let mut sink = lock(&shared);
                    let keep = n.min(max.saturating_sub(sink.bytes.len()));
                    sink.bytes.extend_from_slice(&chunk[..keep]);
                    sink.truncated |= keep < n;
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(_) => break,
            }
        }
        lock(&shared).done = true;
    })?;
    Ok(sink)
}

#[cfg(all(test, unix))] // the tests start fake agents as sh scripts
mod tests {
    use super::*;

    fn sh(script: &str) -> Command {
        let mut cmd = crate::platform::command("/bin/sh");
        cmd.arg("-c").arg(script).stdin(Stdio::null());
        cmd
    }

    fn limits(secs: u64, max_bytes: usize, own_group: bool) -> Limits {
        Limits { timeout: Duration::from_secs(secs), max_bytes, own_group }
    }

    /// `kill(pid, 0)` fails with ESRCH only once the process is gone *and* reaped; a zombie still answers.
    fn gone(pid: i32) -> bool {
        for _ in 0..100 {
            // SAFETY: signal 0 only checks that the process exists.
            if unsafe { libc::kill(pid, 0) } != 0 && io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH) {
                return true;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        false
    }

    fn read_pid(path: &std::path::Path) -> i32 {
        std::fs::read_to_string(path).unwrap().trim().parse().unwrap()
    }

    #[test]
    fn a_flood_on_either_stream_does_not_block_the_child() {
        let started = Instant::now();
        let out = run(&mut sh("head -c 300000 /dev/zero >&2; head -c 300000 /dev/zero; echo done >&2"), &limits(10, 1 << 20, false)).unwrap();
        assert!(out.status.unwrap().success());
        assert_eq!(out.stdout.len(), 300000);
        assert_eq!(out.stderr.len(), 300005);
        assert!(!out.stdout_truncated && !out.stderr_truncated);
        assert!(started.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn output_past_the_limit_is_cut_and_reported_and_the_child_still_finishes() {
        let out = run(&mut sh("head -c 500000 /dev/zero; echo ok >&2"), &limits(10, 1000, false)).unwrap();
        assert!(out.status.unwrap().success());
        assert_eq!(out.stdout.len(), 1000);
        assert!(out.stdout_truncated);
        assert_eq!(out.stderr, b"ok\n");
        assert!(!out.stderr_truncated);
    }

    #[test]
    fn a_timed_out_child_is_killed_and_reaped() {
        let dir = std::env::temp_dir().join(format!("bca-subprocess-{}-timeout", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let pid = dir.join("pid");
        let started = Instant::now();
        let out = run(&mut sh(&format!("echo $$ > '{}'; exec sleep 30", pid.display())), &limits(1, 1024, false)).unwrap();
        assert!(out.timed_out());
        assert!(started.elapsed() < Duration::from_secs(5));
        assert!(gone(read_pid(&pid)), "the child is still running or left a zombie");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_timed_out_group_takes_its_descendants_along() {
        let dir = std::env::temp_dir().join(format!("bca-subprocess-{}-group", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let pid = dir.join("pid");
        let script = format!("sleep 30 & echo $! > '{}'; wait", pid.display());
        let out = run(&mut sh(&script), &limits(1, 1024, true)).unwrap();
        assert!(out.timed_out());
        assert!(gone(read_pid(&pid)), "the grandchild outlived the timeout");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_descendant_holding_the_pipe_does_not_hold_the_caller() {
        let started = Instant::now();
        let out = run(&mut sh("sleep 30 & echo $!; echo hi"), &limits(10, 1024, false)).unwrap();
        assert!(out.status.unwrap().success());
        assert!(started.elapsed() < Duration::from_secs(5));
        let text = String::from_utf8(out.stdout).unwrap();
        let mut lines = text.lines();
        let sleeper: i32 = lines.next().unwrap().parse().unwrap();
        assert_eq!(lines.next(), Some("hi"));
        // SAFETY: the test's own background sleep.
        unsafe { libc::kill(sleeper, libc::SIGKILL) };
    }

    #[test]
    fn ticks_run_while_the_child_does() {
        let mut ticks = 0;
        let out = run_ticking(&mut sh("sleep 0.3"), &limits(10, 1024, false), || ticks += 1).unwrap();
        assert!(out.status.unwrap().success());
        assert!(ticks >= 3);
    }
}
