# Installation and use

[Back to BC Agents](../README.md)　[中文](INSTALL.zh-CN.md)

BC Agents provides an [Apple Silicon preview package](https://github.com/victorlane/BC-Agents/releases/tag/remote-v0.4.15-preview.1) containing the app, matching CLI and setup instructions. Ordinary sessions need neither Rust nor tmux (the app carries its own tmux), and most agents install from the first-run screen; Claude and Codex can sign in from the first screen; other agents follow their own setup (StepFun and Qwen need an API key first, see the [StepFun](STEPFUN.md#english) and [Qwen](QWEN.md#english) guides). [Remote setup and pairing](REMOTE-RELAY.md) is only for connecting another Mac; a first install does not need it.

Use the download for ordinary sessions; source-build instructions are in the developer section below.

<!-- permission-mode: the one place that describes the permission mode; the site's install notes are generated from it. -->
**Permission mode:** Before your first conversation, BC Agents asks once how agents may act, with Agent's own settings preselected; change it any time under Permissions in the new-task form. On the first-run screen this is the No confirmation switch, off by default (Agent's own settings) and saved when you press Start; if you skip that screen, BC Agents asks before the first agent starts. With Agent's own settings, BC Agents adds no approval-bypass flags and your agent's own configuration decides when it asks. Upgrades are not asked and keep their setting (0.4.3 and earlier default to no confirmation if it was never changed).
<!-- /permission-mode -->

With no confirmation, Claude, Codex, CodeBuddy, Kimi, Qwen Code and opencode start with flags such as `--dangerously-skip-permissions`, `--dangerously-bypass-approvals-and-sandbox` and `--yolo` (opencode with `--auto`, which still honours rules you explicitly deny). After a change, conversations started or resumed use the new setting. Pi has no approval prompts, so the setting does not affect it.

The app is signed with Apple's Developer ID and notarized by Apple, so macOS asks only once whether to open it. For upgrades from older versions, see [Upgrading](#upgrading).

## Quick start

