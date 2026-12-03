# Updates

[Back to BC Agents](../README.md)

## 0.4.15 preview · December 1, 2026

- Agents install without Node.js: on a Mac without Node, one click on Install for Codex, Gemini CLI, Qwen Code, CodeBuddy, opencode or Pi first downloads the official Node.js LTS from nodejs.org (checksum verified) into `~/.bca/runtime`, then installs the agent with it. No admin password, and nothing changes in the system, Homebrew or your npm config; a Node or agent you installed yourself still comes first. StepFun gains an Install button too. The Setup Checklist shows the version with Update and Remove, and the CLI has `bca node install|update|remove|status`.
- Pick the language yourself: BC Agents → Language and the Appearance panel offer Follow the Mac / English / Chinese, one choice for the window, menus, notifications, the `bca` CLI, the guidance new conversations get and the remote gateway. The window, menus and notifications switch when BC Agents restarts (the panel offers it; agent conversations keep running); a running remote gateway switches when it restarts.
- Memory you can see: each conversation's memory (with the node, MCP servers and browsers it started) shows in the process monitor, on hover in the sidebar and in `bca status` (`memory` in `--json`). When the Mac's memory gets tight, the figure at the lower right changes colour, and before macOS's own "out of application memory" dialog BC Agents sends one notification naming the three biggest conversations; clicking it opens the process monitor.
- A simpler first screen: only the most recently changed project is ticked (it was five), so Start opens one task with one agent instead of repeating each agent's first-run setup five times. It says when no project was found or the search stopped early, what to do next, and why Start is greyed out; the folder search button names every folder it opens.
- The `bca` CLI speaks the Mac's language even before the app has been opened (from the terminal's locale, then the Mac's preferred language). `bca new <agent>` checks the agent's command first: if it is missing, it says which command and how to install it instead of opening a conversation that exits at once. `bca status` also lists the terminal workbench's conversations, and the `bca agents` table follows the language.
- On GitHub, the README, install guide and remote-relay guide now open in English (Chinese in `README.zh-CN.md`, `docs/INSTALL.zh-CN.md` and `docs/REMOTE-RELAY.zh-CN.md`). The website still serves Chinese at `/` and English at `/en/`; both, like the README and install guide, have a four-step quick start.
- On file systems with coarse timestamps, a message queued right after an inbox scan is picked up on the next poll instead of waiting for the one-minute recheck.
- 0.4.4 and later can update to this version from inside the app. From 0.4.7 on the signature is the same and every permission is kept; coming from 0.4.4–0.4.6, turn Accessibility and Screen Recording back on for the Computer Use helper in System Settings → Privacy & Security, and macOS may ask again for folders such as Desktop. If the prompts keep coming, see [macOS permissions across updates](MACOS-PERMISSIONS.md).

Built by GitHub from the public source, signed with Apple's Developer ID and notarized by Apple; see BUILD-INFO.json in the package.

## 0.4.14 preview · December 1, 2026

