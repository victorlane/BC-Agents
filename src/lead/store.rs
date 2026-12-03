//! Where Leads live: `<home>/leads/<id>/` holds `state.json` (the [`Lead`]), `rules.json` (its limits), `plan.md`
//! (written from the plan in state.json), `journal.md` (append-only), `handoff.md` (what the next shift must know),
//! an optional `STOP` (the Lead stops when it appears) and the lock files. `<home>/leads/agents/<conversation>` names
//! the Lead of each Lead conversation, so its turn-end hook and its tools find it.

use super::engine::{Lead, Rules};
use crate::agent::Res;
use crate::app_session::write_atomic;
use crate::goals::store::{append_journal, lock_file};
use std::fs::{self, File};
use std::path::{Path, PathBuf};

pub fn root(home: &Path) -> PathBuf {
    home.join("leads")
}

pub fn dir(home: &Path, id: &str) -> PathBuf {
    root(home).join(id)
}

pub fn file(home: &Path, id: &str, name: &str) -> PathBuf {
    dir(home, id).join(name)
}

pub struct StateLock(#[allow(dead_code)] File);

pub fn lock_state(home: &Path, id: &str) -> Res<StateLock> {
    let file = lock_file(&file(home, id, "state.lock"))?;
    file.lock().map_err(|e| format!("Could not lock Lead {id}: {e}"))?;
    Ok(StateLock(file))
}

/// The driver's lock, if no other driver holds it: one driver per Lead.
pub fn try_lock_driver(home: &Path, id: &str) -> Res<Option<File>> {
    let file = lock_file(&file(home, id, "driver.lock"))?;
    match file.try_lock() {
        Ok(()) => Ok(Some(file)),
        Err(fs::TryLockError::WouldBlock) => Ok(None),
        Err(fs::TryLockError::Error(e)) => Err(format!("Could not lock Lead {id}'s driver: {e}")),
    }
}

/// rules.json, or the defaults when it is missing. A damaged file is an error: the limits must not silently go.
pub fn load_rules(home: &Path, id: &str) -> Res<Rules> {
    match fs::read_to_string(file(home, id, "rules.json")) {
        Ok(text) => serde_json::from_str(&text).map_err(|e| format!("Lead {id}'s rules.json is damaged: {e}")),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Rules::default()),
        Err(e) => Err(format!("Could not read Lead {id}'s rules.json: {e}")),
    }
}

pub fn save_rules(home: &Path, id: &str, rules: &Rules) -> Res<()> {
    write_atomic(&file(home, id, "rules.json"), &serde_json::to_string_pretty(rules).map_err(|e| e.to_string())?)
}

pub fn load(home: &Path, id: &str) -> Res<Lead> {
    let path = file(home, id, "state.json");
    let text = fs::read_to_string(&path).map_err(|e| format!("Could not read Lead {id} ({}): {e}", path.display()))?;
    let mut lead: Lead = serde_json::from_str(&text).map_err(|e| format!("Lead {id}'s state.json is damaged: {e}"))?;
    lead.rules = load_rules(home, id)?;
    Ok(lead)
}

/// Writes state.json, and plan.md from the plan.
pub fn save(home: &Path, lead: &Lead) -> Res<()> {
    write_atomic(&file(home, &lead.id, "state.json"), &serde_json::to_string_pretty(lead).map_err(|e| e.to_string())?)?;
    write_atomic(&file(home, &lead.id, "plan.md"), &lead.plan.markdown(&lead.title))
}

/// Reads the Lead under its lock, lets `f` change it, and saves what changed.
pub fn with_lead<R>(home: &Path, id: &str, f: impl FnOnce(&mut Lead) -> R) -> Res<R> {
    let _held = lock_state(home, id)?;
    let mut lead = load(home, id)?;
    let before = lead.clone();
    let out = f(&mut lead);
    if lead != before {
        save(home, &lead)?;
    }
    if lead.rules != before.rules {
        save_rules(home, id, &lead.rules)?;
    }
    Ok(out)
}

pub fn journal(home: &Path, id: &str, line: &str) {
    append_journal(&file(home, id, "journal.md"), line);
}

pub fn read(home: &Path, id: &str, name: &str) -> String {
    fs::read_to_string(file(home, id, name)).unwrap_or_default()
}

/// The last `n` lines of journal.md.
pub fn journal_tail(home: &Path, id: &str, n: usize) -> Vec<String> {
    let text = read(home, id, "journal.md");
    let lines: Vec<&str> = text.lines().collect();
    lines[lines.len().saturating_sub(n)..].iter().map(|l| l.to_string()).collect()
}

/// A file's modification time in Unix seconds.
pub fn mtime(path: &Path) -> Option<u64> {
    let modified = fs::metadata(path).and_then(|m| m.modified()).ok()?;
    modified.duration_since(std::time::UNIX_EPOCH).ok().map(|d| d.as_secs())
}

/// Every Lead, newest first; unreadable ones are left out.
pub fn list(home: &Path) -> Vec<Lead> {
    let Ok(entries) = fs::read_dir(root(home)) else { return Vec::new() };
    let mut leads: Vec<Lead> = entries
        .flatten()
        .filter(|e| e.path().join("state.json").is_file())
        .filter_map(|e| load(home, &e.file_name().to_string_lossy()).ok())
        .collect();
    leads.sort_by(|a, b| b.created_at.cmp(&a.created_at).then_with(|| a.id.cmp(&b.id)));
    leads
}

/// Records that conversation `agent` is a shift of Lead `id`.
pub fn index_agent(home: &Path, agent: &str, id: &str) -> Res<()> {
    let dir = root(home).join("agents");
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    write_atomic(&dir.join(agent), id)
}

/// The Lead conversation `agent` is a shift of, if any.
pub fn lead_of_agent(home: &Path, agent: &str) -> Option<String> {
    if !crate::agent::is_safe_name(agent) {
        return None;
    }
    fs::read_to_string(root(home).join("agents").join(agent)).ok().map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
}

/// The Lead `query` names: its id, a unique start of one, or words from one title.
pub fn resolve(home: &Path, query: &str) -> Res<String> {
    let leads = list(home);
    if let Some(lead) = leads.iter().find(|l| l.id == query) {
        return Ok(lead.id.clone());
    }
    let q = query.to_lowercase();
    let found: Vec<&Lead> = leads.iter().filter(|l| l.id.starts_with(&q) || l.title.to_lowercase().contains(&q)).collect();
    match found.as_slice() {
        [one] => Ok(one.id.clone()),
        [] => Err(format!("No Lead matches {query:?}; bca lead status lists them.")),
        many => Err(format!("{query:?} matches {} Leads: {}", many.len(), many.iter().map(|l| l.id.as_str()).collect::<Vec<_>>().join(", "))),
    }
}
