//! `bca lead …`: start a Lead and follow it, answer its requests, and the Lead's own tools (plan, spawn, journal,
//! handoff, requests, merge, pull request), which work the same for Claude Code and Codex.

use super::driver::{self, NewLead, Spawn};
use super::engine::{Action, Ask, Decision, ItemStatus, Lead, Rules, SourceRef};
use super::store;
use crate::agent::{Res, now_secs};
use std::path::{Path, PathBuf};

pub const USAGE: &str = "bca lead — an agent on a long goal: it plans, starts workers, reviews and merges their work, for days (docs/LEAD.md)

  start \"<goal>\" [--project dir] [--agent claude|codex] [--max-workers 2] [--daily-turns N] [--deadline 2027-01-31|7d]
        [--source NAME [--item ID | --milestone M]] [--shift-hours 8] [--context-tokens 150000] [--checkin-hours 4]
        [--stop-when-done]
  status [<lead>] [--json]        every Lead, or one Lead's plan, workers, requests and journal
  pause | resume | stop [<lead>]
  approve | deny <request> [--lead L]
                                  answer a request: merging into main, closing a task, spending past the budget
  tell [--lead L] \"<message>\"     a message, delivered when the Lead can take one

The Lead's own tools (run in its conversation they find their Lead; elsewhere add --lead L):
  plan show
  plan milestone <id> \"<title>\"
  plan item <id> [--title t] [--milestone m] [--status todo|working|review|done|blocked|dropped] [--owner o] [--branch b] [--note n]
  spawn --item <id> --goal \"<what done looks like>\" [--check command] [--scope path]... [--after item]... [--title t]
                                  a worker in its own worktree from the run branch; checked and merged into it by BC Agents
  journal \"<text>\"                add a line to journal.md
  handoff [\"<text>\"|-]           write handoff.md (- reads standard input); without text, print it
  request merge [--why text]      ask to merge the run branch into its base
  request close --source S --item ID [--why text]
  request budget --turns N [--why text]
  merge                           merge the run branch into its base (needs an approved request)
  close <request>                 close the task item an approved request names
  pr [--title t]                  push the run branch and open (or find) its pull request; BC Agents watches its CI
  wake --in 30m|2h|1d | --at <unix seconds>
  done [\"<why>\"]                 the goal is done: the Lead and its workers stop

<lead> is a Lead's id, the start of one, or words from its title.";

fn flag(args: &mut Vec<String>, name: &str) -> Res<Option<String>> {
    let Some(i) = args.iter().position(|a| a == name) else { return Ok(None) };
    if i + 1 >= args.len() {
        return Err(format!("{name} needs a value"));
    }
    let value = args.remove(i + 1);
    args.remove(i);
    Ok(Some(value))
}

fn flags(args: &mut Vec<String>, name: &str) -> Res<Vec<String>> {
    let mut out = Vec::new();
    while let Some(v) = flag(args, name)? {
        out.push(v);
    }
    Ok(out)
}

fn switch(args: &mut Vec<String>, name: &str) -> bool {
    let found = args.iter().position(|a| a == name);
    if let Some(i) = found {
        args.remove(i);
    }
    found.is_some()
}

fn number<T: std::str::FromStr>(raw: Option<String>, name: &str, default: T) -> Res<T> {
    raw.map_or(Ok(default), |v| v.parse().map_err(|_| format!("{name} needs a whole number, not {v:?}")))
}

fn no_flags(args: &[String], command: &str) -> Res<()> {
    match args.iter().find(|a| a.starts_with("--")) {
        Some(bad) => Err(format!("bca lead {command} does not take {bad}")),
        None => Ok(()),
    }
}

/// `30m`, `2h`, `7d` in seconds.
pub fn duration(text: &str) -> Res<u64> {
    let text = text.trim();
    let (n, unit) = text.split_at(text.len().saturating_sub(1));
    let n: u64 = n.parse().map_err(|_| format!("{text:?} is not a duration like 30m, 2h or 7d"))?;
    Ok(n * match unit {
        "m" => 60,
        "h" => 3600,
        "d" => 86_400,
        _ => return Err(format!("{text:?} is not a duration like 30m, 2h or 7d")),
    })
}

/// Days since the epoch of a civil date (Howard Hinnant's days-from-civil).
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// A deadline: `2027-01-31` (the end of that day, UTC), `2027-01-31T18:00` (UTC), `7d`/`12h` from `now`, or Unix seconds.
pub fn deadline(text: &str, now: u64) -> Res<u64> {
    let text = text.trim();
    if !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit()) {
        return text.parse().map_err(|e| format!("{e}"));
    }
    if let Ok(secs) = duration(text) {
        return Ok(now + secs);
    }
    let bad = || format!("{text:?} is not a deadline: use 2027-01-31, 2027-01-31T18:00, 7d or 12h");
    let (date, time) = text.split_once('T').map_or((text, None), |(d, t)| (d, Some(t)));
    let parts: Vec<i64> = date.split('-').map(|p| p.parse().map_err(|_| bad())).collect::<Res<_>>()?;
    let [y, m, d] = parts[..] else { return Err(bad()) };
    if !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return Err(bad());
    }
    let secs_of_day = match time {
        None => 86_399,
        Some(t) => {
            let hm: Vec<i64> = t.trim_end_matches('Z').split(':').map(|p| p.parse().map_err(|_| bad())).collect::<Res<_>>()?;
            match hm[..] {
                [h, mi] if (0..24).contains(&h) && (0..60).contains(&mi) => h * 3600 + mi * 60,
                _ => return Err(bad()),
            }
        }
    };
    u64::try_from(days_from_civil(y, m, d) * 86_400 + secs_of_day).map_err(|_| bad())
}

