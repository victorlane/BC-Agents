//! Leads: an agent started on a long goal (free text, or an item or milestone of a task source) that plans, starts
//! workers, reviews and merges their work, and keeps going for days or weeks. Its state lives in files in its run
//! folder (`plan.md`, `journal.md`, `handoff.md`, `rules.json`, `state.json`), not in its conversation: BC Agents
//! restarts it in shifts (near the context limit, or every few hours), and wakes it with a message only when something
//! happened (a worker finished or is blocked, CI changed, a task arrived, a check-in is due, the user wrote).
//! Workers are sub-goals of one Goals run per Lead (`crate::goals`), so they get Goals' worktrees, checks and merges
//! into the Lead's run branch. Merging into the main branch, closing a task and spending past the daily budget wait
//! for the user's approval. docs/LEAD.md has the whole flow.
//!
//! [`engine`] is the pure state machine, [`driver`] carries its effects out, [`store`] keeps each Lead in
//! `<home>/leads/<id>/`, [`cli`] is `bca lead`.

pub mod cli;
pub mod driver;
pub mod engine;
pub mod store;

use engine::Lead;
use std::path::Path;

/// What a fresh shift of the Lead is told first: who it is, where its memory is, its tools and its rules.
pub fn brief(lead: &Lead) -> String {
    let folder = Path::new(&lead.folder);
    let rules = &lead.rules;
    let base = lead.base.clone().unwrap_or_else(|| "the project's main branch".into());
    let branch = lead.run_branch.clone().map_or_else(|| "made when your first worker starts".to_string(), |b| format!("{b}, from {base}"));
    let source = lead.source.as_ref().map_or(String::new(), |s| {
        let mut text = format!("\nTask source: {} (bca source items {}).", s.name, s.name);
        if let Some(item) = &s.item {
            text.push_str(&format!(" Your goal is its item {item}."));
        }
        if let Some(m) = &s.milestone {
            text.push_str(&format!(" Your goal is its milestone {m}."));
        }
        text
    });
    let budget = match rules.daily_turns {
        0 => "There is no daily turn budget.".to_string(),
        n => format!("You and your workers together may take {n} turns a day (UTC); past that BC Agents pauses you and asks the user."),
    };
    let deadline = rules.deadline.map_or(String::new(), |d| format!(" The deadline is {}; then BC Agents stops you.", crate::goals::store::rfc3339(d)));
    let worker_note = if lead.has_goal_command() {
        "Each worker runs in a fresh Claude Code session with /goal <condition>; its check command, which BC Agents runs, is what really decides."
    } else {
        "Your workers have no /goal: BC Agents decides when one is done only by running its check command, so every worker needs --check."
    };
    format!(
        "You are the Lead of a long-running goal in BC Agents. You plan, start workers, review and merge their work, and keep going for days. BC Agents restarts you in shifts with a fresh conversation, so everything worth keeping goes into files, not only into this conversation. This is shift {shift}.\n\
\n\
Goal: {goal}\n\
Project: {project}\n\
Your run branch: {branch}{source}\n\
\n\
Your run folder is {folder}:\n\
- plan.md: milestones and work items with status, owner and branch. Read it with bca lead plan show; change it only with bca lead plan … (BC Agents writes the file).\n\
- journal.md: what happened, append-only. Record decisions and why with bca lead journal \"<text>\".\n\
- handoff.md: what the previous shift left for you. Read it first.\n\
- rules.json: your limits (read only): at most {workers} workers at once. {budget}{deadline}\n\
If this conversation has memory tools (BC Agents adds the project's memory bank when Memory is on), recall what earlier sessions learned about this project before you plan.\n\
\n\
Your tools (run them in your shell; they work out which Lead you are):\n\
  bca lead plan show\n\
  bca lead plan milestone <id> \"<title>\"\n\
  bca lead plan item <id> [--title t] [--milestone m] [--status todo|working|review|done|blocked|dropped] [--owner who] [--branch b] [--note text]\n\
  bca lead spawn --item <id> --goal \"<what done looks like>\" [--check \"<command, exit 0 when done>\"] [--scope <path>]... [--after <item>]...\n\
      a worker in its own Git worktree, branched from your run branch with the items it waits for merged. {worker_note} When its check passes BC Agents merges it into your run branch and wakes you.\n\
  bca goal status {goal_run}   your workers; bca goal retry|skip|edit {goal_run} <item> for a blocked one\n\
  bca changes <worker conversation> [--branch], bca review <worker conversation> --comment 'file:line: text' [--approve|--request-changes]\n\
  bca ask <conversation> \"<question>\", bca tell <conversation> \"<message>\", bca read <conversation>\n\
  bca lead pr [--title t]   push your run branch and open (or find) its pull request into {base}; you may do this without asking\n\
  bca lead request merge --why \"<why>\"   ask the user to merge your run branch into {base}; when approved, bca lead merge\n\
  bca lead request close --source <source> --item <id> --why \"<why>\"   ask to close a task; when approved, bca lead close <request id>\n\
  bca lead request budget --turns <n> --why \"<why>\"   ask to spend past today's budget\n\
  bca lead journal \"<text>\", bca lead handoff \"<text>\" (or write handoff.md), bca lead wake --in 2h, bca lead done \"<why>\"\n\
  bca source items <source>   reading a task source is fine; closing an item needs the user\n\
\n\
Rules: never merge into {base} yourself; bca git merge and bca lead merge refuse it without the user's approval. Pushing branches and opening pull requests is fine. Keep at most {workers} workers at once (more wait their turn).\n\
\n\
BC Agents does the waiting: do not poll, loop or sleep for workers. When nothing is left for you until a worker finishes, CI changes, a task arrives or the user answers, end your turn: BC Agents wakes you with a message that says what happened.\n\
\n\
Start now: read handoff.md, the end of journal.md and plan.md. If the plan has no milestones yet, make one: milestones, then work items small enough for one worker each, then spawn workers for the first ones.",
        shift = lead.shift.as_ref().map_or(1, |s| s.n),
        goal = lead.goal.trim(),
        project = lead.project,
        folder = folder.display(),
        workers = rules.max_workers,
        goal_run = lead.goal_run.as_deref().unwrap_or("<goal run>"),
    )
}

