# BC Agents 架构

一句话：**tmux 管进程，hooks 报状态，文件当接口，界面只是挂上去看。**

```
 Claude Code / Codex / Kimi / CodeBuddy        （每个 agent 一个 tmux 会话，专用 socket）
        │  hooks：SessionStart、UserPromptSubmit、PermissionRequest、
        │         PreToolUse、PostToolUse、Stop、SessionEnd …
        ▼
 bca hook <kind> <事件>                      （Rust 命令行，永远 exit 0、不输出）
        │  按转换规则改状态，原子写入
        ▼
 ~/.bca/app/agents/<name>.json               （一条 agent 记录：kind、目录、状态、起始时间、最后一句…）
        │  每 500 毫秒读一次，再对照 tmux 里真实存在的窗格
        ▼
 BC Agents 桌面版后端（Tauri / Rust）── 列表变了才推给前端
        │
        ▼
 前端（TypeScript）：侧栏、dockview 分屏标签、xterm.js 终端
        │  每个终端标签 = 一个 PTY 里跑的 `tmux attach -t <name>`
        ▼
 你看到并操作的，就是 agent 自己原本的终端界面
```

## 为什么这样分

- **进程归 tmux。** 桌面版崩了、重启了、被关了，agent 都不受影响；再打开时重新 attach。命令行版 `bca` 和桌面版各用各的 socket（`bca` / `bca-app`）和目录（`~/.bca` / `~/.bca/app`），互不干扰，也不碰你自己的 tmux。
- **状态来自 hooks，不来自屏幕。** 各家 agent 的界面经常变，靠识别屏幕文字判断状态很脆。hooks 是它们正式提供的事件，含义稳定。
- **文件当接口。** hook 进程是 agent 每次事件时临时拉起的，写完一个 JSON 就退出，不需要常驻服务、不需要端口。界面读文件，所以命令行版、桌面版、调试脚本看到的是同一份事实。
- **hooks 只挂在这次启动上。** Claude Code 和 CodeBuddy 通过 `--settings <文件>`、Codex 通过一组 `-c hooks.…=…` 参数接上，不改用户的全局设置。Kimi 只认自己的配置文件，是唯一需要写入用户配置的（会先备份）。

## 状态怎么变

转换规则在 `src/status.rs` 的 `next_status`，有单元测试覆盖。要点：

| 事件 | 变成 |
|---|---|
| SessionStart | 空闲 |
| UserPromptSubmit | 运行中 |
| PermissionRequest | 等你批准 |
| PreToolUse 且工具是 AskUserQuestion | 在问你 |
| 批准后的 PostToolUse | 运行中 |
| 在等你/空闲时又出现 PreToolUse、PostToolUse | 运行中（被后台任务或消息叫醒，自己接着干活） |
| Stop、StopFailure、Interrupt | 在问你（这一轮结束，等你回复） |
| SessionEnd | 已退出 |

PermissionRequest 的工具是 AskUserQuestion 时（Claude 的提问也要走一次权限框）仍算「在问你」，不算批准。

批准记着是谁、为哪一次调用要的（记录里的 `approval`：子 agent 的 id、工具、命令或文件）。只有这次调用的 PostToolUse、Kimi/opencode 的 PermissionResult，或要批准的那一方开始了别的调用（批准过的命令失败时 Claude 只发 PostToolUseFailure，BC Agents 不挂它），才算批完；并行的另一个调用、另一个子 agent 的事件不会把它清掉。没有 `approval` 的旧记录按上表。

子 agent 的事件只在两种时候算数：它要批准（会挡住整个对话），和它自己的批准有了结果；其余在写入前就被丢掉，免得主 agent 的状态被它们来回改，也不会改记录里的会话 id。tmux 里窗格没了但记录还在的 agent，界面按「已退出」显示，可以一键恢复原来的会话（`--resume`）。

## 代码在哪

