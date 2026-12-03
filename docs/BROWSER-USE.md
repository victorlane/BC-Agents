# BC Agents Browser Use

`bca browser` gives agents in BC Agents web page DOM snapshots, element references, clicking and typing, iframes, tabs, screenshots and persistent local logins. The executor is a pinned version of Microsoft's official [Playwright CLI](https://github.com/microsoft/playwright-cli); it does not depend on Orca and does not change your personal Chrome profile.

Use this entry point for web pages first; for menus, file pickers and other macOS windows use [`bca computer`](COMPUTER-USE.md). It does not widen the current task's authorization to send, upload, transact or act in the foreground.

## Install and diagnose

Needs Node.js 20+, npm and a local Chrome. The runtime installs itself on first use (also from the download package and the app's bundled CLI; no repository needed), or you can install it up front:

```bash
bca browser install    # or click "Set up" next to the browser in the BC Agents menu "Readiness…"
bca browser doctor
bca browser guide
```

Without Node, `open` and similar commands return `runtime_missing` and suggest running `bca node install` (BC Agents downloads its own Node.js from nodejs.org) or installing Node.js 20+ yourself, then `bca browser install`; the "Set up" button in "Readiness" does both steps. In the repository, `bash scripts/install-browser.sh` does the same.

Installation installs dependencies from `browser/package-lock.json` (the same lock file compiled into the CLI) and puts the Node executable, licenses and dependencies it needs under `~/.bca/browser/runtime`. Later runs do not depend on Node in the system PATH and never download code via npx while operating. Reinstalling backs up the old runtime. Close your own browser sessions one by one before updating dependencies; an upgrade can make an old daemon incompatible.

`doctor` only checks the Node version and the runtime: it does not open a browser, attach to existing tabs or read login data. It does not prove Chrome is installed or that a page is reachable; a browser that fails to start is reported by `open`. `guide` and `help` still work when the runtime is missing.

## Dedicated browser

```bash
# By default runs a windowless dedicated browser in the background and keeps a dedicated login state;
# no windows, no focus stealing, and your everyday Chrome is never used or closed.
bca browser open https://example.com
# Show the window only when you want to log in yourself or watch; for throwaway tasks add --ephemeral to keep no login.
bca browser --session login open https://example.com/login --show
bca browser --session temporary open https://example.com --ephemeral
bca browser --session research open https://example.com
bca browser --session research snapshot
bca browser --session research click e3
bca browser --session research fill e5 --text-stdin
bca browser --session research tab-list
bca browser --session research tab-new https://example.org
bca browser --session research tab-select 0
bca browser --session research screenshot
bca browser --session research close
```

### Not interrupting you

You and the agents share this Mac. The default windowless mode shows no window, does not switch the foreground app and does not move the mouse; snapshots, screenshots, clicks and typing work as usual. `--headless` in old scripts is still accepted and behaves like the default. Windowless sessions are closed by Playwright after an hour idle; the login state is kept in the profile and works on the next `open`.

`--show` (the same as the official `--headed`) is only for when you log in yourself, enter a CAPTCHA or want to watch. Chrome has no "launch without activating" option and brings itself to the front when it starts or opens a tab. For these sessions, BC Agents checks the foreground app every 0.1 s while each command runs; if an automation-launched Chrome (a process with `--remote-debugging-pipe`, never your everyday Chrome) has taken the foreground, it immediately hands it back to the previous app and the window stays behind. If you used the keyboard or mouse during the command it does not hand focus back, so it never steals a window you just opened. The `focus` field in the JSON result records how many times focus was returned (`foregroundReturned`), how many attempts failed, and whether it was left to you (`leftToPerson`). To see the window, switch to it from the Dock or with Cmd-Tab.

Visible and windowless modes share the same dedicated profile. Login flow: `open <login page> --show`, log in yourself, `close`, then `open` again without `--show` and the login still works; the same applies to your own `--profile <dir>`. A few sites detect and reject windowless browsers; for those, use `--show`.

Replace `e3` and `e5` with real references from the session's latest snapshot. Observe again after page changes, navigation or switching tabs. A snapshot is either an inline array of nodes or `snapshot.file` plus the added absolute `snapshot.path`; in the latter case the caller must read that file first. `tab-list` keeps the official CLI's text output, under `result.result` in the JSON.

Screenshots are not returned as base64: `result.screenshot.path` is an absolute local path, and the agent must open it with its own image tool. Having the file path does not mean the image has been seen. Snapshots and screenshots go under the session's `.playwright-cli` by default.

Other commands include `find`, `type`, `press`, `select`, `check`, `uncheck`, `hover`, `drag`, `upload`, `go-back`, `go-forward`, `reload`, `console`, `requests`, `eval` and `run-code`. Run `bca browser help <command>` to read the pinned version's official options; do not guess options or run commands blindly in bulk.

`--text-stdin` works with `fill <ref>`, `type`, `eval` and `run-code`; put it last. Input is capped at 1 MiB. The text is handed to the browser executor and may appear in its logs and in page content, so it is not a place for secrets. Relative upload, profile and output paths resolve against the caller's current directory, not the internal session directory.

## Existing browsers and login state

To control existing tabs in your everyday Chrome, first authorize it yourself through the browser's debugging entry or the official Playwright extension, then attach explicitly:

```bash
bca browser --session existing attach --cdp=http://127.0.0.1:9222
# or, after you install and authorize the Playwright extension yourself:
bca browser --session existing attach --extension=chrome
bca browser --session existing tab-list
bca browser --session existing detach
```

BC Agents never turns on Chrome remote debugging by itself, copies your personal profile or exports credentials. For the debugging restrictions on Chrome's default profile see [Chrome's official note](https://developer.chrome.com/blog/remote-debugging-port); do not turn off that protection to connect. You approve the extension's connection to the browser yourself; it is never clicked for you. `detach` only drops control; the external browser keeps running.

The default dedicated persistent profile and attaching to an existing browser are two distinct modes. `--ephemeral` uses an in-memory profile only and keeps no login state after the browser closes; it cannot be combined with `--persistent` or `--profile`.

## Sessions, responses and unknown results

- The default session name comes from `BCA_ID`; in an outside terminal it is `default`. Put `--session <name>` before the command; a session name cannot be a path. Each agent's sessions, profiles and output directories are separate, and switching project directories does not lose the current browser.
- Each session has a private workspace under `~/.bca/browser/sessions/<name>`. Commands in the same session are serialized by a file lock; a concurrent command returns `session_busy` and is neither moved to another session nor retried. Global `kill-all` and `close-all` are not exposed, and other Playwright workspaces are never cleaned up.
- Every command prints JSON; `ok` checks both the process exit status and the official `isError` flag. The raw result is kept; a successful command is not treated as a completed upload, save, send or payment.
- Waits are capped at 45 seconds by default; set `--timeout-ms 1000..120000` before the command to change it. A timeout only stops the waiting side; the page action may already have happened or still be running. It returns `result_unknown` and `automaticRetry:false`: observe first, then decide. Do not resend a click, Enter or submit.
- `BCA_BROWSER_HOME`, `BCA_BROWSER_RUNTIME` and `BCA_BROWSER_NODE` can point explicitly at isolated absolute paths for development or troubleshooting. Playwright's own daemon metadata stays in its standard local cache; BC Agents keeps login profiles and page artifacts out of project repositories.

## Local check

```bash
python3 scripts/verify-browser.py /tmp/bca-browser-new --cli /absolute/path/to/bca
```

The directory must not exist yet. The script starts only its own headless sessions and a temporary localhost page, and checks non-ASCII input, click read-back, stale references, iframes, tabs, screenshots, session isolation and reopening the dedicated profile; at the end it closes its own sessions one by one. Raw responses, screenshots and `report.json` stay in the given directory, and your everyday browser is never touched. This is a scripted local functional check, not a measure of how often agents succeed on arbitrary sites.

Foreground switches, mouse moves and clipboard changes are counted with `scripts/verify-quiet.py`; see [Not interrupting the user](COMPUTER-USE.md#not-interrupting-the-user) for the method and results.
