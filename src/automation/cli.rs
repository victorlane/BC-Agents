//! `bca automation …` and `bca bot …`.

use super::{Action, Automation, Event, Outcome, When};
use crate::agent::Res;
use crate::bot::{self, Bot};
use crate::launch::Permissions;
use std::fmt::Write as _;
use std::io::Write as _;
use std::path::{Path, PathBuf};

pub const USAGE: &str = "usage: bca automation <command>
  list [--json]                     each automation: when, what, next run, last result
  add <name> WHEN... WHAT [OPTIONS] a new automation
  edit <id> [WHEN...] [WHAT] [OPTIONS]
                                    the given parts replace the old (--clear-when drops its schedules and triggers)
  remove <id>
  run <id> [--force]                run it now (--force: even when a run is going or today's cap is reached)
  enable <id> | disable <id>
  history <id> [--limit N] [--json] its runs, newest first: what each started

WHEN (any number):
  --at HH:MM  --weekdays HH:MM  --every 30m|2h  --cron 'M H D MON WD'
  --on source:NAME  --on ci-failed  --on pr-review  --on finished[:CONVERSATION]  --on file:PATH  --on webhook
                                    triggers look at --project (any project without it)
WHAT (one):
  --new claude|codex --project DIR [--model ID] [--effort ID] [--worktree]
                                    a new conversation that gets the prompt as its first message
  --tell CONVERSATION               queue the prompt to a conversation (its name, role:daily, role:pm, bot:NAME)
  --command 'ARGS'                  run bca ARGS (status, tell, read, inbox, ask, ls, changes, review, git, source,
                                    mcp, signs, workspace, automation, bot)
OPTIONS:
  --prompt TEXT | --prompt-file FILE    {date}, {yesterday} and {event} are filled in
  --machine NAME                    run on a joined machine (the app starts those runs)
  --permissions own|bypass|app      the agent's permission flags (app: the app's setting)
  --max-running N  --daily-cap N  --disabled

Automations run while the BC Agents app runs; one missed while it was closed runs once when it starts.";

pub const BOT_USAGE: &str = "usage: bca bot <command>
  list [--json]                     custom bots (and the built-in ones): next run, last result
  add <name> --project DIR [--agent claude|codex] [--model ID] [--effort ID]
      [--instructions TEXT | --instructions-file FILE] [--prompt TEXT | --prompt-file FILE]
      [WHEN...] [--worktree] [--mcp NAME]... [--own-memory] [--permissions own|bypass|app]
      [--allow 'status,tell'] [--max-running N] [--daily-cap N]
  edit <name> [same options]        the given ones replace the old (--clear-when, --clear-mcp, --clear-allow)
  remove <name>
  run <name> [--force]              a run now: a new conversation tagged with the bot
  pause <name> | resume <name>

WHEN as for bca automation (--at, --weekdays, --every, --cron, --on). A bot is <home>/bots/<name>.json.";

/// The command line after the subcommand: flags with values (repeatable) and bare flags.
struct Args {
    words: Vec<String>,
}

const BARE: [&str; 13] = ["--json", "--force", "--worktree", "--disabled", "--own-memory", "--clear-when", "--clear-mcp", "--clear-allow", "--no-worktree", "--shared-memory", "--enabled", "--paused", "--here"];

impl Args {
    fn positional(&self) -> Vec<&str> {
        let mut out = Vec::new();
        let mut i = 0;
        while i < self.words.len() {
            let w = self.words[i].as_str();
            if w.starts_with("--") {
                i += if BARE.contains(&w) { 1 } else { 2 };
            } else {
                out.push(w);
                i += 1;
            }
        }
        out
    }

    fn values(&self, flag: &str) -> Vec<String> {
        self.words.windows(2).filter(|w| w[0] == flag).map(|w| w[1].clone()).collect()
    }

    fn value(&self, flag: &str) -> Option<String> {
        self.values(flag).pop()
    }

    fn has(&self, flag: &str) -> bool {
        self.words.iter().any(|w| w == flag)
    }

    fn number(&self, flag: &str) -> Res<Option<u32>> {
        self.value(flag).map(|v| v.parse::<u32>().map_err(|_| format!("{flag} takes a number"))).transpose()
    }

    fn text(&self, flag: &str, file_flag: &str) -> Res<Option<String>> {
        match (self.value(flag), self.value(file_flag)) {
            (Some(text), _) => Ok(Some(text)),
            (None, Some(file)) => std::fs::read_to_string(&file).map(Some).map_err(|e| format!("{file}: {e}")),
            (None, None) => Ok(None),
        }
    }

    fn project(&self) -> Res<Option<String>> {
        self.value("--project").map(|d| canonical(&d)).transpose()
    }

