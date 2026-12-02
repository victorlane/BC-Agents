use bca::{bridge, commands, computer, hook, sidebar};
use std::process::ExitCode;

const USAGE: &str = "bca — 多 agent 终端工作台

用法:
  bca                        打开桌面版（没有就打开终端工作台）
  bca workbench              打开终端工作台（没有会话就建一个）
  bca new <agent> [目录] [-- 额外参数...]
                               开一个 agent：claude、codex 或任意命令名
                               --focus 建好后切到它
  bca ls                     列出所有 agent
  bca agents [--json]        这台 Mac 上找到哪些 Agent CLI、是否登录、怎么回报状态（含 agents.json 里自己加的）
  bca jump                   跳到最急的在等你的 agent（先批准，再提问，再做完的）
  bca status [--json]        BC Agents 应用里每个对话在干什么、等了多久、在等什么、最后一句
  bca tell <对话> [--from 谁] <话>
                               往停着的对话发消息；加 --queue --id <ID> 可向原会话排队追加
  bca ask <对话> [--wait 秒] <问题>
                               问另一个对话并等它用 bca reply 回答；等不到时答复自动送回你的对话
  bca reply <提问编号> <答复>   回答别的对话用 bca ask 问你的问题
  bca read <对话> [行数]       看另一个对话最近显示的内容，不用去屏幕上打开它
  bca inbox <对话> [消息ID] [--cancel]
                               查看追加消息回执，或取消尚未送入的消息
  bca stepfun                用 Step Plan 订阅开始或继续 StepFun 会话
  bca qwen                   用百炼 Token Plan 开始或继续 Qwen Code 会话
  bca resume <对话名>         恢复进程已退出的桌面会话
  bca workspace help         Git 工作区、并行撞车提示、合并环节与只读回收计划
  bca help                   显示这段
  bca version                这份命令行的源码指纹，桌面应用用它核对两者是否配套
  bca computer help          看窗口、点击、输入（macOS，不依赖 Orca）
  bca find help              按用户的描述找本机文件：拖进 BC Agents 的、微信收到的、下载的、Spotlight
  bca browser help           浏览器 DOM、标签页、截图（Playwright）
  bca node help              没有 Node.js 时，BC Agents 自己下载一份（装 npm 类 Agent 和浏览器用）
  bca web help               多个 Agent 并行查网页：按本机内存限额、排队、用完释放
  bca remote help            从手机连接桌面应用里的现有会话

快捷键（在 BC Agents 的 tmux 里，先按 Ctrl-b）:
  j  跳到等你的 agent    s  光标回侧栏    n  新建 agent";


const USAGE_EN: &str = "bca — a terminal workbench for many agents

usage:
  bca                        open the desktop app (the terminal workbench if none is installed)
  bca workbench              open the terminal workbench (creates a session if there is none)
  bca new <agent> [dir] [-- extra args...]
                               start an agent: claude, codex or any command name
                               --focus switch to it once it is up
  bca ls                     list all agents
  bca agents [--json]        which agent CLIs this Mac has, whether they are logged in, how they report status (including your own in agents.json)
  bca jump                   jump to the most urgent agent waiting for you (approvals, then questions, then finished ones)
  bca status [--json]        what each conversation in the BC Agents app is doing, how long it has waited, what for, its last line
  bca tell <conversation> [--from who] <message>
                               send a message to a conversation that has stopped; add --queue --id <ID> to queue it for that session
  bca ask <conversation> [--wait seconds] <question>
                               ask another conversation and wait for its bca reply; if it comes late, the answer is sent to your conversation
  bca reply <question id> <answer>
                               answer a question another conversation asked you with bca ask
  bca read <conversation> [lines]
                               see what another conversation showed lately, without opening it on screen
  bca inbox <conversation> [message id] [--cancel]
                               see receipts of queued messages, or cancel one not yet delivered
  bca stepfun                start or continue a StepFun session with the Step Plan subscription
  bca qwen                   start or continue a Qwen Code session with the Bailian Token Plan
  bca resume <conversation>  resume a desktop session whose process has exited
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
    let name = args.first().ok_or(bca::lang::tr("用法：bca resume <对话名>", "usage: bca resume <conversation>"))?;
    let cfg = bca::app_session::cli_config();
    bca::app_session::resume_agent(&cfg, name)
}

