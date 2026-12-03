use bca::{bridge, commands, computer, hook, sidebar};
use std::process::ExitCode;



const USAGE: &str = "bca — a terminal workbench for many agents

usage:
  bca                        open the desktop app (the terminal workbench if none is installed)
  bca workbench              open the terminal workbench (creates a session if there is none)
  bca new <agent> [dir] [-- extra args...]
                               start an agent: claude, codex or any command name
                               --focus switch to it once it is up
  bca ls                     list all agents
  bca agents [--json]        which agent CLIs this Mac has, whether they are logged in, how they report status (including your own in agents.json)
  bca added [--context] [--json]
                               show what BC Agents adds to agent launches and conversations: hooks, launch flags, memory, checkpoints, startup notes
  bca jump                   jump to the most urgent agent waiting for you (approvals, then questions, then finished ones)
  bca status [--json]        what each conversation in the BC Agents app is doing, how long it has waited, what for, its last line
  bca tell <conversation> [--from who] <message>
                               send a message to a conversation that has stopped; add --queue --id <ID> to queue it for that session
  bca ask <conversation> [--wait seconds] <question>
                               ask another conversation and wait for its bca reply; if it comes late, the answer is sent to your conversation
  bca reply <question id> <answer>
                               answer a question another conversation asked you with bca ask
  bca sign … / bca signs     record and list task sign-offs: what was checked, the verdict and the commit
  bca read <conversation> [lines]
                               see what another conversation showed lately, without opening it on screen
  bca inbox <conversation> [message id] [--cancel]
                               see receipts of queued messages, or cancel one not yet delivered
  bca stepfun                start or continue a StepFun session with the Step Plan subscription
  bca qwen                   start or continue a Qwen Code session with the Bailian Token Plan
  bca resume <conversation>  resume a desktop session whose process has exited
  bca git <action> <conversation>
                             an agent's own branch: commit, rebase, push, pr, merge, discard, CI feedback (bca git help)
  bca changes <conversation> [--turn N | --branch] [--stat]
                             what a conversation changed: its turns, one turn's diff, or its branch against its base
  bca review <conversation> --comment 'file:line: text'... [--approve|--request-changes] [--sign]
                             send a review with line comments and a verdict to a conversation (bca review help)
  bca mcp help               MCP servers for every agent: add, turn on per project, test; and those the agents configured
  bca source help            task sources (Kaneo, GitHub, any MCP server): list open items, start one as a task
  bca goal help              one goal split into sub-goals, each in its own conversation with /goal; plan review, checks, merges, a pull request
  bca automation help        prompts BC Agents sends on a schedule or when something happens; runs while the app runs
  bca bot help               custom bots: a named agent setup for a recurring job, with its own tools and memory
  bca lead help              a Lead on a long goal: plans, starts workers, reviews and merges their work for days, in shifts
  bca sandbox help           Isolated mode: Docker, the agent image, a debug shell in a conversation's container
  bca workspace help         Git workspaces, warnings about parallel collisions, the merge step and the read-only cleanup plan
  bca help                   show this
  bca version                this CLI's source fingerprint, which the desktop app uses to check the two match
  bca computer help          see windows, click, type (macOS, no Orca needed)
  bca find help              find files on this Mac from the user's description: dropped into BC Agents, received in WeChat, downloaded, Spotlight
  bca browser help           browser DOM, tabs, screenshots (Playwright)
  bca node help              without Node.js, BC Agents downloads its own (for npm-based agents and the browser)
  bca web help               web lookups for many agents in parallel: within this Mac's memory limit, queued, released when done
  bca remote help            connect from a phone to existing sessions in the desktop app

