use shifu::{bridge, commands, computer, hook, sidebar};
use std::process::ExitCode;

const USAGE: &str = "shifu — 多 agent 终端工作台

用法:
  shifu                        打开工作台（没有会话就建一个）
  shifu new <agent> [目录] [-- 额外参数...]
                               开一个 agent：claude、codex 或任意命令名
                               --focus 建好后切到它
  shifu ls                     列出所有 agent
  shifu agents [--json]        这台 Mac 上找到哪些 Agent CLI、是否登录、怎么回报状态（含 agents.json 里自己加的）
  shifu jump                   跳到最急的在等你的 agent（先批准，再提问，再做完的）
  shifu status [--json]        Shifu 应用里每个对话在干什么、等了多久、在等什么、最后一句
  shifu tell <对话> [--from 谁] <话>
                               往停着的对话发消息；加 --queue --id <ID> 可向原会话排队追加
  shifu ask <对话> [--wait 秒] <问题>
                               问另一个对话并等它用 shifu reply 回答；等不到时答复自动送回你的对话
  shifu reply <提问编号> <答复>   回答别的对话用 shifu ask 问你的问题
  shifu read <对话> [行数]       看另一个对话最近显示的内容，不用去屏幕上打开它
  shifu inbox <对话> [消息ID] [--cancel]
                               查看追加消息回执，或取消尚未送入的消息
  shifu stepfun                用 Step Plan 订阅开始或继续 StepFun 会话
  shifu qwen                   用百炼 Token Plan 开始或继续 Qwen Code 会话
  shifu resume <对话名>         恢复进程已退出的桌面会话
  shifu workspace help         Git 工作区、并行撞车提示、合并环节与只读回收计划
  shifu help                   显示这段
  shifu version                这份命令行的源码指纹，桌面应用用它核对两者是否配套
  shifu computer help          看窗口、点击、输入（macOS，不依赖 Orca）
  shifu find help              按用户的描述找本机文件：拖进 Shifu 的、微信收到的、下载的、Spotlight
  shifu browser help           浏览器 DOM、标签页、截图（Playwright）
  shifu node help              没有 Node.js 时，Shifu 自己下载一份（装 npm 类 Agent 和浏览器用）
  shifu web help               多个 Agent 并行查网页：按本机内存限额、排队、用完释放
  shifu remote help            从手机连接桌面应用里的现有会话

快捷键（在 Shifu 的 tmux 里，先按 Ctrl-b）:
  j  跳到等你的 agent    s  光标回侧栏    n  新建 agent";


const USAGE_EN: &str = "shifu — a terminal workbench for many agents

usage:
  shifu                        open the workbench (creates a session if there is none)
  shifu new <agent> [dir] [-- extra args...]
                               start an agent: claude, codex or any command name
                               --focus switch to it once it is up
  shifu ls                     list all agents
  shifu agents [--json]        which agent CLIs this Mac has, whether they are logged in, how they report status (including your own in agents.json)
  shifu jump                   jump to the most urgent agent waiting for you (approvals, then questions, then finished ones)
  shifu status [--json]        what each conversation in the Shifu app is doing, how long it has waited, what for, its last line
  shifu tell <conversation> [--from who] <message>
                               send a message to a conversation that has stopped; add --queue --id <ID> to queue it for that session
  shifu ask <conversation> [--wait seconds] <question>
                               ask another conversation and wait for its shifu reply; if it comes late, the answer is sent to your conversation
  shifu reply <question id> <answer>
                               answer a question another conversation asked you with shifu ask
  shifu read <conversation> [lines]
                               see what another conversation showed lately, without opening it on screen
  shifu inbox <conversation> [message id] [--cancel]
                               see receipts of queued messages, or cancel one not yet delivered
  shifu stepfun                start or continue a StepFun session with the Step Plan subscription
  shifu qwen                   start or continue a Qwen Code session with the Bailian Token Plan
  shifu resume <conversation>  resume a desktop session whose process has exited
  shifu workspace help         Git workspaces, warnings about parallel collisions, the merge step and the read-only cleanup plan
  shifu help                   show this
  shifu version                this CLI's source fingerprint, which the desktop app uses to check the two match
  shifu computer help          see windows, click, type (macOS, no Orca needed)
  shifu find help              find files on this Mac from the user's description: dropped into Shifu, received in WeChat, downloaded, Spotlight
  shifu browser help           browser DOM, tabs, screenshots (Playwright)
  shifu node help              without Node.js, Shifu downloads its own (for npm-based agents and the browser)
  shifu web help               web lookups for many agents in parallel: within this Mac's memory limit, queued, released when done
  shifu remote help            connect from a phone to existing sessions in the desktop app