/// 会建、改或发东西的子命令：第一个参数是 -h/--help 时只打印用法，不能把它当成对话名或 agent 名。
fn subcommand_usage(cmd: &str) -> Option<&'static str> {
    Some(match cmd {
        "new" => bca::lang::tr(commands::NEW_USAGE, commands::NEW_USAGE_EN),
        "tell" => bca::lang::tr(
            "用法: bca tell <对话名或话题里的几个字> [--from 谁] <要说的话>\n  加 --queue --id <ID> [--expires-at 秒] [--stop-file 路径] 可向原会话排队追加",
            "usage: bca tell <conversation name or words from its topic> [--from who] <message>\n  add --queue --id <ID> [--expires-at seconds] [--stop-file path] to queue it for that session",
        ),
        "resume" => bca::lang::tr("用法: bca resume <对话名>\n  恢复进程已退出的桌面会话", "usage: bca resume <conversation>\n  resume a desktop session whose process has exited"),
        "inbox" => bca::lang::tr("用法: bca inbox <对话名> [消息ID] [--cancel]", "usage: bca inbox <conversation> [message id] [--cancel]"),
        "act" => bca::lang::tr("用法: bca act jump|right|below|own|even|finder|resume|close <名字> [页]", "usage: bca act jump|right|below|own|even|finder|resume|close <name> [page]"),
        "status" => bca::lang::tr("用法: bca status [--json]", "usage: bca status [--json]"),
        "ask" => bca::lang::tr("用法: bca ask <对话> [--wait 秒] <问题>", "usage: bca ask <conversation> [--wait seconds] <question>"),
        "reply" => bca::lang::tr("用法: bca reply <提问编号> <答复>", "usage: bca reply <question id> <answer>"),
        "read" => bca::lang::tr("用法: bca read <对话> [行数]", "usage: bca read <conversation> [lines]"),
        "agents" => bca::lang::tr(bca::clis::AGENTS_USAGE, bca::clis::AGENTS_USAGE_EN),
        _ => return None,
    })
}

fn wants_help(args: &[String]) -> bool {
    matches!(args.get(1).map(String::as_str), Some("-h" | "--help"))
}

/// Commands that work on the desktop app's conversations and settings. They choose its home before anything else,
/// in particular before any text is put into a language: `bca::lang` decides once, from the home in effect, so
/// the app's own language choice counts.
const APP_COMMANDS: [&str; 9] = ["agents", "status", "tell", "resume", "inbox", "ask", "reply", "read", "remote"];

/// Picks the home for this run, once, at the real entry point (it sets environment variables, which is only safe
/// while the process is single-threaded; `dispatch` itself never does, so tests can call it). App commands use the
/// desktop app's home. `computer` uses it only where the app has been set up (`app_installed`): its foreground policy lives in that
/// home's settings.json, and a CLI-only install keeps `~/.bca/settings.json`, as docs/COMPUTER-USE.md says.
fn choose_home(args: &[String]) {
    let Some(cmd) = args.first().map(String::as_str) else { return };
    // Files only the desktop app writes into its home when it starts (its permissions choice in settings.json, the
    // Mac's language), not the folder: the CLI itself can create `~/.bca/app` and its subfolders (`bca ask`).
    let app_installed = || {
        let app = std::path::Path::new(&std::env::var_os("HOME").unwrap_or_default()).join(".bca/app");
        app.join("settings.json").is_file() || app.join(bca::lang::SYSTEM_LANGUAGE_FILE).is_file()
    };
    if APP_COMMANDS.contains(&cmd) || (cmd == "computer" && app_installed()) {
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
        Some("tally") => commands::cmd_tally(),
        Some("act") => commands::cmd_act(&args[1..]),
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
            println!("{}", bca::lang::tr(USAGE, USAGE_EN));
            Ok(())
        }
        Some(other) => Err(bca::trf!("不认识的命令 {other:?}。运行 bca help 看用法。", "Unknown command {other:?}. Run bca help for usage.")),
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
        for cmd in ["new", "tell", "resume", "inbox", "act", "status", "ask", "reply", "read", "agents"] {
            assert!(subcommand_usage(cmd).is_some(), "{cmd}");
            assert!(wants_help(&s(&[cmd, "--help"])));
            assert!(wants_help(&s(&[cmd, "-h"])));
        }
        // 只有紧跟子命令的 --help 才算：发给对话的话里可以出现 --help
        assert!(!wants_help(&s(&["tell", "codex-1", "试试", "--help"])));
    }

    #[test]
    fn help_dispatch_does_not_touch_sessions() {
        for cmd in ["new", "tell", "resume", "inbox", "act", "status", "ask", "reply", "read", "agents"] {
            assert_eq!(dispatch(&s(&[cmd, "--help"])), Ok(()), "{cmd}");
        }
    }
}

fn main() -> ExitCode {
    bca::platform::ensure_home();
    let args: Vec<String> = std::env::args().skip(1).collect();
    // hook 必须永远 exit 0 且不输出，单独走，不进统一的错误打印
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