Shortcuts (in BC Agents' tmux, press Ctrl-b first):
  j  jump to a waiting agent    s  cursor back to the sidebar    n  new agent";

/// Restore an exited desktop agent without restarting the application or another live pane.
fn cmd_resume(args: &[String]) -> Result<(), String> {
    let name = args.first().ok_or("usage: bca resume <conversation>")?;
    let cfg = bca::app_session::cli_config();
    bca::app_session::resume_agent(&cfg, name)
}

/// Subcommands that create, change or send things: a first argument of -h/--help only prints the usage, never taken as a conversation or agent name.
fn subcommand_usage(cmd: &str) -> Option<&'static str> {
    Some(match cmd {
        "new" => commands::NEW_USAGE,
        "tell" => "usage: bca tell <conversation name or words from its topic> [--from who] <message>\n  add --queue --id <ID> [--expires-at seconds] [--stop-file path] to queue it for that session",
        "resume" => "usage: bca resume <conversation>\n  resume a desktop session whose process has exited",
        "inbox" => "usage: bca inbox <conversation> [message id] [--cancel]",
        "act" => "usage: bca act jump|right|below|own|even|finder|resume|close <name> [page]",
        "status" => "usage: bca status [--json]",
        "ask" => "usage: bca ask <conversation> [--wait seconds] <question>",
        "reply" => "usage: bca reply <question id> <answer>",
        "read" => "usage: bca read <conversation> [lines]",
        "agents" => bca::clis::AGENTS_USAGE,
        "sign" | "signs" => bca::sign::usage(),
        _ => return None,
    })
}

fn wants_help(args: &[String]) -> bool {
    matches!(args.get(1).map(String::as_str), Some("-h" | "--help"))
}

/// Commands that work on the desktop app's conversations and settings. They choose its home before anything else,
/// in particular before any text is put into a language: `bca::lang` decides once, from the home in effect, so
/// the app's own language choice counts.
const APP_COMMANDS: [&str; 22] = [
    "added", "agents", "status", "tell", "resume", "inbox", "ask", "reply", "read", "remote", "checkpoint", "git", "changes", "review",
    "turn-snapshot", "mcp", "source", "goal", "automation", "bot", "lead", "sandbox",
];

/// Picks the home for this run, once, at the real entry point (it sets environment variables, which is only safe
/// while the process is single-threaded; `dispatch` itself never does, so tests can call it). App commands use the
/// desktop app's home. `computer` uses it only where the app has been set up (`app_installed`): its foreground policy lives in that
/// home's settings.json, and a CLI-only install keeps `~/.bca/settings.json`, as docs/COMPUTER-USE.md says.
fn choose_home(args: &[String]) {
    let Some(cmd) = args.first().map(String::as_str) else { return };
    // Files only the desktop app writes into its home (its permissions choice in settings.json; `system-language`,
    // which earlier versions recorded at start), not the folder: the CLI itself can create `~/.bca/app` (`bca ask`).
    let app_installed = || {
        let app = std::path::Path::new(&std::env::var_os("HOME").unwrap_or_default()).join(".bca/app");
        app.join("settings.json").is_file() || app.join("system-language").is_file()
    };
    // A sign-off from a conversation of the terminal workbench belongs there; any other goes to the app's home.
    if matches!(cmd, "sign" | "signs") && std::env::var_os("BCA_HOME").is_none_or(|home| home.is_empty()) {
        let workbench = bca::platform::home_dir().join(".bca");
        if bca::sign::caller_in_workbench(&workbench) {
            // SAFETY: at CLI startup only this thread reads the environment; the probe's pipe readers only drain
            // file descriptors that were already open.
            unsafe {
                std::env::set_var("BCA_HOME", workbench);
                std::env::set_var("BCA_SOCKET", "bca");
            }
            return;
        }
    }
    // An isolated agent belongs to the app, which takes in its container's hook events.
    let isolated_new = cmd == "new" && args.iter().take_while(|a| *a != "--").any(|a| a == "--isolated");
    if matches!(cmd, "sign" | "signs") || APP_COMMANDS.contains(&cmd) || isolated_new || (cmd == "computer" && app_installed()) {
        bridge::default_to_app();
    }
}