| 目录 | 内容 |
|---|---|
| `src/` | 命令行 `bca`：tmux 封装（`tmux.rs`）、agent 记录（`agent.rs`）、hook 入口（`hook.rs`）、状态规则（`status.rs`）、各家启动参数与 hooks 拼装（`launch.rs`）、tmux 里的侧栏（`sidebar.rs`） |
| `app/src-tauri/src/` | 桌面版后端：读 agent 列表并推送（`agents.rs`）、开/结束/恢复会话（`session.rs`）、PTY（`pty.rs`）、任务与归属（`tasks.rs`）、每个任务的布局（`layout.rs`）、额度（`limits.rs`、`statusline.rs`、`antigravity.rs`）、系统通知（`notify.rs`）、文件读写和拖入（`files.rs`）、保持唤醒与合盖恢复（`power.rs`、`lid.rs`） |
| `app/src/` | 前端：侧栏（`sidebar.ts`）、分屏与标签（`workspace.ts`、`taskdock.ts`、`tab.ts`）、终端（`terminal.ts`、`imeinput.ts`、`links.ts`）、额度栏（`limits.ts`、`limitsbar.ts`）、新建任务（`newpopover.ts`） |
| `tests/`、`scripts/smoke.sh` | hook 的集成测试；用专用 socket、临时目录和假 agent 的冒烟测试 |
| `remote/`、`remote/crypto/`、`app/remote/` | 本机手机入口，以及可选 HTTPS 密文中继、配对与设备撤销、远端项目和会话创建；桌面控制端位于 `app/src/remotecontrol.ts`，安装见 [REMOTE-RELAY.zh-CN.md](REMOTE-RELAY.zh-CN.md) |
| `src/inbox.rs`、`app/src-tauri/src/taskgoals.rs`、`app/src/progress.ts` | 排队消息；每个任务的终点、重点和清单，以及进度页 |
| `src/app_session.rs`、`src/app_statusline.rs` | 桌面与远程服务共用的会话创建、hooks 和状态栏逻辑 |
| `native/computer-use-macos/`、`src/computer/` | 独立 macOS 电脑操作辅助程序、CLI、观察与使用指南；见 [COMPUTER-USE.md](COMPUTER-USE.md) |
| `src/browser.rs`、`src/browser/`、`browser/` | 官方 Playwright CLI 的会话隔离、JSON 边界、文件路径和超时处理；固定依赖、安装脚本与 [Browser Use 指南](BROWSER-USE.md) |

## 任务、归属和布局

- **任务**是一组 agent，存在 `tasks.json`。一个 agent 只属于一个任务。
- **布局**是每个任务自己的 dockview 分屏，存在 `layouts/<任务 id>.json`，切任务时保存旧的、恢复新的。
- 两者分开存：布局决定「屏幕上怎么摆」，归属决定「左边栏挂在哪个任务下」。把 agent 拖到另一个任务上会改归属，它的标签也跟着离开当前任务、出现在目标任务里。
- 布局附带 `bcaAgentOwners`，记录保存时每个会话的任务 ID。恢复时清理归属已变化的跨任务标签，并立即保存；归属未变的跨任务视图继续保留。旧布局没有这份记录时，按当前归属清理外部会话标签，之后仍可主动重新打开。文件标签、分屏和已收起的标签不按任务成员列表重建。

## 排队消息（inbox）

程序要往一个已有会话里说话时（任务终点通知、命令行 `bca tell`），不直接往终端里敲字，而是先写一条记录，再由桌面版送进去。逻辑在 `src/inbox.rs`。