Download, copy to `~/Applications`, open, tick your projects and press Start: four steps to your first conversation. No Rust or tmux needed (the app carries its own tmux), and no need to install or sign in to an agent first: most agents install from the first-run screen; Claude and Codex can sign in from the first screen; other agents follow their own setup (StepFun and Qwen need an API key first, see the [StepFun](STEPFUN.md#english) and [Qwen](QWEN.md#english) guides). The window follows your system language by default; pick English or 中文 under BC Agents → Language, and the CLI follows too.

<!-- cli-step: optional (the app in the linked release carries its CLI; scripts/release/check-docs.py checks this against the release tag) -->

### Option A: let your AI install it

Paste this into Claude Code or Codex:

```text
Install BC Agents (https://github.com/victorlane/BC-Agents) for me. Read README.md and docs/INSTALL.md first.
1. Confirm this is an Apple Silicon Mac and check which agents I have installed. Do not install tmux (the app carries its own); a missing or signed-out agent needs nothing up front: most agents install from BC Agents' first screen; Claude and Codex can sign in from the first screen; other agents follow their own setup (StepFun and Qwen need an API key first, see their guides).
2. Download the ZIP and SHA256SUMS from release remote-v0.4.15-preview.1 (https://github.com/victorlane/BC-Agents/releases/tag/remote-v0.4.15-preview.1), not any other release. Verify the download and extracted-file checksums. Use the packaged app and CLI by default; do not install Rust or build from source.
3. Follow the package instructions: copy (do not move) BC Agents.app into ~/Applications (create the folder if it does not exist) and keep the extracted folder. The app carries its matching CLI for conversation status, notifications and the project manager, so nothing else is needed. Ask me whether I want bca in a terminal; if so, install the package's bin/bca to ~/.cargo/bin/bca, add ~/.cargo/bin to the current shell PATH, verify bca --help, and explain the full-path option for new terminals. For an existing installation, explain the brief quit needed for the upgrade and preserve the old app, CLI and sessions. Do not overwrite a running app.
4. Tell me that the package is notarized by Apple, so macOS only asks once whether to open it, and that: Before your first conversation, BC Agents asks once how agents may act, with Agent's own settings preselected; change it any time under Permissions in the new-task form. Leave system security prompts to me. Configure StepFun, computer use, a remote relay or background follow-up only if I request them.
5. When it opens, the first screen finds agents and projects: let me tick the projects and decide on the No confirmation switch (off by default, which is Agent's own settings) before pressing Start. On the first Codex launch, let me review its hooks before deciding whether to trust them.
```

### Option B: install it yourself

1. Download the ZIP and `SHA256SUMS` from [release remote-v0.4.15-preview.1](https://github.com/victorlane/BC-Agents/releases/tag/remote-v0.4.15-preview.1). In the download folder, run `shasum -a 256 -c SHA256SUMS` and extract the ZIP once it says `OK`.
2. **Copy** (do not move) `BC Agents.app` to `~/Applications`: select it in Finder and press ⌘C, then ⌘V in `~/Applications`; or run `ditto BC Agents.app ~/Applications/BC Agents.app` in the extracted folder. If that folder does not exist yet, create it: `mkdir -p ~/Applications`, or press ⇧⌘H in Finder to open your home folder and make a new folder named `Applications`. Keep the extracted folder: installing the optional terminal `bca` verifies all of it.
3. Open BC Agents. The package is notarized by Apple, so macOS asks only once whether to open it.
4. The first screen finds the agents and projects on this Mac: tick your projects and press Start to get one task per project, with the first conversation open. If an agent is missing, press Install on that screen to run its installer in a BC Agents terminal tab (on a Mac without Node.js, BC Agents first downloads its own copy from nodejs.org into `~/.bca/runtime` for agents installed with npm, with no admin password; a few only have an install link); Claude and Codex can sign in from the first screen with Sign In; other agents follow their own setup (StepFun and Qwen need an API key first, see the [StepFun](STEPFUN.md#english) and [Qwen](QWEN.md#english) guides). Or press Skip and use Add Project on the empty page later.

- Why your own `~/Applications` rather than `/Applications`: the app updates itself in place, and in `/Applications` an update may ask for an administrator password; a separately installed terminal `bca` also looks in `~/Applications/BC Agents.app` for the remote gateway.
- Codex asks you to review its hooks on first launch; read them before deciding whether to trust them.
- BC Agents → Setup Checklist… shows what is missing at any time. [Remote setup and pairing](REMOTE-RELAY.md) is only for connecting another Mac.

<details>
<summary><strong>Use bca in a terminal (optional)</strong></summary>

The app carries its matching CLI (`BC Agents.app/Contents/Resources/bin/bca`) for conversation status, notifications and the project manager, so nothing else is needed. Install a copy only to type `bca` in a terminal, from the extracted package folder; the folder must be complete (`BC Agents.app` copied out, not moved) for the checksum below to pass.

Verify on its own first, and continue only when every line says `OK`:

```bash
shasum -a 256 -c SHA256SUMS
```

Then install the CLI. This block verifies again and changes nothing if verification fails; an existing `web` folder is renamed as a backup, not deleted:

```bash
shasum -a 256 -c SHA256SUMS && (
  set -e
  mkdir -p "$HOME/.cargo/bin"
  install -m 755 bin/bca "$HOME/.cargo/bin/bca"
  if [ -e "$HOME/.cargo/bin/web" ]; then mv "$HOME/.cargo/bin/web" "$HOME/.cargo/bin/web.before-$(date +%Y%m%d%H%M%S)"; fi
  ditto bin/web "$HOME/.cargo/bin/web"   # runtime for bca web
)
export PATH="$HOME/.cargo/bin:$PATH"
```

- The terminal CLI uses your own tmux if you have one, otherwise the one inside `BC Agents.app`; nothing to install.
- The PATH command applies to the current terminal. In a new terminal without that PATH setting, use `"$HOME/.cargo/bin/bca"` or add that directory to your shell configuration.
- CLI only: `bca` opens the workbench, `bca new claude ~/proj` starts an agent, `bca ls` lists sessions, `bca agents` shows which agent CLIs this Mac has (add your own CLI in `~/.bca/app/agents.json`, see [docs/AGENTS.md](AGENTS.md)), and `bca jump` opens a waiting conversation.

</details>

<details>
<summary>Build from source (developers)</summary>

Requires Rust and Node 20.19 or 22.12+.

```bash
brew install tmux
git clone https://github.com/victorlane/BC-Agents && cd bca
cargo install --path .
cd app && npm install
npm run build:desktop -- --debug
# Open the app path printed by the build log in the managed .noindex cache
```

</details>

## Upgrading

From 0.4.4 on, BC Agents updates itself from inside the app. 0.4.3 and earlier do not have this yet and need one last manual download: quit BC Agents, back up the old `BC Agents.app` and any separately installed CLI, replace `BC Agents.app` as in Option B above (reinstall a separate CLI as in "Use bca in a terminal"), then update in the app from then on.

0.4.4 and earlier need tmux installed separately; from 0.4.5 on the app carries its own. A tmux you already installed can stay: BC Agents uses yours first and its own only when there is none.

- After opening, BC Agents quietly checks for a new version (at most once a day). When there is one, a small card in the bottom-right corner shows the version and release notes: Update and Restart downloads it, checks its signature, replaces `BC Agents.app` and opens it again; Later leaves it for now. You can also check any time with BC Agents → Check for Updates….
- Restarting does not interrupt work: agent conversations run in tmux, keep running while BC Agents restarts, and reconnect when it opens again.
- Updates come only from published preview releases on GitHub Releases. The download is checked against BC Agents' update key before anything is replaced; if it does not match, nothing is installed and the current app stays. Every release is signed by the same Apple Developer team, so permissions granted in macOS are kept; only the first update from 0.4.6 or earlier (BC Agents' own certificate) asks once more for the Computer Use helper's. Keep `BC Agents.app` somewhere you can write to, such as `~/Applications`; in `/Applications` an update may ask for an administrator password (when it cannot write there). Opened straight from Downloads or the extracted folder, macOS may run it from a read-only temporary location: move it to `~/Applications` first.
- Updated along with the app: its own CLI (`BC Agents.app/Contents/Resources/bin/bca`, used for status, notifications and the project manager), and, if you installed it, the Computer Use helper (`~/Applications/BC Agents Computer Use.app`): the first time the new BC Agents opens, it replaces the helper with the copy of the same version inside the app, keeps the previous one in `~/.bca/computer/backups/`, and Accessibility and Screen Recording stay granted. On the first update from 0.4.6 or earlier the helper moves to Apple's notarized signature and BC Agents says so once: turn Accessibility and Screen Recording back on for it in System Settings → Privacy & Security. A helper with a different signature (one you built from source) is left alone.
- Not updated automatically: a CLI installed separately at `~/.cargo/bin/bca`. If you use it in a terminal, install it again from the same version's package (see "Use bca in a terminal").
- To stop the automatic check, add `"update_check": false` to `~/.bca/app/settings.json`; Check for Updates… in the menu still works.

## Shortcuts

| Key | Does |
|---|---|
| Cmd+N | New task |
| Cmd+T | Add an agent to the current task |
| Cmd+W | Close the current panel (the agent keeps running) |
| Cmd+J | Jump to the most urgent waiting agent (approvals, then questions, then finished results; longest wait first in each) |
| Cmd+, | Appearance |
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

To check a macOS bundle against its companion CLI before opening it, run `"/path/to/BC Agents.app/Contents/MacOS/bca-app" --source-version` and `/path/to/bca version`. The two commands print the same fingerprint when their shared Rust source matches.

```bash
cargo test && cargo clippy -- -D warnings           # CLI and hooks
cargo build --release && bash scripts/smoke.sh       # smoke test: own socket, temp folder, fake agents
cd app && npm test && npm run build                  # frontend tests and type check
cd app/src-tauri && cargo test                       # app backend
cd app && npm run tauri dev                          # dev mode
```

Set `BCA_APP_HOME` and `BCA_APP_SOCKET` while developing so test data stays apart from the agents you are using.


StepFun additionally requires Node/Pi and a subscription key: [setup](STEPFUN.md#english). Update the app and matching CLI together. The [autopilot script](AUTOPILOT.md#english) is not started by installation.

The 0.4.9 download also provides the opencode and Pi agents (they appear in the new-conversation list once `opencode` / `pi` is installed; your own config and accounts are used and BC Agents does not edit their config files, see [the agent table](AGENTS.md)), Aider, Goose, Amp, Cursor CLI, Factory Droid, GitHub Copilot CLI and Crush when installed, your own CLIs from `~/.bca/app/agents.json`, [Qwen Code / Token Plan](QWEN.md#english), [scheduled daily-analysis catch-up](DAILY-ANALYSIS.md#english), and [worktree handoffs / session recovery](WORKSPACES.md). These are all included in the release package linked above.