/// The Lead's own `/goal`, which keeps it working between wake-ups.
pub fn goal_text(lead: &Lead) -> String {
    let milestone = lead.plan.current().map_or_else(|| "The plan has milestones and work items, and the first milestone".to_string(), |m| format!("Milestone {} ({})", m.id, m.title));
    let text = format!(
        "/goal {milestone} is done per plan.md (bca lead plan show), or every open work item of it is with a worker or waits for the user, or you have taken {turns} turns since this goal was set. Then end your turn: BC Agents wakes you when something happens.",
        turns = lead.rules.goal_turns.max(1),
    );
    text.chars().take(crate::goals::engine::GOAL_LIMIT).collect()
}

/// What a shift is told when it must hand over to a fresh one.
pub fn handoff_request(lead: &Lead, why: &str) -> String {
    format!(
        "BC Agents is starting a fresh shift of the Lead ({why}). Now write {handoff} (bca lead handoff \"<text>\", or edit the file): what you were doing, what you decided and why, what each worker is doing, what to do next and what to watch out for. Make plan.md current with bca lead plan …. Then stop; do not start new work.",
        handoff = Path::new(&lead.folder).join("handoff.md").display(),
    )
}

/// The context a Claude conversation used in its last request: the input tokens (with the cached ones) of the last
/// assistant message's `usage` in the end of its transcript.
pub fn context_tokens(tail: &str) -> Option<u64> {
    tail.lines().rev().find_map(|line| {
        if !line.contains("\"usage\"") {
            return None;
        }
        let v: serde_json::Value = serde_json::from_str(line.trim()).ok()?;
        if v["type"].as_str() != Some("assistant") {
            return None;
        }
        let usage = &v["message"]["usage"];
        let keys = ["input_tokens", "cache_creation_input_tokens", "cache_read_input_tokens"];
        let found: Vec<u64> = keys.iter().filter_map(|k| usage[*k].as_u64()).collect();
        (!found.is_empty()).then(|| found.iter().sum())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn context_comes_from_the_last_assistant_usage() {
        let tail = r#"{"type":"assistant","message":{"usage":{"input_tokens":10,"cache_read_input_tokens":1000,"output_tokens":5}}}
{"type":"user","message":{"content":"hi"}}
{"type":"assistant","message":{"usage":{"input_tokens":20,"cache_creation_input_tokens":300,"cache_read_input_tokens":90000}}}
{"type":"attachment","attachment":{"type":"goal_status","met":false}}"#;
        assert_eq!(context_tokens(tail), Some(90_320));
        assert_eq!(context_tokens(r#"{"type":"user","usage":{"input_tokens":3}}"#), None);
        assert_eq!(context_tokens("not json"), None);
    }
}
