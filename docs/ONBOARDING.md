# First run: follow what is actually on the user's Mac

[Back to BC Agents](../README.md)

**Goal:** when BC Agents opens for the first time, find the agents already installed in the user's own terminal environment, instead of showing a hard-coded list with preset flags. This approach follows Orca 1.4.258's onboarding (its app.asar was read on 2026-11-21).

The steps a new user takes today (download, copy into `~/Applications`, open, check projects, click "Start") are in the install guide's [Quick start](INSTALL.md#quick-start); below is how it got there.

## How Orca does it

- **Finding PATH:** asks the user's login shell for PATH with `$SHELL -ilc`, then adds common install directories: Homebrew, nvm (one per Node version), volta, asdf, mise, pnpm, yarn, bun, nix, `~/.local/bin`, etc.
- **Deciding what is installed:** checks each program file in PATH for existence and executability; it does not run them, check versions or check login. Problems such as an outdated version are reported only when the agent actually starts.
- **Two groups:** found agents go under "Detected on your system", missing ones under "Show N more"; each has an install-instructions link. The default agent is the first one found, in the order claude, codex, ….
- **When it checks:** once during onboarding and whenever the picker opens (cached); the status bar also has a manual refresh.
- **Onboarding steps:** how agents open -> default agent, with a "Yolo full access" switch (on by default; off means the agent's own settings) -> theme (one-click import when a Ghostty config is detected) -> GitHub login -> notifications (with a test notification) -> add the first project, which then automatically opens the first conversation with the default agent.
- **The agent's own settings:** Orca neither reads nor overrides the model the agent chose (no `--model`); it only writes status hooks into each agent's config.

## What BC Agents did before

- The new-conversation picker and the empty page always listed all 7 agents, installed or not.
- Launched from Finder, the app only had the system's minimal PATH; the code added a fixed set of directories, so CLIs installed via nvm, volta, bun, etc. were not found.
- Every agent was launched with skip-approval flags (`--dangerously-skip-permissions`, etc.); see `src/launch.rs`.
- There was no onboarding on first open, just a "New task" button.

## Phase 1: find the agents installed on this Mac (done, branch `feat/detect-local-clis`)

- `src/clis.rs` (shared library):
  - Asks the login shell for PATH with a 10-second timeout, killing the process on timeout.
  - Lists common install directories, with nvm versions ordered newest first.
  - Only checks that program files exist and are executable; nothing is run. StepFun needs both node and BC Agents' Pi runtime; Qwen honors `BCA_QWEN_BIN`.
- `crates/bca-app-core/src/clis.rs` (app):
  - **PATH at startup:** in order, the cached login-shell PATH from last time (`~/.bca/app/shell-path`), the PATH the app inherited, and common install directories.
  - **Fresh PATH:** a background thread asks the login shell again, updates the cache, and sends a `clis` event to the page.
  - **Sessions the app opens:** tmux sessions now get `-e PATH=…`, so any agent that is found can also be launched.
- Page:
  - The picker and the "+" menu only list installed agents.
  - Missing ones are listed under "Not installed: …"; clicking a name opens its install instructions.
  - If the remembered agent is not installed, the default falls back to the first installed one.
  - The empty page says which agents were found on this Mac; without tmux it first suggests `brew install tmux`.
  - Returning to the window checks again, so a freshly installed CLI shows up directly.

## Phase 2: preset permissions or the agent's own settings (done)

- Added a setting: "Skip approvals (full access)" or "Use the agent's own settings".
- The default was skip approvals at the time (decided 11-09, full access by default like Orca); from 11-27 fresh installs ask first, see phase 5.
- With "Use the agent's own settings", `launch.rs` adds no skip-approval flags and, as before, passes no model, leaving it to each agent's config.
- The setting is stored as `agent_permissions` (`bypass` or `own`) in `<BCA_HOME>/settings.json`. The app (`~/.bca/app`) and the terminal version (`~/.bca`) each have their own; the app changes it under "Permissions" in the new-task window.
- It is read every time a conversation is opened or resumed; changing it does not affect conversations already running. With `own`, Qwen gets `--approval-mode default`.

## Phase 3: onboarding (done, branch `feat/onboarding-guide`)

- On first open (no tasks yet and no `guide_done: true` in `<BCA_HOME>/settings.json`) an onboarding screen covers the window; see `onboarding.ts` in the retired Tauri app:
  1. Default agent: a dropdown of the agents found, defaulting to the first; below it, as on the empty page, what was found, install links for missing ones, and an install hint when tmux is missing. It redraws when detection arrives late or the window regains focus.
  2. Permissions: the same choice as phase 2's new-task window; changes are saved immediately.
  3. Notifications: "Send a test notification" uses the app's normal notification path, so macOS asks for permission the first time; if nothing appears, it suggests enabling it in System Settings.
  4. First project: pick a folder, then "Create task and start" creates a task with the default agent and opens the first conversation directly.
- "Skip" or creating the task writes `guide_done`, so it never appears again.
- The default agent is stored in localStorage (`bca.defaultKind`); the new-task window starts from it and saves changes back, so after skipping, the first task still opens the default agent, and it survives restarts.

## Phase 4: explain launch failures (done, branch `feat/explain-launch-failure`)

- When an agent exits right after launch (command not found, version too old, not logged in), the panel explains why and shows the matching install or login command, instead of just leaving an exited panel.
- **What counts as "exited right after launch"** (`src/launch_failure.rs`): the record still has the status written at launch (no hook has changed it), and the pane exit time tmux reports (`pane_dead_time`) is less than 10 seconds after launch. Because of `remain-on-exit` the dead pane is still there, and the last output is read from it.
- **Categories:**
  - Exit code 127 or `command not found` in the output (the exact zsh, sh and bash wording): not installed; show the install command.
  - Output containing phrases like not logged in or unauthorized: not logged in; show the login command.
  - Output ending with Node's own `Node.js vX`: most likely Node.js is too old (gemini-cli on Node 18 was observed to end exactly like this).
  - Anything else: "Exited right after launch", with the exit code and the last 8 lines of output.
- **Commands live in `src/agents_spec.rs`:** `install_command` (Claude uses the official install script, the rest npm package names; command names inside the packages were checked on 2026-11-23; Kimi, Antigravity and StepFun have no single command, so only an install link) and `login_command` (only `claude auth login` and `codex login` are real commands).
- **Observed:** on this Mac, Claude, Codex, Antigravity and Qwen Code do not exit when logged out; they show their own login screen, so the "not logged in" category is mainly for future agents that do exit.
- **Panel:** reason, copyable command, install link, last output; the button changes from "Resume session" to "Retry". Retry launches the same way as the first time (`retry_agent`, without `--continue`, so it does not pick up another conversation in the same folder) and clears the pane first, so a repeat failure only reads this attempt's output.

## Phase 5: ask about permissions before the first conversation (done, branch `improve/firstrun`)

- **Why:** an external review pointed out that a fresh install launching agents straight away with flags like `--dangerously-skip-permissions` gives the user no chance to know.
- **Fresh install:** before the first agent launches, a question covers the window (`permissions.ts` in the retired Tauri app): "Use the agent's own settings" is preselected and marked recommended; "Skip approvals (full access)" must be chosen explicitly, with a line below stating the risk. Only "Continue" closes it; the choice is stored in `agent_permissions` and can still be changed later under "Permissions" in the new-task window. The permission shown in onboarding step 2 counts as answered when "Create task and start" is clicked, so it is not asked twice.
- **How it is gated:** every call in `api.ts` that launches an agent process (new task, add agent, project manager, daily report, resident bot, resume, retry) first passes the gate installed by `setBeforeAgentStart`; plain terminals are not asked. Until answered, paths that launch without the window (phone remote, terminal version) always launch with `own`, never full access by default.
- **Existing users are unaffected** (`settle_permissions_in` in `src/launch.rs`): the very first thing at app startup, before anything is written to `~/.bca/app`, it decides once:
  - `agent_permissions` already stored: use it.
  - Not stored, but the directory already has content (conversation records, `settings.json`, the `shell-path` cache, tasks, etc., present whenever an old version has run): the user had an old version, which used skip approvals when nothing was stored, so `agent_permissions: "bypass"` is written and they are never asked.
  - Directory missing or empty (hidden files do not count): a fresh install; `permissions_ask: true` is written, after which launches use `own` and wait for the window to ask; the marker is removed once answered. With the marker in place, later writes by onboarding, caches and conversation records cannot be mistaken for an existing user.
  - `settings.json` unreadable (cannot be read, not JSON, not an object), or `agent_permissions` has an unknown value: launch with `own` and do not overwrite the file (since 12-01; skip approvals before that). A broken file does not count as consent to full access.
- The terminal version (`~/.bca`) works the same way: `bca new` decides before writing any file; a `~/.bca` containing only the app's `app/` directory does not count as having used the terminal version.

## Phase 6: readiness checklist (done, branch `improve/firstrun`)

- **Goal:** a new user knows what the first agent is still missing without opening a terminal to investigate. See `setupcheck.ts` in the retired Tauri app.
- **What it lists:** tmux; the agents found on this Mac (phase 1 detection, file checks only); when none is found, all core agents (extra plain agents such as Aider and user-added ones in agents.json only appear when found; see [AGENTS.md](AGENTS.md)), each with a copyable install command (`install_command` in `agents_spec`) and an install link. Once at least one is installed, the rest keep only a one-line install link.
- **Login:** only checks the files each agent stores its login in, without running programs or reading out secrets (`bca::clis::signed_in`):
  - Claude Code: `oauthAccount` in `~/.claude.json` (or `$CLAUDE_CONFIG_DIR/.claude.json`), or `ANTHROPIC_API_KEY` is set;
  - Codex: `~/.codex/auth.json` (or `$CODEX_HOME/auth.json`) exists;
  - Gemini CLI: `~/.gemini/oauth_creds.json` exists, or `GEMINI_API_KEY` is set.
  - Other agents keep their login in the keychain or their own storage, with no reliable and cheap check, so no login status is shown rather than guessing.
  - Missing login info only shows a reminder ("log in when it asks the first time you open a conversation", with the login command when there is one) and does not count as not ready: these agents ask you to log in in their own UI when logged out (observed in phase 4).
- **Where it shows:** onboarding step 1; the empty page (the checklist when not ready, otherwise just what was found); without onboarding, it pops up automatically at startup if tmux or every agent is missing; the BC Agents menu item "Readiness…" opens it any time. Returning to the window or clicking "Check again" re-detects and refreshes.
- **Not possible yet:** tmux and the agents themselves still have to be installed in a terminal (the checklist gives the exact commands and links); without Homebrew, install it first per the tmux instructions. (From phase 8 tmux ships with the app and agents install with one click.)

## Phase 7: one screen to scan, check and start (branch `feat/first-run-scan`)

- **Trigger:** a friend could not create a workspace after installing. With no tasks and no recent folders, the new-task window's "Project" dropdown had a single, already-selected "Choose folder…" item, so `change` never fired and the folder dialog never opened; clicking "Skip" in onboarding led straight into this dead end.
- **Dead end fixed:** when there are no folders to list, "Project" becomes a real "Choose folder…" button; clicking "Create" without a folder opens the dialog and creates the task once one is picked. The empty page (with no tasks) just has a line "No projects yet" and an "Add project" button: it opens the dialog and creates a task with the default agent once a folder is picked.
- **Onboarding became one screen** (`onboarding.ts` in the retired Tauri app), like Orca: detect automatically -> list what was found -> check -> start.
  - Agents: phase 1 detection; each agent found is a selectable tile, and the selected one is the default agent; those without login info just get a small "Login needed" tag. Missing ones are folded under "More agents". When there are none, a one-line hint with install links; without tmux, a line "tmux required" with a copyable `brew install tmux`.
  - Projects: `crates/bca-app-core/src/projectscan.rs` searches ~/Developer, ~/Projects, ~/code, ~/src, ~/dev, ~/GitHub, ~/repos and ~/workspace, up to three levels deep and about 2 seconds, looking only at names (`.git` or common project files such as package.json, Cargo.toml, pyproject.toml, go.mod, *.xcodeproj) and modification times, never file contents; hidden directories, node_modules, Library, target, etc. are skipped. Sorted by most recently modified, the newest 1 is checked by default (it used to be 5: one agent per task, and each agent's own first-time setup, such as theme, login and trusting the folder, repeated 5 times, #283); the rest are listed and can be checked; "Other folder…" picks one manually. When nothing is found it says "None found" and the next step: search protected folders, or pick a folder (the button is then "Choose folder…"). When the ~2 second search did not finish (`partial`) it says "Stopped before finishing" instead of "None found"; when some projects were listed, a line below says "There may be more projects not listed".
  - Desktop, Documents and Downloads are protected by macOS, and the system prompts for permission the first time the app lists their contents. To avoid a sudden prompt on open, these three are not searched automatically; when they exist there is a button that searches only when clicked (so the system prompt is caused by that click and the user knows why). The button names each folder it will search, e.g. "Search Desktop, Documents and Downloads", because each folder prompts separately (it used to say only "Search Desktop and Documents", #283).
  - Permissions: a "Skip approvals" checkbox, unchecked by default (i.e. "Use the agent's own settings"; the semantics of phases 2 and 5 are unchanged). It is saved only on "Start"; "Skip" saves nothing, so phase 5 still asks once before the first conversation. The default agent is likewise saved only on "Start".
  - The notification test was removed from the main flow: macOS asks for permission on the first real notification by itself.
  - "Start" creates one task per checked project (the same `task_new` path), all with the default agent, then opens the first.
  - A line under the title says what BC Agents does and what "Start" will do: open the checked projects with the selected agent; when you get asked is up to each agent's own settings (no promise that it will ask: Pi never asks, and others may be configured not to); everything can be changed later. When "Start" is disabled, the reason is shown next to it (detecting agents, tmux required, install an agent first, check a project).
- **Text:** in the usual case, the text to read before clicking "Start" is kept to about 40 characters of Chinese at the time.
- **Language:** onboarding, the new-task window, the empty page, readiness and the permission question followed the system language (`ui_chinese`, the same rule as the menu, `tr(zh, en)` in the retired Tauri app's `i18n.ts`). The rest of the UI was still Chinese at the time; from #189 the whole window followed the system language.

## Phase 8: one-click setup on a new Mac (branch `feat/seamless-setup`)

- **Trigger:** when the download lands on a brand-new Mac (possibly without Homebrew, Node, tmux or any agent), phases 6 and 7 could only offer terminal commands and links. Goal: detect -> list -> one click.
- **tmux ships with the app:** `scripts/build-tmux.sh` builds arm64 tmux from pinned source (libevent, utf8proc and jemalloc statically linked, depending only on macOS's own libraries in `/usr/lib`); `scripts/release/package-native-mac.sh` puts it in `Contents/Resources/bin/tmux`. Selection order in `src/tmux.rs`: `BCA_TMUX`; the tmux that started the server running on this socket (recorded in `<BCA_HOME>/tmux-bin` at launch, since a different tmux version may not connect to it); the user's own (Homebrew, /usr/local, PATH, skipping Orca's shim); and the bundled one last. So people who already have tmux are unaffected, and those without it need not install it.
- **Installing agents:** agents with an `install_command` get an "Install" button in the checklist and onboarding. It runs only when clicked (`setup_run` in `crates/bca-app-core/src/setup.rs`): in the current task (or, with no tasks, a new "Install …" task in the home directory) it opens a terminal tab, types the command and presses Enter, so the user sees progress and can answer prompts. The checklist (or onboarding) steps aside, leaving "Back to readiness" in the top-right corner; it re-detects every 3 seconds and comes back automatically once the agent is found. For npm-based agents without Node, the command is prefixed with `bca node install`: BC Agents downloads the latest LTS from nodejs.org (verifying SHA-256) into `~/.bca/runtime`, then uses it to install the agent into `~/.bca/runtime/npm-global`, and StepFun's Pi runtime into its own directory (see `src/node_runtime.rs`; checksums come only from nodejs.org, removal only deletes what BC Agents created, lock at `~/.bca/.node-runtime.lock`). These two bin directories go last in the session PATH, so the user's own Node and agents always win. The checklist has a Node.js row showing the version, with update and remove; a failed download explains why and keeps the nodejs.org link. Claude Code's official script needs no Node and is listed first. The command is decided only by the backend from the agent table; the page cannot pass a command. For testing, `BCA_INSTALL_<ID>` can swap in a harmless script.
- **Login:** installed agents without login info get a "Log in" button: those with a `login_command` run it in a terminal tab; the rest simply open the agent (which asks for login on start).
- **Browser:** `bca browser` installs its runtime on first use (or via `bca browser install`): `browser/package-lock.json` compiled into the CLI, `npm ci --ignore-scripts`, and a copy of the current Node and its LICENSE, as in `scripts/install-browser.sh`, so the repository is no longer needed. Without Node 20+ it returns a one-line explanation and that command. "Set up" in the checklist runs `bca browser install` in a terminal tab.
- **Computer use:** the helper ships with the app (`Contents/Resources/helpers`). The first `bca computer` command (or `bca computer install`) verifies its signature and puts it in `~/Applications`; an existing install is left alone. "Set up" / "Authorize" in the checklist opens its permission window after install, and the user grants access in System Settings; returning to the window checks again.
- **Checklist rows:** tmux, agents (install / log in), browser, computer use, notifications (open System Settings), each with one button. When not ready, the empty page just has a "Readiness…" button.
- **Not possible yet:** BC Agents' own Node is only downloaded on the Mac (the app does not bundle Node, which is too large; it is downloaded the first time an npm-based agent is installed); notification permission cannot be read (it uses the old NSUserNotification), so there is only a button to open Settings.

## In the native app

- **First-run guide:** `crates/bca-ui/src/welcome.rs`, a page that opens at start while there are no tasks and `guide_done` is not set. The same steps as phase 7: the agents found (chips; Install and Sign In rows when needed, the rest under "More Agents…"), the projects found (`crates/bca-ui/src/scanlist.rs`, the newest ticked, "Other Folder…", and a button naming the protected folders), the "No confirmation" choice, and Skip / Start with the reason Start waits. Start starts the default agent in each ticked project, opens the first conversation and saves `guide_done`; Skip saves only `guide_done`.
- **Setup Checklist:** `crates/bca-ui/src/setupcheck.rs`, the rows of phases 6 and 8 (tmux, agents, BC Agents' Node.js, browser use, Computer Use, notifications), each with one button. Install, Sign In, Node and the browser setup open a terminal tab (`setup_run`); the page checks again every three seconds while it is open. It is in the BC Agents menu, the gear menu, the switcher (⌘P) and on the empty page, and it opens by itself at start when tmux or every agent is missing.
- **Find Projects:** `crates/bca-ui/src/findprojects.rs`, the guide's project scan at any time (File > Find Projects…, the switcher, and the sidebar while it is empty). It lists the projects found that the sidebar does not have yet, with the same protected-folder button and "Other Folder…", and opens the ticked ones with the chosen agent.
