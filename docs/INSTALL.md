# Installation and use

[Back to BC Agents](../README.md)

BC Agents is a native app for macOS (Apple Silicon) and Windows 10/11. Releases are on [GitHub Releases](https://github.com/victorlane/BC-Agents/releases) under tags named `native-v<version>`: take the newest one. Each release has the Mac app as a ZIP, the Windows installer, and a `SHA256SUMS` file to check them against. The app carries its own `bca` CLI and, on the Mac, its own tmux; most agents install from the app's first screen. [Remote access, machines and pairing](REMOTE-RELAY.md) are optional and not needed for a first install.

<!-- permission-mode: the one place that describes the permission mode; the site's install notes are generated from it. -->
**Permission mode:** Before your first conversation, BC Agents asks once how agents may act, with Agent's own settings preselected; change it any time under Permissions in the new-task form. On the first-run screen this is the No confirmation switch, off by default (Agent's own settings) and saved when you press Start; if you skip that screen, BC Agents asks before the first agent starts. With Agent's own settings, BC Agents adds no approval-bypass flags and your agent's own configuration decides when it asks. Upgrades are not asked and keep their setting (0.4.3 and earlier default to no confirmation if it was never changed).
<!-- /permission-mode -->

With no confirmation, Claude, Codex, CodeBuddy, Kimi, Qwen Code and opencode start with flags such as `--dangerously-skip-permissions`, `--dangerously-bypass-approvals-and-sandbox` and `--yolo` (opencode with `--auto`, which still honours rules you explicitly deny). After a change, conversations started or resumed use the new setting. Pi has no approval prompts, so the setting does not affect it.

The Mac app is not signed with an Apple Developer ID or notarized, so macOS blocks the first open; see step 3 below. Windows SmartScreen may warn the same way: choose More info, then Run anyway.

## Quick start (macOS)

1. From the newest `native-v…` release, download `BC-Agents_<version>_aarch64.zip` and `SHA256SUMS`. In the download folder, run `shasum -a 256 -c SHA256SUMS --ignore-missing` and continue once the ZIP's line says `OK`. Unzip it.
2. **Copy** `BC Agents.app` to `~/Applications` (your own Applications folder, not `/Applications`): `mkdir -p ~/Applications && ditto "BC Agents.app" ~/Applications/"BC Agents.app"`.
3. Open it once with Control-click → Open, then Open in the dialog. On macOS 15 and later, if that offers no Open button: try to open it, then go to System Settings → Privacy & Security and choose Open Anyway next to BC Agents. macOS remembers the choice.
4. The first screen finds the agents and projects on this Mac: tick your projects and press Start to get one task per project, with the first conversation open. If an agent is missing, press Install there to run its installer in a BC Agents terminal tab (on a Mac without Node.js, BC Agents first downloads its own copy from nodejs.org into `~/.bca/runtime`, with no admin password). Claude and Codex can sign in from the first screen; StepFun and Qwen need an API key first (see the [StepFun](STEPFUN.md) and [Qwen](QWEN.md) guides). Or press Skip and add projects later.

