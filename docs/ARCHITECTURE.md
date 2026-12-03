# BC Agents architecture

In one line: **tmux owns the processes, hooks report status, files are the interface, and the UI just attaches to watch.**

```
 Claude Code / Codex / Kimi / CodeBuddy        (one tmux session per agent, dedicated socket)
        │  hooks: SessionStart, UserPromptSubmit, PermissionRequest,
        │         PreToolUse, PostToolUse, Stop, SessionEnd …
        ▼
 bca hook <kind> <event>                     (Rust CLI, always exits 0, prints nothing)
        │  applies the transition rules, writes atomically
        ▼
 ~/.bca/app/agents/<name>.json               (one agent record: kind, directory, status, start time, last line…)
        │  read every 500 ms and checked against the panes that actually exist in tmux
        ▼
 BC Agents app logic (crates/bca-app-core) ── sends an event to the UI only when the list changes
        │
        ▼
 Native UI (crates/bca-ui, gpui): sidebar, split tabs, terminals (crates/bca-term)
        │  each terminal tab = `tmux attach -t <name>` running in a PTY
        ▼
 What you see and use is the agent's own original terminal UI
```

## Why it is split this way

- **Processes belong to tmux.** If the desktop app crashes, restarts or is closed, agents are unaffected; reopening re-attaches. The `bca` CLI and the desktop app each use their own socket (`bca` / `bca-app`) and directory (`~/.bca` / `~/.bca/app`), so they do not interfere with each other or with your own tmux.
- **Status comes from hooks, not the screen.** Agent UIs change often, so reading screen text to infer status is fragile. Hooks are official events with stable meaning.
- **Files are the interface.** The hook process is spawned by the agent for each event, writes one JSON file and exits: no daemon, no port. The UI reads files, so the CLI, the desktop app and debug scripts all see the same facts.
- **Hooks attach only to this launch.** Claude Code and CodeBuddy connect via `--settings <file>`, Codex via a set of `-c hooks.…=…` flags, without changing the user's global settings. Kimi only reads its own config file, so it is the only one where the user's config is written (after a backup).

## How status changes

The transition rules are `next_status` in `src/status.rs`, covered by unit tests. Key points:

| Event | Becomes |
|---|---|
| SessionStart | Idle |
| UserPromptSubmit | Running |
| PermissionRequest | Needs your approval |
| PreToolUse with tool AskUserQuestion | Needs reply |
| PostToolUse after approval | Running |
| PreToolUse / PostToolUse while waiting or idle | Running (woken by a background task or message, carrying on by itself) |
| Stop, StopFailure, Interrupt | Needs reply (turn finished, waiting for your reply) |
| SessionEnd | Exited |

