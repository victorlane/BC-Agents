# Agent table: adding an agent is mostly adding one row

[Back to BC Agents](../README.md)

**Goal:** each coding-agent CLI is described in BC Agents by a single row of data: its name, how to find it, how to launch it, how to resume it, and how it reports status. These used to be scattered across `match` arms in `agent.rs`, `launch.rs` and `clis.rs`, so adding an agent meant changing five or six places. This round introduces the table and uses it to add opencode and Pi.

## Where the table is and its columns

`AGENTS` in `src/agents_spec.rs`, written as Rust constants so it is type-checked at compile time with no extra file to read. Its order is the order of the new-conversation dropdown; the first installed agent is the default for new users.

| Column | Meaning | Example |
|---|---|---|
| `id` | The kind name in records, used by `bca hook <id> <event>` and the app | `opencode` |
| `kind` | The matching `Kind`; `Kind::Other` means a plain command (no status hooks) | `Kind::Pi` |
| `commands` | Command names that select this agent; the first is the program actually launched | `["kimi", "kimi-cli"]` |
| `detect` | Programs to look for in PATH to decide whether it is installed (file check only, never run) | `["agy", "antigravity"]` |
| `label`, `install_url` | Display name, and the install-instructions link under "Not installed" | |
| `install_command`, `login_command` | Install and login commands shown in the panel when the agent exits right after launch (link only when absent; see `launch_failure.rs`) | `Some("codex login")` |
| `bypass_args` / `own_args` | Flags added when the permission switch is "skip approvals" / "use the agent's own settings" | `["--yolo"]` |
| `bypass_env` | For when skipping approvals needs an environment variable instead of a flag | No agent uses it yet; reserved for agents that only read an env var |
| `model_args` / `effort_args` | Flag templates for model and reasoning effort; `{model}` and `{effort}` are substituted | `["-m", "{model}"]` |
| `resume_by_id` / `resume_latest` | Resume by saved session id; how to resume without an id (empty = start fresh) | `["--session", "{id}"]` / `["--continue"]` |
| `extra` | `true`: only shown when found, not listed under "Not installed" (extra plain agents in the table) | Agents like `Aider` |
| `hooks` | How status is reported: `ClaudeSettings`, `Codex`, `KimiConfig`, `AntigravityHooksJson`, `PiExtension`, `OpencodePlugin`, `None` | |
| `launch` | `Direct` (`program [hook flags] [permission flags] [model] [resume]`), `BC Agents` (launched via `bca stepfun` / `bca qwen`), `Bespoke` (its own code) | |

Code that reads the table:

- `Kind::of_command`: which kind a command name maps to.
- `clis::detect`: which agents are installed (StepFun also checks the Pi runtime, Qwen also honors `BCA_QWEN_BIN`), followed by the user's own entries from agents.json.
- `launch::model_flags`, `agent_command`, `resume_command`: launch and resume command lines.

Every existing agent's launch and resume commands have verbatim unit tests; moving them onto the table did not change a single character of output.

## What is still custom code (can be migrated later)

- **Codex resume**: uses the `codex resume <overrides> <skip approvals> <model> <id|--last>` subcommand; the argument order matters for the hooks trust record, so it stays in `launch.rs`. The Codex row only records these values, and a test keeps both sides consistent.
- **Writing each agent's hook config**: `commands::write_claude_hooks` still branches on kind (Claude/CodeBuddy settings files, Kimi and Antigravity edit the user's own config, opencode/Pi write into `BCA_HOME`). It could branch on the `hooks` column instead.
- **Hook guard**: the `hook::foreign_caller` list (antigravity, stepfun, qwen, opencode, pi) could become a table column.
- **Status display special cases**: Antigravity and Codex handling in `Agent::effective_status` and `initial_tab_status`.
- **App side**: `kind_label` in `crates/bca-ui/src/model.rs` is still a hand-written list; it could take names and order from `clis_detect`. Model list probing is in `crates/bca-app-core/src/models.rs`.
- **Limits, usage, autopilot, transcript search, guide injection**: only implemented for a few agents such as Claude/Codex/Kimi; unrelated to the table.

## opencode (`opencode-ai`, verified on 1.19.6)

