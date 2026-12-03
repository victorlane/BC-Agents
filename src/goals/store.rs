//! Where goal runs live: `<home>/goal-runs/<id>/` holds `state.json` (the [`Run`]), `plan.json` (the planner's),
//! `journal.md` (what happened, append-only) and the lock files; `<home>/goal-runs/agents/<conversation>` names
//! the run a conversation works for, so its turn-end hook finds it quickly. (`<home>/goals/` is the task goal files'.)

use super::engine::Run;
use crate::agent::Res;
use crate::app_session::write_atomic;
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

pub fn root(home: &Path) -> PathBuf {
    home.join("goal-runs")
}

pub fn run_dir(home: &Path, id: &str) -> PathBuf {
    root(home).join(id)
}

pub fn plan_path(home: &Path, id: &str) -> PathBuf {
    run_dir(home, id).join("plan.json")
}

fn state_path(home: &Path, id: &str) -> PathBuf {
    run_dir(home, id).join("state.json")
}

pub(crate) fn lock_file(path: &Path) -> Res<File> {
    OpenOptions::new().create(true).truncate(false).write(true).open(path).map_err(|e| format!("Could not open {}: {e}", path.display()))
}

/// Holds the run's state lock: one reader-writer of state.json at a time, across processes.
pub struct StateLock(#[allow(dead_code)] File);

pub fn lock_state(home: &Path, id: &str) -> Res<StateLock> {
    let file = lock_file(&run_dir(home, id).join("state.lock"))?;
    file.lock().map_err(|e| format!("Could not lock goal {id}: {e}"))?;
    Ok(StateLock(file))
}

/// The driver's lock, if no other driver holds it: one driver per run.
pub fn try_lock_driver(home: &Path, id: &str) -> Res<Option<File>> {
    let file = lock_file(&run_dir(home, id).join("driver.lock"))?;
    match file.try_lock() {
        Ok(()) => Ok(Some(file)),
        Err(fs::TryLockError::WouldBlock) => Ok(None),
        Err(fs::TryLockError::Error(e)) => Err(format!("Could not lock goal {id}'s driver: {e}")),
    }
}

/// Merges share each repository's integration worktree: one at a time on this machine.
pub fn lock_merges(home: &Path) -> Res<File> {
    fs::create_dir_all(root(home)).map_err(|e| e.to_string())?;
    let file = lock_file(&root(home).join("merge.lock"))?;
    file.lock().map_err(|e| format!("Could not take the merge lock: {e}"))?;
    Ok(file)
}

pub fn load(home: &Path, id: &str) -> Res<Run> {
    let path = state_path(home, id);
    let text = fs::read_to_string(&path).map_err(|e| format!("Could not read goal {id} ({}): {e}", path.display()))?;
    serde_json::from_str(&text).map_err(|e| format!("Goal {id}'s state.json is damaged: {e}"))
}

pub fn save(home: &Path, run: &Run) -> Res<()> {
    let text = serde_json::to_string_pretty(run).map_err(|e| e.to_string())?;
    write_atomic(&state_path(home, &run.id), &text)
}

/// Reads the run under its lock, lets `f` change it, and saves it when it changed.
pub fn with_run<R>(home: &Path, id: &str, f: impl FnOnce(&mut Run) -> R) -> Res<R> {
    let _held = lock_state(home, id)?;
    let mut run = load(home, id)?;
    let before = run.clone();
    let out = f(&mut run);
    if run != before {
        save(home, &run)?;
    }
    Ok(out)
}

/// Appends a dated line to the run's journal.md.
pub fn journal(home: &Path, id: &str, line: &str) {
    append_journal(&run_dir(home, id).join("journal.md"), line);
}

/// Appends `- <UTC time> <line>` to the journal file at `path` (append-only; later lines of `line` are indented).
pub fn append_journal(path: &Path, line: &str) {
    let stamp = crate::agent::now_secs();
    if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(file, "- {} {}", rfc3339(stamp), line.replace('\n', "\n  "));
    }
}

/// `YYYY-MM-DDTHH:MM:SSZ` for Unix seconds.
pub fn rfc3339(secs: u64) -> String {
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    // Howard Hinnant's civil-from-days.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z", rem / 3600, rem % 3600 / 60, rem % 60)
}

pub fn read_journal(home: &Path, id: &str) -> String {
    fs::read_to_string(run_dir(home, id).join("journal.md")).unwrap_or_default()
}

/// Every run, newest first; unreadable ones are left out.
pub fn list(home: &Path) -> Vec<Run> {
    let Ok(entries) = fs::read_dir(root(home)) else { return Vec::new() };
    let mut runs: Vec<Run> = entries
        .flatten()
        .filter(|e| e.path().join("state.json").is_file())
        .filter_map(|e| load(home, &e.file_name().to_string_lossy()).ok())
        .collect();
    runs.sort_by(|a, b| b.created_at.cmp(&a.created_at).then_with(|| a.id.cmp(&b.id)));
    runs
}

/// Records that conversation `agent` works for run `id`.
pub fn index_agent(home: &Path, agent: &str, id: &str) -> Res<()> {
    let dir = root(home).join("agents");
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    write_atomic(&dir.join(agent), id)
}

/// The run conversation `agent` works for, if any.
pub fn run_of_agent(home: &Path, agent: &str) -> Option<String> {
    if !crate::agent::is_safe_name(agent) {
        return None;
    }
    fs::read_to_string(root(home).join("agents").join(agent)).ok().map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
}

/// A new run id from the goal's words and the time: `<slug>-<base36 seconds>`.
pub fn new_id(home: &Path, slug: &str, now: u64) -> String {
    new_id_in(&root(home), slug, now)
}

/// [`new_id`] for runs kept in `root` (Goals' and Leads' folders).
pub fn new_id_in(root: &Path, slug: &str, now: u64) -> String {
    let mut n = now;
    loop {
        let id = format!("{slug}-{}", base36(n));
        if !root.join(&id).exists() {
            return id;
        }
        n += 1;
    }
}

fn base36(mut n: u64) -> String {
    let digits = b"0123456789abcdefghijklmnopqrstuvwxyz";
    let mut out = Vec::new();
    loop {
        out.push(digits[(n % 36) as usize]);
        n /= 36;
        if n == 0 {
            break;
        }
    }
    out.reverse();
    String::from_utf8(out).unwrap_or_default()
}

/// The run `query` names: its id, a unique start of one, or words from one title.
pub fn resolve(home: &Path, query: &str) -> Res<String> {
    let runs = list(home);
    if let Some(run) = runs.iter().find(|r| r.id == query) {
        return Ok(run.id.clone());
    }
    let q = query.to_lowercase();
    let found: Vec<&Run> = runs.iter().filter(|r| r.id.starts_with(&q) || r.title.to_lowercase().contains(&q)).collect();
    match found.as_slice() {
        [one] => Ok(one.id.clone()),
        [] => Err(format!("No goal matches {query:?}; bca goal status lists them.")),
        many => Err(format!("{query:?} matches {} goals: {}", many.len(), many.iter().map(|r| r.id.as_str()).collect::<Vec<_>>().join(", "))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates_and_ids() {
        assert_eq!(rfc3339(0), "1970-01-01T00:00:00Z");
        assert_eq!(rfc3339(1_796_316_401), "2026-12-03T16:46:41Z");
        assert_eq!(base36(0), "0");
        assert_eq!(base36(35), "z");
        assert_eq!(base36(36), "10");
    }
}
