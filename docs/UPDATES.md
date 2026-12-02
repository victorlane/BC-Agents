# Updates / 更新记录

[Back to BC Agents](../README.md)　[中文](#中文)

## 0.4.15 preview · December 1, 2026

- Agents install without Node.js: on a Mac without Node, one click on Install for Codex, Gemini CLI, Qwen Code, CodeBuddy, opencode or Pi first downloads the official Node.js LTS from nodejs.org (checksum verified) into `~/.bca/runtime`, then installs the agent with it. No admin password, and nothing changes in the system, Homebrew or your npm config; a Node or agent you installed yourself still comes first. StepFun gains an Install button too. The Setup Checklist shows the version with Update and Remove, and the CLI has `bca node install|update|remove|status`.
- Pick the language yourself: BC Agents → Language and the Appearance panel offer Follow the Mac / English / 中文, one choice for the window, menus, notifications, the `bca` CLI, the guidance new conversations get and the remote gateway. The window, menus and notifications switch when BC Agents restarts (the panel offers it; agent conversations keep running); a running remote gateway switches when it restarts.
- Memory you can see: each conversation's memory (with the node, MCP servers and browsers it started) shows in the process monitor, on hover in the sidebar and in `bca status` (`memory` in `--json`). When the Mac's memory gets tight, the figure at the lower right changes colour, and before macOS's own "out of application memory" dialog BC Agents sends one notification naming the three biggest conversations; clicking it opens the process monitor.
- A simpler first screen: only the most recently changed project is ticked (it was five), so Start opens one task with one agent instead of repeating each agent's first-run setup five times. It says when no project was found or the search stopped early, what to do next, and why Start is greyed out; the folder search button names every folder it opens.
- The `bca` CLI speaks the Mac's language even before the app has been opened (from the terminal's locale, then the Mac's preferred language). `bca new <agent>` checks the agent's command first: if it is missing, it says which command and how to install it instead of opening a conversation that exits at once. `bca status` also lists the terminal workbench's conversations, and the `bca agents` table follows the language.
- On GitHub, the README, install guide and remote-relay guide now open in English (Chinese in `README.zh-CN.md`, `docs/INSTALL.zh-CN.md` and `docs/REMOTE-RELAY.zh-CN.md`). The website still serves Chinese at `/` and English at `/en/`; both, like the README and install guide, have a four-step quick start.
- On file systems with coarse timestamps, a message queued right after an inbox scan is picked up on the next poll instead of waiting for the one-minute recheck.
- 0.4.4 and later can update to this version from inside the app. From 0.4.7 on the signature is the same and every permission is kept; coming from 0.4.4–0.4.6, turn Accessibility and Screen Recording back on for the Computer Use helper in System Settings → Privacy & Security, and macOS may ask again for folders such as Desktop. If the prompts keep coming, see [macOS permissions across updates](MACOS-PERMISSIONS.md).

Built by GitHub from the public source, signed with Apple's Developer ID and notarized by Apple; see BUILD-INFO.json in the package.

## 0.4.14 preview · December 1, 2026

0.4.13 was not published on its own, so this version includes all of it too (more of the CLI in English, long queued messages saved to a file, `bca remote` using the app's own gateway; details under 0.4.13).

- Two things to know first: `bca web` task pages can no longer open local or internal addresses (loopback, private ranges, cloud metadata and the like; redirects, in-page requests and names that resolve inward are blocked too). To open a local page on purpose, name the allowed host or host:port when starting `bca web serve`, with `BCA_WEB_ALLOW_LOCAL` or `--allow-local` ([example](WEB-POOL.md#本机与内网地址)); both are read only when the service starts, so passing the flag to `open` or setting the variable after the service started does not change a running service. And a damaged, unreadable or unknown permissions setting now starts agents with their own approval prompts instead of skipping them.
- `bca remote` follows the language too: its help, messages and errors, and what it tells the management page, the phone page and the app, use the language chosen in BC Agents' settings (`language` in settings.json), else the Mac language the app recorded, so an English Mac no longer gets Chinese; data such as `--json` is unchanged. A running remote gateway keeps the language it started with until it restarts. `bca remote link` shows the management page's actual port. `bca` run from an ordinary terminal (no `BCA_HOME`) with no language chosen also follows the Mac language the app recorded.
- Remote connections hold up better: one stalled viewer no longer holds up the others on the same Mac, a Mac back from sleep or a network change reconnects at once, and a dropped viewer frees its slot right away; `bca remote serve` and the relay exit cleanly on SIGTERM.
- A smoother app: a terminal flooding output no longer grows memory or stalls the window; starting conversations, reading large files and plan limits run in the background; a child process that times out is killed and reaped instead of hanging or leaving zombies.
- Safer files: the editor refuses to save through a `.md` symlink whose target is not Markdown (a link to another Markdown file still writes to its target); within one running BC Agents, of two edits made from the same original only one saves and the other reports the file changed (two separate BC Agents processes can both report success); a temp file left by a crash no longer makes saves fail; dropped files are capped at 100 MB; conversation records, settings and configs are written whole.
- Safer page previews: an HTML file opened in BC Agents still runs its own scripts and styles, but can no longer read other files on the Mac or reach the BC Agents window; pages whose scripts load data files from their folder may not fully work, so open those with the default app. Background terminals can no longer overwrite the clipboard through OSC 52.
- Folder or conversation names with quotes, `$` or `;` no longer break out of commands; conversation names are checked one way everywhere, and two conversations in folders whose names differ only by `.` and `_` no longer share a tmux session. These two need the app and the CLI updated together: if you installed `bca` for the terminal, replace it with the one in the new package.
- `bca ask` no longer reads a half-written answer or loses one that arrives right around its timeout. The `bca web` task pool no longer overbooks concurrent opens, a stuck page fails in time, and a dropped browser connection is retried.
- Lid-closed mode's one-time permission hands its admin script straight to the macOS prompt instead of a file that could be changed first. The in-app update feed can no longer be moved back to an older release.
- 0.4.4 and later can update to this version from inside the app. From 0.4.7 on the signature is the same and every permission is kept; coming from 0.4.4–0.4.6, turn Accessibility and Screen Recording back on for the Computer Use helper in System Settings → Privacy & Security, and macOS may ask again for folders such as Desktop. If the prompts keep coming, see [macOS permissions across updates](MACOS-PERMISSIONS.md).

Built by GitHub from the public source, signed with Apple's Developer ID and notarized by Apple; see BUILD-INFO.json in the package.

## 0.4.13 preview · November 30, 2026

- On a Mac set to English, more of the CLI is English: `bca help`, and the usage, errors and agent guides of `new`, `act` and the terminal workbench (sidebar, menus, tabs), `find`, `computer`, `browser`, `web` (its web task pool answers each request in its caller's language) and `workspace`. `bca remote` is English too from 0.4.14 on. Text BC Agents matches on screen or the app reads back stays as it is.
- A long message queued for a conversation is saved to a file, and only a one-line pointer to it goes into the input box. That line now stays short in both languages, and a very long message id gets a short file name that never replaces another message's.
- `bca remote …` uses the remote gateway the app carries (and its web pages), with no install from source; a `bca` reached through a link still finds its app.
- 0.4.4 and later can update to this version from inside the app. From 0.4.7 on the signature is the same and every permission is kept; coming from 0.4.4–0.4.6, turn Accessibility and Screen Recording back on for the Computer Use helper in System Settings → Privacy & Security, and macOS may ask again for folders such as Desktop. If the prompts keep coming, see [macOS permissions across updates](MACOS-PERMISSIONS.md).

Built by GitHub from the public source, signed with Apple's Developer ID and notarized by Apple; see BUILD-INFO.json in the package.

## 0.4.12 preview · November 30, 2026

- A conversation an agent starts with `bca new` inside BC Agents now gets its own session, like one made in the app, so the app opens it. It used to land in the terminal workbench's window, where the app failed with "can't find session" and the conversation looked stuck; agent conversations left there are moved back when opened. Old plain terminal tabs in the workbench (the system's own shell) carry no identity BC Agents can read, so they are not moved; the message says how to keep using them in the workbench.
- When a conversation can't be opened, the message names it and says what to do, in the menu language; several errors each get their own notice, closable one by one, instead of replacing one another.
- The left sidebar can be resized: drag its right edge, and the width is remembered; double-click the edge for the default. In a narrow window it gives the terminal splits the room they need. Appearance… has Sidebar Width, and sidebar text size also has Option-Cmd-= / - / 0 (in the View menu).
- On a Mac set to English, the BC Agents CLI and what it tells agents are English too: the note new conversations get, the output of `bca status`, `tell`, `ask`, `reply` and `read`, and the relay prefix. `"language": "en"` or `"zh"` in settings.json sets it by hand.
- A Codex conversation that was just opened and never prompted (the new welcome screen from Codex 0.171) shows as idle and receives `bca tell`, `bca ask` and its first queued message.
- After tmux restarts, a new conversation no longer picks up an old conversation's pane record; when BC Agents cannot confirm a pane's state during Close, it keeps the record and reports the error.
- The desktop can dismiss exited conversations left in the old terminal workbench, and Close protects the running conversation when two records point to the same pane.
- Starting several Claude conversations at once occasionally failed one of them ("claude-hooks.json is not valid JSON"); fixed.
- When a remote Mac is saved on two relays, the CLI lists both relay addresses and saved names so you can pick the connection by name.
- 0.4.4 and later can update to this version from inside the app. From 0.4.7 on the signature is the same and every permission is kept; coming from 0.4.4–0.4.6, turn Accessibility and Screen Recording back on for the Computer Use helper in System Settings → Privacy & Security, and macOS may ask again for folders such as Desktop. If the prompts keep coming, see [macOS permissions across updates](MACOS-PERMISSIONS.md).

Built by GitHub from the public source, signed with Apple's Developer ID and notarized by Apple; see BUILD-INFO.json in the package.

## 0.4.11 preview · November 30, 2026

- A narrow toolbar on the window's far left holds the sidebar toggle, conversation search and updates; it stays when the conversation list is collapsed.
- The update card opens next to the toolbar's update icon and can be minimized at any time: on a new-version notice, during a download and on the up-to-date message. The download keeps going; clicking the update icon shows the same card with live progress, and a failed install still offers Retry.
- Picking one of Claude's long-context models (such as Opus 1M) when starting a conversation no longer fails with `model "opus[1m]" is not a model id`.
- Conversation records are more reliable: a single failed tmux query no longer marks running conversations as exited, and two conversations started at once no longer take the same name.
- You can update directly from 0.4.4 or later inside the app. macOS permissions carry over from 0.4.7 and later. When updating from 0.4.4–0.4.6, macOS may ask you to grant folder access, Accessibility, and Screen Recording again. See [macOS permissions across updates](MACOS-PERMISSIONS.md).

Built by GitHub from the public source, signed with Apple's Developer ID and notarized by Apple; see BUILD-INFO.json in the package.

## 0.4.10 preview · November 30, 2026

- While an update downloads, the card can be put away: "Later" becomes "Hide", and the download keeps going. The update icon at the lower right stays blue; clicking it (or Check for Updates… in the menu) shows the progress again.
- 0.4.4 and later can update to this version from inside the app; it shares the signature used since 0.4.7, so every permission is kept.

Built by GitHub from the public source, signed with Apple's Developer ID and notarized by Apple; see BUILD-INFO.json in the package.

## 0.4.9 preview · November 30, 2026

- An update icon now sits at the window's lower right: click it to check for updates. When a new version is waiting it turns blue with a small dot, and after "Later" closes the card, clicking the icon brings it back.
- The sidebar notice after a signing change now uses the ordinary text colour with its buttons on their own row, so it no longer looks like an error.
- 0.4.4 and later can update to this version from inside the app; it shares the 0.4.7 and 0.4.8 signature, so every permission is kept.

Built by GitHub from the public source, signed with Apple's Developer ID and notarized by Apple; see BUILD-INFO.json in the package.

## 0.4.8 preview · November 30, 2026

- After an update that changes the signing certificate, programs the old build left running no longer keep macOS asking for Desktop access. On launch BC Agents stops the browser helpers and the Computer Use helper the old build left behind and restarts the remote server. If chats still run under the old build, the sidebar says how many and offers "Restart chats" (work in progress stops; each chat comes back when you open it) or "Not now". On the first launch of this version the old signature is unknown, so BC Agents only shows the notice and stops nothing; later updates with the same certificate change nothing.
- 0.4.7 and this version share a signature, so every permission is kept. Coming from 0.4.6 or earlier, see the 0.4.7 notes.
- 0.4.4 and later can update to this version from inside the app.

Built by GitHub from the public source, signed with Apple's Developer ID and notarized by Apple; see BUILD-INFO.json in the package.

## 0.4.7 preview · November 29, 2026

- Notarized by Apple: Downloads are now signed with Apple's Developer ID and notarized by Apple: on first open macOS only asks whether to open BC Agents, with no trip to Privacy & Security. Because the signature changes once, upgrading from 0.4.6 or earlier makes macOS treat the Computer Use helper as a new app: the new version says so once when it first opens; turn Accessibility and Screen Recording back on for BC Agents Computer Use in System Settings → Privacy & Security (remove the old entry with − first); macOS may also ask again before BC Agents reads folders such as Desktop or Documents. This happens only once; later releases keep the same signature and the permissions. In-app updates work as before. If macOS keeps asking about Desktop or other folders after you click Allow, background programs started by the old version are still running with the old signature: quit BC Agents and restart your Mac once, and chats pick up their saved sessions when you click them (see [macOS permissions across updates](MACOS-PERMISSIONS.md)).
- Opening a file no app claims (such as .csr, .pem or .log) now opens text files in the default text editor and shows other files in Finder, instead of an error.
- 0.4.4 and later can update to this version from inside the app.

Built by GitHub from the public source, signed with Apple's Developer ID and notarized by Apple; see BUILD-INFO.json in the package.

## 0.4.6 preview · November 28, 2026

- On an English Mac the whole window is in English: sidebar, statuses, tabs, right-click menus, terminal panels, usage, notifications and the update card. Chinese Macs are unchanged.
- Release notes in the update card show as paragraphs and lists.
- One-click agent installs are more reliable: when npm's global folder isn't writable (Node from the nodejs.org installer), agents go into `~/.npm-global` with no admin password; opencode, Factory Droid and Crush get their real program with newer npm; a failed install says "Install didn't finish — see the tab" and offers Install again instead of staying on "In progress…".
- 0.4.4 and later can update to this version from inside the app.

Built by GitHub from the public source, signed with BC Agents' own fixed certificate, not notarized; see BUILD-INFO.json in the package.

## 0.4.5 preview · November 28, 2026

Works out of the box on a new Mac:

- No need to install tmux first: BC Agents.app carries its own and uses it when none is installed; people with their own tmux keep using it.
- Missing an agent? Click Install: its official installer runs in a BC Agents terminal tab, and the agent appears in the list when it's done. Agents that need Node.js say so first; Claude Code needs no Node and is listed first. Agents that aren't signed in get Sign In.
- The Setup Checklist gains Browser use, Computer use and Notifications rows, one button each.
- `bca browser` sets up its runtime on first use (needs Node.js 20+), and `bca computer` installs the helper BC Agents.app carries on first use, then you grant its permissions; neither needs the BC Agents source anymore.
- 0.4.4 can update to this version from inside the app (BC Agents → Check for Updates…).

Built by GitHub from the public source, signed with BC Agents' own fixed certificate, not notarized; see BUILD-INFO.json in the package.

## 0.4.4 preview · November 28, 2026

The download now includes the changes since 0.4.3, with a matching app, CLI and optional Computer Use helper:

- In-app updates: from this version on, BC Agents updates itself. Use BC Agents → Check for Updates…, or let it check quietly once a day after opening; when there is a new version, a card in the bottom-right corner offers Update and Restart, which downloads it, checks its signature, replaces the app and opens it again while agent conversations keep running in tmux. The CLI inside the app and an installed Computer Use helper come along. 0.4.3 and earlier need one last manual download.
- The app alone is enough: it carries its matching CLI, so conversation status, notifications and the project manager no longer need a separate `bca` install. Install the CLI only to use `bca` in a terminal.
- First run is one screen: it finds the agents on this Mac and the projects in your usual code folders; tick them and press Start to get one task per project with the first conversation open. Missing tmux or agents are listed with their install commands, and BC Agents → Setup Checklist… shows them again later. Fixed a dead end where a new install could not choose a folder or create a task; the empty page has Add Project. The first-run screen, the new-task form and the empty page are in English on an English Mac.
- Permissions: a fresh install asks once before the first conversation (on the first-run screen, the No confirmation switch), with Agent's own settings preselected; upgrades keep their setting. Antigravity tool calls are approved automatically only when BC Agents started it in no-confirmation mode.
- More agents: Aider, Goose, Amp, Cursor CLI, Factory Droid, GitHub Copilot CLI and Crush appear in the new-conversation list when installed (the sidebar shows only that they are running). Add your own CLIs in `~/.bca/app/agents.json`; `bca agents` lists where each agent was found, whether it is signed in and how it reports status. Fixed picking an agent in the new-task dropdown.
- When an agent ends within seconds of starting (not installed, not signed in, Node.js too old), its panel explains why, with the install or sign-in command to copy and the last lines of output; Retry starts it again the same way.
- Waiting for you is ordered by urgency: approvals, then questions, then finished results, each row with one line saying what it needs, such as the command it wants to run. Sub-agent approvals are no longer missed, and ⌘J and `bca jump` go to the most urgent one first.
- File › Open File… (⌘O) opens any file in BC Agents. Word preview adds DOC, RTF and ODT; files BC Agents cannot show offer to open in their default app.
- Sidebar: a newly chosen folder shows up right away; drop a conversation on a folder without tasks to start a task there, and the × next to it removes it from the sidebar (files on disk stay). My Bots can add animal companions or pick one at random. The usage panel shows only installed CLIs and folds away those without numbers; Claude quota prefers the scheduled check.
- Browser and Computer Use stay out of your way: `bca browser open` no longer shows a window by default (add `--show` to watch); `bca computer` waits for you to pause (up to 90 seconds) before a foreground or clipboard step and then restores your app, window and pointer; it can type into a chosen text field and read it back. `bca web` no longer types into a control that changed after a page reload.
- A Codex reply title naming several files also lists files whose paths contain encoded non-ASCII names.
- 0.4.3 and earlier packages remain available.

Built by GitHub Actions from the public source; signed with BC Agents' own fixed certificate and not notarized. The build source is recorded in BUILD-INFO.json inside the package. Upgrading from 0.4.1 or later keeps the Computer Use permissions.

## 0.4.3 preview · November 23, 2026

The download now includes the changes since 0.4.2, with a matching app, CLI and optional Computer Use helper:

- Conversations can ask each other: `bca ask <conversation> <question>` waits for `bca reply` (100 s by default; a late answer is queued into the asking conversation with its question). `bca tell` to a Claude or Codex conversation uses the same checked queue: it waits for an empty input box and never overwrites a draft. Long or multi-line messages are saved to a file and the input box gets one line with its path, so they no longer stick there.
- New agents: opencode and Pi are first-class, with running, waiting-for-approval, asking and finished shown in the sidebar. Gemini CLI appears in the new-conversation list when installed (no status yet).
- The sidebar conversation menu now matches the tab's, with rename in the sidebar. 用回话题名 and 消息送达状态 are gone from the menus; `bca inbox` still shows receipts.
- New task: the project picker is a dropdown, with paths for same-named folders, and the create button stays visible in short windows.
- Terminal: a Codex reply title that names several files opens a BC Agents file menu instead of failing in Codex's viewer; fixed rows drawn twice after quick window resizes.
- Queued messages reach Claude conversations running with colour turned off (NO_COLOR) instead of mistaking Claude's suggestion for a draft.
- With lid-closed running on battery, an attached external screen is woken again.
- `bca new --help` and similar commands print usage instead of opening an empty task named help; an Antigravity conversation shows 复制会话 ID before its first message, with the reason it is not available yet.
- 0.4.2 and earlier packages remain available.

Built by GitHub Actions from the public source; signed with BC Agents' own fixed certificate and not notarized. The build source is recorded in BUILD-INFO.json inside the package. Upgrading from 0.4.1 or 0.4.2 keeps the Computer Use permissions.

## 0.4.2 preview · November 22, 2026

The download now includes the changes since 0.4.1, with a matching app, CLI and optional Computer Use helper:

- After a restart, a conversation comes back when you open it: BC Agents no longer relaunches every conversation at startup. The one you open (including 项目经理 and 每日分析) resumes its own session; the rest show 已退出, with 恢复会话 on hover and in the right-click menu.
- Waiting for you: opening one conversation in a group no longer clears another conversation's row; only the one that stays in front for a moment counts as seen. The right-click menu gains 标为未读 (a seen reply turns bold and returns to the list) and 置顶 (the task stays first in its project). The tab menu drops 移到下面 and 移到右边; drag the tab instead.
- New conversations: the agent type is a dropdown listing only the agents installed on this Mac (found on your terminal's PATH, including nvm, volta and bun installs); a missing one links to its install page. New tasks offer a permission choice: no approvals (the default) or each agent's own settings.
- Usage: the bottom-left shows a countdown to the next quota reset in whole days and hours, such as 6d6h; expanded, each window's reset sits under the week and 5h columns.
- Appearance: terminal text 10–24 pt and sidebar 80%–150%, with ⌘= ⌘- ⌘0 for the terminal. The menu bar follows the system language.
- Codex: background memory consolidation no longer marks the conversation exited, and Word and other file links keep opening from BC Agents; file titles and wrapped paths open in full screen and split panes.
- New `bca find` command: from a description such as "the screenshot I sent you" or "files I got on WeChat this week", it lists candidates from files dropped into BC Agents, images pasted into Codex, WeChat downloads, Downloads and Spotlight.
- Computer Use reads hidden and minimized windows, keeps window indexes per app, and checks new windows and controls after actions.
- Fixed a conversation showing up in two tasks.
- 0.4.1 and earlier packages remain available.

Built by GitHub Actions from the public source; signed with BC Agents' own fixed certificate and not notarized. The build source is recorded in BUILD-INFO.json inside the package. Upgrading from 0.4.1 keeps the Computer Use permissions.

## 0.4.1 preview · November 21, 2026

- Computer Use permissions survive upgrades: from this release on every download is signed with the same BC Agents certificate, so macOS sees the same app and the Accessibility and Screen Recording access you gave BC Agents Computer Use stays on after later upgrades. Moving from 0.4.0 or earlier to this release needs one last re-grant. The certificate is BC Agents' own, not issued by Apple, so macOS still warns on first launch.
- Click a .docx path in a conversation and choose "Preview in BC Agents" to read its text and tables in a tab; "Open with default app" remains for editing.
- 0.4.0 and earlier packages remain available.

Built by GitHub Actions from the public source; signed with BC Agents' own fixed certificate and not notarized. The build source is recorded in BUILD-INFO.json inside the package.

## 0.4.0 preview · November 21, 2026

The download now includes the changes since 0.3.9, with a matching app, CLI and optional Computer Use helper:

- Waiting for you: the sidebar says what each conversation is waiting for and skips citations, links and paths; it tells examples apart from questions that really await your answer; local questions awaiting a reply show with a question mark. Opening one moves it out of the reminder area, and a new question that comes later reminds you again. Opening one conversation no longer clears the others' notifications. A single-conversation task shows both the task name and the conversation title.
- Many conversations: while one conversation is delivering a message, the other terminals keep accepting input. Right-click a Claude or Codex tab to see the delivery status of its last 30 queued messages and withdraw ones not yet sent; queued messages reach Claude and Codex again.
- After a restart: conversations come back on their own after the Mac restarts, started a little apart; one that quit with an error is tried again; long-running conversations can be picked up again, and background supervision checks their results.
- Progress page: one line per task, and tasks without a goal fold into one line; hand a checklist line to one of the task's conversations; a task's conversations share notes; saving no longer overwrites what a conversation changed meanwhile. Each conversation is told at every start which task it belongs to and where the goal file is; when its work does not fit the goal it follows what you asked and tells you.
- Terminal: a scroll bar on the right of each conversation; in Codex, "back to latest" works after selecting older text and appears once the terminal is connected. Document links, filenames with spaces, broken-up paths and paths in Chinese brackets in Codex terminals open; Office files open in their own app.
- Window: a hanging git no longer freezes the window; edited role instructions are kept; a notice appears when the app and CLI do not match.
- Parallel workspaces: `bca workspace list` shows each workspace's goal and marks the unregistered ones; a squash-merged branch counts as finished.
- The Computer Use helper is now started by macOS itself, so the permission you turn on for BC Agents Computer Use in System Settings is the one that applies. Grant it again once after upgrading from an older package.
- The app, CLI and source now all carry version 0.4.0.
- 0.3.9 and earlier packages remain available.

Built by GitHub Actions from the public source; ad-hoc signed and not notarized. The build source is recorded in BUILD-INFO.json inside the package.

## 0.3.9 preview · November 19, 2026

The download now includes the changes since 0.3.8, with a matching app, CLI and optional Computer Use helper:

- The progress page is one card per task, showing its end goal, current focus and checklist progress. Write it on the card or have one conversation draft it; "tell this task's conversations" sends them the file's location, and conversations added to the task later are told on their own. GOALS.md checklists in project folders are listed separately.
- Sidebar: click a multi-conversation task's row to fold or unfold its conversations; drag the conversations inside a task up or down to reorder them, and the order is kept.
- In full screen the menu bar and title bar strip no longer cover the sidebar head and tab bars, and the window buttons no longer disappear.
- The [architecture notes](ARCHITECTURE.md) (Chinese) now cover queued input and per-task goals.
- 0.3.8 and earlier packages remain available.

Built by GitHub Actions from the public source; ad-hoc signed and not notarized. The build source is recorded in BUILD-INFO.json inside the package.

## 0.3.8 preview · November 18, 2026

The download now includes every change since 0.3.7, with a matching app, CLI and optional Computer Use helper:

- Interface: near-black default theme with more legible secondary text; in light themes the Codex composer is white with dark text. A task's "+" opens a plain terminal.
- Sidebar: drag to reorder project folders and the tasks inside a project; expand or collapse a task's conversations.
- Usage: the bottom-left footer rotates through each quota every four seconds; the expanded panel shows Codex credits, and the Qwen Token Plan quota is included.
- Terminal file links open for encoded Chinese paths, Markdown file labels and long multi-line paths.
- New `bca web` page pool, `bca remote` command line and MCP, filtered background window reads, and parallel agent workspaces with a single merge step.
- 0.3.7 and earlier packages remain available.

The `bca web` runtime ships next to the CLI in `bin/web` and is copied with it (see the install guide in the package).

Built by GitHub Actions from the public source; ad-hoc signed and not notarized. The build source is recorded in BUILD-INFO.json inside the package.

## November 18, 2026

- Background window reads can be filtered by control type, by an element's subtree or by its ancestors, returning only the part needed, so long windows read faster and use less context. See the [computer-use guide](COMPUTER-USE.md). Source update; downloads not rebuilt.

- The sidebar usage footer now includes Qwen: the 30-day percentage used of the Bailian Token Plan (read-only through the installed `bl` client), with today's Qwen Code tokens on hover; the last numbers stay when the quota cannot be read. Source update; downloads not rebuilt.

- New `bca web`: several agents can research at once, each in its own headless page. How many run together is set from free memory and CPU cores; extra tasks queue, and agents release their own task when done. Slow pages and pages whose head resources stall can still be read. See the [web task pool guide](WEB-POOL.md) (Chinese). Source only; download packages were not rebuilt.

## 0.3.7 preview · November 17, 2026

- Public downloads now include PR #25: queued input for existing conversations and batch/receipt-based outcome, verification and stall indicators, with matching app, CLI and script.
- Native-background guidance and strict-mode limits remain unchanged. The 0.3.6 package remains available. See [configuration and usage](AUTOPILOT.md#english).

## November 17, 2026

- The Apple Silicon 0.3.6 preview updates the matching app, CLI and optional Computer Use helper, including merged terminal responsiveness, task progress and session-status changes.
- New Claude, Codex and Kimi sessions receive an explicit native-background capability summary. The guide explains screenshot-only use and the conservative strict-mode limits.

- Current source adds durable queued input for existing Codex/Claude conversations, preserving drafts, approvals and unknown-send boundaries; terminal writes and native acceptance are separate receipts.
- Optional receipt-based batch outcomes appear under the existing Task, with invalid-proof and stall prompts returned to the original controller for adjustment. Running state and completion claims do not satisfy the target. [Configuration](AUTOPILOT.md#english). Matching app/CLI updates are required; existing downloads and local installations are not automatically replaced.

- Added Qwen Code / Bailian Token Plan with model selection, exact-session resume and status hooks. Credentials may come from the environment, a user-managed local file or a compatible vault. [Setup](QWEN.md#english).
- Added the existing local `bca workspace` handoff commands and `bca resume` for exited sessions. Step 5 Preview uses a 500000-token context; both Flash models retain 128000 and output limits remain 8192. These are source updates; existing release packages are unchanged.
- Daily analysis can send the first prompt to a fresh Codex session at its ready welcome composer. An optional scheduler catches up missing dated reports, waits for busy agents, and bounds retries when no report is produced. Login, folder trust, and approvals remain manual. [Setup](DAILY-ANALYSIS.md#english). Source update; existing release packages are unchanged.
- Terminal file links recognize URI-encoded names, Markdown and OSC 8 file labels, spaces and brackets inside quoted or Markdown destinations, and long wrapped paths. File labels use the existing viewer, default-app and Finder menu; web links still open once. This is a source update, not a new download package.

## November 16, 2026

- Raised the Step 5 Preview context window to 500,000 tokens while keeping both Flash models at 128,000. Update the CLI and reload the session to apply it; existing download packages do not update with source changes.
- Added an optional [Chrome bridge](CHROME-BRIDGE.md) with one-time enablement, up to three exact task bindings, background native forms and approved file inputs, page-preserving release and global pause. Existing desktop downloads are unchanged.
- Added StepFun Step Plan model/session entry and exact-session resume; Node/Pi and key setup are required separately.
- Bounded follow-up reports completion/blockers to the original controller, preserving human takeover and unknown-send stops; read-only artifacts and media metadata are supported.
- Remote tasks group sessions and preserve keyboard focus/collapsed state during refresh; remote session creation remains available.
- Managed builds use 8 GiB/3-day defaults and reclaim other inactive caches after failures. The new Apple Silicon preview includes matching app/CLI and the autopilot script; it is not notarized.

## November 15, 2026

Current source adds a pinned daily-analysis session for project progress and blockers. Security, cloud spend and agent usage reports require user-configured sources; scheduling is configured separately. Remote sessions support search, agent status and minimizing without disconnecting. Terminal links avoid duplicate opens from one click. Optional strict background computer use allows reads and accessibility text assignment, rejecting clicks, keystrokes and foreground fallbacks. Existing preview downloads do not include these source updates.

- Added source-only [bounded background follow-up](AUTOPILOT.md#english) for one or two existing Codex sessions, with reviewed goals, authorization and a deadline. Start detached, inspect read-only status or stop the controller. New replies reuse complete unchanged artifacts and expose file I/O/cache metrics. Human takeover and uncertain sends remain halted. No new desktop button; existing preview downloads do not include the script.
- Closed-lid operation responds to power-setting changes and restores its active hold if another power manager clears it. Explicit stop, expiry, thermal and low-battery protection retain priority. Transient reads are retried once; persistent failures still pause safely and keep the latest reason. Failed holds can be retried from the cup menu. See the [power guide](STEAMCUP.md). This source update is not included in existing preview downloads.

## 2026-11-14

- Added `bca browser` using the pinned official Playwright CLI for DOM snapshots, element references, frames, tabs, screenshots and persistent isolated browser profiles. Existing Chrome requires explicit CDP/extension attachment approved by the user. Added installation scripts and `doctor` commands for native Computer Use and the browser runtime. [Browser guide](BROWSER-USE.md).
- Restoring a task removes and persists stale tabs whose agents have moved to another task, fixing cases where two sidebar sessions had three tabs. Pending joins are checked against current ownership so an interrupted later move cannot restore an obsolete tab. New layouts record agent ownership to preserve intentional cross-task views. Cross-task tabs in older layouts without ownership records need to be reopened once.
- Added an Apple Silicon remote preview package with the app, matching CLI and bilingual setup instructions; no Rust/Node compilation is needed on the user Mac.
- Local BC Agents connects to another Mac through your own HTTPS relay. After remote approval, enter existing agent terminals or create a Claude/Codex session in a registered remote project. Connections can be saved and devices revoked; reconnection does not automatically replay input.
- Includes the candidate's closed-lid preferences and sidebar quotas; the meal-ordering bridge has been removed. Not notarized. Target-machine first launch, real agents, cross-country networking, native Chinese input and iPhone still need testing. [Setup and limits](REMOTE-RELAY.md).

## November 13, 2026

- Updated the app icon to the corner-joint mark: two interlocking geometric pieces in white on a dark background.

## November 12, 2026

- Edit and save Markdown in file tabs, with Cmd+S, draft recovery and conflict detection. Drag a tab into the outer third of the content area to split it.
- Closing a tab always offers to hide it while the agent keeps running, or end it. Agents viewed across tasks keep their original task membership.
- The cup menu adds timers and closed-lid operation, with low-battery and thermal pauses and recovery after an unexpected app exit. See the [power guide](STEAMCUP.md).
- An optional local service lets a phone view and reply to existing desktop terminals, with Chinese input and reconnection. Remote access requires a private network you configure. See [setup](REMOTE.md).
- `bca computer guide` documents the shared computer-use entry point. Window selection, native file pickers and focus checks are improved; action readbacks can return changed controls while preserving receipts when the outcome is uncertain. Background operation can still trigger an application's own dialogs.
- Create and restore Antigravity conversations with locally available models and thinking levels. A meal-ordering button can connect to an existing local service; that service and its accounts are not included.

## November 11, 2026

- Computer use now recognizes standalone input windows, activates the selected window by ID or index, and restores the previous focused window after a temporary foreground read. An opt-in Finder/Safari task check is included.

- Antigravity quota monitoring uses the signed-in `agy` CLI (1.1.11+) and its [official `/usage` report](https://antigravity.google/docs/cli/commands/usage/). The footer shows used weekly and five-hour quotas for Gemini and Claude/GPT separately, with reset times and a five-minute refresh interval. Failed refreshes are marked stale or unavailable; BC Agents does not store account credentials.

- Independent macOS computer use through `bca computer`: inspect windows, capture screenshots, click, type, scroll and drag without running Orca. Grant permissions to BC Agents' own helper; see the [setup and command guide](COMPUTER-USE.md).
- Filter controls by text, limit output, wait for visible text, and check file path conditions. An explicit foreground fallback briefly reads the window and restores the previous app. A changed control value does not prove that a file operation completed.
- Choose an agent for the project manager, inspect conversation status and relay messages through local commands. Search active conversations, hide the sidebar and split panes vertically.
- A bottom bar shows usage and process memory, with controls to keep the system or display awake. File tabs support HTML and audio/video previews.

Finder standalone rename editors can now be observed, edited and committed; verify the resulting file paths. Background browser reads may return only toolbars; wait for specific body text. There is no browser DOM channel yet.

## 中文

[回到 BC Agents](../README.zh-CN.md)

### 0.4.15 预发布 · 2026-12-01

- 没有 Node.js 也能装 Agent：在没装 Node 的 Mac 上点 Codex、Gemini CLI、Qwen Code、CodeBuddy、opencode 或 Pi 的「安装」，BC Agents 先从 nodejs.org 下载官方 LTS 版 Node.js（核对校验值）放进 `~/.bca/runtime`，再用它装 Agent。不用管理员密码，不动系统、Homebrew 和你的 npm 设置；你自己装的 Node 和 Agent 仍然优先。StepFun 也有了「安装」按钮。「准备情况」显示它的版本，可更新、移除；命令行是 `bca node install|update|remove|status`。
- 语言可以自己选：菜单「BC Agents → 语言」和「外观…」里有「跟随 Mac / English / 中文」，选一次，窗口、菜单、通知、`bca` 命令行、新对话收到的说明和远程入口都用它。窗口、菜单和通知在 BC Agents 重启后换语言（面板里可以直接重启，Agent 对话不受影响）；正在运行的远程入口重启后才换。
- 内存看得见：进程监控、侧栏悬停和 `bca status` 都显示每个对话占的内存（连同它开的 node、MCP 服务、浏览器等；`--json` 里是 `memory`）。本机内存紧张时右下角的内存变色，并在 macOS 弹「应用程序内存不足」之前发一条通知，列出最占内存的三个对话，点它打开进程监控。
- 第一屏更简单：只默认勾上最近改过的 1 个项目（原来是 5 个），点「开始」只开一个任务、一个 Agent，不会让 Agent 自己的首次设置重复 5 遍。没找到项目或查找没找完时会说明，并说下一步；「开始」灰着时旁边写原因；查找受保护文件夹的按钮写出它会找的每一个。
- 还没打开过 App 时，`bca` 命令行也说这台 Mac 的语言（先看终端的语言环境，再看 Mac 的首选语言）。`bca new <Agent>` 先检查 Agent 的命令：没装时直接说哪个命令没找到、怎么装，不再开出一个马上退出的对话。`bca status` 也列出终端工作台里的对话，`bca agents` 的表格跟着语言走。
- GitHub 上的 README、安装说明和远程中继说明默认打开英文版（中文版是 `README.zh-CN.md`、`docs/INSTALL.zh-CN.md` 和 `docs/REMOTE-RELAY.zh-CN.md`）。网站照旧：`/` 是中文，`/en/` 是英文；两种语言的网站和 README、安装说明一样，快速开始都缩成四步。
- 在文件时间精度较粗的文件系统上，收件箱刚查过就排进来的消息会在下一次轮询送达，不再等一分钟后的复查。
- 0.4.4 及之后的版本可以在 App 里直接更新到这一版。从 0.4.7 起签名相同，授权全部保留；从 0.4.4–0.4.6 更新过来时，Computer Use 助手要在「系统设置 → 隐私与安全性」里重新打开「辅助功能」和「屏幕录制」，macOS 也可能再问一次桌面等文件夹的访问；反复弹出时见 [macOS 权限说明](MACOS-PERMISSIONS.md)。

本包由 GitHub 云端从公开源码构建，用 Apple 开发者证书签名并经 Apple 公证；构建来源见包内 BUILD-INFO.json。

### 0.4.14 预发布 · 2026-12-01

0.4.13 没有单独发布，这一版也包含它的全部改动（更多命令是英文、排队的长消息存成文件、`bca remote` 用 App 自带的远程入口，详见 0.4.13 的说明）。

- 先知道这两点：`bca web` 的任务页不再能打开本机和内网地址（回环、私网、云元数据等；重定向、页面里的请求和解析到内网的域名同样被拦），确实要打开本机页面时，在启动 `bca web serve` 时用 `BCA_WEB_ALLOW_LOCAL` 或 `--allow-local` 写明放行的主机或「主机:端口」（[示例](WEB-POOL.md#本机与内网地址)）；两者只在服务启动时读取，给 `open` 加参数或服务启动后再设环境变量，不会改变正在运行的服务。权限设置损坏、读不出来或值不认识时，Agent 改为按它们自己的方式请你确认，不再按免确认启动。
- `bca remote` 也跟着语言走：帮助、提示、报错，以及它给管理页、手机页和 App 的提示，按设置里选的语言（settings.json 的 `language`），没选时按 App 记下的 Mac 系统语言显示，英文 Mac 上不再是中文；`--json` 等数据不变。正在运行的远程入口保持启动时的语言，重启它才会跟上。`bca remote link` 显示实际的管理页端口。在普通终端里直接运行 `bca`（没设 `BCA_HOME`）没选语言时，也按 App 记下的系统语言。
- 远程连接更稳：一台卡住的设备不再拖住同一台 Mac 的其他设备，Mac 睡眠或换网络后马上接回，掉线的设备立即让出名额；`bca remote serve` 和中继收到 SIGTERM 时正常退出。
- App 更顺：终端狂刷输出时不再越吃越多内存、拖卡窗口；新建对话、读大文件、查用量改在后台做；子进程超时会被结束回收，不再卡住或留下僵尸进程。
- 文件更安全：名为 .md 的符号链接指向非 Markdown 文件时，编辑器拒绝保存（指向另一个 Markdown 文件的照常写入目标）；同一个运行中的 BC Agents 里，基于同一原文的两次修改只保存一次，另一次提示文件已被修改（分开运行的两个 BC Agents 仍可能都显示保存成功）；崩溃留下的临时文件不再让保存失败；拖入的文件上限 100 MB；对话记录、设置和配置都整份写入。
- 预览网页更安全：在 BC Agents 里打开的 HTML 仍能跑自己的脚本和样式，但读不到电脑上的其他文件，也碰不到 BC Agents 窗口；用脚本读取同目录数据文件的页面可能显示不全，请用默认程序打开。后台终端不能再借 OSC 52 改写剪贴板。
- 名字里带引号、`$`、`;` 的文件夹或对话不会再截断或执行命令；对话名统一检查，文件夹名只差 `.` 和 `_` 的两个对话不再共用一个 tmux 会话。这两项要 App 和命令行一起更新：在终端里另装过 `bca` 的，请也换成新包里的。
- `bca ask` 不会再读到写了一半的答复，也不会弄丢恰好在超时前后送来的答复。`bca web` 的网页任务池并发打开不再超额，卡住的页面按时失败、断开后会重连。
- 合盖模式首次授权时，管理员脚本直接交给系统授权窗口，不再先写到可被改动的文件里。应用内更新源不会再被退回旧版本。
- 0.4.4 及之后的版本可以在 App 里直接更新到这一版。从 0.4.7 起签名相同，授权全部保留；从 0.4.4–0.4.6 更新过来时，Computer Use 助手要在「系统设置 → 隐私与安全性」里重新打开「辅助功能」和「屏幕录制」，macOS 也可能再问一次桌面等文件夹的访问；反复弹出时见 [macOS 权限说明](MACOS-PERMISSIONS.md)。

本包由 GitHub 云端从公开源码构建，用 Apple 开发者证书签名并经 Apple 公证；构建来源见包内 BUILD-INFO.json。

### 0.4.13 预发布 · 2026-11-30

- 英文系统的 Mac 上，更多命令是英文了：`bca help`，以及 `new`、`act` 和终端工作台（侧栏、菜单、标签）、`find`、`computer`、`browser`、`web`（包括它的网页任务池，每个请求按调用方的语言回复）、`workspace` 的用法、报错和给 Agent 的指南。`bca remote` 从 0.4.14 起也是英文。BC Agents 用来识别屏幕内容和 App 读取的文字保持不变。
- 排队发给对话的长消息会存成文件，输入框里只放一行指向它的说明；这行说明在中英文下都保证够短，消息编号很长时文件名也会缩短，不会覆盖别的消息。
- `bca remote …` 直接用 App 自带的远程入口（包括它的网页），不用再从源码安装；通过链接调用的 `bca` 也能找到所在的 App。
- 0.4.4 及之后的版本可以在 App 里直接更新到这一版。从 0.4.7 起签名相同，授权全部保留；从 0.4.4–0.4.6 更新过来时，Computer Use 助手要在「系统设置 → 隐私与安全性」里重新打开「辅助功能」和「屏幕录制」，macOS 也可能再问一次桌面等文件夹的访问；反复弹出时见 [macOS 权限说明](MACOS-PERMISSIONS.md)。

本包由 GitHub 云端从公开源码构建，用 Apple 开发者证书签名并经 Apple 公证；构建来源见包内 BUILD-INFO.json。

### 0.4.12 预发布 · 2026-11-30

- 在 BC Agents 里让一个 Agent 用 `bca new` 开的新对话，现在和 App 里新建的一样有自己的会话，App 能直接打开。以前它被放进终端工作台的窗口里，App 报「can't find session」或「会话还未接回」，对话看着像没在工作；已经这样的 Agent 对话，打开时会自动接回。终端工作台里旧的纯终端标签（系统自带的 shell）BC Agents 认不出身份，不会自动搬，提示会说怎么在工作台里继续用它。
- 打不开对话时的提示会说明是哪个对话、该怎么办，并跟随菜单语言；几条提示各自显示，可以单独关掉，不再互相覆盖。
- 左侧栏可以调宽窄：拖它的右边缘，松手后记住；双击边缘恢复默认宽度。窗口窄时侧栏会让出终端分屏需要的宽度。「外观…」里也多了「侧栏宽度」，侧栏字号还可以用 ⌥⌘= / ⌥⌘- / ⌥⌘0（菜单「显示」里有）。
- 在英文系统的 Mac 上，BC Agents 命令行和它给 Agent 的说明也是英文了：新对话收到的说明、`bca status`、`tell`、`ask`、`reply`、`read` 的输出和转发前缀。settings.json 里写 `"language": "zh"` 或 `"en"` 可以自己指定。
- 刚开、还没人输入过的 Codex 对话（Codex 0.171 起的新欢迎画面）显示为「空闲」，能收到 `bca tell`、`bca ask` 和第一条排队消息。
- tmux 重启后，新对话不会占用旧对话的记录；关闭对话时若无法确认窗格状态，BC Agents 会保留记录并提示错误。
- 桌面版可以关闭旧工作台里已退出的对话；两条记录指向同一个窗格时，BC Agents 会保护仍在运行的对话。
- 同时开几个 Claude 对话时偶尔有一个启动失败（「claude-hooks.json is not valid JSON」），已修好。
- 同一台远程 Mac 在两个中继上都留有连接时，命令行会列明两个中继和保存名称，提示按名称连接。
- 0.4.4 及之后的版本可以在 App 里直接更新到这一版。从 0.4.7 起签名相同，授权全部保留；从 0.4.4–0.4.6 更新过来时，Computer Use 助手要在「系统设置 → 隐私与安全性」里重新打开「辅助功能」和「屏幕录制」，macOS 也可能再问一次桌面等文件夹的访问；反复弹出时见 [macOS 权限说明](MACOS-PERMISSIONS.md)。

本包由 GitHub 云端从公开源码构建，用 Apple 开发者证书签名并经 Apple 公证；构建来源见包内 BUILD-INFO.json。

### 0.4.11 预发布 · 2026-11-30

- 窗口最左侧新增一条窄工具栏，放着侧栏开关、搜索对话和更新；对话列表收起时它也一直在。
- 更新卡片在工具栏的更新图标旁打开，随时可以点「收起」：有新版提示时、下载中、已是最新时都行。下载照常继续，再点更新图标就能看到同一张卡片和实时进度；安装失败时仍会出现重试。
- 新建对话时选 Claude 的长上下文模型（如「Opus 1M」）不再报「model "opus[1m]" is not a model id」，可以正常开出对话。
- 对话记录更可靠：tmux 偶尔一次查询失败时，不再把还在运行的对话当成已退出；同时新建两个对话也不会抢到同一个名字。
- 0.4.4 及之后的版本可以在 App 里直接更新到这一版。0.4.7 及之后版本的 macOS 授权会保留。从 0.4.4–0.4.6 升级时，macOS 可能要求重新授予文件夹访问、辅助功能和屏幕录制权限。详见 [跨版本的 macOS 授权](MACOS-PERMISSIONS.md)。

本包由 GitHub 云端从公开源码构建，用 Apple 开发者证书签名并经 Apple 公证；构建来源见包内 BUILD-INFO.json。

### 0.4.10 预发布 · 2026-11-30

- 下载更新时卡片可以收起：「以后」变成「隐藏」，点了下载照常进行；右下角的更新图标保持蓝色，点它（或菜单「检查更新…」）就能再看到进度。
- 0.4.4 及之后的版本可以在 App 里直接更新到这一版；与 0.4.7 起的版本签名相同，授权全部保留。

本包由 GitHub 云端从公开源码构建，用 Apple 开发者证书签名并经 Apple 公证；构建来源见包内 BUILD-INFO.json。

### 0.4.9 预发布 · 2026-11-30

- 窗口右下角加了更新图标：点它检查更新；有新版时图标变蓝并带一个小圆点，点「以后」关掉卡片后，再点图标就能重新打开。
- 换签名后的那条侧栏提示改用普通文字颜色，按钮单独一行，不再像报错。
- 0.4.4 及之后的版本可以在 App 里直接更新到这一版；与 0.4.7、0.4.8 签名相同，授权全部保留。

本包由 GitHub 云端从公开源码构建，用 Apple 开发者证书签名并经 Apple 公证；构建来源见包内 BUILD-INFO.json。

### 0.4.8 预发布 · 2026-11-30

- 换了签名证书的更新后，不再因旧版留下的后台程序反复弹「访问桌面文件夹」：BC Agents 启动时停掉旧版留下的网页助手和电脑操作组件、重启远程服务；对话若还跑在旧版下，侧栏提示有几个对话，可点「重启对话」（正在进行的工作会停下，点开对话即恢复）或「以后再说」。第一次装上这一版时还不知道旧版用的什么签名，只提示、不自动停；以后同一证书的更新什么都不动。
- 0.4.7 与这一版签名相同，授权全部保留。从 0.4.6 及更早版本升级，请看 0.4.7 的说明。
- 0.4.4 及之后的版本可以在 App 里直接更新到这一版。

本包由 GitHub 云端从公开源码构建，用 Apple 开发者证书签名并经 Apple 公证；构建来源见包内 BUILD-INFO.json。

### 0.4.7 预发布 · 2026-11-29

- 经 Apple 公证：下载包改用 Apple 开发者证书（Developer ID）签名并经 Apple 公证：第一次打开时 macOS 只问一句是否打开，不用再去「隐私与安全性」里放行。签名换了一次，所以从 0.4.6 及更早的版本升级时，macOS 会把电脑操作组件当成新程序：新版第一次打开时 BC Agents 会提示一次，请在「系统设置 → 隐私与安全性」里给 BC Agents Computer Use 重新打开「辅助功能」和「屏幕录制」（旧的那一项可以先用“−”删掉）；BC Agents 访问「桌面」「文稿」等文件夹的授权也可能再问一次。只需这一次，以后各版签名相同，授权保留；应用内更新照常可用。如果点了「允许」仍反复询问「桌面」等文件夹，是旧版拉起的后台程序还在用旧签名：退出 BC Agents、重启一次 Mac 即可，对话点开会接着原来的会话（详见[跨版本的 macOS 授权](MACOS-PERMISSIONS.md)）。
- 打开没有默认程序的文件（如 .csr、.pem、.log）时，文本文件用默认文本编辑器打开，其他文件在访达里显示，不再报错。
- 0.4.4 及之后的版本可以在 App 里直接更新到这一版。

本包由 GitHub 云端从公开源码构建，用 Apple 开发者证书签名并经 Apple 公证；构建来源见包内 BUILD-INFO.json。

### 0.4.6 预发布 · 2026-11-28

- 英文系统上整个窗口都显示英文：侧栏、状态、标签、右键菜单、终端面板、用量、通知和更新卡片。中文系统不变。
- 更新卡片里的说明分段、分条显示。
- 一键安装 Agent 更可靠：npm 的全局目录不能写（用 nodejs.org 安装包装的 Node）时，改装到 `~/.npm-global`，不用管理员密码；opencode、Factory Droid、Crush 在新版 npm 下也能装上真正的程序；安装没成功时显示「没装完，见标签页」，可以再装一次，不会一直停在「进行中…」。
- 0.4.4 及之后的版本可以在 App 里直接更新到这一版。

本包由 GitHub 云端从公开源码构建，用 BC Agents 自己的固定证书签名、未公证；构建来源见包内 BUILD-INFO.json。

### 0.4.5 预发布 · 2026-11-28

新 Mac 上开箱即用：

- 不用先装 tmux：BC Agents.app 自带一份，没装 tmux 时就用它；已经在用自己 tmux 的照旧。
- 缺 Agent 时点「安装」：官方安装命令在 BC Agents 的终端标签里运行，装好后自动出现在列表里；需要 Node.js 的 Agent 会先说明，Claude Code 不需要 Node，排在最前。没登录的 Agent 点「登录」。
- 「准备情况」多了浏览器、电脑操作和通知三行，每行一个按钮。
- `bca browser` 第一次用时自己装好运行时（需要 Node.js 20+），`bca computer` 第一次用时装好 App 自带的辅助程序，再由你授权；都不再需要 BC Agents 源码。
- 0.4.4 可以在 App 里直接更新到这一版（BC Agents →「检查更新…」）。

本包由 GitHub 云端从公开源码构建，用 BC Agents 自己的固定证书签名、未公证；构建来源见包内 BUILD-INFO.json。

### 0.4.4 预发布 · 2026-11-28

下载包现已包含 0.4.3 之后的改动，App、CLI 和可选电脑操作组件配套提供：

- 应用内更新：从这一版起 BC Agents 能在 App 里更新自己。菜单 BC Agents →「检查更新…」，打开后每天也会悄悄查一次；有新版时右下角出现一张卡片，点「更新并重启」就下载、核对签名、替换并重新打开，Agent 对话在 tmux 里继续运行。App 自带的命令行和已装的电脑操作组件一起更新。0.4.3 及更早的版本要最后手动下载一次。
- 只装 App 就能用：App 自带同版命令行，对话状态、提醒和项目经理不用另装 `bca`；只有在终端里用 `bca` 时才需要另装。
- 第一次打开是一屏引导：自动找出这台 Mac 上的 Agent 和常用代码文件夹里的项目，勾选后点「开始」，每个项目建一个任务并打开第一条对话。缺 tmux 或 Agent 时列出安装命令，以后在 BC Agents 菜单的「准备情况…」里再看。修好新装后选不了文件夹、建不了任务的问题；空白页可以「添加项目」。引导、新建任务窗口和空白页在英文系统上显示英文。
- 权限：全新安装在第一次开对话前问一次（引导里就是「免确认」开关），默认「按 Agent 自己的设置」；从旧版升级的保持原来的设置。Antigravity 只在 BC Agents 以免确认启动它时才自动放行工具调用。
- 更多 Agent：装了 Aider、Goose、Amp、Cursor CLI、Factory Droid、GitHub Copilot CLI 或 Crush 就会出现在新建列表（侧栏只显示在运行）；自己的 CLI 可以写进 `~/.bca/app/agents.json`；`bca agents` 列出每个 Agent 在哪、是否登录、怎么回报状态。修好新建任务里选不了 Agent 的下拉框。
- Agent 启动几秒就退出时（没装、没登录、Node.js 太旧），面板说明原因，给出可复制的安装或登录命令和最后几行输出；「重试」按原来的方式重新启动。
- 「在等你」按急的程度排：先是等批准的，再是在问你的，最后是做完了的；每行一句话说它要什么（如「要运行：git push」）。子 agent 的批准不再漏掉，⌘J 和 `bca jump` 先跳到最急的那个。
- 菜单「文件 › 打开文件…」（⌘O）可以在 BC Agents 里打开任意文件；Word 预览加上 DOC、RTF、ODT，看不了的文件提示用默认程序打开。
- 侧栏：新选的文件夹马上出现在侧栏；把对话拖到还没有任务的文件夹就在那里建任务，文件夹右边的 × 把它从侧栏拿掉（磁盘上的文件不动）。「我的 Bot」可以加入动物伙伴，或随机挑一只。用量面板只显示装了的 CLI，暂无数据的收起来；Claude 额度优先显示定时查询的结果。
- 浏览器和电脑操作不再打扰你：`bca browser open` 默认不弹窗口（要看时加 `--show`）；`bca computer` 要用前台或剪贴板时，等你停手再做（最多等 90 秒），做完还原原来的应用、窗口和鼠标位置；能按控件输入文字并回读确认。`bca web` 页面重载后不会写进换掉的控件。
- Codex 回复里一个标题对应多个文件时，路径含编码中文的文件也能列出。
- 0.4.3 及更早的包继续保留。

本包由 GitHub 云端从公开源码构建，用 BC Agents 自己的固定证书签名、未公证；构建来源见包内 BUILD-INFO.json。从 0.4.1 及之后的版本升级不用重新授权电脑操作。

### 0.4.3 预发布 · 2026-11-23

下载包现已包含 0.4.2 之后的改动，App、CLI 和可选电脑操作组件配套提供：

- 对话之间能问能答：`bca ask <对话> <问题>` 等对方用 `bca reply` 回答（默认等 100 秒，晚到的回答会连同问题排进提问的对话）。`bca tell` 发给 Claude、Codex 对话时也走同一个排队：等输入框空了再发，不覆盖草稿。很长或多行的消息存成文件，输入框里只放一行路径，不再卡在输入框里。
- 新 Agent：opencode 和 Pi 成为正式支持的 Agent，侧栏能显示运行、等你确认、提问和结束；装了 Gemini CLI 也会出现在新建列表里（暂不显示状态）。
- 侧栏对话的右键菜单和标签页的一样，侧栏里也能直接改名；去掉「用回话题名」和「消息送达状态」（`bca inbox` 仍可查看送达）。
- 新建任务：项目改成下拉框，同名文件夹带上路径；窗口矮时「建立」按钮固定在底部，不会被挤出窗口。
- 终端：Codex 回复里一个标题对应多个文件时，点开弹出 BC Agents 的文件菜单，不再由 Codex 打开失败；修复快速改窗口大小后同一行画两遍。
- 关了颜色（NO_COLOR）的 Claude 也能正确送达排队消息，不再把它的建议当成草稿。
- 电池供电合盖继续运行时，接着的外接屏幕会被重新唤醒。
- `bca new --help` 等命令打印用法，不再开出一个叫 help 的空任务；Antigravity 对话在发出第一条消息前，「复制会话 ID」也会显示并说明原因。
- 0.4.2 及更早的包继续保留。

本包由 GitHub 云端从公开源码构建，用 BC Agents 自己的固定证书签名、未公证；构建来源见包内 BUILD-INFO.json。从 0.4.1 或 0.4.2 升级不用重新授权电脑操作。

### 0.4.2 预发布 · 2026-11-22

下载包现已包含 0.4.1 之后的改动，App、CLI 和可选电脑操作组件配套提供：

- 重启以后改为点开才恢复：BC Agents 启动时不再一次把所有对话拉起来，点开哪个对话（包括项目经理、每日分析），哪个接回原来的会话；没点开的显示「已退出」，悬停或右键可看到「恢复会话」。
- 「在等你」：打开同组里的一个对话，不会再把另一个在等你的对话一起消掉，只有在眼前停留一会儿的才算看过。右键菜单新增「标为未读」，看过的回复重新加粗、回到「在等你」；新增「置顶」，任务固定排在本项目最上面。对话标签的右键菜单去掉「移到下面」「移到右边」，直接拖动标签即可。
- 新建对话：类型改成下拉框，只列出这台 Mac 上真正装了的 Agent（按终端的 PATH 找，nvm、volta、bun 装的也算），没装的点名字打开安装说明。新建任务时可选权限：默认免确认，或改用各 Agent 自己的设置。
- 用量：左下角显示下一次额度重置的倒计时，按整天整小时往下取，例如「6d6h」；展开后每个周期的重置时间排在「周」「5h」两列下面。
- 外观：终端字号 10–24、侧栏 80%–150% 可调，终端也能用 ⌘= ⌘- ⌘0。菜单栏跟随系统语言。
- Codex：后台整理记忆时不再把对话误标成已退出，Word 等文件链接照常从 BC Agents 打开；全屏和分屏里的文件标题、分行路径都能点开。
- 新命令 `bca find`：按“我发你的那张截图”“微信里这周收到的文件”这类描述，列出拖进 BC Agents、贴进 Codex、微信收到、下载文件夹和 Spotlight 里的候选文件。
- 电脑操作：能读隐藏和最小化的窗口，窗口序号按应用区分，动作后核对新窗口和控件状态。
- 修复同一个对话同时出现在两个任务里的问题。
- 0.4.1 及更早的包继续保留。

本包由 GitHub 云端从公开源码构建，用 BC Agents 自己的固定证书签名、未公证；构建来源见包内 BUILD-INFO.json。从 0.4.1 升级不用重新授权电脑操作。

### 0.4.1 预发布 · 2026-11-21

- 电脑操作的授权在升级后保留：下载包从这一版起都用同一张 BC Agents 证书签名，macOS 认得是同一个程序，给 BC Agents Computer Use 打开的辅助功能和屏幕录制，之后升级不用再开。从 0.4.0 或更早升到这一版还要再授权最后一次。证书是 BC Agents 自己的，不是 Apple 颁发的，首次打开仍会看到 macOS 的提示。
- 点对话里的 .docx 路径，选「在 BC Agents 中预览」可在标签页里读正文和表格；要编辑原件选「用默认程序打开」。
- 0.4.0 及更早的包继续保留。

本包由 GitHub 云端从公开源码构建，用 BC Agents 自己的固定证书签名、未公证；构建来源见包内 BUILD-INFO.json。

### 0.4.0 预发布 · 2026-11-21

下载包现已包含 0.3.9 之后的改动，App、CLI 和可选电脑操作组件配套提供：

- 「在等你」：侧栏写出每个会话在等什么，跳过引用、链接和路径；把举例和真正等你回答的问题分开；本地待答的问题带问号显示；点开后移出提醒区，之后再出现的新问题会重新提醒。打开一个会话不再清掉其他会话的通知。单会话的任务同时显示任务名和会话标题。
- 多会话：一个会话正在投递消息时，其他终端照常能输入。右键 Claude 或 Codex 标签可查看最近 30 条排队消息的送达状态，也能撤回还没发出的；排队消息重新能送达 Claude 和 Codex。
- 重启以后：Mac 重启后会话自己回来，彼此错开启动；出错退出的会话会再试一次；长时间运行的会话可以接回，后台托管会核对结果。
- 进度页：每个任务一行，没写终点的任务收成一行；可以把清单里的一行交给任务里的某个会话；同一任务的会话共用一份记录；保存时不会覆盖会话同时改过的内容。会话每次启动都会被告知它属于哪个任务、终点文件在哪；手上的事和终点对不上时，照你当前说的做并告诉你。
- 终端：每个会话右侧有滚动条；Codex 选中旧文本后仍能一键回到最新，这个按钮在终端连上后才出现。Codex 终端里的文档链接、带空格的文件名、被折断的路径和中文括号里的路径都能点开；Office 文件用各自的应用打开。
- 窗口：git 卡住时窗口不再冻住；改过的角色说明会保留；App 和 CLI 版本对不上时会提示。
- 并行工作区：`bca workspace list` 列出每个工作区的目标，并标出没登记的；用 squash 合并的分支算作已完成。
- 电脑操作组件改由系统直接启动，你在系统设置里为 BC Agents Computer Use 打开的权限就是实际生效的那份。从旧包升级后需要重新授权一次。
- App、CLI 和源码里的版本号统一为 0.4.0。
- 0.3.9 及更早的包继续保留。

本包由 GitHub 云端从公开源码构建，临时签名、未公证；构建来源见包内 BUILD-INFO.json。

### 0.3.9 预发布 · 2026-11-19

下载包现已包含 0.3.8 之后的改动，App、CLI 和可选电脑操作组件配套提供：

- 进度页按任务分：每个任务一张卡，写着终点（做完是什么样）、重点（现在最该推的一件）和清单进度。可以在卡上自己写，也可以让一个会话起草；点「告诉这个任务的会话」后，它们会收到这份文件的位置，之后新加进任务的会话会自动被告知。项目目录里的 GOALS.md 清单另列一栏。
- 侧栏：点多会话任务那一行就能展开或收起它的会话；同一个任务里的会话可以上下拖动调整顺序，顺序会记住。
- 全屏时菜单栏和标题栏那条横带不再盖住侧栏顶部和标签栏，红绿灯按钮也不会再消失。
- [架构说明](ARCHITECTURE.md)补上了排队消息和任务终点两节。
- 0.3.8 及更早的包继续保留。

本包由 GitHub 云端从公开源码构建，临时签名、未公证；构建来源见包内 BUILD-INFO.json。

### 0.3.8 预发布 · 2026-11-18

下载包现已包含 0.3.7 之后的全部改动，App、CLI 和可选电脑操作组件配套提供：

- 界面：默认墨黑主题，侧栏和弹窗的辅助文字更清楚；浅色主题下 Codex 输入区为白底深字。任务的「＋」可直接打开普通终端。
- 侧栏：项目文件夹和同一项目里的任务都可拖动排序；会话多的任务可单独展开或收起。
- 用量：左下角每四秒轮到下一项额度，不再被一项占住；展开可看 Codex credits，新增 Qwen Token Plan 额度。
- 终端里的中文路径、Markdown 文件标签和多行长路径都能点开。
- 新增 `bca web` 网页任务池、`bca remote` 远程命令行与 MCP、后台读窗口按控件筛选，以及多个 Agent 各开工作区并行改动后一步合并。
- 0.3.7 及更早的包继续保留。

`bca web` 的运行文件随 CLI 放在 `bin/web`，安装时一起复制（见包内安装说明）。

本包由 GitHub 云端从公开源码构建，临时签名、未公证；构建来源见包内 BUILD-INFO.json。

### 2026-11-18

- 后台读取窗口时可按控件类型、某个元素的子树或其上级筛选，只返回需要的那部分，长窗口读起来更快、更省上下文。用法见[电脑操作说明](COMPUTER-USE.md)。源码更新，下载包未重发。

- 侧栏底部用量行加入 Qwen：显示百炼 Token Plan 30 天额度的已用百分比（通过已安装的 `bl` 命令只读查询），悬停可看今天 Qwen Code 用掉的 token；查不到时保留上次的数字。源码更新，下载包未重发。

- 终端文件链接支持 URI 编码中文路径、Markdown／OSC 8 文件标签、引号或 Markdown 内的空格与括号，以及多行长路径；文件标签使用原有查看／默认程序／Finder 菜单，网页仍只打开一次。这是源码更新，既有下载包未包含。

- 新增 `bca web`：几个 Agent 可同时在各自独立的无界面网页里查资料，同时开几个按本机空闲内存自动决定，满了排队，查完自己释放；加载慢或头部资源卡住的页面也能读到正文。用法见[网页任务池](WEB-POOL.md)。源码更新，下载包未重发。

### 0.3.7 预发布 · 2026-11-17

- 公开下载包现已包含 PR #25：原会话输入排队，以及按批次和回执显示成果、待核与停滞提示；App、CLI 和脚本配套提供。
- 保留后台窗口能力说明和严格模式限制；0.3.6 旧包继续保留。配置和用法见[后台托管说明](AUTOPILOT.md)。

### 2026-11-17

- Apple Silicon 0.3.6 预发布更新配套 App、CLI 与可选电脑操作组件，包含已合并的终端切换／输入响应、任务进度和会话状态改进。
- 新建 Claude、Codex、Kimi 会话直接获知 BC Agents 自带后台窗口操作；指南说明后台截图用法及严格模式的保守限制。

- 当前源码支持给原有 Codex/Claude 会话追加持久输入，保留草稿、批准和未知发送边界，并区分写入终端与原生接收。
- 可选按回执记录本轮实际成果，在原任务下显示数量、成果待核和停滞提示；停滞会交回原总控调整，不把运行或完成自述当作达标。[配置说明](AUTOPILOT.md)。需配套更新 App/CLI；既有下载包和本机安装未随源码自动更新。

- 新增 Qwen Code / 百炼 Token Plan 入口，包含模型选择、会话恢复和状态回传；支持环境变量、本人准备的本地密钥文件或兼容密钥库。[设置](QWEN.md)。
- 补齐 `bca workspace` 工作区接续与 `bca resume` 退出会话恢复命令。Step 5 Preview 上下文为500000，两个 Flash 仍为128000，输出上限8192。以上为源码更新，既有下载包尚未更新。
- 每日分析可向已就绪的新 Codex 会话发送第一条指令；新增可选定时脚本，按缺失日期逐天补跑，忙时等待、未产出时有限重试。登录、目录信任和批准仍由本人处理。[配置方法](DAILY-ANALYSIS.md)。源码更新，现有下载包尚未包含。

### 2026-11-16

- Step 5 Preview 的上下文窗口提高到 50 万 token，两个 Flash 模型保持 12.8 万；更新 CLI 并重新载入会话后生效。现有安装包不会随源码自动更新。
- 新增可选[Chrome连接组件](CHROME-BRIDGE.md)：一次开启后按任务准确接入最多三个页面，支持后台原生表单和批准附件、释放保留页及全局暂停。源码模块单独使用Node入口，既有桌面下载包不随源码更新。
- StepFun Step Plan 独立模型和会话入口，支持退出后继续准确会话；另需 Node/Pi 和密钥设置。
- 后台托管受阻或完成时回访原总控；补齐人工接手保护、未知通知阻断、只读产物和图片元数据支持。
- 远程会话按 Task 分组，自动刷新保留焦点及收起状态；保留远程新建会话。
- 构建缓存采用8 GiB/3天默认值，失败构建也回收其他闲置缓存。新 Apple Silicon 预发布包含匹配 App/CLI 及托管脚本；未公证。

### 2026-11-15

- 新增每日分析常驻入口，公开版按手动请求汇总项目推进与阻碍；安全、云机和用量来源及定时任务需自行配置。远程会话可搜索并收起保留连接，终端链接避免重复打开；电脑操作新增严格后台模式。既有下载包未包含这些源码增量。

- 源码新增[轻量后台托管](AUTOPILOT.md)：按已审阅目标与截止时间跟进一至两个现有 Codex 会话，支持后台启动、只读查看和停止。新回复复用未变交付文件的完整内容，状态可查看实际文件读取与缓存次数；人工接手和未知发送会保留停止。未增加桌面按钮，既有预发布下载包未包含此脚本。
- 合盖运行被其他电源管理程序覆盖时，会响应系统设置变化并恢复本次保持；主动结束、定时到点、过热与低电保护继续生效。短暂读取失败会复核，持续异常仍安全暂停并保留原因；杯子菜单支持直接重试。[使用说明](STEAMCUP.md)。这是源码更新，既有预发布下载包尚未包含本次修复。

### 2026-11-14

- 新增 `bca browser`：固定版本的官方 Playwright CLI，支持 DOM 快照、元素引用、iframe、标签页、截图和专用浏览器登录状态保留；已有 Chrome 通过本人授权的 CDP 或扩展显式连接。新增 Computer Use 安装脚本和 `doctor`，分别检查原生辅助程序及浏览器运行时。[浏览器使用说明](BROWSER-USE.md)。
- 恢复任务布局时清理已移到其他任务的旧会话标签，并立即保存修复结果，解决侧栏有 2 个会话、标签栏却有 3 个的问题。归属再次变化时，旧的待加入记录不会重新带回已移走的会话。新保存的布局记录会话归属，保留主动打开的跨任务视图；旧布局没有归属记录的跨任务标签需重新打开。
- 提供 Apple Silicon 远程预发布下载包，包含 App、匹配的 CLI 和中英安装说明，无需在使用端编译。
- 本地 BC Agents 可经本人配置的 HTTPS 中继连接另一台 Mac，经远端批准后进入已有 Agent 终端，或选择远端项目和 Claude/Codex 新建会话；支持保存连接、撤销设备及断线不自动重发。
- 合盖偏好和侧栏用量随本次候选同步；点餐桥已移除。预发布包尚未公证；目标 Mac 首次启动、真实 Agent、跨国网络、原生中文与 iPhone 仍待实测。[安装与限制](REMOTE-RELAY.zh-CN.md)。

### 2026-11-13

- 应用图标更新为「方扣」：两个相扣的几何构件，深色底配白色图形。

### 2026-11-12

- Markdown 文件可以直接编辑、保存，支持 ⌘S、草稿恢复及文件冲突提示；拖标签到左右约三分之一处即可分屏。
- 标签点叉每次都可选「收起，继续运行」或「结束」；跨任务查看的会话仍留在原任务。
- 杯子菜单提供正常睡眠、保持运行、屏幕常亮、定时和合盖运行；包含低电量、过热暂停及异常退出恢复。[使用说明](STEAMCUP.md)。
- 手机网页可查看并回复电脑上已有的终端，支持中文输入和断线重连。可选本机服务需要单独安装，外网连接需配置私有网络。[安装说明](REMOTE.md)。
- 电脑操作新增 `bca computer guide`，改进多窗口、系统选文件框和焦点检查；操作后可只返回变化的控件，动作结果不确定时保留回执。默认后台仍可能弹出应用自己的窗口。
- 新建任务支持 Antigravity；可选本机账号的模型和思考档位，并恢复原对话。点餐按钮可连接已有的本机点餐服务；本仓库不包含点餐服务及账号。

### 2026-11-11

- 电脑操作支持独立小输入窗口；按窗口 ID 或索引切换时会激活指定目标，临时前台读取后恢复原焦点窗口。附带可手动运行的 Finder/Safari 真实任务检查。

- Antigravity 额度监测：通过当前已登录的 `agy`（1.1.11+）读取[官方 `/usage` 报告](https://antigravity.google/docs/cli/commands/usage/)，底栏分 Gemini 与 Claude/GPT 显示已用周额度、5小时额度和重置时间，每5分钟刷新；失败会标明旧数据或不可用。无需 BC Agents 保存账号凭据。

- 独立的 macOS 电脑操作：`bca computer` 可读取窗口、截图、点击、输入、滚动和拖动，运行不依赖 Orca。需要给 BC Agents 自有辅助程序授予系统权限；[安装与参数说明](COMPUTER-USE.md)。
- 控件可以按文字筛选、限制返回数量，等待目标文字出现；Safari 可显式选择短暂前台读取后切回。文件条件未满足会返回失败，控件赋值成功不等于文件任务完成。
- 项目经理可以选择 agent，查看当前对话状态并通过本地协作命令传话；搜索可查当前对话及其内容，侧栏可隐藏，支持上下分屏。
- 底栏显示额度与进程占用，杯子按钮控制保持运行或保持屏幕开启；退出后释放保持唤醒。文件标签支持 HTML、音视频预览。

Finder 的独立改名输入框现已可读取、输入并提交；操作结果仍应核对文件路径。浏览器后台可能只有工具栏，等待文字时应选正文中的明确片段；目前没有 DOM 操作通道。