0.4.13 was not published on its own, so this version includes all of it too (more of the CLI in English, long queued messages saved to a file, `bca remote` using the app's own gateway; details under 0.4.13).

- Two things to know first: `bca web` task pages can no longer open local or internal addresses (loopback, private ranges, cloud metadata and the like; redirects, in-page requests and names that resolve inward are blocked too). To open a local page on purpose, name the allowed host or host:port when starting `bca web serve`, with `BCA_WEB_ALLOW_LOCAL` or `--allow-local` ([example](WEB-POOL.md#local-and-private-addresses)); both are read only when the service starts, so passing the flag to `open` or setting the variable after the service started does not change a running service. And a damaged, unreadable or unknown permissions setting now starts agents with their own approval prompts instead of skipping them.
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
- The sidebar conversation menu now matches the tab's, with rename in the sidebar. Use topic name and Message delivery status are gone from the menus; `bca inbox` still shows receipts.
- New task: the project picker is a dropdown, with paths for same-named folders, and the create button stays visible in short windows.
- Terminal: a Codex reply title that names several files opens a BC Agents file menu instead of failing in Codex's viewer; fixed rows drawn twice after quick window resizes.
- Queued messages reach Claude conversations running with colour turned off (NO_COLOR) instead of mistaking Claude's suggestion for a draft.
- With lid-closed running on battery, an attached external screen is woken again.
- `bca new --help` and similar commands print usage instead of opening an empty task named help; an Antigravity conversation shows Copy session ID before its first message, with the reason it is not available yet.
- 0.4.2 and earlier packages remain available.

Built by GitHub Actions from the public source; signed with BC Agents' own fixed certificate and not notarized. The build source is recorded in BUILD-INFO.json inside the package. Upgrading from 0.4.1 or 0.4.2 keeps the Computer Use permissions.

## 0.4.2 preview · November 22, 2026

The download now includes the changes since 0.4.1, with a matching app, CLI and optional Computer Use helper:

- After a restart, a conversation comes back when you open it: BC Agents no longer relaunches every conversation at startup. The one you open (including Project manager and Daily analysis) resumes its own session; the rest show Exited, with Resume session on hover and in the right-click menu.
- Waiting for you: opening one conversation in a group no longer clears another conversation's row; only the one that stays in front for a moment counts as seen. The right-click menu gains Mark as unread (a seen reply turns bold and returns to the list) and Pin to top (the task stays first in its project). The tab menu drops Move down and Move right; drag the tab instead.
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
- The [architecture notes](ARCHITECTURE.md) now cover queued input and per-task goals.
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

- Terminal file links handle URI-encoded non-ASCII paths, Markdown/OSC 8 file labels, spaces and parentheses inside quotes or Markdown, and long paths wrapped over several lines. File labels use the existing view / default app / Finder menu; web pages still open only once. Source update; existing downloads do not include it.

- New `bca web`: several agents can research at once, each in its own headless page. How many run together is set from free memory and CPU cores; extra tasks queue, and agents release their own task when done. Slow pages and pages whose head resources stall can still be read. See the [web task pool guide](WEB-POOL.md). Source only; download packages were not rebuilt.

## 0.3.7 preview · November 17, 2026

- Public downloads now include PR #25: queued input for existing conversations and batch/receipt-based outcome, verification and stall indicators, with matching app, CLI and script.
- Native-background guidance and strict-mode limits remain unchanged. The 0.3.6 package remains available. See [configuration and usage](AUTOPILOT.md).

## November 17, 2026

- The Apple Silicon 0.3.6 preview updates the matching app, CLI and optional Computer Use helper, including merged terminal responsiveness, task progress and session-status changes.
- New Claude, Codex and Kimi sessions receive an explicit native-background capability summary. The guide explains screenshot-only use and the conservative strict-mode limits.

- Current source adds durable queued input for existing Codex/Claude conversations, preserving drafts, approvals and unknown-send boundaries; terminal writes and native acceptance are separate receipts.
- Optional receipt-based batch outcomes appear under the existing Task, with invalid-proof and stall prompts returned to the original controller for adjustment. Running state and completion claims do not satisfy the target. [Configuration](AUTOPILOT.md). Matching app/CLI updates are required; existing downloads and local installations are not automatically replaced.

- Added Qwen Code / Bailian Token Plan with model selection, exact-session resume and status hooks. Credentials may come from the environment, a user-managed local file or a compatible vault. [Setup](QWEN.md).
- Added the existing local `bca workspace` handoff commands and `bca resume` for exited sessions. Step 5 Preview uses a 500000-token context; both Flash models retain 128000 and output limits remain 8192. These are source updates; existing release packages are unchanged.
- Daily analysis can send the first prompt to a fresh Codex session at its ready welcome composer. An optional scheduler catches up missing dated reports, waits for busy agents, and bounds retries when no report is produced. Login, folder trust, and approvals remain manual. [Setup](DAILY-ANALYSIS.md). Source update; existing release packages are unchanged.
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

- Added source-only [bounded background follow-up](AUTOPILOT.md) for one or two existing Codex sessions, with reviewed goals, authorization and a deadline. Start detached, inspect read-only status or stop the controller. New replies reuse complete unchanged artifacts and expose file I/O/cache metrics. Human takeover and uncertain sends remain halted. No new desktop button; existing preview downloads do not include the script.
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