/// The Lead a command is about: `--lead`, else the Lead whose conversation runs this command (`BCA_ID`), else the
/// only Lead that is running.
fn which(home: &Path, args: &mut Vec<String>) -> Res<String> {
    if let Some(q) = flag(args, "--lead")? {
        return store::resolve(home, &q);
    }
    if let Some(id) = std::env::var("BCA_ID").ok().and_then(|me| store::lead_of_agent(home, &me)) {
        return Ok(id);
    }
    let active: Vec<Lead> = store::list(home).into_iter().filter(Lead::active).collect();
    match active.as_slice() {
        [one] => Ok(one.id.clone()),
        [] => Err("No Lead is running; name one with --lead.".into()),
        _ => Err(format!("Several Leads run ({}); name one with --lead.", active.iter().map(|l| l.id.as_str()).collect::<Vec<_>>().join(", "))),
    }
}

/// A Lead named as the first argument, or [`which`].
fn named(home: &Path, args: &mut Vec<String>) -> Res<String> {
    match args.first().filter(|a| !a.starts_with("--")).cloned() {
        Some(q) => {
            args.remove(0);
            store::resolve(home, &q)
        }
        None => which(home, args),
    }
}

pub fn run(args: &[String]) -> Res<()> {
    let cfg = crate::app_session::cli_config();
    let home = cfg.home.clone();
    let mut rest: Vec<String> = args.iter().skip(1).cloned().collect();
    let command = args.first().map(String::as_str).unwrap_or("help");
    let simple = |id: &str, action: Action| -> Res<()> {
        driver::act(&cfg, id, action)?;
        driver::kick(id);
        Ok(())
    };
    match command {
        "help" | "-h" | "--help" => {
            println!("{USAGE}");
            Ok(())
        }
        "start" => {
            let project = flag(&mut rest, "--project")?.map(PathBuf::from).map_or_else(|| std::env::current_dir().map_err(|e| e.to_string()), Ok)?;
            let agent = flag(&mut rest, "--agent")?.unwrap_or_else(|| "claude".into());
            let defaults = Rules::default();
            let mut rules = Rules {
                max_workers: number(flag(&mut rest, "--max-workers")?, "--max-workers", defaults.max_workers)?,
                daily_turns: number(flag(&mut rest, "--daily-turns")?, "--daily-turns", 0)?,
                shift_hours: number(flag(&mut rest, "--shift-hours")?, "--shift-hours", defaults.shift_hours)?,
                context_tokens: number(flag(&mut rest, "--context-tokens")?, "--context-tokens", defaults.context_tokens)?,
                checkin_hours: number(flag(&mut rest, "--checkin-hours")?, "--checkin-hours", defaults.checkin_hours)?,
                stop_when_done: switch(&mut rest, "--stop-when-done"),
                ..defaults
            };
            if let Some(d) = flag(&mut rest, "--deadline")? {
                rules.deadline = Some(deadline(&d, now_secs())?);
            }
            let source = flag(&mut rest, "--source")?.map(|name| -> Res<SourceRef> {
                Ok(SourceRef { name, item: flag(&mut rest, "--item")?, milestone: flag(&mut rest, "--milestone")? })
            });
            let source = source.transpose()?;
            no_flags(&rest, "start")?;
            let mut goal = rest.join(" ");
            if goal.trim().is_empty()
                && let Some(s) = &source
            {
                goal = match (&s.item, &s.milestone) {
                    (Some(item), _) => format!("Finish item {item} of {}", s.name),
                    (None, Some(m)) => format!("Finish milestone {m} of {}", s.name),
                    (None, None) => format!("Work through the open items of {}", s.name),
                };
            }
            let id = driver::create(&home, &NewLead { goal, project, agent, machine: "local".into(), source, rules })?;
            driver::kick(&id);
            println!("{id}");
            Ok(())
        }
        "status" => {
            let json = switch(&mut rest, "--json");
            if rest.is_empty() {
                let leads = store::list(&home);
                if json {
                    println!("{}", serde_json::to_string_pretty(&leads).map_err(|e| e.to_string())?);
                } else if leads.is_empty() {
                    println!("No Leads yet. Start one with bca lead start \"<goal>\".");
                } else {
                    for l in &leads {
                        println!("{}\t{}\t{}\t{}", l.id, l.state.label(), progress(l), l.title);
                    }
                }
                return Ok(());
            }
            let lead = store::load(&home, &named(&home, &mut rest)?)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&lead).map_err(|e| e.to_string())?);
            } else {
                print!("{}", details(&lead, &store::journal_tail(&home, &lead.id, 12)));
            }
            Ok(())
        }
        "pause" => simple(&named(&home, &mut rest)?, Action::Pause),
        "resume" => simple(&named(&home, &mut rest)?, Action::Resume),
        "stop" => simple(&named(&home, &mut rest)?, Action::Stop { why: String::new() }),
        "done" => {
            let id = which(&home, &mut rest)?;
            simple(&id, Action::Finish { why: rest.join(" ") })
        }
        "approve" | "deny" => {
            let id = which(&home, &mut rest)?;
            let request = rest.first().ok_or_else(|| format!("usage: bca lead {command} <request> [--lead L]"))?.clone();
            simple(&id, if command == "approve" { Action::Approve { id: request } } else { Action::Deny { id: request } })
        }
        "tell" => {
            let id = which(&home, &mut rest)?;
            simple(&id, Action::Tell { text: rest.join(" ") })
        }
        "plan" => {
            let id = which(&home, &mut rest)?;
            let sub = if rest.is_empty() { "show".to_string() } else { rest.remove(0) };
            match sub.as_str() {
                "show" => {
                    let lead = store::load(&home, &id)?;
                    print!("{}", lead.plan.markdown(&lead.title));
                    Ok(())
                }
                "milestone" => {
                    let (Some(mid), Some(_)) = (rest.first().cloned(), rest.get(1)) else { return Err("usage: bca lead plan milestone <id> \"<title>\"".into()) };
                    driver::act(&cfg, &id, Action::Milestone { id: mid, title: rest[1..].join(" ") })
                }
                "item" => {
                    let title = flag(&mut rest, "--title")?;
                    let milestone = flag(&mut rest, "--milestone")?;
                    let status = flag(&mut rest, "--status")?.map(|s| ItemStatus::parse(&s)).transpose()?;
                    let owner = flag(&mut rest, "--owner")?;
                    let branch = flag(&mut rest, "--branch")?;
                    let note = flag(&mut rest, "--note")?;
                    no_flags(&rest, "plan item")?;
                    let item = rest.first().ok_or("usage: bca lead plan item <id> [--title t] [--milestone m] [--status s] [--owner o] [--branch b] [--note n]")?.clone();
                    driver::act(&cfg, &id, Action::Item { id: item, title, milestone, status, owner, branch, note })
                }
                other => Err(format!("bca lead plan {other}? Use show, milestone or item.")),
            }
        }
        "spawn" => {
            let id = which(&home, &mut rest)?;
            let spawn = Spawn {
                item: flag(&mut rest, "--item")?.ok_or("usage: bca lead spawn --item <id> --goal \"<what done looks like>\" [--check command] …")?,
                title: flag(&mut rest, "--title")?,
                goal: flag(&mut rest, "--goal")?.unwrap_or_default(),
                check: flag(&mut rest, "--check")?,
                scope: flags(&mut rest, "--scope")?,
                after: flags(&mut rest, "--after")?,
                agent: flag(&mut rest, "--agent")?,
            };
            no_flags(&rest, "spawn")?;
            println!("{}", driver::spawn(&cfg, &id, spawn)?);
            Ok(())
        }
        "journal" => {
            let id = which(&home, &mut rest)?;
            let text = rest.join(" ");
            if text.trim().is_empty() {
                for line in store::journal_tail(&home, &id, 30) {
                    println!("{line}");
                }
                return Ok(());
            }
            store::journal(&home, &id, &format!("Lead: {}", text.trim()));
            Ok(())
        }
        "handoff" => {
            let id = which(&home, &mut rest)?;
            let mut text = rest.join(" ");
            if text == "-" {
                text.clear();
                std::io::Read::read_to_string(&mut std::io::stdin(), &mut text).map_err(|e| e.to_string())?;
            }
            if text.trim().is_empty() {
                print!("{}", store::read(&home, &id, "handoff.md"));
                return Ok(());
            }
            let shift = store::load(&home, &id)?.shift.map_or(0, |s| s.n);
            crate::app_session::write_atomic(&store::file(&home, &id, "handoff.md"), &format!("# Handoff from shift {shift}\n\n{}\n", text.trim()))?;
            store::journal(&home, &id, &format!("Shift {shift} wrote its handoff."));
            driver::kick(&id);
            Ok(())
        }
        "request" => {
            let id = which(&home, &mut rest)?;
            let why = flag(&mut rest, "--why")?.unwrap_or_default();
            let lead = store::load(&home, &id)?;
            let ask = match rest.first().map(String::as_str) {
                Some("merge") => {
                    let (Some(branch), Some(into)) = (lead.run_branch.clone(), lead.base.clone()) else {
                        return Err("The Lead has no run branch yet (it is made when the first worker starts).".into());
                    };
                    Ask::MergeMain { branch, into }
                }
                Some("close") => Ask::CloseTask {
                    source: flag(&mut rest, "--source")?.or_else(|| lead.source.as_ref().map(|s| s.name.clone())).ok_or("Say which task source with --source.")?,
                    item: flag(&mut rest, "--item")?.ok_or("Say which item with --item.")?,
                },
                Some("budget") => Ask::Budget { turns: number(flag(&mut rest, "--turns")?, "--turns", Lead::budget_step(&lead.rules))? },
                _ => return Err("usage: bca lead request merge|close|budget …".into()),
            };
            driver::act(&cfg, &id, Action::Request { ask: ask.clone(), why })?;
            let lead = store::load(&home, &id)?;
            let asked = lead.approvals.iter().rev().find(|a| a.ask == ask).ok_or("The request was not recorded")?;
            println!("Request {} ({}) is {}. You are woken with the user's answer; do other work meanwhile.", asked.id, ask.label(), match asked.decision {
                Decision::Pending => "waiting for the user",
                Decision::Approved => "approved",
                Decision::Denied => "denied",
                Decision::Used => "used",
                Decision::Expired => "expired",
            });
            Ok(())
        }
        "merge" => {
            let id = which(&home, &mut rest)?;
            println!("{}", driver::merge_main(&cfg, &id)?);
            Ok(())
        }
        "close" => {
            let id = which(&home, &mut rest)?;
            let request = rest.first().ok_or("usage: bca lead close <request>")?.clone();
            println!("{}", driver::close_task(&cfg, &id, &request)?);
            Ok(())
        }
        "pr" => {
            let id = which(&home, &mut rest)?;
            let title = flag(&mut rest, "--title")?;
            println!("{}", driver::open_pr(&cfg, &id, title.as_deref())?);
            Ok(())
        }
        "wake" => {
            let id = which(&home, &mut rest)?;
            let at = match (flag(&mut rest, "--in")?, flag(&mut rest, "--at")?) {
                (Some(d), None) => now_secs() + duration(&d)?,
                (None, Some(at)) => deadline(&at, now_secs())?,
                _ => return Err("usage: bca lead wake --in 30m|2h|1d | --at <unix seconds>".into()),
            };
            driver::act(&cfg, &id, Action::WakeAt { at })?;
            println!("You will be woken at {}.", crate::goals::store::rfc3339(at));
            Ok(())
        }
        "drive" => driver::drive(&cfg, rest.first().ok_or("usage: bca lead drive <id>")?),
        "turn-ended" => {
            let name = rest.first().ok_or("usage: bca lead turn-ended <conversation> [transcript]")?;
            let transcript = rest.get(1).filter(|t| !t.is_empty()).map(PathBuf::from);
            driver::turn_ended(&cfg, name, transcript.as_deref())
        }
        other => Err(format!("Unknown lead command {other:?}; see bca lead help.")),
    }
}