    fn permissions(&self) -> Res<Option<Option<Permissions>>> {
        self.value("--permissions")
            .map(|p| match p.as_str() {
                "own" => Ok(Some(Permissions::Own)),
                "bypass" => Ok(Some(Permissions::Bypass)),
                "app" => Ok(None),
                _ => Err("--permissions own, bypass or app".to_string()),
            })
            .transpose()
    }

    /// The schedules and triggers given; triggers look at `project`.
    fn whens(&self, project: &str) -> Res<Vec<When>> {
        let mut out = Vec::new();
        let mut i = 0;
        while i + 1 < self.words.len() {
            let (flag, value) = (self.words[i].as_str(), self.words[i + 1].as_str());
            let text = match flag {
                "--at" => Some(format!("daily {value}")),
                "--weekdays" => Some(format!("weekdays {value}")),
                "--every" => Some(format!("every {value}")),
                "--cron" => Some(format!("cron {value}")),
                "--on" => Some(trigger_text(value, project)?),
                _ => None,
            };
            if let Some(text) = text {
                out.push(When::parse(&text)?);
                i += 2;
            } else {
                i += 1;
            }
        }
        Ok(out)
    }
}

fn trigger_text(value: &str, project: &str) -> Res<String> {
    let (what, arg) = value.split_once(':').map_or((value, ""), |(w, a)| (w, a));
    Ok(match what {
        "source" if !arg.is_empty() => format!("on source {arg} {project}"),
        "ci-failed" | "pr-review" => format!("on {what} {project}"),
        "finished" if !arg.is_empty() => format!("on finished {arg}"),
        "finished" => format!("on finished {project}"),
        "file" if !arg.is_empty() => format!("on file {}", canonical(arg).unwrap_or_else(|_| arg.to_string())),
        "webhook" => "on webhook".to_string(),
        _ => return Err(format!("--on {value}: source:NAME, ci-failed, pr-review, finished[:CONVERSATION], file:PATH or webhook")),
    }
    .trim_end()
    .to_string())
}

fn canonical(dir: &str) -> Res<String> {
    crate::platform::canonicalize(dir).map(|p| p.to_string_lossy().into_owned()).map_err(|e| format!("{dir} is not usable: {e}"))
}

fn print_json(value: &impl serde::Serialize) -> Res<()> {
    let text = serde_json::to_string_pretty(value).map_err(|e| e.to_string())?;
    crate::commands::write_report(|out| writeln!(out, "{text}"))
}

/// Prints a read-only report; a filter that stops reading early (`head`) is not an error.
fn print_report(text: &str) -> Res<()> {
    crate::commands::write_report(|out| write!(out, "{text}"))
}

fn print_run(run: &super::Run) {
    println!("{}", run.outcome.summary());
    if let Outcome::Command { output, .. } = &run.outcome
        && !output.is_empty()
    {
        println!("{output}");
    }
    if matches!(run.outcome, Outcome::Started { .. }) {
        println!("Its prompt waits until the BC Agents app delivers it as the first message.");
    }
}

/// Applies the WHAT and OPTIONS given to `def`.
fn apply(def: &mut Automation, args: &Args, new: bool) -> Res<()> {
    let project = args.project()?;
    if let Some(agent) = args.value("--new") {
        let project = project.clone().ok_or("--new needs --project DIR")?;
        def.action = Action::New { project, agent, model: args.value("--model"), effort: args.value("--effort"), worktree: args.has("--worktree") };
    } else if let Some(conversation) = args.value("--tell") {
        def.action = Action::Tell { conversation };
    } else if let Some(command) = args.value("--command") {
        def.action = Action::Command { args: super::split_words(command.trim_start_matches("bca ")) };
    } else if new {
        return Err(format!("Say what it does: --new, --tell or --command\n{USAGE}"));
    }
    let whens = args.whens(project.as_deref().unwrap_or_default())?;
    if args.has("--clear-when") || !whens.is_empty() {
        def.when = whens;
    }
    if let Some(prompt) = args.text("--prompt", "--prompt-file")? {
        def.prompt = prompt;
    }
    if let Some(machine) = args.value("--machine") {
        def.machine = (!machine.is_empty() && machine != "here").then_some(machine);
    }
    if let Some(perms) = args.permissions()? {
        def.permissions = perms;
    }
    if let Some(n) = args.number("--max-running")? {
        def.max_running = n;
    }
    if let Some(n) = args.number("--daily-cap")? {
        def.daily_cap = n;
    }
    if args.has("--disabled") {
        def.enabled = false;
    }
    if args.has("--enabled") {
        def.enabled = true;
    }
    Ok(())
}

