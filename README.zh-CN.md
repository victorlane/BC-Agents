<p align="center"><img src="app/src-tauri/icons/128x128@2x.png" width="112" alt="BC Agents"></p>

<h1 align="center">BC Agents</h1>
<p align="center"><strong>在 Mac 上同时带一组编程 Agent，BC Agents 告诉你哪个在等你。</strong></p>
<p align="center">Claude Code、Codex、Kimi、Antigravity、opencode、Pi 等，各用自己的真终端，放在同一个窗口里。</p>

<p align="center">
  <a href="LICENSE"><img src="https://img.shields.io/badge/License-MIT-blue" alt="License: MIT"></a>
  <img src="https://img.shields.io/badge/tested%20on-macOS-black" alt="tested on macOS">
  <img src="https://img.shields.io/badge/Rust%20%2B%20Tauri%202-orange" alt="Rust and Tauri 2">
  <img src="https://img.shields.io/badge/status-Alpha-orange" alt="status: Alpha">
</p>

<p align="center">
  <a href="https://github.com/victorlane/BC-Agents/releases/tag/remote-v0.4.15-preview.1"><strong>下载预发布版</strong></a> ·
  <a href="#快速开始">快速开始</a> ·
  <a href="#文档">文档</a> ·
  <a href="README.md">English</a>
</p>

<p align="center"><img src="docs/images/bca-workspace-zh.png" width="960" alt="BC Agents 演示会话：侧栏「在等你」里有一个 Codex 批准请求和一个 Claude 的提问；Claude Code、Kimi 和 Codex 在同一个任务里分屏工作。"></p>
<p align="center"><sub>BC Agents 0.4.6 的演示会话：项目、终端内容和状态都是布置出来的。</sub></p>

## 为什么用 BC Agents