/// `done/total` work items.
pub fn progress(lead: &Lead) -> String {
    let done = lead.plan.items.iter().filter(|i| matches!(i.status, ItemStatus::Done | ItemStatus::Dropped)).count();
    format!("{done}/{}", lead.plan.items.len())
}

fn details(lead: &Lead, journal: &[String]) -> String {
    let mut out = format!("{} — {}\nState: {}", lead.title, lead.project, lead.state.label());
    if let Some(why) = &lead.stop_reason {
        out.push_str(&format!(" ({why})"));
    }
    if let Some(b) = &lead.run_branch {
        out.push_str(&format!("\nRun branch: {b} (from {})", lead.base.as_deref().unwrap_or("?")));
    }
    if let Some(s) = &lead.shift {
        out.push_str(&format!("\nShift {}: {:?}, {} turns{}", s.n, s.phase, s.turns, s.agent.as_ref().map(|a| format!(", {a}")).unwrap_or_default()));
        if let Some(t) = s.context_tokens {
            out.push_str(&format!(", context {t} tokens"));
        }
    }
    out.push_str(&format!("\nTurns today: {}", lead.turns_today));
    if let Some(allowed) = lead.allowed() {
        out.push_str(&format!(" (budget {allowed} with the workers')"));
    }
    if let Some(at) = lead.next_wake {
        out.push_str(&format!("\nNext check-in: {}", crate::goals::store::rfc3339(at)));
    }
    if let Some(e) = &lead.error {
        out.push_str(&format!("\nProblem: {e}"));
    }
    out.push_str(&format!("\n\n{}", lead.plan.markdown(&lead.title)));
    if !lead.workers.is_empty() {
        out.push_str("\nWorkers:\n");
        for w in &lead.workers {
            out.push_str(&format!("  {:<9} {}  {}  turns {}\n", w.state, w.item, w.agent.as_deref().unwrap_or("-"), w.turns));
        }
    }
    let open: Vec<_> = lead.approvals.iter().filter(|a| a.decision == Decision::Pending).collect();
    if !open.is_empty() {
        out.push_str("\nWaiting for you:\n");
        for a in open {
            out.push_str(&format!("  {}  {}{}\n", a.id, a.ask.label(), if a.why.is_empty() { String::new() } else { format!(" — {}", a.why) }));
        }
    }
    out.push_str("\nJournal (latest):\n");
    for line in journal {
        out.push_str(&format!("  {line}\n"));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deadlines_and_durations() {
        assert_eq!(duration("30m").unwrap(), 1800);
        assert_eq!(duration("2h").unwrap(), 7200);
        assert!(duration("2x").is_err());
        assert_eq!(deadline("1800000000", 0).unwrap(), 1_800_000_000);
        assert_eq!(deadline("7d", 100).unwrap(), 100 + 7 * 86_400);
        assert_eq!(crate::goals::store::rfc3339(deadline("2027-01-31", 0).unwrap()), "2027-01-31T23:59:59Z");
        assert_eq!(crate::goals::store::rfc3339(deadline("2026-12-03T16:46", 0).unwrap()), "2026-12-03T16:46:00Z");
        assert!(deadline("2027-13-01", 0).is_err());
        assert!(deadline("soon", 0).is_err());
    }
}
