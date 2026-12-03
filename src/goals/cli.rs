//! `bca goal …`: describe a goal, review and run its plan, follow it, and act on it from a terminal.

use super::driver::{self, NewGoal};
use super::engine::{Action, Run, RunState};
use super::store;
use crate::agent::Res;
use std::path::PathBuf;

pub const USAGE: &str = "bca goal — one goal, split into sub-goals that each run in their own conversation (docs/GOALS.md)

  new \"<goal>\" [--project dir] [--agent claude] [--parallel 2] [--budget turns] [--no-review]
                                  describe a goal; a planning conversation writes its plan
  status [<goal>] [--json]        every goal, or one goal's sub-goals and journal
  plan <goal>                     plan again with a fresh planning conversation (before anything started)
  run <goal>                      run the reviewed plan
  pause | resume | stop <goal>
  retry | skip <goal> <sub-goal>
  edit <goal> <sub-goal> [--title t] [--condition c] [--check command]
  pr <goal>                       open the pull request of a finished goal's run branch

<goal> is a goal's id, the start of one, or words from its title.";

fn flag(args: &mut Vec<String>, name: &str) -> Res<Option<String>> {
    let Some(i) = args.iter().position(|a| a == name) else { return Ok(None) };
    if i + 1 >= args.len() {
        return Err(format!("{name} needs a value"));
    }
    let value = args.remove(i + 1);
    args.remove(i);
    Ok(Some(value))
}

fn switch(args: &mut Vec<String>, name: &str) -> bool {
    let found = args.iter().position(|a| a == name);
    if let Some(i) = found {
        args.remove(i);
    }
    found.is_some()
}

fn number(raw: Option<String>, name: &str, default: u32) -> Res<u32> {
    raw.map_or(Ok(default), |v| v.parse().map_err(|_| format!("{name} needs a whole number, not {v:?}")))
}

pub fn run(args: &[String]) -> Res<()> {
    let cfg = crate::app_session::cli_config();
    let home = cfg.home.clone();
    let mut rest: Vec<String> = args.iter().skip(1).cloned().collect();
    let action = args.first().map(String::as_str).unwrap_or("help");
    let target = |rest: &[String]| rest.first().ok_or_else(|| format!("usage: bca goal {action} <goal>")).and_then(|q| store::resolve(&home, q));
    let simple = |action: Action, id: &str| -> Res<()> {
        driver::act(&cfg, id, action)?;
        driver::kick(id);
        Ok(())
    };
    match action {
        "help" | "-h" | "--help" => {
            println!("{USAGE}");
            Ok(())
        }
        "new" => {
            let project = flag(&mut rest, "--project")?.map(PathBuf::from).map_or_else(|| std::env::current_dir().map_err(|e| e.to_string()), Ok)?;
            let agent = flag(&mut rest, "--agent")?.unwrap_or_else(|| "claude".into());
            let parallel = number(flag(&mut rest, "--parallel")?, "--parallel", 2)?;
            let budget_turns = number(flag(&mut rest, "--budget")?, "--budget", 0)?;
            let review = !switch(&mut rest, "--no-review");
            if let Some(bad) = rest.iter().find(|a| a.starts_with("--")) {
                return Err(format!("bca goal new does not take {bad}"));
            }
            let goal = rest.join(" ");
            let id = driver::create(&home, &NewGoal { goal, project, agent, parallel, budget_turns, review })?;
            driver::kick(&id);
            println!("{id}");
            Ok(())
        }
        "status" => {
            let json = switch(&mut rest, "--json");
            if rest.is_empty() {
                let runs = store::list(&home);
                if json {
                    println!("{}", serde_json::to_string_pretty(&runs).map_err(|e| e.to_string())?);
                } else if runs.is_empty() {
                    println!("No goals yet. Start one with bca goal new \"<goal>\".");
                } else {
                    for run in &runs {
                        println!("{}\t{}\t{}\t{}", run.id, state_label(run), progress(run), run.title);
                    }
                }
                return Ok(());
            }
            let run = store::load(&home, &target(&rest)?)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&run).map_err(|e| e.to_string())?);
            } else {
                print!("{}", details(&run, &store::read_journal(&home, &run.id)));
            }
            Ok(())
        }
        "plan" => simple(Action::Replan, &target(&rest)?),
        "run" => simple(Action::Run, &target(&rest)?),
        "pause" => simple(Action::Pause, &target(&rest)?),
        "resume" => simple(Action::Resume, &target(&rest)?),
        "stop" => simple(Action::Stop, &target(&rest)?),
        "retry" | "skip" => {
            let id = target(&rest)?;
            let sub = rest.get(1).ok_or_else(|| format!("usage: bca goal {action} <goal> <sub-goal>"))?.clone();
            simple(if action == "retry" { Action::Retry { id: sub } } else { Action::Skip { id: sub } }, &id)
        }
        "edit" => {
            let title = flag(&mut rest, "--title")?;
            let condition = flag(&mut rest, "--condition")?;
            let check = flag(&mut rest, "--check")?;
            let id = target(&rest)?;
            let sub = rest.get(1).ok_or("usage: bca goal edit <goal> <sub-goal> [--title t] [--condition c] [--check command]")?.clone();
            let run = store::load(&home, &id)?;
            let sg = run.subgoals.iter().find(|s| s.item.id == sub).ok_or_else(|| format!("No sub-goal {sub}"))?;
            let action = Action::Edit {
                id: sub.clone(),
                title: title.unwrap_or_else(|| sg.item.title.clone()),
                condition: condition.unwrap_or_else(|| sg.item.condition.clone()),
                check: check.or_else(|| sg.item.check.clone()),
            };
            driver::act(&cfg, &id, action)
        }
        "pr" => {
            println!("{}", driver::open_pr(&cfg, &target(&rest)?)?);
            Ok(())
        }
        "drive" => driver::drive(&cfg, rest.first().ok_or("usage: bca goal drive <id>")?),
        "turn-ended" => {
            let name = rest.first().ok_or("usage: bca goal turn-ended <conversation> [transcript]")?;
            let transcript = rest.get(1).filter(|t| !t.is_empty()).map(PathBuf::from);
            driver::turn_ended(&cfg, name, transcript.as_deref())
        }
        other => Err(format!("Unknown goal command {other:?}; see bca goal help.")),
    }
}