- **等你的排在最前。** Agent 停下来等批准或回复时，会出现在侧栏顶部的「在等你」。按 ⌘J 跳到下一个，批准请求优先。
- **各家终端原样保留。** 每个 Agent 跑的是它自己的 CLI 和交互方式；BC Agents 只加状态 hooks，不在上面再套一层。
- **关掉窗口不会停。** 会话由独立的 tmux 服务管理；重新打开 BC Agents，任务和分屏布局都会恢复。
- **数据留在本机。** 没有账号，不收集遥测，见[隐私](#隐私)。

支持 **Claude Code · Codex · Kimi · CodeBuddy · Antigravity · opencode · Pi**，以及可选的 **StepFun** 和 **Qwen Code**；自己的 CLI 可以写进 [`agents.json`](docs/AGENTS.md)。

> **早期版本。** 目前主要在 Apple Silicon Mac 上使用，可下载 Apple Silicon 预发布包或从源码编译；下载包用 Apple 开发者证书签名并经 Apple 公证。第一次开对话前 BC Agents 会问一次 Agent 的权限，默认选「按 Agent 自己的设置」；只有你选「免确认（全权）」时，Claude、Codex、CodeBuddy、Kimi、Qwen Code 和 opencode 修改文件、执行命令才不再逐项询问（从旧版升级的保持原来的设置，见[权限模式](docs/INSTALL.zh-CN.md)）；安装前请读[启动说明](#快速开始)和[已知问题](#已知问题)。

## 快速开始

下载、拷进 `~/Applications`、打开、勾选项目点「开始」，四步就能开出第一条对话。不需要 Rust 或 tmux（App 自带 tmux），也不用事先装好、登录 Agent：多数 Agent 能在第一次打开的那一屏安装；Claude 和 Codex 能在第一屏登录；其他 Agent 按各自的设置来（StepFun 和 Qwen 要先有 API 密钥，见 [StepFun](docs/STEPFUN.md) 和 [Qwen](docs/QWEN.md) 的说明）。窗口默认跟随系统语言，也可以在菜单「BC Agents → 语言」里选 English 或中文，命令行跟着一起变。

### 方式 A：让你的 AI 帮你装

把下面这段贴进 Claude Code 或 Codex：

```text
帮我安装 BC Agents（https://github.com/victorlane/BC-Agents）。先读 README.zh-CN.md 和 docs/INSTALL.zh-CN.md。
1. 确认当前 Mac 使用 Apple Silicon，看看我要用的 Agent 装了没有。不用装 tmux（App 自带）；Agent 没装或没登录也不用先处理：多数 Agent 能在 BC Agents 第一屏安装；Claude 和 Codex 能在第一屏登录；其他 Agent 按各自的设置来（StepFun 和 Qwen 要先有 API 密钥，见它们的说明）。
2. 从 Release remote-v0.4.15-preview.1（https://github.com/victorlane/BC-Agents/releases/tag/remote-v0.4.15-preview.1）下载 ZIP 和 SHA256SUMS，不要用别的 Release；核对下载文件及解压后的文件校验。默认使用现成 App 和 CLI，无需安装 Rust 或从源码编译。
3. 按包内说明，将 BC Agents.app 拷贝（不是移动）到 ~/Applications（没有这个文件夹就先建），保留解压后的文件夹。App 自带同版命令行，对话状态、提醒和项目经理用它，不必另装；问我要不要在终端里用 bca，要的话再将同包 bin/bca 装到 ~/.cargo/bin/bca，将 ~/.cargo/bin 加入当前终端 PATH，验证 bca --help，并说明新终端可用完整路径运行。已有 BC Agents 时先说明升级需要短暂退出，保留旧 App、CLI 和会话；不要覆盖运行中的 App。
4. 告诉我：下载包经 Apple 公证，首次打开时 macOS 只问一次是否打开；第一次开对话前，BC Agents 会问一次 Agent 的权限，默认选「按 Agent 自己的设置」；以后在新建任务的「权限」里随时能改。系统安全提示由我处理。StepFun、电脑操作、远程中继和后台托管仅在我要求时另行配置。
5. 打开后第一屏会找出 Agent 和项目：让我自己勾选项目、决定「免确认」开关（默认关，即「按 Agent 自己的设置」），再点「开始」；首次启动 Codex 时，让我检查它提示的 hooks 后决定是否信任。
```

### 方式 B：自己装

1. 从 [Release remote-v0.4.15-preview.1](https://github.com/victorlane/BC-Agents/releases/tag/remote-v0.4.15-preview.1) 下载 ZIP 和 `SHA256SUMS`，在下载目录运行 `shasum -a 256 -c SHA256SUMS`，看到 `OK` 再解压。
2. 把 `BC Agents.app` **拷贝**（不是移动）到 `~/Applications`：在 Finder 里选中它按 ⌘C，到 `~/Applications` 按 ⌘V；或在解压后的文件夹里运行 `ditto BC Agents.app ~/Applications/BC Agents.app`。没有这个文件夹就先建一个：`mkdir -p ~/Applications`，或在 Finder 里按 ⇧⌘H 打开个人文件夹，新建名为 `Applications` 的文件夹。解压后的文件夹先留着：另装终端 `bca` 时要用它完整校验。
3. 打开 BC Agents。下载包经 Apple 公证，macOS 只问一次是否打开。
4. 第一屏会找出这台 Mac 上的 Agent 和项目：勾选项目，点「开始」，每个项目建一个任务并打开第一条对话。缺 Agent 时点这一屏的「安装」，在 BC Agents 的终端标签里运行（用 npm 装的 Agent 在没有 Node.js 的 Mac 上，BC Agents 先从 nodejs.org 下载一份自己用的，放在 `~/.bca/runtime`，不用管理员密码；少数 Agent 只给安装说明链接）；Claude 和 Codex 没登录时可以点「登录」；其他 Agent 按各自的设置来（StepFun 和 Qwen 要先有 API 密钥，见 [StepFun](docs/STEPFUN.md) 和 [Qwen](docs/QWEN.md) 的说明）。也可以「跳过」，之后在空白页点「添加项目」。

- 为什么是个人的 `~/Applications` 而不是 `/Applications`：App 在原地自我更新，放在 `/Applications` 时更新可能要输管理员密码；另装的终端 `bca` 也到 `~/Applications/BC Agents.app` 里找远程网关。
- 第一次启动 Codex 会提示检查 hooks，请阅读后决定是否信任。
- 缺什么以后可在 BC Agents 菜单「准备情况…」里再看。连接另一台 Mac 时才需要[远程安装与配对](docs/REMOTE-RELAY.zh-CN.md)。

<details>
<summary><strong>在终端里用 bca（可选）</strong></summary>

App 自带同版命令行（`BC Agents.app/Contents/Resources/bin/bca`），对话状态、提醒和项目经理用它，不用另装。只有想在终端里敲 `bca` 时，才在解压后的包目录里装一份；这个目录要完整（`BC Agents.app` 是拷走的，不是移走的），下面的校验才能通过。

先单独校验，看到每一行都是 `OK` 再继续：

```bash
shasum -a 256 -c SHA256SUMS
```

再安装命令行。这一段会先重新校验，校验不过就什么都不改；已有的 `web` 目录先改名备份，不直接删除：

```bash
shasum -a 256 -c SHA256SUMS && (
  set -e
  mkdir -p "$HOME/.cargo/bin"
  install -m 755 bin/bca "$HOME/.cargo/bin/bca"
  if [ -e "$HOME/.cargo/bin/web" ]; then mv "$HOME/.cargo/bin/web" "$HOME/.cargo/bin/web.before-$(date +%Y%m%d%H%M%S)"; fi
  ditto bin/web "$HOME/.cargo/bin/web"   # bca web 的运行文件
)
export PATH="$HOME/.cargo/bin:$PATH"
```

- 终端版用你自己装的 tmux，没有时用 `BC Agents.app` 自带的，不用另装。
- PATH 设置只对当前终端生效。新终端尚未配置该路径时，可运行 `"$HOME/.cargo/bin/bca"`，或自行将该目录加入 shell 配置。
- 只想用命令行：`bca` 打开工作台，`bca new claude ~/proj` 开一个 Agent，`bca ls` 列出会话，`bca agents` 看这台 Mac 上找到哪些 Agent CLI（自己的 CLI 可写进 `~/.bca/app/agents.json`，见 [docs/AGENTS.md](docs/AGENTS.md)），`bca jump` 跳到等待处理的会话。

</details>

<details>
<summary><strong>升级</strong></summary>

从 0.4.4 起 BC Agents 能在 App 里更新自己：菜单 BC Agents →「检查更新…」，打开后每天也会悄悄查一次；点「更新并重启」即可，Agent 对话在 tmux 里继续运行。App 自带的 CLI 和已装的电脑操作组件一起更新。0.4.3 及更早的版本要最后手动下载一次（按上面的方式 B），之后就在 App 里更新；0.4.4 及更早的版本还要自己装 tmux，0.4.5 起 App 自带。从 0.4.6 及更早的版本升级上来，电脑操作组件要重新授权一次辅助功能和屏幕录制。详见[安装说明的「升级」](docs/INSTALL.zh-CN.md#升级)。

</details>

## 它怎么工作

| 你…… | BC Agents 会…… |
|---|---|
| 新建任务，选 Agent、目录和模型 | 在专用 tmux 服务里启动会话，接收对应 Agent 的状态 |
| 让 Agent 干活，直到它停下来等批准或回复 | 在侧栏标记状态，放到顶部「在等你」 |
| 按 ⌘J，或点击一条等待中的会话 | 跳到对应任务，激活原来的终端 |
| 把标签拖到另一个面板的侧边或底部 | 将终端左右或上下并排，保留各自的交互方式 |
| 点开终端里的文件路径 | 在 BC Agents、默认程序或 Finder 中打开；支持中文编码、Markdown／文件标签、带空格或括号的文件名与折行长路径 |
| 关掉 BC Agents 再打开 | Agent 继续运行，任务与分屏布局恢复 |

命令行也能单独使用：`bca` 打开工作台，`bca new claude ~/proj` 开一个 Agent，`bca ls` 列出会话，`bca jump` 跳到等待处理的会话。设计见[架构说明](docs/ARCHITECTURE.md)。

<details>
<summary><strong>快捷键</strong></summary>

| 键 | 作用 |
|---|---|
| Cmd+N | 新建任务 |
| Cmd+T | 在当前任务里加一个 agent |
| Cmd+W | 关闭当前面板（agent 不停） |
| Cmd+J | 跳到等待处理的会话，优先处理批准请求 |
| Cmd+, | 外观 |
| 双击标签 | 给这个 agent 改名，留空就用回话题名 |
| 点标签上的 × | 选择「收起，继续运行」或「结束」；运行中结束另有确认 |

</details>

## 可以试试这些

| 试试 | 会看到 |
|---|---|
| 同一任务开两个 Agent，把其中一个标签拖到右边 | 两个 Agent 各自的终端界面左右并排 |
| 点击顶部「在等你」里的另一条会话 | 切到它所在的任务，并激活对应终端 |
| 点左上角「+」，再切换 Agent | 在同一张表单选择项目、Agent、模型与思考档位；选项以本机实际可用内容为准 |

<p align="center"><img src="docs/images/bca-workflow.gif" width="960" alt="操作演示：将 Claude Code 与 Codex 分屏，切换到等待中的会话，再选择新任务的 Agent。"></p>
<p align="center"><sub>用较早的版本录制，使用示例会话、终端内容与额度。</sub></p>

## 还能做什么

会话搜索、额度和进程占用也在同一个窗口里。下面这些都是可选的，用到时再设置：

<details>
<summary><strong>远程 Mac、手机、浏览器与电脑操作、后台托管等</strong></summary>

| 想做的事 | 入口 |
|---|---|
| 从本地 BC Agents 进入另一台 Mac 的 Agent 终端 | [远程安装与配对](docs/REMOTE-RELAY.zh-CN.md)，使用自己的 HTTPS 中继；远程会话同样可按 Task 分组和搜索（需更新远端网关，旧网关仍显示未分组列表） |
| 不打开窗口也能指挥远端 | `bca remote` 可列出会话、发消息、按键回答确认框、等它做完再取回结果；`bca remote mcp` 把这些交给 Claude Code、Codex 等 Agent 调用。[命令行与 MCP](docs/REMOTE-RELAY.zh-CN.md#命令行与-mcp) |
| 从手机接回正在运行的会话 | [手机连接](docs/REMOTE.md)，单独安装本机服务并配置私有网络 |
| 让 Agent 查看和操作本机窗口 | [`bca computer`](docs/COMPUTER-USE.md)，使用独立的 macOS 辅助程序 |
| 让 Agent 读取网页、操作元素和标签页 | [`bca browser`](docs/BROWSER-USE.md)，使用固定版本的官方 Playwright CLI，支持专用浏览器和显式连接已有 Chrome |
| 一次开启后后台接入现有 Chrome 任务页 | [Chrome 连接组件](docs/CHROME-BRIDGE.md)，最多三个准确绑定，免逐页点击，可全局暂停 |
| 让几个 Agent 同时查网页资料 | [`bca web`](docs/WEB-POOL.md)，按本机空闲内存决定同时开几个，满了排队，查完自己释放 |
| 让长任务继续运行 | [杯子菜单](docs/STEAMCUP.md)，屏幕模式、定时与合盖运行 |
| 查看全局或在会话中传话 | 左侧「项目经理」；传话仍需本人明确授权 |
| 查看每日分析 | 左侧「每日分析」，数据来源按自己的环境配置；[定时触发与漏跑补偿](docs/DAILY-ANALYSIS.md) |
| 离开后按已批准目标跟进现有 Codex 会话 | [轻量后台托管](docs/AUTOPILOT.md)，脚本配置目标、授权与截止时间；新预发布包也包含该入口 |
| 给正在工作的原会话追加输入、查看本轮实际成果 | 持久输入队列和按回执统计的任务进度；停滞时提醒原总控调整。[配置与限制](docs/AUTOPILOT.md#追加输入与成果进度037-预发布)；需配套更新 App/CLI |
| 记录 Git 工作区接续、恢复已退出的会话 | [`workspace` / `resume`](docs/WORKSPACES.md) |
| 使用百炼 Token Plan 运行 Qwen Code | [Qwen 设置](docs/QWEN.md)，需另备 Qwen CLI 和自己的密钥 |
| 使用 Step Plan 订阅运行 StepFun | [StepFun 设置](docs/STEPFUN.md)，需另备 Node/Pi 和自己的密钥 |
| 添加动物伙伴 | 侧栏「我的 Bot」旁点「＋」，直接选一只，或点「随机动物」再决定是否加入 |

</details>

## 文档

标（英文）的说明只有英文版。

| 主题 | 说明 |
|---|---|
| 安装与更新 | [安装说明](docs/INSTALL.zh-CN.md) · [更新记录](docs/UPDATES.md#中文) · [macOS 权限与更新](docs/MACOS-PERMISSIONS.md)（英文） |
| 另一台 Mac 与手机 | [远程安装与配对](docs/REMOTE-RELAY.zh-CN.md) · [手机连接](docs/REMOTE.md) |
| Agent | [Agent 描述表与自己的 CLI](docs/AGENTS.md) · [Qwen Code](docs/QWEN.md) · [StepFun](docs/STEPFUN.md) |
| 浏览器与电脑操作 | [`bca computer`](docs/COMPUTER-USE.md) · [`bca browser`](docs/BROWSER-USE.md) · [Chrome 连接组件](docs/CHROME-BRIDGE.md) · [`bca web`](docs/WEB-POOL.md) |
| 长任务 | [杯子菜单](docs/STEAMCUP.md) · [后台托管](docs/AUTOPILOT.md) · [工作区与会话接续](docs/WORKSPACES.md)（英文） · [每日分析](docs/DAILY-ANALYSIS.md) · [进度页](docs/PROGRESS.md) |
| 开发 | [参与方式](CONTRIBUTING.md)（英文） · [架构说明](docs/ARCHITECTURE.md) · [首次使用的设计记录](docs/ONBOARDING.md) · [发布流程](docs/RELEASING.md)（英文） · [构建缓存](docs/BUILD-CACHE.md)（英文） · [改动记录](CHANGELOG.md) |

## 隐私

BC Agents 不提供公共托管账号，不收集遥测。状态、任务、布局保存在本机 `~/.bca/app`（命令行版在 `~/.bca`）。BC Agents 用自己的 tmux socket（`bca-app`，命令行版是 `bca`），不碰你原来的 tmux。

<details>
<summary><strong>各家 Agent 会被改动什么、额度从哪来、远程与后台托管</strong></summary>

- Claude Code、Codex、CodeBuddy 的 hooks 通过启动参数挂在 BC Agents 开的那个进程上，**不改**你的 `~/.claude/settings.json`、`~/.codex/config.toml`。
- **Kimi**：Kimi 只认自己的配置文件，BC Agents 会把 hooks 写进 `~/.kimi-code/config.toml`，你自己的 hook 原样保留，第一次写之前备份成 `config.toml.before-bca`。在 BC Agents 外面开的 Kimi 也会调用这些 hook，但它们发现不是 BC Agents 开的就什么都不做。
- **Qwen Code**：使用独立的 `BCA_HOME/qwen` 配置与会话；密钥从环境、本人准备的本地文件或兼容密钥库取得，BC Agents 不把密钥值写入生成设置。[配置说明](docs/QWEN.md)。
- **opencode**：状态插件写在 `BCA_HOME/opencode`，通过环境变量 `OPENCODE_CONFIG_CONTENT` 加载，与你的配置合并，不改 `~/.config/opencode` 和项目的 `.opencode/`。**Pi**：用你自己的 `pi`、扩展和模型，只多加一个 `--extension`（BC Agents 的状态扩展，在 `BCA_HOME/pi`）。
- **Antigravity**：会在 `~/.gemini/config/hooks.json` 写入 `bca-status` 分组，保留其他分组；首次改写已有文件前备份为 `hooks.json.before-bca`。其中的工具 hook 只对 BC Agents 以「免确认」启动的 Antigravity 放行；其他情况，包括在 BC Agents 之外运行的 Antigravity，都保持中立，照常由 Antigravity 自己询问。
- 额度显示：Claude 的额度从它交给 statusLine 的数据里取（你自己的 statusLine 照常显示）；Codex 和 CodeBuddy 的额度读本机会话记录；Kimi 的额度复用 Kimi Code 本机有效登录令牌查询，不另存该令牌；Antigravity 通过当前登录的 `agy` 读取用量。
- 本机手机入口监听 `127.0.0.1`；新远程模块可连接本人配置的 HTTPS 中继，端到端通道传输终端数据与操作请求，中继网页也应来自自己信任的服务器。[连接说明](docs/REMOTE-RELAY.zh-CN.md)。
- 可选后台托管将必要的会话和文件内容交给当前 Codex 模型判断；状态、派发全文和回执保存在本轮私有目录。[使用与停止边界](docs/AUTOPILOT.md)。

</details>

## 已知问题

- 只在 macOS（Apple Silicon）上用过。Linux 和 Windows 没试过，通知、拖放这些用的是 macOS 的接口。
- Kimi Code 登录过期时不能刷新额度；会保留上次结果，运行 Kimi 更新登录后再刷新。
- 手机外网连接需要另行配置私有网络。
- 另外接了两个可选的本机数据源：进度页读各项目的 `GOALS.md` 和 WorkBuddy 的本地任务；新回复通知前会读一个叫 Jev 的本机判断日志。没有这些文件时自动跳过。

## 一起做

**多个 agent 同时干活时，人怎么才能只在真正需要自己的时候被叫到？**

| 你喜欢…… | 可以贡献 |
|---|---|
| 终端、xterm.js | 终端里的搜索 |
| 接新的 agent | Gemini CLI、Cursor CLI 等：写 hooks 适配，把状态接进侧栏 |
| 跨平台 | Linux 上的通知、拖放和打包 |
| 交互设计 | 「在等你」怎么排、什么时候该发通知、什么时候不该打扰 |

欢迎提 issue 或 pull request；从 issue 到合入 `main` 的流程见 [CONTRIBUTING.md](CONTRIBUTING.md)（英文）。

<details>
<summary><strong>从源码构建</strong></summary>

需要 Rust，以及 Node 20.19 或 22.12 以上版本。

```bash
brew install tmux
git clone https://github.com/victorlane/BC-Agents && cd bca
cargo install --path .
cd app && npm install
npm run build:desktop -- --debug
# 按构建日志中的受管 .noindex App 路径打开
```

</details>

<details>
<summary><strong>开发</strong></summary>

```bash
cargo test && cargo clippy -- -D warnings           # 命令行和 hooks
cargo build --release && bash scripts/smoke.sh       # 冒烟：专用 socket、临时目录、假 agent
python3 tests/test_autopilot.py                     # 后台托管：临时数据与隔离 CLI，不派发真实任务
cd app && npm test && npm run build                  # 前端单测和类型检查
cd app/src-tauri && cargo test                       # 桌面版后端
cd app && npm run tauri dev                          # 开发模式
```

开发构建缓存默认按 8 GiB / 3 天回收，详见[构建缓存说明](docs/BUILD-CACHE.md)。

开发时设 `BCA_APP_HOME`、`BCA_APP_SOCKET`，测试数据就不会和正在用的混在一起。README 截图由 `python3 site/tools/readme_shot.py zh|en` 生成：在已安装 App 的隔离副本里布置演示会话。

</details>

## 许可证

[MIT](LICENSE) © Yutai Lin。第三方代码与素材的来源见 [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md)。

早期 BCA 流程插件保留在 [`process-plugin-final`](https://github.com/victorlane/BC-Agents/tree/process-plugin-final)。

## 同一作者

[OntoPoc](https://github.com/Longado/ontopoc) 是给 MCP / Claude 用的 ontology tool：从业务表起草并核对本体定义。[文档站](https://longado.github.io/ontopoc/)。