Shortcuts (in Shifu's tmux, press Ctrl-b first):
  j  jump to a waiting agent    s  cursor back to the sidebar    n  new agent";

/// Restore an exited desktop agent without restarting the application or another live pane.
fn cmd_resume(args: &[String]) -> Result<(), String> {
    let name = args.first().ok_or(shifu::lang::tr("用法：shifu resume <对话名>", "usage: shifu resume <conversation>"))?;
    let cfg = shifu::app_session::cli_config();
    shifu::app_session::resume_agent(&cfg, name)
}

/// 会建、改或发东西的子命令：第一个参数是 -h/--help 时只打印用法，不能把它当成对话名或 agent 名。
fn subcommand_usage(cmd: &str) -> Option<&'static str> {
    Some(match cmd {
        "new" => shifu::lang::tr(commands::NEW_USAGE, commands::NEW_USAGE_EN),
        "tell" => shifu::lang::tr(
            "用法: shifu tell <对话名或话题里的几个字> [--from 谁] <要说的话>\n  加 --queue --id <ID> [--expires-at 秒] [--stop-file 路径] 可向原会话排队追加",
            "usage: shifu tell <conversation name or words from its topic> [--from who] <message>\n  add --queue --id <ID> [--expires-at seconds] [--stop-file path] to queue it for that session",
        ),
        "resume" => shifu::lang::tr("用法: shifu resume <对话名>\n  恢复进程已退出的桌面会话", "usage: shifu resume <conversation>\n  resume a desktop session whose process has exited"),
        "inbox" => shifu::lang::tr("用法: shifu inbox <对话名> [消息ID] [--cancel]", "usage: shifu inbox <conversation> [message id] [--cancel]"),
        "act" => shifu::lang::tr("用法: shifu act jump|right|below|own|even|finder|resume|close <名字> [页]", "usage: shifu act jump|right|below|own|even|finder|resume|close <name> [page]"),
        "status" => shifu::lang::tr("用法: shifu status [--json]", "usage: shifu status [--json]"),
        "ask" => shifu::lang::tr("用法: shifu ask <对话> [--wait 秒] <问题>", "usage: shifu ask <conversation> [--wait seconds] <question>"),
        "reply" => shifu::lang::tr("用法: shifu reply <提问编号> <答复>", "usage: shifu reply <question id> <answer>"),
        "read" => shifu::lang::tr("用法: shifu read <对话> [行数]", "usage: shifu read <conversation> [lines]"),
        "agents" => shifu::lang::tr(shifu::clis::AGENTS_USAGE, shifu::clis::AGENTS_USAGE_EN),
        _ => return None,
    })
}

fn wants_help(args: &[String]) -> bool {
    matches!(args.get(1).map(String::as_str), Some("-h" | "--help"))
}

/// Commands that work on the desktop app's conversations and settings. They choose its home before anything else,
/// in particular before any text is put into a language: `shifu::lang` decides once, from the home in effect, so
/// the app's own language choice counts.
const APP_COMMANDS: [&str; 9] = ["agents", "status", "tell", "resume", "inbox", "ask", "reply", "read", "remote"];

/// Picks the home for this run, once, at the real entry point (it sets environment variables, which is only safe
/// while the process is single-threaded; `dispatch` itself never does, so tests can call it). App commands use the
/// desktop app's home. `computer` uses it only where the app has been set up (`app_installed`): its foreground policy lives in that
/// home's settings.json, and a CLI-only install keeps `~/.shifu/settings.json`, as docs/COMPUTER-USE.md says.
fn choose_home(args: &[String]) {
    let Some(cmd) = args.first().map(String::as_str) else { return };
    // Files only the desktop app writes into its home when it starts (its permissions choice in settings.json, the
    // Mac's language), not the folder: the CLI itself can create `~/.shifu/app` and its subfolders (`shifu ask`).
    let app_installed = || {
        let app = std::path::Path::new(&std::env::var_os("HOME").unwrap_or_default()).join(".shifu/app");
        app.join("settings.json").is_file() || app.join(shifu::lang::SYSTEM_LANGUAGE_FILE).is_file()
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
        None => commands::cmd_open(),
        Some("new") => commands::cmd_new(&args[1..]),
        Some("ls") => commands::cmd_ls(),
        Some("agents") => {
            shifu::clis::cmd_agents(&args[1..])
        }
        Some("jump") => commands::cmd_jump(),
        Some("computer") => computer::run(&args[1..]),
        Some("browser") => shifu::browser::run(&args[1..]),
        Some("node") => shifu::node_runtime::run(&args[1..]),
        Some("find") => shifu::find::run(&args[1..]),
        Some("web") => shifu::web::run(&args[1..]),
        Some("remote") => shifu::remote::run(&args[1..]),
        Some("stepfun") => shifu::stepfun::run(&args[1..]),
        Some("qwen") => shifu::qwen::run(&args[1..]),
        Some("workspace") => shifu::workspace::run(&args[1..]),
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
            println!("{}", shifu::SOURCE);
            Ok(())
        }
        Some("help" | "-h" | "--help") => {
            println!("{}", shifu::lang::tr(USAGE, USAGE_EN));
            Ok(())
        }
        Some(other) => Err(shifu::trf!("不认识的命令 {other:?}。运行 shifu help 看用法。", "Unknown command {other:?}. Run shifu help for usage.")),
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
    shifu::platform::ensure_home();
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
            eprintln!("shifu: {e}");
            ExitCode::FAILURE
        }
    }
}
