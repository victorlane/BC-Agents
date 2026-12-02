#![cfg(unix)] // drives tmux and fake sh agents
//! `Ctrl-b n` asks for an agent and a folder, then runs `shifu new`. The folder comes from `#{pane_current_path}`, so a
//! folder named with quotes, `$`, `;` or `#(…)` used to break out of the shell command. Drives the real binding on an
//! isolated tmux server with an attached client, and checks the answers reach `shifu new` unchanged.
use std::fs;
use std::io::Read;
use std::os::unix::fs::PermissionsExt;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

fn tmux(socket: &str, args: &[&str]) -> String {
    let out = Command::new(shifu::tmux::find_tmux_bin()).args(["-L", socket, "-f", "/dev/null"]).args(args).output().unwrap();
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn wait_for(what: &str, mut ready: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !ready() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn new_prompt_passes_awkward_folder_unchanged() {
    let dir = std::env::temp_dir().join(format!("shifu-new-prompt-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    let folder = dir.join("it's \"x\" $HOME; `touch pwned1` #(touch pwned2) #{pane_id} 中文 %1 \\ end");
    fs::create_dir_all(&folder).unwrap();
    let dir = dir.canonicalize().unwrap();
    let folder = folder.canonicalize().unwrap();
    let record = dir.join("args.txt");
    let fake = dir.join("fake shifu");
    fs::write(&fake, format!("#!/bin/sh\nfor a in \"$@\"; do printf '[%s]\\n' \"$a\"; done > '{}'\n", record.display())).unwrap();
    fs::set_permissions(&fake, fs::Permissions::from_mode(0o700)).unwrap();

    let tmux_bin = shifu::tmux::find_tmux_bin();
    let conf = shifu::tmux::conf_text(fake.to_str().unwrap(), &tmux_bin.to_string_lossy());
    let bind = conf.lines().find(|l| l.starts_with("bind n ")).expect("bind n line");
    let conf_file = dir.join("bind.conf");
    fs::write(&conf_file, format!("{bind}\n")).unwrap();

    let socket = format!("shifu-new-prompt-{}", std::process::id());
    // The pane says when it is in the folder: tmux's own report of the folder may spell it differently (Ubuntu's
    // tmux 3.4 shows `$` as `\$`), while the binding still passes it exactly.
    let entered = dir.join("entered");
    tmux(&socket, &["new-session", "-d", "-s", "main", "-x", "120", "-y", "30", "-e", &format!("WD={}", folder.display()), "-e", &format!("ENTERED={}", entered.display()), "cd \"$WD\" && : > \"$ENTERED\" && exec sleep 600"]);
    tmux(&socket, &["source-file", conf_file.to_str().unwrap()]);
    // An attached client is needed for the prompt; `script` gives it a terminal.
    let mut script = Command::new("script");
    if cfg!(target_os = "macos") {
        script.args(["-q", "/dev/null"]).arg(&tmux_bin).args(["-L", &socket, "-f", "/dev/null", "attach", "-t", "main"]);
    } else {
        script.args(["-qfc", &format!("'{}' -L '{socket}' -f /dev/null attach -t main", tmux_bin.display()), "/dev/null"]);
    }
    // tmux refuses to attach without a usable terminal type, and CI runs with TERM unset.
    script.env("TERM", "xterm-256color");
    let mut client = script.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    let seen = Arc::new(Mutex::new(Vec::new()));
    for mut stream in [Box::new(client.stdout.take().unwrap()) as Box<dyn Read + Send>, Box::new(client.stderr.take().unwrap())] {
        let seen = Arc::clone(&seen);
        std::thread::spawn(move || {
            let mut buf = [0u8; 4096];
            while let Ok(n) = stream.read(&mut buf) {
                if n == 0 {
                    break;
                }
                seen.lock().unwrap().extend_from_slice(&buf[..n]);
            }
        });
    }

    let deadline = Instant::now() + Duration::from_secs(10);
    let name = loop {
        let name = tmux(&socket, &["list-clients", "-F", "#{client_name}"]);
        if !name.is_empty() {
            break name;
        }
        if Instant::now() > deadline || client.try_wait().unwrap().is_some() {
            tmux(&socket, &["kill-server"]);
            let _ = client.kill();
            let _ = client.wait();
            let _ = fs::remove_dir_all(&dir);
            panic!("the tmux client did not attach; its output:\n{}", String::from_utf8_lossy(&seen.lock().unwrap()));
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    wait_for("the pane to enter the folder", || entered.exists());
    // Not waited on: the key that opens the prompt returns only once the prompt is answered.
    let mut senders = Vec::new();
    for key in ["C-b", "n", "Enter", "Enter"] {
        let mut sender = Command::new(&tmux_bin);
        sender.args(["-L", &socket, "-f", "/dev/null", "send-keys", "-K", "-c", &name, key]);
        senders.push(sender.stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap());
        std::thread::sleep(Duration::from_millis(300));
    }
    let got = (|| {
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if let Ok(text) = fs::read_to_string(&record) {
                return Some(text);
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        None
    })();

    tmux(&socket, &["kill-server"]);
    for mut sender in senders {
        let _ = sender.kill();
        let _ = sender.wait();
    }
    let _ = client.kill();
    let _ = client.wait();
    let here = std::env::current_dir().unwrap();
    let pwned = ["pwned1", "pwned2"].iter().any(|p| [&dir, &folder, &here].iter().any(|d| d.join(p).exists()));
    let _ = fs::remove_dir_all(&dir);

    assert!(!pwned, "a command in the folder name ran");
    let got = got.expect("shifu new was not run");
    assert_eq!(got, format!("[new]\n[claude]\n[{}]\n[--focus]\n", folder.display()));
}