pub fn state_label(run: &Run) -> &'static str {
    match run.state {
        RunState::Planning => "planning",
        RunState::Review => "review",
        RunState::Running => "running",
        RunState::Paused => "paused",
        RunState::Stopped => "stopped",
        RunState::Finished => "finished",
    }
}

/// `done/total`.
pub fn progress(run: &Run) -> String {
    let done = run.subgoals.iter().filter(|s| s.state == super::engine::SubState::Done).count();
    format!("{done}/{}", run.subgoals.len())
}

fn details(run: &Run, journal: &str) -> String {
    let mut out = format!("{} — {}\nState: {}", run.title, run.project, state_label(run));
    if let Some(b) = &run.run_branch {
        out.push_str(&format!("\nRun branch: {b} (from {})", run.base.as_deref().unwrap_or("?")));
    }
    if let Some(p) = &run.planner {
        out.push_str(&format!("\nPlanner: {p}"));
    }
    for (label, text) in [("Plan problem", &run.plan_error), ("Problem", &run.error), ("Pull request", &run.pr)] {
        if let Some(t) = text {
            out.push_str(&format!("\n{label}: {t}"));
        }
    }
    out.push_str("\n\nSub-goals:\n");
    for sg in &run.subgoals {
        out.push_str(&format!(
            "  {:<9} {}  {}  session {}  turns {}{}\n",
            sg.state.label(),
            sg.item.id,
            sg.item.title,
            sg.agent.as_deref().unwrap_or("-"),
            sg.turns,
            match (&sg.item.check, &sg.check_result) {
                (None, _) => "  no check: trusted evaluator only".to_string(),
                (Some(_), Some(r)) => format!("  check {}", if r.ok { "passed" } else { "failed" }),
                (Some(_), None) => String::new(),
            }
        ));
        if let Some(f) = &sg.failure {
            out.push_str(&format!("            {}\n", super::engine::one_line(f, 200)));
        }
    }
    let lines: Vec<&str> = journal.lines().collect();
    out.push_str("\nJournal (latest):\n");
    for line in &lines[lines.len().saturating_sub(12)..] {
        out.push_str(&format!("  {line}\n"));
    }
    out
}