fn dispatch(args: &[String]) -> Result<(), String> {
    if let Some(usage) = args.first().and_then(|c| subcommand_usage(c)).filter(|_| wants_help(args)) {
        println!("{usage}");
        return Ok(());
    }
    match args.first().map(String::as_str) {
        None => commands::cmd_app(),
        Some("workbench") => commands::cmd_open(),
        Some("new") => commands::cmd_new(&args[1..]),
        Some("added") => bca::added::run(&args[1..]),
        Some("ls") => commands::cmd_ls(),
        Some("agents") => {
            bca::clis::cmd_agents(&args[1..])
        }
        Some("jump") => commands::cmd_jump(),
        Some("computer") => computer::run(&args[1..]),
        Some("browser") => bca::browser::run(&args[1..]),
        Some("node") => bca::node_runtime::run(&args[1..]),
        Some("find") => bca::find::run(&args[1..]),
        Some("web") => bca::web::run(&args[1..]),
        Some("remote") => bca::remote::run(&args[1..]),
        Some("stepfun") => bca::stepfun::run(&args[1..]),
        Some("qwen") => bca::qwen::run(&args[1..]),
        Some("workspace") => bca::workspace::run(&args[1..]),
        Some("sandbox") => bca::sandbox::run_cli(&args[1..]),
        Some("mcp") => bca::mcp::run(&args[1..]),
        Some("source") => bca::tasksource::run(&args[1..]),
        Some("automation" | "automations") => bca::automation::run_cli(&args[1..]),
        Some("bot" | "bots") => bca::automation::run_bot_cli(&args[1..]),
        Some("git") => bca::branch::run_cli(&args[1..]),
        Some("checkpoint") => bca::checkpoint::run(&args[1..]),
        Some("goal") => bca::goals::cli::run(&args[1..]),
        Some("lead") => bca::lead::cli::run(&args[1..]),
        Some("changes") => bca::changes::run_cli(&args[1..]),
        Some("review") => bca::review::run_cli(&args[1..]),
        Some("turn-snapshot") => bca::changes::run_snapshot(&args[1..]),
        Some("tally") => commands::cmd_tally(),
        Some("act") => commands::cmd_act(&args[1..]),
        Some("sign") => bca::sign::cmd_sign(&args[1..]),
        Some("signs") => bca::sign::cmd_signs(&args[1..]),
        Some("status") => {
            bridge::cmd_status(&args[1..])
        }
        Some("tell") => {
            bridge::cmd_tell(&args[1..])
        }
        Some("resume") => {
            cmd_resume(&args[1..])
        }
        Some("inbox") => {
            bridge::cmd_inbox(&args[1..])
        }
        Some("ask") => {
            bridge::cmd_ask(&args[1..])
        }
        Some("reply") => {
            bridge::cmd_reply(&args[1..])
        }
        Some("read") => {
            bridge::cmd_read(&args[1..])
        }
        Some("sidebar") => sidebar::run(),
        Some("version") => {
            println!("{}", bca::SOURCE);
            Ok(())
        }
        Some("help" | "-h" | "--help") => {
            println!("{}", USAGE);
            Ok(())
        }
        Some(other) => Err(format!("Unknown command {other:?}. Run bca help for usage.")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(items: &[&str]) -> Vec<String> {
        items.iter().map(|x| x.to_string()).collect()
    }

    #[test]
    fn help_flag_is_usage_for_commands_that_create_or_send() {
        for cmd in ["new", "tell", "resume", "inbox", "act", "status", "ask", "reply", "read", "agents", "sign", "signs"] {
            assert!(subcommand_usage(cmd).is_some(), "{cmd}");
            assert!(wants_help(&s(&[cmd, "--help"])));
            assert!(wants_help(&s(&[cmd, "-h"])));
        }
        // Only --help right after the subcommand counts: a message to a conversation may contain --help
        assert!(!wants_help(&s(&["tell", "codex-1", "try", "--help"])));
    }

    #[test]
    fn help_dispatch_does_not_touch_sessions() {
        for cmd in ["new", "tell", "resume", "inbox", "act", "status", "ask", "reply", "read", "agents", "sign", "signs"] {
            assert_eq!(dispatch(&s(&[cmd, "--help"])), Ok(()), "{cmd}");
        }
    }
}

fn main() -> ExitCode {
    bca::platform::ensure_home();
    let args: Vec<String> = std::env::args().skip(1).collect();
    // hook must always exit 0 with no output, so it runs on its own, outside the shared error printing
    if args.first().map(String::as_str) == Some("hook") {
        hook::run(args.get(1).map(String::as_str).unwrap_or(""), args.get(2).map(String::as_str).unwrap_or(""));
        return ExitCode::SUCCESS;
    }
    choose_home(&args);
    match dispatch(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("bca: {e}");
            ExitCode::FAILURE
        }
    }
}