fn list(home: &Path, defs: Vec<Automation>, json: bool) -> Res<()> {
    let now = crate::agent::now_secs() as i64;
    let records = super::live_records();
    let summaries = super::summaries(home, defs, &records, now);
    if json {
        let rows: Vec<serde_json::Value> = summaries
            .iter()
            .map(|s| {
                let mut v = serde_json::to_value(&s.def).unwrap_or_default();
                v["next_run"] = s.next.map(super::format_time).into();
                v["last_run"] = serde_json::to_value(&s.last).unwrap_or_default();
                v["webhooks"] = s.def.when.iter().filter_map(|w| match w { When::Webhook { token } => super::webhook::url(home, token), _ => None }).collect::<Vec<_>>().into();
                v
            })
            .collect();
        return print_json(&rows);
    }
    let mut text = String::new();
    if summaries.is_empty() {
        let _ = writeln!(text, "No automations (bca automation add).");
    }
    for s in &summaries {
        let state = if s.def.enabled { "on" } else { "off" };
        let _ = writeln!(text, "{}  {}  [{state}]{}", s.def.id, s.def.name, if s.def.builtin { "  built in" } else { "" });
        let when: Vec<String> = s.def.when.iter().map(When::describe).collect();
        let _ = writeln!(text, "    when: {}", if when.is_empty() { "only when run by hand".to_string() } else { when.join("; ") });
        let _ = writeln!(text, "    does: {}{}", s.def.action.describe(), s.def.machine.as_ref().map(|m| format!(" on {m}")).unwrap_or_default());
        if let Some(next) = s.next {
            let _ = writeln!(text, "    next: {}", super::format_time(next));
        }
        if let Some(last) = &s.last {
            let _ = writeln!(text, "    last: {}", super::result_line(last, s.last_state));
        }
        for w in &s.def.when {
            if let When::Webhook { token } = w {
                let _ = writeln!(text, "    webhook: {}", super::webhook::url(home, token).unwrap_or_else(|| format!("http://127.0.0.1:<port>/hook/{token} (the port is chosen when the app first starts)")));
            }
        }
    }
    print_report(&text)
}

fn history(home: &Path, id: &str, args: &Args) -> Res<()> {
    let limit = args.number("--limit")?.unwrap_or(20) as usize;
    let runs = super::history(home, id, limit);
    if args.has("--json") {
        return print_json(&runs);
    }
    let mut text = String::new();
    if runs.is_empty() {
        let _ = writeln!(text, "No runs yet.");
    }
    let records = super::live_records();
    for run in &runs {
        let state = run.outcome.agent().and_then(|a| records.iter().find(|r| r.name == a)).map(|r| r.status);
        let _ = writeln!(text, "{}  ({})", super::result_line(run, state), run.why);
    }
    print_report(&text)
}

/// Runs `def` now, from the terminal: here, or through the app for a joined machine.
fn run_now(home: &Path, def: &Automation, force: bool) -> Res<()> {
    if let Some(machine) = &def.machine {
        super::request(home, &def.id, force)?;
        println!("Asked the BC Agents app to run {} on {machine}; it does so within seconds while it runs.", def.id);
        return Ok(());
    }
    let cfg = crate::app_session::cli_config();
    let run = super::run(&cfg, def, &Event::manual(crate::agent::now_secs() as i64), force, None)?;
    print_run(&run);
    match run.outcome {
        Outcome::Failed { error } => Err(error),
        _ => Ok(()),
    }
}

pub fn run_cli(args: &[String]) -> Res<()> {
    let home = crate::agent::bca_home();
    let Some(cmd) = args.first().map(String::as_str) else {
        println!("{USAGE}");
        return Ok(());
    };
    let rest = Args { words: args[1..].to_vec() };
    let id = || rest.positional().first().map(|s| s.to_string()).ok_or(USAGE);
    match cmd {
        "help" | "-h" | "--help" => {
            println!("{USAGE}");
            Ok(())
        }
        "list" | "ls" => list(&home, super::load(&home)?, rest.has("--json")),
        "add" => {
            let name = id()?;
            let mut def = Automation { name, ..Automation::default() };
            apply(&mut def, &rest, true)?;
            let saved = super::upsert(&home, def)?;
            println!("Added {} ({}).", saved.id, saved.action.describe());
            for w in &saved.when {
                if let When::Webhook { token } = w {
                    println!("Webhook: {}", super::webhook::url(&home, token).unwrap_or_else(|| format!("http://127.0.0.1:<port>/hook/{token} (the port is chosen when the app first starts)")));
                }
            }
            Ok(())
        }
        "edit" => {
            let id = id()?;
            let mut def = super::find(&home, &id)?;
            if def.bot.is_some() {
                return Err(format!("{id} is a bot: bca bot edit"));
            }
            apply(&mut def, &rest, false)?;
            let saved = super::upsert(&home, def)?;
            println!("Saved {}.", saved.id);
            Ok(())
        }
        "remove" | "rm" => {
            let id = id()?;
            super::remove(&home, &id)?;
            println!("Removed {id}.");
            Ok(())
        }
        "enable" | "disable" => {
            let id = id()?;
            let on = cmd == "enable";
            super::update(&home, &id, |a| a.enabled = on)?;
            println!("{id} is {}.", if on { "on" } else { "off" });
            Ok(())
        }
        "run" => run_now(&home, &super::find(&home, &id()?)?, rest.has("--force")),
        "history" => history(&home, &id()?, &rest),
        other => Err(format!("Unknown command bca automation {other}\n{USAGE}")),
    }
}

