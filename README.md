<p align="center"><img src="packaging/icons/128x128@2x.png" width="112" alt="BC Agents"></p>

<h1 align="center">BC Agents</h1>
<p align="center"><strong>Run a team of coding agents on macOS or Windows. BC Agents tells you which one needs you.</strong></p>
<p align="center">Claude Code, Codex, Kimi, Antigravity, opencode, Pi and more, each in its own real terminal, in one window.</p>

> **Internal fork.** BC Agents is a fork of [Shifu](https://github.com/Nalu-Lab/shifu) by Yutai Lin (MIT), renamed and
> extended with a Windows port. The original copyright notice is kept in [LICENSE](LICENSE).

## Why BC Agents

- **What needs you comes first.** When an agent stops for an approval or a reply, it moves to “Waiting for you” at the top of the sidebar. ⌘J / Ctrl+J jumps to the next one, approvals first.
- **Real terminals, untouched.** Each agent runs its own CLI with its own controls. BC Agents adds status hooks, not a layer on top.
- **Closing the window stops nothing.** A dedicated tmux server (psmux on Windows) owns the sessions. Reopen the app and your tasks and split layouts come back.
- **Stays on your machine.** No account, no telemetry. See [Privacy](#privacy).

## Safety defaults

- Before the first conversation the app asks how agents may act. Keep **No confirmation** off unless you mean it: it starts Claude with `--dangerously-skip-permissions`, Codex with `--dangerously-bypass-approvals-and-sandbox`, Kimi with `--yolo`. The choice is saved as `agent_permissions` in `~/.bca/app/settings.json`.
- Agents in BC Agents can message each other (`bca tell`, `bca ask`): the text is pasted into the other agent's terminal without a confirmation.
- Remote access, the Chrome bridge and Computer Use are off until you set them up; each gives agents (or a paired device) broad control.

## Quick start

### macOS (Apple Silicon)

1. Build: `bash scripts/release/package-native-mac.sh` (needs Rust and Xcode, whose Metal compiler the UI needs). It writes `dist/BC Agents.app`.
2. Copy `BC Agents.app` to `~/Applications` and open it. The app carries its own tmux and the `bca` CLI.

### Windows 10/11

1. Install psmux, the tmux of Windows: `winget install marlocarlo.psmux`. BC Agents runs every session on it.
2. Install Rust (MSVC), NSIS and Git for Windows (the build scripts run in Git Bash).
3. Build the installer: `bash scripts/release/package-native-windows.sh`. The NSIS installer lands in `dist/` and installs per user.
4. Or run from source: `cargo run -p bca-ui --bin bc-agents`.

On Windows, agents start in PowerShell inside psmux; hooks call `bca.exe` by a forward-slash path so Git Bash (Claude Code), cmd and PowerShell all run them.

### The terminal CLI (both platforms)

`cargo install --path .` puts `bca` in `~/.cargo/bin`: `bca` opens the terminal workbench, `bca new claude ~/proj` starts an agent, `bca ls` lists sessions, `bca agents` shows which agent CLIs it finds, and `bca jump` opens a waiting conversation.

### Updates

The app checks `https://github.com/victorlane/BC-Agents/releases/download/update-feed-preview/latest-native.json` and installs only updates signed with the BC Agents updater key (public key in `crates/bca-app-core/src/update.rs`). The private key lives outside the repository; release builds read it from `TAURI_SIGNING_PRIVATE_KEY` (the minisign key format of the Tauri CLI's signer, which the package scripts run through `npx`).

It asks quietly once a day at launch. To turn that off, add `"update_check": false` to `~/.bca/app/settings.json` (keep the other keys); BC Agents > Check for Updates… still asks when you choose it.

## How it works

| You… | BC Agents… |
|---|---|
| Create a task and pick an agent, folder and model | Starts a session in its own tmux server and listens for that agent's state; in a Git project the agent gets a worktree and branch of its own (Own worktree, on by default) |
| Right-click a conversation | Commit, rebase on its base, push, open a pull request, merge back or discard its worktree; the sidebar shows its branch, commits ahead and behind, and a CI dot, and failing checks or review comments go to the agent with one click (or automatically) |
| Press ⌘D (Ctrl+Shift+D on Windows), or right-click a conversation > Show Changes | Shows its Changes in place of its terminal: each turn's diff, or its branch against its base, unified or side by side; comment on lines and send the review to the agent with a verdict (and a sign-off when you approve); the sidebar shows what its last turn changed |
| Let an agent work until it stops for approval or a reply | Marks it in the sidebar and lists it under “Waiting for you” |
| Press ⌘J, or click a waiting conversation | Opens its task and activates the original terminal |
| Drag a tab to the side or bottom of another panel | Puts terminals side by side or above each other, each keeping its own controls |
| Click a file path in a terminal | Opens it in BC Agents, the default app or Finder; URI-encoded names, Markdown and terminal file labels, quoted names with spaces or brackets and wrapped paths all work |
| Right-click a conversation and choose Suspend Task… | Ends the task's agents but keeps the task, its transcripts and worktrees; its conversations show greyed until you open one, which continues where it left off |
| Right-click a project and choose Remove Project… | Suspends all its tasks and takes it off the sidebar without touching its files; a new task in that folder brings it back |
| Quit BC Agents and reopen it | Finds the agents still running and restores tasks and split layouts |

The CLI works on its own too: `bca` opens the workbench, `bca new claude ~/proj` starts an agent, `bca ls` lists sessions and `bca jump` goes to the one that is waiting. Design notes in [Architecture](docs/ARCHITECTURE.md).

<details>
<summary><strong>Shortcuts</strong></summary>

On Windows the same keys are Ctrl+Shift plus the letter (Settings is Ctrl+,).

| Key | Does |
|---|---|
| Cmd+N | New task |
| Cmd+T | Add an agent to the current task |
| Cmd+W (Ctrl+W on Windows) | Close the current panel (the agent keeps running) |
| Cmd+J | Jump to a waiting conversation, approvals first |
| Cmd+P | Search projects, conversations and messages |
| Cmd+O | Open a file in a tab |
| Cmd+, | Settings |
| Cmd+Q | Quit BC Agents (the agents keep running) |
| Double-click a tab | Rename the agent; leave it empty to go back to the topic name |
| × on a tab | Hide the tab while the agent keeps running, or end it; ending a running agent asks again |

</details>

## Things to try

| Try | You'll see |
|---|---|
| Open two agents in one task, then drag one tab to the right edge | The two agents' terminals side by side |
| Click another conversation under “Waiting for you” | Its task opens and its terminal becomes active |
| Click “+” at the top left, then switch agents | One form for the project, agent, model and thinking level; the choices come from what is installed on this Mac |

<p align="center"><img src="docs/images/bca-workflow.gif" width="960" alt="UI demo: split Claude Code and Codex, switch to a waiting conversation, then choose an agent for a new task."></p>
<p align="center"><sub>Recorded with an earlier version, in Chinese, with example sessions, terminal content and quotas.</sub></p>

## More you can do

Conversation search, quotas and process usage live in the same window. The rest is optional and set up only when you want it:

<details>
<summary><strong>Remote Macs, phone, browser and Computer Use, background follow-up and more</strong></summary>

| What you want to do | Where to start |
|---|---|
| Enter another Mac's agent terminals from local BC Agents | [Remote setup and pairing](docs/REMOTE-RELAY.md), using your own HTTPS relay; remote sessions are grouped by task and searchable too (update the remote gateway for grouping) |
| Drive a remote Mac without opening a window | `bca remote` lists sessions, sends messages, answers prompts and waits for an agent to finish; `bca remote mcp` gives the same tools to Claude Code, Codex and other agents. [CLI and MCP](docs/REMOTE-RELAY.md#cli-and-mcp) |
| Return to a running session from your phone | [Phone access](docs/REMOTE.md), with a separately installed local service and private network |
| Let agents inspect and operate local windows | [`bca computer`](docs/COMPUTER-USE.md), an independent macOS helper |
| Let agents inspect pages, operate elements and manage tabs | [`bca browser`](docs/BROWSER-USE.md), the pinned official Playwright CLI; supports isolated browsers and explicit attachment to existing Chrome |
| Attach existing Chrome task tabs after one-time enablement | [Chrome bridge](docs/CHROME-BRIDGE.md), up to three exact bindings, no per-page click, with global pause |
| Let several agents research the web at once | [`bca web`](docs/WEB-POOL.md): headless pages sized to free memory, queued when full, released by the agent when done |
| Keep long tasks running | [The cup menu](docs/STEAMCUP.md), with display modes, timers and closed-lid operation |
| See the overall state or relay a message | The project manager in the sidebar; relaying still requires your explicit instruction |
| View daily analysis | Daily Analysis in the sidebar, with your own data sources; [scheduling and missed-report catch-up](docs/DAILY-ANALYSIS.md), now a built-in automation |
| Send a prompt on a schedule or when something happens (a task source item, failing CI, a review comment, a finished conversation, a file change, a webhook) | [Automations and `bca automation`](docs/AUTOMATIONS.md); runs while the app is open |
| Keep a named agent setup for a recurring job, with its own instructions, MCP servers, memory and permissions | [Custom bots and `bca bot`](docs/BOTS.md) |
| Follow up on existing Codex sessions while away | [Bounded background follow-up](docs/AUTOPILOT.md), a script requiring reviewed goals, authorization and a deadline; also included in the preview package |
| Add input to a working conversation and track actual batch outcomes | A durable input queue and receipt-based task progress, with stalled outcomes reported to the original controller. [Setup and limits](docs/AUTOPILOT.md#queued-input-and-outcome-progress-037-preview); needs the matching app and CLI |
| Record Git worktree handoffs or restore an exited session | [`workspace` / `resume`](docs/WORKSPACES.md) |
| Give each agent its own branch, and run its PR and CI loop from the app or a terminal | [Own worktrees and `bca git`](docs/WORKSPACES.md#an-own-worktree-per-agent); pull requests and CI need `gh`, signed in |
| Hand over one goal: split into sub-goals, each run with `/goal` in its own conversation and worktree, checked, merged and opened as one pull request | [Goals](docs/GOALS.md): New Goal (⌘⇧N), the Goals page, `bca goal`; a check command per sub-goal is strongly advised |
| Give a Lead a long goal (or a task source item or milestone): it plans, starts workers, reviews and merges their work for days, in shifts that hand over through files | [Lead](docs/LEAD.md): Start Lead…, the Leads page, `bca lead`; merging into main, closing tasks and spending past the daily budget wait for your approval |
| Review what an agent changed, turn by turn or its whole branch, and send it line comments | [The Changes tab, `bca changes` and `bca review`](docs/CHANGES.md) |
| Run an agent locked down, where it sees only its own copy of the project and none of your files or credentials | [Isolated mode](docs/ISOLATION.md): Run in: Isolated (Docker) in New Task, `bca new <agent> --isolated`, `bca sandbox`; needs Docker (Desktop, OrbStack, Colima, or rootless Docker on Linux) |
| Give every agent the same MCP servers, per project, and see what each agent configured itself | [MCP Servers and `bca mcp`](docs/MCP.md#mcp-servers) |
| Start Kaneo tasks, GitHub issues or items from any MCP server as tasks | [Task Sources and `bca source`](docs/MCP.md#task-sources) |
| Use Bailian Token Plan with Qwen Code | [Qwen setup](docs/QWEN.md), requiring your own Qwen CLI and key |
| Use a Step Plan subscription with StepFun | [StepFun setup](docs/STEPFUN.md), with Node/Pi and your own key |
| Add an animal companion | Click “+” next to My Bots in the sidebar. Choose a companion, or use Random Animal before deciding whether to add it |

</details>

## Docs

| Topic | Guides |
|---|---|
| Install and update | [Install guide](docs/INSTALL.md) · [Updates](docs/UPDATES.md) · [macOS permissions across updates](docs/MACOS-PERMISSIONS.md) |
| Other Macs and your phone | [Remote setup and pairing](docs/REMOTE-RELAY.md) · [Phone access](docs/REMOTE.md) |
| Agents | [Agent table and your own CLIs](docs/AGENTS.md) · [Isolated mode (Docker)](docs/ISOLATION.md) · [Qwen Code](docs/QWEN.md) · [StepFun](docs/STEPFUN.md) |
| Browser and Computer Use | [`bca computer`](docs/COMPUTER-USE.md) · [`bca browser`](docs/BROWSER-USE.md) · [Chrome bridge](docs/CHROME-BRIDGE.md) · [`bca web`](docs/WEB-POOL.md) |
| Long-running work | [Cup menu](docs/STEAMCUP.md) · [Background follow-up](docs/AUTOPILOT.md) · [Workspaces and session recovery](docs/WORKSPACES.md) · [Goals](docs/GOALS.md) · [Lead](docs/LEAD.md) · [Daily analysis](docs/DAILY-ANALYSIS.md) · [Automations](docs/AUTOMATIONS.md) · [Bots](docs/BOTS.md) · [Progress page](docs/PROGRESS.md) |
| Development | [Contributing](CONTRIBUTING.md) · [Architecture](docs/ARCHITECTURE.md) · [First-run design notes](docs/ONBOARDING.md) · [Releasing](docs/RELEASING.md) · [Build caches](docs/BUILD-CACHE.md) · [Changelog](CHANGELOG.md) |

## Privacy

BC Agents provides no public hosted account and collects no telemetry. State, tasks and layouts stay on your Mac in `~/.bca/app` (`~/.bca` for the CLI). It uses its own tmux socket (`bca-app`, `bca` for the CLI) and leaves your usual tmux alone.

<details>
<summary><strong>What BC Agents touches for each agent, quotas, remote and background follow-up</strong></summary>

- Hooks for Claude Code, Codex and CodeBuddy are passed as launch arguments to the processes BC Agents starts. BC Agents does **not** change your `~/.claude/settings.json` or `~/.codex/config.toml`.
- **Kimi**: Kimi only reads its own config file, so BC Agents writes hooks into `~/.kimi-code/config.toml`. Your own hooks stay, and the file is backed up to `config.toml.before-bca` before the first write. Kimi sessions started outside BC Agents call these hooks too, but they do nothing when the session was not started by BC Agents.
- **Qwen Code**: configuration and sessions use an isolated `BCA_HOME/qwen` directory. Credentials come from the environment, an optional user-managed local file or a compatible vault; key values are not written into generated settings. [Setup](docs/QWEN.md).
- **opencode**: the status plugin lives in `BCA_HOME/opencode` and is loaded through `OPENCODE_CONFIG_CONTENT`, merged with your config; `~/.config/opencode` and a project's `.opencode/` are not edited. **Pi**: your own `pi`, extensions and models, plus one `--extension` (BC Agents' status extension in `BCA_HOME/pi`).
- **Antigravity**: writes a `bca-status` group in `~/.gemini/config/hooks.json`, keeping other groups. An existing file is backed up to `hooks.json.before-bca` before its first update. Its tool hook approves calls only for an Antigravity that BC Agents started in no-confirmation mode; elsewhere, including Antigravity run outside BC Agents, it stays neutral and Antigravity asks as usual.
- Quotas: Claude's come from the data Claude hands to its statusLine (your own statusLine still shows as before); Codex's and CodeBuddy's are read from local session logs. Kimi's are queried using Kimi Code's current local login token without storing a separate copy. Antigravity usage comes from the signed-in `agy` CLI.
- The local phone gateway listens on `127.0.0.1`; the new remote module can use your own HTTPS relay, with terminal data and requests in an end-to-end encrypted channel. Use a relay whose web client you trust. [Connection guide](docs/REMOTE-RELAY.md).
- Optional background follow-up sends necessary conversation and artifact content to the current Codex model. State, dispatched messages and receipts remain in the private run directory. See [operation and stopping boundaries](docs/AUTOPILOT.md).

</details>

## Known issues

- macOS (Apple Silicon) is the most used platform. Windows runs on psmux: sessions, hooks, the sidebar and the desktop app work; the installer carries the remote gateway (`bca-remote.exe`): Machines, the relay, tailnet access (Tailscale Serve to a loopback port with a secret path) and starting it at login work as on a Mac. Computer Use works natively (UI Automation, no helper; see docs/COMPUTER-USE.md#windows). Notifications (toasts under the app's own registered id), dropping files on a terminal, running with the lid closed (the power plan's lid action, put back exactly), per-process memory and CPU, `.docx` previews and the in-app updater work on Windows too. Still macOS-only: waking an external screen when the lid closes on battery, and previews of `.doc`, `.rtf` and `.odt` (they open in their own app). Windows has no thermal reading an app can use, so lid mode there pauses for low battery but not for heat.
- On Windows each agent's status lives on its psmux window (psmux has no pane-scoped user options), so in the terminal workbench the sidebar pane shows the status of the agent beside it.
- Expired Kimi Code credentials prevent quota refreshes. BC Agents keeps the last result until running Kimi refreshes its login.
- Phone access from outside the machine requires a separately configured private network.
- Two optional local data sources are wired in: the progress page reads each project's `GOALS.md` and WorkBuddy's local tasks, and new-reply notifications first check a local judgement log from a tool called Jev. Without those files they are skipped.

## Build with us

**When many agents work at once, how does a person get called only when they are really needed?**

| If you like… | You could |
|---|---|
| Terminals and xterm.js | Search inside a terminal |
| Wiring up agents | Gemini CLI, Cursor CLI and others: adapt their hooks so their state shows in the sidebar |
| Cross-platform work | Notifications, drag and drop and packaging on Linux |
| Interaction design | How to order “Waiting for you”, when to notify and when not to interrupt |

Issues and pull requests are welcome; [CONTRIBUTING.md](CONTRIBUTING.md) describes how work moves from an issue to `main`.

<details>
<summary><strong>Build from source</strong></summary>

Requires Rust and, on macOS, Xcode (the UI's Metal shaders need its compiler).

```bash
brew install tmux
git clone https://github.com/victorlane/BC-Agents && cd BC-Agents
cargo install --path .
cargo run --release -p bca-ui --bin bc-agents
```

</details>

<details>
<summary><strong>Development</strong></summary>

```bash
cargo test && cargo clippy -- -D warnings           # CLI and hooks
cargo build --release && bash scripts/smoke.sh       # smoke test: own socket, temp folder, fake agents
python3 tests/test_autopilot.py                     # isolated controller fixtures; no live dispatch
cargo test -p bca-app-core -p bca-term               # native app logic
cargo run -p bca-ui --bin bc-agents                  # dev mode
cd remote/client && npm ci && npm run build && npm test   # remote web client
```

Developer build caches default to 8 GiB / 3 idle days; see [build-cache documentation](docs/BUILD-CACHE.md).

Set `BCA_APP_HOME` and `BCA_APP_SOCKET` while developing so test data stays apart from the agents you are using.

</details>

## License

[MIT](LICENSE). Original work © 2026 Yutai Lin ([Shifu](https://github.com/Nalu-Lab/shifu)); BC Agents changes © 2026 Victor Brinkhorst. Third-party code and artwork are credited in [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md).