- **Status:** BC Agents writes a status plugin to `BCA_HOME/opencode/bca-status.js` (rewritten on every launch, containing the current `bca` path), then prefixes the launch command with `OPENCODE_CONFIG_CONTENT='{"plugin":["<that file>"]}'`. From the installed package's source: opencode loads the global config, `OPENCODE_CONFIG`, the project config and the `.opencode` directory in order, then loads `OPENCODE_CONFIG_CONTENT` and merges it in, appending to the `plugin` list. So your providers, models and plugins all still apply, and BC Agents never changes `~/.config/opencode` or the project's `.opencode/`.
- **Event mapping:** plugin init -> `SessionStart` (idle); a new main session `session.created` -> `SessionStart` (records the session id); `session.status` turning busy -> `UserPromptSubmit` (running); `session.idle` -> `Stop` with the last assistant reply (shown as "Needs reply" when the reply ends with a question); `permission.asked` -> `PermissionRequest` (needs your approval, showing the permission name and command); `permission.replied` -> `PermissionResult`; `question.asked` / `question.replied` -> the question tool; `session.error` sends `Interrupt` when aborted, other errors carry `Error: …` in `Stop`. Events from sub-agent sessions (with a `parentID`) are ignored.
- **Resume:** `--session <id>` when there is a session id, otherwise `--continue`. **Model:** `-m provider/model`; the app lists choices with `opencode models`.
- **Permissions:** "Skip approvals" adds `--auto`: automatically approves every permission you have not explicitly set to `deny`; your `deny` rules still apply. "Use the agent's own settings" adds nothing. opencode does not ask for bash by default; to require approval, set `"permission": {"bash": "ask"}` in your own config.
- **Note:** if you set `OPENCODE_CONFIG_CONTENT` yourself, BC Agents' value replaces it in sessions BC Agents launches. opencode installs `@opencode-ai/plugin` (`node_modules`, `package.json`) into `~/.config/opencode` by itself; it does the same when you run opencode without BC Agents, so BC Agents did not write it. `--pure` disables external plugins, and with them status.

## Pi (`@mariozechner/pi-coding-agent`, command `pi`, verified on 0.73.1)

- Uses your own `pi`, providers, extensions and settings. BC Agents does not set `PI_CODING_AGENT_DIR` or add `--no-extensions`; it only adds `--extension BCA_HOME/pi/bca-status.mjs`.
- **Status:** same scheme as the StepFun extension: `session_start` -> `SessionStart` with Pi's `reason` as `source` (a session picked with `/resume` or forked counts as one with history), `agent_start` -> `UserPromptSubmit`, `agent_end` -> `Stop` (with the last reply, or the error on failure); `SessionEnd` is sent only on a real exit (`reason: quit`), and `/new` or `/resume` follow the new session file.
- **Resume:** the session id the extension reports is the session file path, so resume uses `--session <file>`; without one, `--continue`. **Model:** `--model provider/model`, reasoning effort `--thinking`; the app lists models that have keys with `pi --offline --list-models`.
- **Permissions:** Pi has no approval prompts, so the permission switch does nothing (both settings produce the same launch command).

## Protections shared by both

- The plugin and extension report only when `BCA_ID` is set; using the same opencode/Pi outside BC Agents is unaffected (they would not load these files anyway).
- When an agent starts another opencode/pi/StepFun from its own shell tool, the child inherits `BCA_ID`. On first load the plugin sets `BCA_STATUS_OWNER=<its own pid>`; a child that sees someone else's pid does not report, so it never replaces the parent session's id.
- `bca hook opencode|pi …` only changes records of the same kind (`hook::foreign_caller`); for example, opencode running inside Claude does not change the Claude conversation's status.

## Plain agents: from the table and user-added (hooks: none)

Plain agents (`kind: Other`, `hooks: None`) can be detected, appear in lists and launch by command. They have no status hooks: the sidebar shows them as running while their pane is alive, and after exit "Resume" just runs the same command again (no session id, no `--continue`). The permission switch, model and reasoning effort do nothing for them: none of their skip-approval flags has been checked against a real install, so none is added.

**From the table (`extra: true`, only shown when found):** kept out of "Not installed" and the readiness checklist so those lists do not keep growing; once installed they appear in the new-task dropdown, the "+" menu and the onboarding default agent. Command names were checked against npm, PyPI, Homebrew and each vendor's install page on 2026-11-27:

| Display name | Command | Source |
|---|---|---|
| Aider | `aider` | PyPI `aider-chat` 0.86.2; aider.chat/docs/install.html |
| Goose | `goose` | Homebrew `block-goose-cli` 1.61.1; goose-docs.ai. The database migration tool `goose` has the same name and will also show as Goose if installed |
| Amp | `amp` | npm `@sourcegraph/amp`; ampcode.com/docs |
| Cursor CLI | `cursor-agent` | cursor.com/install installs both `agent` and `cursor-agent`; the Homebrew cask `cursor-cli` only installs `cursor-agent`; `agent` is too generic to detect on |
| Factory Droid | `droid` | npm `@factory/cli` 1.23.0; docs.factory.com/droid-cli/quickstart |
| GitHub Copilot CLI | `copilot` | npm `@github/copilot` 1.0.117; the Copilot CLI install page on docs.github.com |
| Crush | `crush` | npm `@charmland/crush` 0.104.0; github.com/charmbracelet/crush |