/// Applies the options given to `bot`.
fn apply_bot(bot: &mut Bot, args: &Args) -> Res<()> {
    if let Some(project) = args.project()? {
        bot.project = project;
    }
    if let Some(agent) = args.value("--agent") {
        bot.agent = agent;
    }
    if let Some(model) = args.value("--model") {
        bot.model = (!model.is_empty()).then_some(model);
    }
    if let Some(effort) = args.value("--effort") {
        bot.effort = (!effort.is_empty()).then_some(effort);
    }
    if let Some(text) = args.text("--instructions", "--instructions-file")? {
        bot.instructions = text;
    }
    if let Some(text) = args.text("--prompt", "--prompt-file")? {
        bot.prompt = text;
    }
    let whens = args.whens(&bot.project)?;
    if args.has("--clear-when") || !whens.is_empty() {
        bot.when = whens;
    }
    if args.has("--worktree") {
        bot.worktree = true;
    }
    if args.has("--no-worktree") {
        bot.worktree = false;
    }
    if args.has("--clear-mcp") {
        bot.mcp.clear();
    }
    bot.mcp.extend(args.values("--mcp").into_iter().filter(|m| !bot.mcp.contains(m)).collect::<Vec<_>>());
    if args.has("--own-memory") {
        bot.own_memory = true;
    }
    if args.has("--shared-memory") {
        bot.own_memory = false;
    }
    if let Some(perms) = args.permissions()? {
        bot.permissions = perms;
    }
    if args.has("--clear-allow") {
        bot.commands.clear();
    }
    for allowed in args.values("--allow") {
        bot.commands.extend(allowed.split([',', ' ']).filter(|c| !c.is_empty()).map(str::to_string));
    }
    bot.commands.dedup();
    if let Some(n) = args.number("--max-running")? {
        bot.max_running = n;
    }
    if let Some(n) = args.number("--daily-cap")? {
        bot.daily_cap = n;
    }
    Ok(())
}

pub fn run_bot_cli(args: &[String]) -> Res<()> {
    let home = crate::agent::bca_home();
    let Some(cmd) = args.first().map(String::as_str) else {
        println!("{BOT_USAGE}");
        return Ok(());
    };
    let rest = Args { words: args[1..].to_vec() };
    let name = || rest.positional().first().map(|s| s.to_string()).ok_or(BOT_USAGE);
    match cmd {
        "help" | "-h" | "--help" => {
            println!("{BOT_USAGE}");
            Ok(())
        }
        "list" | "ls" => {
            let bots = bot::load_all(&home);
            if rest.has("--json") {
                return print_json(&bots);
            }
            print_report("Built in: Project Manager, Daily Analysis (bca automation list), the companion bots: open them on the Bots page.\n")?;
            if bots.is_empty() {
                return print_report("No custom bots (bca bot add).\n");
            }
            list(&home, bots.iter().map(Bot::automation).collect(), false)
        }
        "add" => {
            let name = name()?;
            if bot::find(&home, &name).is_ok() {
                return Err(format!("Bot {name} exists: bca bot edit {name}"));
            }
            let mut new = Bot { name: name.clone(), ..Bot::default() };
            apply_bot(&mut new, &rest)?;
            if new.project.is_empty() {
                return Err(format!("A bot needs --project DIR\n{BOT_USAGE}"));
            }
            bot::save(&home, &new)?;
            println!("Added bot {name}.");
            Ok(())
        }
        "edit" => {
            let name = name()?;
            let mut existing = bot::find(&home, &name)?;
            apply_bot(&mut existing, &rest)?;
            bot::save(&home, &existing)?;
            println!("Saved bot {name}.");
            Ok(())
        }
        "remove" | "rm" => {
            let name = name()?;
            bot::remove(&home, &name)?;
            println!("Removed bot {name}; its conversations stay.");
            Ok(())
        }
        "pause" | "resume" => {
            let name = name()?;
            let paused = cmd == "pause";
            bot::update(&home, &name, |b| b.paused = paused)?;
            println!("Bot {name} is {}.", if paused { "paused" } else { "running on its schedule again" });
            Ok(())
        }
        "run" => run_now(&home, &bot::find(&home, &name()?)?.automation(), rest.has("--force")),
        other => Err(format!("Unknown command bca bot {other}\n{BOT_USAGE}")),
    }
}