A PermissionRequest for AskUserQuestion (Claude's questions also go through a permission prompt) still counts as "Needs reply", not as an approval.

An approval records who asked and for which call (`approval` in the record: sub-agent id, tool, command or file). It is only resolved by that call's PostToolUse, a Kimi/opencode PermissionResult, or the requesting party starting a different call (when an approved command fails, Claude only sends PostToolUseFailure, which BC Agents does not hook); a parallel call or another sub-agent's events do not clear it. Old records without `approval` follow the table above.

Sub-agent events only count in two cases: when it needs approval (which blocks the whole conversation), and when its own approval resolves. Everything else is dropped before writing, so the main agent's status is not flipped back and forth and the record's session id is not changed. An agent whose tmux pane is gone but whose record remains is shown as "Exited" and can be restored to its original session with one click (`--resume`).

## Where the code lives

| Directory | Contents |
|---|---|
| `src/` | The `bca` CLI: tmux wrapper (`tmux.rs`), agent records (`agent.rs`), hook entry (`hook.rs`), status rules (`status.rs`), per-agent launch flags and hook wiring (`launch.rs`), the in-tmux sidebar (`sidebar.rs`) |
| `crates/bca-app-core/src/` | App logic without UI: reads and publishes the agent list (`agents.rs`), open/end/restore sessions (`session.rs`), tasks and membership (`tasks.rs`), per-task layout (`layout.rs`), usage limits (`limits.rs`, `statusline.rs`, `antigravity.rs`), system notifications (`notify.rs`), file reads/writes and drops (`files.rs`), keep-awake and lid recovery (`power.rs`, `lid.rs`), self-updates (`update.rs`) |
| `crates/bca-ui/src/`, `crates/bca-term/src/` | Native UI (gpui): window, sidebar and splits (`main.rs`, `workspace.rs`), new task (`newtask.rs`), Progress page (`progress.rs`), file tabs (`preview.rs`), Remote Access (`remote.rs`); the terminal view (`bca-term`) |
| `tests/`, `scripts/smoke.sh` | Hook integration tests; smoke tests using a dedicated socket, temp directories and fake agents |
| `remote/`, `remote/crypto/`, `remote/client/` | Local phone entry point, plus the optional HTTPS encrypted relay, pairing and device revocation, remote project and session creation; `remote/client/` is the web page the gateway serves (built into `remote/web-dist`), the desktop side is `crates/bca-app-core/src/remote.rs`, setup in [REMOTE-RELAY.md](REMOTE-RELAY.md) |
| `src/inbox.rs`, `crates/bca-app-core/src/taskgoals.rs`, `crates/bca-ui/src/progress.rs` | Queued messages; each task's goal, focus and checklist, and the Progress page |
| `src/app_session.rs`, `src/app_statusline.rs` | Session creation, hooks and status line logic shared by the desktop app and the remote service |
| `native/computer-use-macos/`, `src/computer/` | Standalone macOS computer-use helper, CLI, observation and usage guide; see [COMPUTER-USE.md](COMPUTER-USE.md) |
| `src/browser.rs`, `src/browser/`, `browser/` | Session isolation, JSON boundary, file paths and timeouts for the official Playwright CLI; pinned dependencies, install script and the [Browser Use guide](BROWSER-USE.md) |
| `src/sandbox.rs`, `crates/bca-app-core/src/isolation.rs`, `packaging/agent-image/` | Isolated mode: an agent's clone and container, hardened git in the clone, the hook spool, the agent image; see [ISOLATION.md](ISOLATION.md) |

## Tasks, membership and layout

- A **task** is a group of agents, stored in `tasks.json`. An agent belongs to exactly one task.
- A **layout** is each task's own split layout, stored in `layouts/<task id>.json`; switching tasks saves the old one and restores the new one.
- They are stored separately: layout decides "how things are arranged on screen", membership decides "which task the sidebar lists it under". Dragging an agent onto another task changes its membership, and its tab leaves the current task and appears in the target task.
- A layout carries `bcaAgentOwners`, recording each session's task ID at save time. On restore, cross-task tabs whose membership has changed are cleaned up and saved immediately; cross-task views whose membership is unchanged stay. Old layouts without this record clean up other tasks' session tabs by current membership; they can still be reopened manually. File tabs, splits and collapsed tabs are not rebuilt from the task's member list.

## Queued messages (inbox)

When the program needs to say something in an existing session (task goal notices, `bca tell` from the CLI), it does not type into the terminal directly; it writes a record first and the desktop app delivers it. The logic is in `src/inbox.rs`.

- One file per message, under `inbox/<session name>/`, carrying the session ID and pane at enqueue time. Only Claude and Codex are supported for now, and the session must be running, idle or waiting for a reply.
- Each time the desktop app reads the agent list it delivers one message: per session in enqueue order, and a later message never jumps ahead of an undelivered earlier one. Before sending it checks that the input box is empty, so whatever you are typing is not overwritten; while the session is busy, the agent's own queue takes it without interrupting the turn.
- When several sessions can receive, they take turns. If one session's inbox fails to read, other sessions still receive. Directories holding only settled messages are rescanned only when a message file is added or replaced, and checked at least once a minute for in-place edits.
- Messages over 200 characters or containing newlines are stored as `<number>.md` in the same directory, and only one line goes into the input box: "start… (full text at path; read it all before acting)". Long pastes get folded by the agent into "[Pasted text #N]"; if that cannot be verified Enter is not pressed, because messages used to get stuck in the input box this way.
- States go queued -> sending -> written -> received. "Received" means the line appeared in the agent's own session log or a UserPromptSubmit event, not that "the keys were sent".
- If the session changed (ID or pane mismatch), the deadline passed, or a stop file appeared, the message is cancelled and never delivered to another session. A delivery interrupted halfway is marked "uncertain" and not resent automatically, so the same line never goes in twice.

## Questions between conversations (ask / reply / read)

`bca ask <conversation> <question>` records who asked and the waiting process id in `asks/<number>.json`, then sends the question through the queued messages, including how to use `bca reply <number> <answer>`. `bca reply` writes `asks/<number>.reply` (write-once): if the asking process is still waiting, it returns the answer as the command result; if it has stopped waiting, the answer is queued into the asking conversation along with the original question. `bca read <conversation>` reads the last lines of the other pane. Every Claude and Codex conversation's startup note includes these commands (`talk_note` in `src/hook.rs`), so agents do not resort to screenshots and clicks to find another conversation. The logic is in `src/bridge.rs`.

## A task's goal, focus and checklist

Each task has one Markdown file: `goals/<task id>.md`, with four headings "Goal", "Focus", "Checklist" and "Notes". "Notes" is shared by the task's conversations: findings, decisions and pitfalls other conversations need to know, one per line, append-only. People view and edit it on the Progress page; agents read and write the same file directly and change `- [ ]` to `- [x]` when a step is done. The logic is in `crates/bca-app-core/src/taskgoals.rs`, the page in `crates/bca-ui/src/progress.rs`.

- How an agent learns about the file: on every start (new, `/clear`, after compaction, restore) the SessionStart hook finds its task in `tasks.json` and injects the file path and how to use it (`task_note` in `src/hook.rs`; not injected for the two fixed-role tasks, project manager and daily analysis). While the file only has headings, the note instead asks it to work out the direction, draft it, and ask a person to confirm. Kimi only gets it in a new session's first prompt. Queued messages also help: "Ask a session to draft" goes to one session (idle ones first), "Tell this task's sessions" goes to every session in the task that can receive.
- Assignment: a trailing ` @<conversation name>` on a checklist line means that conversation owns it. On the Progress page, expand a task card, click an unfinished item and pick one of the task's Claude or Codex conversations; the line gets its name and that conversation receives a queued message, while other conversations see from the file that someone has it. The page identifies the line by "item number" plus "the text shown at the time"; if the file changed in the meantime it refuses, so the wrong line is never marked. A conversation told about the task file learns its own name: when what it is doing matches an item it may claim it by appending its name, but it will not pick up an item just because it is unassigned.
- `goals/known.json` records which sessions in each task have been told. When content is first written, the task's existing sessions are marked known and not disturbed; sessions added to the task later are told once automatically when they can receive messages.
- People and agents edit the same file. Saving on the Progress page sends the content as it was when editing started; if the file is no longer that, nothing is written and the current content is shown below the editor for the person to merge before saving again, so agents' checkmarks and notes are never overwritten wholesale.
- Tasks come first on the Progress page: one line per task with a file (plus one line of focus); tasks without one collapse into a single line "N tasks have no goal yet", listing names only when expanded (drafting relies on the startup note and the card's "Ask a session to draft"). The two fixed-role tasks, project manager and daily analysis, are not on the Progress page, only at the top of the sidebar. `GOALS.md` checklists in project directories, the Workspace to-do sheet and WorkBuddy are still read, grouped in an "Other checklists" line at the bottom, shown only when expanded.

## Task sign-offs (sign / signs)

`bca sign [--task TASK] [--commit HASH] [--changes] <what was checked>` appends one line to `signoffs/<task id>.jsonl` (folder `0700`, file `0600`, written under the folder's lock and flushed to disk): when, who, the verdict (approved, or changes requested with `--changes`), what was checked and the commit. The last line is the task's state: a conversation's sign-off leaves it "awaiting master sign-off"; the master's says "signed off" or "changes requested". `bca signs [TASK]` lists the histories; `bca status` ends each home's part with "Task sign-offs"; the app's Progress page shows the latest under each task's title. The code is in `src/sign.rs`.

- A conversation is recognized by its live pane, never by its environment: the pane is on the server the home recorded when starting it (`tmux-origin.json`, written by `Tmux::server_command`), the signing process runs under the pane's process, and the pane is the one the conversation's record names. On macOS and Linux the pane's process must also have started with that conversation's `BCA_ID` (read from the process's initial environment). Windows does not expose another process's environment, so there the session-qualified pane id in the record alone names the conversation. A conversation signs only for tasks it belongs to.
- `bca sign --master --task TASK …` is refused from a conversation (a `BCA_ID` in the environment or a verified pane), then asks the system to authenticate the device owner (`platform::confirm_device_owner`): macOS LocalAuthentication, Touch ID or the account password (`src/sign_auth.m`, built only for macOS by `build.rs`); Windows Hello (`UserConsentVerifier`), refused with a message when Hello is not set up; other systems refuse. If another sign-off arrived while the dialog was open, nothing is written. The same system account can edit the files, so the history is a record, not a proof.
- Without `BCA_HOME`, `bca sign` signs in the terminal workbench's home when it runs in one of its verified panes, otherwise in the app's.

## Where usage limits come from

| Source | How |
|---|---|
| Claude | Claude only exposes 5-hour and 7-day usage in the JSON it passes to the statusLine command. BC Agents points statusLine at a small script that saves this JSON, then passes it unchanged to the user's own statusLine, so Claude's status line looks the same |
| Codex | Reads the latest `rate_limits` from local session logs |
| CodeBuddy | Reads per-turn credits and free quota from local session logs |
| Kimi | Queries `/usages` with Kimi Code's still-valid local login token, without storing the token; when the login has expired it keeps the last usage and refreshes after Kimi renews the login |
| Antigravity | Reads `/usage` JSON through the logged-in `agy` CLI and shows weekly quota, 5-hour quota and reset times per model group |