Gemini CLI is also a plain agent but belongs to the core list (`extra: false`), so it is still listed under "Not installed" when missing.

**User-added: `<BCA_HOME>/agents.json`** (`~/.bca/app/agents.json` for the desktop app, `~/.bca/agents.json` for the terminal version); see `src/user_agents.rs`:

```json
[{"id": "mybot", "label": "My Bot", "command": "mybot", "args": ["--foo"], "install_url": "https://example.com/mybot"}]
```

- `id` and `command` are required; `label` defaults to `id`; `args` and `install_url` are optional.
- `id` may only use letters, digits and `. _ + -`, and must not clash with a built-in agent's id or command name (nor be `terminal`, `other` or `bca`); for duplicates in the file only the first counts.
- `command` is a program name (looked up in PATH) or an absolute path, not a shell command; put arguments in `args`. Each word is shell-quoted at launch. `install_url` must start with `https://` or `http://`.
- Invalid entries are skipped and the rest still work; an unreadable or non-JSON file does not affect anything else. `bca agents` prints the reasons, and the app writes them to its log.
- The file is re-read on every detection and launch, so edits apply to the next launch. Records store the `id` (`kind: other`, `command: mybot`); resume runs the `command` and `args` from the file at that time. If the entry was deleted it runs the command name `mybot`, and the launch-failure panel explains when it cannot be found.
- The launch-failure panel (`launch_failure.rs`) uses its `label` and `install_url`; there is no install command.

## `bca agents [--json]`

One line per agent: display name, the path found or `not installed`, whether logged in (`yes` / `no` / `unknown`; only determinable for Claude, Codex and Gemini CLI), how status is reported (hook type, or `none`), and source (`built-in` with hooks, `plain` for plain agents in the table, `agents.json` for user-added). The last line says which agents.json was read; invalid entries go to stderr. PATH lookup works like the app's: ask the login shell on the spot (10-second timeout; on failure use the `shell-path` the app last saved), plus the current PATH and common install directories; files are only checked, never run. Without `BCA_HOME` it looks at the desktop app's `~/.bca/app`. `--json` prints `{agents, agents_json, warnings}`, where each item in `agents` matches the app's `clis_detect`.

## `bca added [--context] [--json]`

A read-only list of what BC Agents adds: the hook files it generates under `BCA_HOME`, its hooks in the user's own Kimi and Antigravity settings (with the first backup, if any), the custom agents file, the default launch command of every installed agent, the project memory MCP server for the current folder (only while memory is on: the bank, its endpoint and how Claude, Codex and opencode are given it), the checkpoint and turn snapshot a finished turn saves, and the notes injected at a conversation's start (the conversation commands, the computer guide, task notes and, with memory on, the memory note). `--context` prints the static notes in full. Nothing is set up, settled or run: no hooks are written, the permission choice is not saved, the memory server is not started, and agents are only looked up on PATH. Without `BCA_HOME` it looks at the desktop app's `~/.bca/app`.

## Deferred: zcode

zcode is not added yet: it is unknown whether it has a hook/plugin mechanism for status, or how to resume a session by id. Once both are documented or visible in source, add a row with the columns above; until then, it can be used as a plain agent via agents.json.

## Test log (2026-11-23)

Real opencode 1.19.6 and Pi 0.73.1 were run in an isolated `HOME`, `XDG_*`, `BCA_HOME` and a separate tmux socket, against a local mock OpenAI-compatible endpoint (127.0.0.1, streaming replies; one reply calls bash):

- opencode: launch -> idle; send a message -> running -> reply done (with the last line); ending with a question -> needs reply; "use its own settings" + user config `bash: ask` -> needs your approval (`bash: echo bca-mock`) -> done after approval; after exit, `bca resume` restored the same session id and the mock endpoint received the whole prior conversation; with "skip approvals" the same bash no longer asked; a nested `opencode run` did not change the parent session.
- Pi: the user's own extensions loaded as usual; launch -> idle (session file recorded) -> running -> done -> needs reply; `/quit` -> exited; `bca resume` restored the original conversation with `--session <file>`.
- Nothing new was written to the real `~/.config/opencode`, `~/.local/share/opencode`, `~/.pi` or `~/.bca`.