- 一条消息一个文件，在 `inbox/<会话名>/` 下，带着入队时的会话 ID 和窗格。目前只支持 Claude 和 Codex，会话要处在运行中、空闲或在问你。
- 桌面版每次读 agent 列表时顺带送一条：同一会话按入队顺序，前一条没送出去后面的不抢。送之前先看输入框是不是空的，你正在打的字不会被盖掉；会话正在干活时，由 Agent 自己的排队接住，不打断这一轮。
- 多个会话都能收信时轮流送。一个会话的收件箱读出错时，其他会话仍可收信。只有已结案消息的目录在新增或替换消息文件时重新扫描，最迟每分钟再检查一次原地编辑的文件。
- 超过 200 字或带换行的消息存成同目录下的 `<编号>.md`，输入框里只送一行「开头…（全文在 路径，先读完再处理）」。长粘贴会被 Agent 折叠成「[Pasted text #N]」，核对不上就不会按回车，消息曾因此停在输入框里。
- 状态依次是 排队 → 正在送 → 已写入 → 已收到。「已收到」以 Agent 自己的会话记录或 UserPromptSubmit 事件里出现这句话为准，不以「按键发出去了」为准。
- 会话换了（ID 或窗格对不上）、过了期限或出现停止文件，就取消，不会送进别的会话。送到一半被打断的记成「不确定」，不自动重发，免得同一句话进去两次。

## 对话之间问答（ask / reply / read）

`bca ask <对话> <问题>` 在 `asks/<编号>.json` 记下谁问的、等待的进程号，再把问题经排队消息送过去，问题里带着 `bca reply <编号> <答复>` 的用法。`bca reply` 写 `asks/<编号>.reply`（只能写一次）：提问进程还在等，就由它把答复作为命令结果交回；已经不等了，就把答复连同原问题排队送进提问的对话。`bca read <对话>` 读对方窗格最近的若干行。每个 Claude、Codex 对话开工时的提示里都有这几条命令（`src/hook.rs` 的 `talk_note`），免得 Agent 用截图点击去找别的对话。逻辑在 `src/bridge.rs`。

## 任务的终点、重点和清单

每个任务一份 Markdown：`goals/<任务 id>.md`，四个标题「终点」「重点」「清单」「记录」。「记录」是这个任务里几个对话共用的地方：别的对话需要知道的发现、决定和踩过的坑，一行一条，只追加。人在进度页看和改，Agent 直接读写同一个文件，做完一步把那一行的 `- [ ]` 改成 `- [x]`。逻辑在 `app/src-tauri/src/taskgoals.rs`，页面在 `app/src/progress.ts`。

- Agent 怎么知道这个文件：每次开工（新开、`/clear`、压缩后、恢复）SessionStart hook 都按 `tasks.json` 找到它所属的任务，把文件路径和该怎么用一起注入（`src/hook.rs` 的 `task_note`；项目经理和每日分析两个固定角色的任务不注入）；文件还只有标题时，改成请它弄清方向后起草、写完请人确认。Kimi 只在新会话的第一条提示带上。此外还有上面的排队消息：「让会话起草」只发给一个会话（先挑空闲的），「告诉这个任务的会话」发给任务里所有能收的。
- 分工：清单里一行末尾的 ` @<对话名>` 表示这一条归那个对话做。进度页展开任务卡片，点一条没做完的，选任务里的一个 Claude 或 Codex 对话，这一行就标上它的名字，那个对话收到一条排队消息；别的对话从文件里看到这条已经有人做。页面按「第几条」加「当时显示的文字」指定这一行，文件在这期间被改过就拒绝，不会标错行。对话被告知任务文件时会知道自己的名字：手头的事正好是某一条时可以自己在行末加名字认领，但不会因为一条空着就自己接。
- `goals/known.json` 记着每个任务里已经被告知的会话。第一次写下内容时，任务里现有的会话记为已知、不主动打扰；之后新加进任务的会话，在它能收消息时自动被告知一次。
- 人和 Agent 改的是同一个文件。进度页保存时带上打开编辑那一刻的内容，文件已经不是那份就不写，把现在的内容显示在编辑框下面，由人并进去后再存；Agent 打的勾和写的记录不会被整份盖掉。
- 进度页上任务排在最前：写了任务文件的每个一行（加一行重点），没写的合成一行「N 个任务还没写终点」，点开才列名字（起草靠开工时的提示和卡片上的「让会话起草」）。项目经理和每日分析两个固定角色的任务不在进度页上，只在侧栏顶上。项目目录里的 `GOALS.md` 清单、Workspace 待办表和 WorkBuddy 仍然读取，收在最下面「其他清单」一行里，点开才显示。

## 额度从哪来

| 来源 | 怎么取 |
|---|---|
| Claude | Claude 只在交给 statusLine 命令的 JSON 里给出 5 小时和 7 天用量。BC Agents 把 statusLine 指向一个小脚本：先存下这份 JSON，再原样交给用户自己的 statusLine，所以 Claude 状态栏的显示不变 |
| Codex | 读本机会话记录里最新的 `rate_limits` |
| CodeBuddy | 读本机会话记录里每轮的积分和免费额度 |
| Kimi | 读取 Kimi Code 本机仍有效的登录令牌查询 `/usages`，不另存令牌；登录过期时保留上次用量，等 Kimi 更新登录后再刷新 |
| Antigravity | 通过当前登录的 `agy` CLI 读取 `/usage` JSON，按模型组显示周额度、5小时额度和重置时间 |