- Why `~/Applications`: the app updates itself in place, and in `/Applications` an update may ask for an administrator password.
- Codex asks you to review its hooks on first launch; read them before deciding whether to trust them.
- The Setup Checklist (in the app's menu) shows what is missing at any time.

## Quick start (Windows)

1. Install psmux, the tmux of Windows, which BC Agents runs every session on: `winget install marlocarlo.psmux`.
2. From the newest `native-v…` release, download `BC-Agents_<version>_x64-setup.exe` (check it against `SHA256SUMS` with `certutil -hashfile <file> SHA256` if you like) and run it. It installs for your user only, with `bca.exe` on your PATH.
3. Open BC Agents from the Start menu and follow the first screen as on the Mac.

<details>
<summary><strong>Use bca in a terminal (optional)</strong></summary>

The app carries its matching CLI for conversation status, notifications and the project manager, so nothing else is needed. To type `bca` in a terminal on a Mac, copy it out of the app:

```bash
mkdir -p "$HOME/.cargo/bin"
install -m 755 ~/Applications/"BC Agents.app"/Contents/Resources/bin/bca "$HOME/.cargo/bin/bca"
export PATH="$HOME/.cargo/bin:$PATH"
```

- The terminal CLI uses your own tmux if you have one, otherwise the one inside `BC Agents.app`.
- The PATH line applies to the current terminal; add `$HOME/.cargo/bin` to your shell configuration for new ones.
- `bca` opens the workbench, `bca new claude ~/proj` starts an agent, `bca ls` lists sessions, `bca agents` shows which agent CLIs this computer has (add your own in `~/.bca/app/agents.json`, see [docs/AGENTS.md](AGENTS.md)), and `bca jump` opens a waiting conversation.
- On Windows the installer already puts `bca.exe` on your PATH.

</details>

<details>
<summary>Build from source (developers)</summary>

Requires Rust and, on the Mac, Xcode (the UI's Metal shaders need its compiler) and Node.js (the remote web panel).

```bash
brew install tmux
git clone https://github.com/victorlane/BC-Agents && cd BC-Agents
cargo install --path .
cargo run --release -p bca-ui --bin bc-agents
# Or the bundle: bash scripts/release/package-native-mac.sh writes dist/BC Agents.app
```

</details>

## Upgrading

BC Agents checks for a new `native-v…` release at most once a day. When there is one, a card shows the version and its notes: Update and Restart downloads it, checks its signature against BC Agents' update key, replaces the app and opens it again; Later leaves it for now. Check any time with BC Agents → Check for Updates….

- Restarting does not interrupt work: agents run in tmux (psmux on Windows), keep running while BC Agents restarts, and reconnect when it opens again.
- An update whose signature does not match is not installed; the current app stays.
- Because the Mac app has no Developer ID signature, macOS may ask again for permissions you granted (Accessibility and Screen Recording for Computer Use) after an update.
- Updated with the app: its own CLI inside the bundle. Not updated: a copy you installed at `~/.cargo/bin/bca`; copy it out again after an update.
- To stop the automatic check, add `"update_check": false` to `~/.bca/app/settings.json`; Check for Updates… still works.
- Coming from the old app (0.4.15 and earlier, before the native app): it does not offer this update. Quit it, then install the native app as above; your tasks, conversations and settings in `~/.bca/app` carry over.

## Shortcuts

| Key | Does |
|---|---|
| Cmd+N | New task |
| Cmd+T | Add an agent to the current task |
| Cmd+W (Ctrl+W on Windows) | Close the current panel (the agent keeps running) |
| Cmd+J | Jump to the most urgent waiting agent (approvals, then questions, then finished results; longest wait first in each) |
| Cmd+, | Settings |
| Cmd+Q | Quit BC Agents (agents keep running) |
| Double-click a tab | Rename the agent; leave it empty to go back to the topic name |
| × on a tab | Choose to hide the tab while the agent keeps running, or end it; ending a running agent needs another confirmation |

## Privacy

- BC Agents provides no public hosted account and collects no telemetry. State, tasks and layouts stay on your Mac in `~/.bca/app` (`~/.bca` for the CLI). The local phone gateway listens on `127.0.0.1`; the new remote module can use your own HTTPS relay, with terminal data and requests in an end-to-end encrypted channel. Use a relay whose web client you trust. [Connection guide](REMOTE-RELAY.md).
- Hooks for Claude Code, Codex and CodeBuddy are passed as launch arguments to the processes BC Agents starts. BC Agents does **not** change your `~/.claude/settings.json` or `~/.codex/config.toml`.
- **Kimi is the exception**: Kimi only reads its own config file, so BC Agents writes hooks into `~/.kimi-code/config.toml`. Your own hooks stay, and the file is backed up to `config.toml.before-bca` before the first write. Kimi sessions started outside BC Agents call these hooks too, but they do nothing when the session was not started by BC Agents.
- Quotas: Claude's come from the data Claude hands to its statusLine (your own statusLine still shows as before); Codex's and CodeBuddy's are read from local session logs. Kimi's are queried using Kimi Code's current local login token without storing a separate copy. Antigravity usage comes from the signed-in `agy` CLI.
- **Antigravity** reads hooks only from `~/.gemini/config/hooks.json`; BC Agents adds a `bca-status` group there and keeps your other groups. An existing file is backed up to `hooks.json.before-bca` before its first change.
- BC Agents uses its own tmux socket (`bca-app`, `bca` for the CLI) and leaves your usual tmux alone.

## Known issues

- Only used on macOS (Apple Silicon). Linux and Windows are untried; notifications and drag and drop use macOS interfaces.
- Expired Kimi Code credentials prevent quota refreshes. BC Agents keeps the last result until running Kimi refreshes its login.
- Phone access from outside the Mac requires a separately configured private network.
- Two optional local data sources are wired in: the progress page reads each project's `GOALS.md` and WorkBuddy's local tasks, and new-reply notifications first check a local judgement log from a tool called Jev. Without those files they are skipped.

## Build with us

**When many agents work at once, how does a person get called only when they are really needed?**

| If you like… | You could |
|---|---|
| Terminals and xterm.js | Search inside a terminal |
| Wiring up agents | Gemini CLI, Cursor CLI and others: adapt their hooks so their state shows in the sidebar |
| Cross-platform work | Notifications, drag and drop and packaging on Linux |
| Interaction design | How to order "waiting for you", when to notify and when not to interrupt |

Issues and pull requests are welcome.

## Development

```bash
cargo test && cargo clippy -- -D warnings           # CLI and hooks
cargo build --release && bash scripts/smoke.sh       # smoke test: own socket, temp folder, fake agents
cargo test -p bca-app-core -p bca-term               # native app logic
cargo run -p bca-ui --bin bc-agents                  # dev mode
cd remote/client && npm ci && npm run build && npm test   # remote web client
```

Set `BCA_APP_HOME` and `BCA_APP_SOCKET` while developing so test data stays apart from the agents you are using.


StepFun additionally requires Node/Pi and a subscription key: [setup](STEPFUN.md). Update the app and matching CLI together. The [autopilot script](AUTOPILOT.md) is not started by installation.

The 0.4.9 download also provides the opencode and Pi agents (they appear in the new-conversation list once `opencode` / `pi` is installed; your own config and accounts are used and BC Agents does not edit their config files, see [the agent table](AGENTS.md)), Aider, Goose, Amp, Cursor CLI, Factory Droid, GitHub Copilot CLI and Crush when installed, your own CLIs from `~/.bca/app/agents.json`, [Qwen Code / Token Plan](QWEN.md), [scheduled daily-analysis catch-up](DAILY-ANALYSIS.md), and [worktree handoffs / session recovery](WORKSPACES.md). These are all included in the release package linked above.
