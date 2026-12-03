# BC Agents Computer Use

Lets Claude Code, Codex, Kimi and other agents in BC Agents view and operate windows on this computer through `bca computer`. Supports macOS 14+ and Windows 10/11, and runs without Orca. On macOS, first use requires granting Accessibility and Screen Recording to **BC Agents Computer Use**; on Windows nothing is installed or granted (see [Windows](#windows)).

## One shared guide

Claude Code, Codex, Kimi and other callers can read the same guide first:

```bash
bca computer guide
bca computer guide --json
```

The guide does not start the helper or need system permissions; the JSON returns `version` and a `guide` identical to the plain text. It explains how to pick a window, use fresh element indexes, perform a single action, verify the result and handle failures. The newer project manager instructions include this entry point.

Claude and Codex sessions created by BC Agents automatically get a short pointer to the guide on first start; Kimi gets it once on the session's first submitted prompt. Each agent's existing hooks add context; the system prompt, project instructions and global settings are not replaced or modified, and existing/resumed sessions are not sent anything. Only registered main sessions of a matching kind get the pointer. Getting the pointer does not mean the model has followed the guide or opened a screenshot.

Screenshots are still returned as local paths. The calling agent must open `result.screenshot.path` with its own image tool; the file existing or the path being returned does not mean the model has seen the image, and this round adds no automatic image feedback.

## Windows

On Windows `bca computer` answers the same commands with the same JSON, in its own process: there is no helper app, no install step and no permission to grant (`doctor` reports ready, `install` and `permissions` only say so).

- Apps are named by their program: `notepad`, `Code`, `chrome.exe`, a full path, or `pid:1234` (`list-apps` shows `name`, `pid` and `path`; `bundleId` is null). Window IDs are window handles.
- The element tree comes from UI Automation's control view, written in the macOS tree's words (`button`, `text field`, `check box`, `link`, `standard window`; panes and groups are `container`), so `--role`, `--match`, `--within` and the waits work unchanged. Traits: `selected`, `checked`, `expanded`, `disabled`, `settable`; secondary actions: `expand`, `collapse`, `scroll up`/`scroll down` (also `toggle`, `select`, `press`).
- Screenshots: the window drawn by itself (`PrintWindow`), also when covered, PNG only (`--screenshot-format jpeg` reports the screenshot as failed), scaled down by `--screenshot-scale` / `--screenshot-max-edge`. A minimized window has no screenshot. Coordinates and screenshots use the window's physical pixels, so `scaleX`/`scaleY` work as on macOS.
- Background (no foreground, no pointer, no clipboard): reads; `click` by element runs the element's own action (Invoke, Toggle, Select, Expand/Collapse), otherwise the button messages are posted to the child window under the point; `set-value` (ValuePattern); `type-text` and single keys posted to the window's focused control; `scroll` (ScrollPattern on the element or the nearest ancestor that scrolls). Some apps (browsers, many WinUI apps) ignore posted input: use an element action, `set-value`, or the foreground.
- Foreground, only through the [idle gate](#not-interrupting-the-user): `--restore-window` brings the window forward with `SendInput` and afterwards hands back the previous window and pointer (`result.foregroundRestore`); key combinations with modifiers (`hotkey CmdOrCtrl+A`, where Cmd is Ctrl) and `drag` need it, and refuse with `foreground_required` without it. `paste-text` uses the clipboard and restores its previous text.
- Not on Windows yet: `type-text --element-index` (`typeTextElement:false`), tree diffs (an action's read-back is the full tree), element frames, and menus/dialogs as separate surfaces.
- Each `bca computer` call is its own process, so an element index is checked against the session's last read of that window (`~/.bca/computer/win-snapshots/`): a changed element is refused with `element_not_found`, never guessed.

## Install and permissions (macOS)

Download build: the released BC Agents.app carries the helper (`Contents/Resources/helpers/`). Clicking "Set up" for computer use in "Readiness…", or running any `bca computer` command for the first time (`bca computer install` does only this step), verifies its signature and puts it at `~/Applications/BC Agents Computer Use.app`; an existing install is left alone. Then run `bca computer permissions` (or "Authorize" in "Readiness") and grant access yourself in System Settings.

From source, run in the repository root:

```bash
bash scripts/local-signing.sh create   # once only: create a fixed local signing identity
cargo install --path . --locked --force
bash scripts/install-computer.sh
bca computer doctor
bca computer permissions
```

The build script picks a signing identity in this order: `BCA_SIGNING_IDENTITY`; "BC Agents Local Signing" in the keychain (created by `scripts/local-signing.sh create`, used only on this Mac); and finally the ad-hoc signature `-`. Public downloads are signed by the release workflow with an Apple Developer ID certificate and notarized by Apple (the certificate and notarization keys are encrypted GitHub secrets, see docs/RELEASING.md); every version has the same signature, so upgrades need no re-authorization. 0.4.1 through 0.4.6 used BC Agents' own "BC Agents Release Signing" certificate, so the first upgrade from those needs one re-authorization. An ad-hoc signature differs on every build, so macOS treats a rebuilt program as a new one and the Accessibility and Screen Recording grants are lost; with a fixed identity the system recognizes the certificate and rebuilds keep their permissions. Keep the bundle ID `eu.bmlabs.bcagents.computer-use` and the signing identity stable. The released BC Agents.app carries a same-version component (`Contents/Resources/helpers/`); on the first open after an in-app update, if `~/Applications/BC Agents Computer Use.app` differs from it and has the same signing requirement, the app runs `bca computer stop` and replaces it, keeping the previous copy in `~/.bca/computer/backups/app-update-*`. One with a different signature (self-built) is left alone; the only exception is replacing an old "BC Agents Release Signing" component with one signed by the same Apple developer team as this app, after which the app prompts once for re-authorization.

The helper is started via LaunchServices (`open -n`) and is itself the app responsible for permissions, so the system checks the **BC Agents Computer Use** you enabled in Settings, not the terminal or the BC Agents main app that launched it. Its parent process is therefore launchd; the broker process tells it who may connect via `--owner-pid`, plus a one-time private token. System authorization is done by you, never clicked on your behalf; do not reset or borrow Orca's grants. An installed BC Agents desktop app does not need a restart.

The install script verifies the signature, stops the old Computer Use broker and backs up the existing helper before replacing it, without ending agent sessions. `doctor` checks whether the helper is installed, whether its signature is valid, and the actual Accessibility/Screen Recording state; it does not open permission prompts or request access. When missing it returns the install command; when permissions are missing it gives the next step.

The app to authorize is the **BC Agents Computer Use.app** named in `application` in the diagnostic JSON, not the BC Agents main app. If it is already checked but reads are still denied, check yourself whether it is an old copy, and if needed re-add the current path with "+" in the Accessibility list; agents must not modify the permission database or click authorization on your behalf.

Web page DOM, element references and tabs have their own [`bca browser`](BROWSER-USE.md) entry point; read `bca browser guide` first. Prefer the DOM channel for browser content; system controls and native dialogs still use this tool.

## Observe, act, read back

Prefer the app's own API/CLI. When the UI must be operated, list apps and windows first, choose the target, then use the element indexes just returned:

```bash
bca computer capabilities --json
bca computer list-apps --json
bca computer list-windows --app com.apple.TextEdit --json
bca computer get-app-state --app com.apple.TextEdit --window-id 123 --json
# N comes from the treeText just read, not the element count.
bca computer click --app com.apple.TextEdit --window-id 123 --element-index N --json
bca computer set-value --app com.apple.TextEdit --element-index N --value 'text' --json
bca computer type-text --app com.apple.TextEdit --window-id 123 --element-index N --text 'text' --json
```

For other actions see `bca computer help`, including type/paste, single keys/hotkeys, scrolling (`--pages`), dragging, and secondary actions an element offers. Coordinates are local to the chosen window. Divide horizontal and vertical screenshot pixels by the returned `scaleX` and `scaleY` before using them; the old `scale` field still reports the horizontal ratio. Text can be passed on stdin with `--text-stdin` / `--value-stdin` to keep it out of command history.

`type-text --element-index N` writes directly into the text element just observed, replacing its selection, or appending at the end when there is no selection info. The action receipt includes `targetElementIndex` and that element's read-back state. On `unverified`, read again first to avoid writing twice. An element that changed, non-writable text, or a helper version mismatch errors out directly. `type-text` without an index types into the focused input.

`list-windows` and `get-app-state` both return `visibility`. `on_screen` is an on-screen window, `minimized` a minimized window, `app_hidden` a window hidden with its app, and `offscreen` any other readable off-screen window. Off-screen windows must match by real window ID in the Accessibility interface, so some windows on other desktops may be missing. Lists keep the on-screen windows' order and append off-screen windows at the end. With an ID, an off-screen window's elements can be read directly in the background. Off-screen screenshots report failure separately, and synthesized background keyboard/mouse input requires the target window to be on screen.

Screenshots are PNG by default. `--screenshot-format jpeg` reduces file size for photo-like windows, `--screenshot-scale 0.5` caps pixels per window point, and `--screenshot-max-edge 800` caps the long edge at 800 pixels. Both caps can be combined, the minimum size is one pixel, and the helper never upscales. The result includes the actual size, scale and a local file path with the matching format. Commands with wait conditions only save the final response's screenshot.

Action read-backs can return a diffed element tree: `snapshot.treeDiff:true` means `treeText` lists only `~` changed lines, `-` removed lines or `No change`, keeping the window header and focus summary; `baselineSnapshotId` points to the reconstructable previous state. Elements and indexes not listed carry over from the baseline. Without `treeDiff`, read it as a full tree; `get-app-state` is always full, and `--full-tree` forces a full tree on actions. Additions, moves, structural/geometry changes, truncation or no reliable baseline automatically fall back to a full tree.

The internal cache is always full. Text/file conditions and filters force a full observation first, so text omitted from a diffed tree is never mistaken for text that disappeared. Results filtered with `--match`/`--limit` cannot serve as a full baseline, so the next action returns a full tree. Multi-round waits still perform the action only once.

- Results are JSON with the element tree, window, action and verification info. Screenshots are saved under `~/.bca/computer/screenshots/` and the response only returns the path, not a base64 image stuffed into context; add `--no-screenshot` when none is needed.
- After every UI change, read the new state returned before acting. Indexes go stale; do not guess them or reuse another conversation's. By default `BCA_ID` isolates the operation context; when operating concurrently from external terminals, give each its own `--session <name>`.
- Input is background by default; add `--restore-window` only when the background path does not work and you allow taking over the foreground, subject to the [idle gate](#not-interrupting-the-user). For native pop-up options prefer `set-value`, and never treat a failed background click as success.
- `ok: true` means the request executed; whether the action achieved its goal depends on `action.verification` and the actual read-back. `unverified`, timeouts and disconnects can never be claimed as done; observe first, then decide, and never blindly retry something that might send or delete.
- When the action returned but the following read failed, the response is `ok: false / observation_failed`, keeping `result.action` and the actual target window; `result.observationError` (native read) or `result.postcondition.state` (wait verification) shows the failure happened during observation. Do not repeat the action; read the target again first.
- Failure responses that return JSON also include `result.recovery`: `nextStep` is `observe`, `check_permissions` or `stop`, and `automaticRetry` is always false. `actionReported` only says whether there is an action receipt; when false, do not infer that the action did not happen. The raw error, snapshot and action are kept; recovery advice never types, switches the foreground or redoes the action by itself. A first transport error is still reported directly as an unknown result.
- It never automatically takes over permission prompts, submits forms, sends messages, buys or deletes. Callers remain bound by the current task's authorization. The helper keeps upstream's blocking of sensitive system apps.

## Filtering, waiting and verifying results

```bash
# Only the first five elements containing "Save"; original element indexes are unchanged.
bca computer get-app-state --app com.apple.TextEdit --match Save --limit 5 --no-screenshot
# Only certain element kinds; the kind is the word at the start of the element line, a label that happens to contain the same word does not count.
bca computer get-app-state --app com.apple.TextEdit --role 'button,text field' --no-screenshot
# Only element 12 and what is under it; add --ancestors to give each hit its parents.
bca computer get-app-state --app com.apple.TextEdit --within 12 --role button --ancestors --no-screenshot
# Wait for real body text; add foreground-fallback only when a brief foreground switch is allowed.
bca computer get-app-state --app com.apple.Safari --wait-for 'text We provide a web service' --timeout-ms 5000 --foreground-fallback --match 'We provide'
# Wait for "Saving" to disappear from the current window; can be combined with --wait-for to require the result to appear.
bca computer get-app-state --app com.apple.TextEdit --wait-for-gone Saving --timeout-ms 5000 --no-screenshot
# Wait for the Save button in the original window to become enabled; pick text from the element line that uniquely identifies it.
bca computer get-app-state --app com.apple.TextEdit --window-id 123 --wait-for-enabled 'button Save' --no-screenshot
# After a single action, verify a new window appeared in the same process.
bca computer click --app com.apple.TextEdit --window-id 123 --element-index N --wait-for-window 'Save' --no-screenshot
# After the action, verify a new path appeared and the old one disappeared. Paths must be absolute.
bca computer press-key --app com.apple.finder --window-id 123 --key Return --expect-path /tmp/after.txt --expect-missing-path /tmp/before.txt --timeout-ms 3000
```

`--match` is case-insensitive; `--wait-for` and `--wait-for-gone` are case-sensitive text fragments within element lines, not matching the window title or the trailing focus summary. Use more specific fragments such as `heading ...` or `text ...` to wait for body text. The disappearance condition requires a non-empty, untruncated element tree; it only proves the text is absent from the currently readable elements. When background reads lack body text, also wait for an explicit result text; never infer that a save or business step finished from it. Filtering happens after the wait check and returns match/shown/omitted counts in `snapshot.view`; `elementCount` is still the whole window's count, and the native tree's own truncation info is kept separately.

Waits default to 5 seconds and can be set to 0-30000 ms with `--timeout-ms`. Only observation repeats; clicks, typing and other actions are never redone. Once a window appears its ID is pinned, and read-backs after index-based actions are pinned to the window that actually received the action, so reordered windows are not misread. Native reads take time themselves, so total time can exceed the wait budget. Permission and transport errors return immediately. `--foreground-fallback` applies only to `get-app-state` with conditions: after half the wait budget, if you are idle, it tries one foreground read and restores the previous frontmost app and pointer position; while you are active it is skipped and `postcondition.foregroundFallbackSkipped` records `user_active`; if the condition is not met it keeps observing in the background until the budget ends, without switching the foreground again. When the previously focused window is readable it is restored too; in-page selection or scroll position is not restored, and it is never used to retry actions automatically.

An action's `verification.scope: element` only means element-level verification; `taskCompletion: not_checked` makes no claim that the business task is complete. Explicit conditions are recorded separately in `result.postcondition`; a timeout makes it `ok: false` but keeps the original action receipt. File conditions only check path existence, not content, a successful save, or that this action caused the change.

When `--window-id` or `--window-index` is given explicitly, text conditions only check the window that actually received the action. If that window closes and only other windows can be read, it reports `observation_failed`. Text conditions without an explicit window use the app-wide observation scope. `--wait-for-enabled` decides by the matching element's Accessibility enabled state and returns the matching window ID and element index.

`--wait-for-window` matches windows of the same app by a case-sensitive title fragment. For reads it waits for any matching window. For actions it first records the window IDs the process already lists, then requires a matching new ID, returning the hit window and its visibility. File and window conditions can be verified independently after the original window closes. Combined conditions must all be met. If the window order changed before the action, an action using an old index asks you to read again and reselect the target.

## Pop-up input windows and multi-window work

Apps such as Finder may expose a temporary edit field as a separate small window rather than in the original window's element tree. These focused input windows are now listed; `snapshot.focusedInputWindowId` gives their ID. Without a specified window, `get-app-state` reads this input window first; with an ID or index it still reads only the specified target.

To verify a rename through the UI: select the test file and press Return to start editing, read the current input window and element index, `set-value` that element, then send Return to the **input window**, and verify the file result with `--expect-path` / `--expect-missing-path`. Do not treat assigning a value to the file name element in the list as a commit. When you only need to handle files, still prefer the existing file interfaces.

`--restore-window` activates the specified window and afterwards returns the previous frontmost app, window and pointer position (see [Not interrupting the user](#not-interrupting-the-user)); the window index is resolved before activation so a reorder does not pick the wrong one. An already focused input field is not interrupted by an action that reopens the app. Even if an input field closes after commit, the receipt's `action.targetWindowId` still records the window that actually received the action; the returned `snapshot.window.id` may be the main window after the action.

**Current limits:** Safari in the background sometimes returns only the toolbar; when you need body text, wait for it explicitly and use the foreground read fallback if needed. The native channel does not guarantee every app's custom controls are operable; DOM control is provided separately by `bca browser`, using Chrome/Playwright.

The read-back's `snapshot.foreground` contains `state` (`target_app`, `other_app`, `unknown`), `targetAppPid` and a nullable `frontmostAppPid`, describing only the foreground at the time of that read-back sample; after a foreground fallback read the original app is still restored. Before dispatching foreground keys, it checks both the target window's focus and that the target app is frontmost, and refuses when this cannot be read or does not match. It cannot stop the user or another app from switching the foreground after the key. Finder's temporary rename field may vanish with such a switch; then observe first and reselect the target, never automatically resend Return or keep assigning to the old input field.

## File pickers and uploads

Default background operation can still trigger an app's own dialogs; `BCA_COMPUTER_FOREGROUND=never` forbids the foreground, but there is no browser upload interface.

Native pickers and their "Go to Folder" path field may be exposed as separate sheets. Read and operate them by the real window ID returned by `list-windows`; even when a small panel lies within a large web page's bounds, the web tree is never passed off as it. Panels that Firefox exposes only through the focus interface, not in the normal window array, also take part in matching. On a clear identity mismatch or no unique match it refuses, rather than guessing a window by containing area.

`--restore-window` reuses the same panel candidates; when an explicit target cannot be found it does not switch to the parent window. The shared desktop can still be taken by another app; when the focus check fails, observe the file picker and path field first, and never remove the protection or treat a background hotkey receipt as success. In a real Firefox flow the background hotkey once had no effect, and after sending keys in the foreground you must still list windows again to confirm the path field appeared.

Standard macOS flow:

1. Check the local file to upload and the site; list windows again after the picker opens. If the button only returns `suspected_noop`, observe the window and attachment state first; if needed confirm the position from a new screenshot and switch input method within the allowed foreground scope, never clicking blindly again.
2. Send `hotkey --key CmdOrCtrl+Shift+G --restore-window --keep-foreground` to the picker; once the new path sheet appears, read the focused text field, enter the full absolute path with `set-value --value-stdin`, and verify the value.
3. Send Return to the path sheet once. Wait for it to close, read the original picker again; confirm the target file name is in the single selected file row and Open is enabled, then click that button once.
4. Back on the web page, verify the actual attachment name, size and upload complete/error state; after automatic parsing, still check name, email, employment, education and dates. Picking a native file, uploading on the web page and the final submit are different outcomes; never claim upload success just because the window closed or a receipt came back.

Repeatable local flow: compile `FilePickerFixture.swift`, set a short isolated `BCA_COMPUTER_HOME` (for example a separate `/tmp/bca-picker-test`, to avoid the Unix socket path length limit), then run `verify-file-picker.py NEW_OUTPUT COMPILED_FIXTURE`. It only selects a file it created itself whose path contains CJK characters and spaces, verifies the file name and a single selection, then stops its own fixture/broker. `FilePickerFixture.html` can check browser attachment read-back in an existing Firefox, with no form or network upload.

## Not interrupting the user

You and the agents share this Mac. Interrupting means: changing the frontmost app or keyboard focus, moving the pointer, bringing a window in front of yours or switching desktops, popping a new window in front, changing the clipboard, or making an alert sound because of an action. Dialogs an app opens by itself in response to background actions are not BC Agents' input path, but may still appear.

**Which paths interrupt:**

| Path | What happens | Current handling |
|---|---|---|
| Reads, screenshots, `set-value`, background `click` (element actions or clicks dispatched to a window), `type-text`, `press-key`, `hotkey`, `scroll` | Does not switch the foreground, move the pointer or touch the clipboard; some paths briefly borrow window focus within the target app (WebKit page clicks, keys, drags), which may make the target app run its "became active" logic | No gate |
| `--restore-window` | Activates the target app, unminimizes and raises the window, reopening the app with `open -b` if needed; coordinate clicks, scrolls and drags are dispatched at the system input layer and move the real pointer; keys also go through the system input layer | Idle gate; restored afterwards |
| `--foreground-fallback` | Briefly activates the target app once mid-wait to read | Skipped while you are active; the result records `foregroundFallbackSkipped` |
| `paste-text` | When the element cannot be written directly, writes the text to the system clipboard, sends Cmd+V and restores the original content after about 0.2 seconds (clipboard count +2) | Idle gate; marked as transient content (`org.nspasteboard.TransientType`), which clipboard managers by convention do not record |
| `permissions` | Opens BC Agents Computer Use's permission window | Run only by you |

The helper itself starts in the background with `open -n -g` and does not take the foreground.

**Idle gate:** requests that need the foreground or the clipboard are sent only after you have not used the keyboard or mouse for 10 seconds. It reads the hardware keyboard/mouse events macOS records (keys, modifiers, moves, presses, drags, scroll wheel); the helper's own background clicks do not count as you, and foreground clicks and keys are recorded by BC Agents in `<computer home>/foreground-input.json` and likewise do not count. Before 10 seconds it waits for you to stop: by default up to 90 seconds, adjustable to 0-600000 ms with `--idle-wait-ms` (or `--timeout-ms` when only that is given); so while you are typing, the request usually runs at your next pause instead of being refused. Only if you are still not idle after the full wait does it return `ok:false`, `error.code: user_active`; the request was not sent, `result.foregroundGate` gives the idle seconds, and `result.recovery.nextStep` is `use_background_or_wait`. Successful requests also carry `result.foregroundGate`.

**Restore:** after a foreground request ends (even on failure), the helper reactivates the previous frontmost app, raises its previously focused window, and moves the pointer back; `result.foregroundRestore` records `app` (`restored`, `unchanged`, `kept`, `failed`, `unknown`) and `pointer` (`restored`, `unchanged`, `failed`). For multi-step foreground flows (Finder rename, the file picker's "Go to Folder"), add `--keep-foreground` to the intermediate steps to defer restoring the foreground (the pointer is still restored); leave it off the last step to hand the foreground back. Old helpers do not restore, so the CLI refuses foreground requests when it detects they are unsupported (`feature_unsupported`); rerun `bash scripts/install-computer.sh`.

**Forbid the foreground entirely:** the environment variable `BCA_COMPUTER_FOREGROUND=never`, or `"computer_foreground": "never"` in `<BCA_HOME>/settings.json` (`~/.bca/app/settings.json` for the desktop app, `~/.bca/settings.json` for the terminal version). After that the three request kinds above return `foreground_disabled`, and foreground fallback reads are skipped. Adjust the idle seconds with `BCA_COMPUTER_IDLE_SECONDS` or `"computer_idle_seconds"` (0 to 86400). Environment variables take precedence over settings.json; invalid values error out instead of falling back to the default.

**Not yet guaranteed:** there is a very short gap between the idle check and sending the request, so if you start working at exactly that moment you can still be interrupted once; during a foreground request (about 0.5 seconds per step) the target window comes to the front and is switched back on restore, so you see the flash; an app's own dialogs and alert sounds are not controlled.

### Measurement

```bash
swiftc -swift-version 6 native/computer-use-macos/Fixture.swift -o /tmp/bca-fixture
BCA_COMPUTER_HELPER=/absolute/candidate/helper \
  python3 scripts/verify-quiet.py /tmp/bca-quiet-new --cli /absolute/path/to/bca --fixture /tmp/bca-fixture \
  --scenarios browser-default,browser-headless,browser-show,computer-background,computer-paste,computer-foreground,computer-gate
```

`scripts/interruption-monitor.swift` only observes, sends no input and needs no system permissions: it records app activation notifications, the owning process of the frontmost window, desktop switches, pointer position (every 20 ms) and the clipboard count, and finally reports counts, events and whether everything returned to the initial state. `scripts/measure_interruptions.py NEW_DIR -- COMMAND` measures a single command. `verify-quiet.py` only operates the Fixture process it started (by PID), its own localhost page, and isolated `BCA_BROWSER_HOME` and `BCA_COMPUTER_HOME`; scenarios needing the foreground run only when you have been idle for 15 seconds, otherwise they are recorded as `not_run`.

Measured on this Mac on 2026-11-27 (same Fixture and local page; "Before" is the installed 0.4.3 CLI and helper, "After" the CLI built from this branch and the candidate helper; each scenario ran once, and counts are monitored events, not the user's subjective impression):

| Scenario | Before | After |
|---|---|---|
| Browser default `open`, snapshot, click, open tab, close | 4 (Chrome activated and held the foreground for about 1.5 seconds until closed) | 0 |
| Same with the old flag `--headless` | 0 | 0 |
| Same with `--show` (flag did not exist before) | — | 8: Chrome took the foreground once at launch and once on opening a new tab, each returned within about 0.1 seconds; the original app was frontmost at the end |
| Background reads, both click kinds, `set-value`, `type-text`, `press-key`, `scroll` | 0 | 0 (pointer did not move) |
| `paste-text` into an element that cannot be written directly | Clipboard 2, without checking whether you were active | Clipboard 2 (when you were idle), with the transient marker |
| Three foreground steps (element click, coordinate click, key, all `--restore-window`) plus one foreground fallback read | 3, with Fixture still frontmost at the end and the pointer left at the click point | 18: each step switches over and back; the foreground and pointer both return to where they were |
| You "active" (idle seconds set to one day) or foreground forbidden | — | 0: `user_active`, `foreground_disabled`, fallback read skipped |

The foreground scenarios have more events after the change because every step hands the foreground back; there were fewer before because the foreground was taken and never returned.

## Processes and data

The first command starts, on demand, a local `bca computer _serve` broker and a signed native helper. The broker keeps one native connection open and holds element snapshots across commands; it exits after 5 idle minutes, or run `bca computer stop`. Nothing is registered to start at login, and sleep settings are not changed.

The local socket, run logs and screenshots live in `~/.bca/computer`, a directory only you can access. The native connection uses a temporary random credential and verifies that the connecting party is the parent process that started it; the temporary credential never appears in return values. Claude, Codex, Kimi and other account credentials are not read.

For development, `BCA_COMPUTER_HOME` and `BCA_COMPUTER_HELPER` can point to an isolated directory and a candidate helper. Do not use test cleanup scripts to kill the production build or other apps.

## Origin and scope of adaptation

The native implementation comes from [stablyai/orca](https://github.com/stablyai/orca/tree/d1466f6017c4bb6006b77eb46f2fc0f461ef021e/native/computer-use-macos), pinned at commit `d1466f6017c4bb6006b77eb46f2fc0f461ef021e` (2026-11-10). The MIT license and Lovecast copyright in `native/computer-use-macos/LICENSE` are kept; the helper bundle includes that license as well. The Swift package and module names keep upstream's names for easier comparison, but nothing connects to Orca at runtime.

Off-screen discovery and screenshot settings follow Orca's later window enumeration and encoding. BC Agents verifies IDs against WindowServer and the windows the target app exposes to Accessibility. [Orca window enumeration](https://github.com/stablyai/orca/blob/9394077842b1093bc578d8ef6a2a59b0b8752184/native/computer-use-macos/Sources/OrcaComputerUseMacOS/main.swift#L455-L492) · [Orca screenshot encoding](https://github.com/stablyai/orca/blob/9394077842b1093bc578d8ef6a2a59b0b8752184/native/computer-use-macos/Sources/OrcaComputerUseMacOSCore/ScreenshotEncoding.swift)

Upstream's AX, screenshots, background input, window/element identity verification, input cancellation and snapshot cache are kept. BC Agents' adaptations are: a standalone CLI/local broker, its own signed app and permission entry, launch via LaunchServices with verification of the broker named by `--owner-pid`, screenshots written to files, and its own usage guide. Orca's Electron desktop, account management, remote runs and browser were not ported.


## Verification entry points

```bash
cargo test
cargo clippy -- -D warnings
swift test --package-path native/computer-use-macos
```

`native/computer-use-macos/Fixture.swift` is an AppKit test window with no external side effects: a counter button and a text field, for clicks, typing, screenshots and read-back on a real window. Compile it with `swiftc -swift-version 6`; it only operates this test window and never takes over other working windows.

Use `verify-window-controls.py NEW_RESULT_DIR COMPILED_FIXTURE` to verify off-screen discovery, screenshot settings and result conditions. Point `BCA_CLI`, `BCA_COMPUTER_HELPER` and `BCA_COMPUTER_HOME` at the candidate CLI, a signed and system-authorized candidate helper, and an isolated local directory.

To recheck real window behavior, run manually:

```bash
python3 native/computer-use-macos/verify-real-tasks.py /tmp/bca-computer-check-unique
```

This check only creates its own Finder test file and two local Safari pages, briefly switches the foreground, and afterwards closes its own Finder window, closes the test tabs by their unique full URL and restores the original app; existing files are not modified. Safari is not closed by whole window, so other tabs later added to the same window are unaffected. The directory must not exist yet; results and test files stay in it. `BCA_CLI`, `BCA_COMPUTER_HOME` and `BCA_COMPUTER_HELPER` can point to candidate versions.

`verify-observation-tasks.py <new result dir> <compiled Fixture>` specifically checks read-back after window reordering, text disappearance conditions, and that the action receipt survives closing the last window. Set the three variables above and use a separate computer home; it only targets the test process PID and stops its own broker and test window at the end.

Full tasks can be run repeatedly and summarized:

```bash
python3 native/computer-use-macos/evaluate-tasks.py /tmp/bca-tasks-new --runs 3 --cli /absolute/path/to/bca
```

The output directory must not exist yet. The evaluator uses a separate short-path computer home and runs the Finder rename and Safari multi-window tasks round by round; if one fails, the other still runs. `report.json` records `passed/failed/not_run`, the failing stage, raw errors, duration, evidence and cleanup results separately. Each round is capped at 90 seconds; when cleanup did not finish or cannot be confirmed, the state stays unknown. `owned-windows.json` records Finder windows; Safari writes `owned-pages.json` before creation, so even if the title never appears or the child process times out, the outer layer still cleans up by the registered URLs. An empty `pageCleanup.remaining` only proves those URLs no longer exist; if the user navigated a test tab elsewhere, the new page is not chased down and closed.

The report is labeled `scripted_ui_tasks`: it measures the reliability of script-driven UI tasks, excludes model decisions, and must not be called an agent's autonomous task success rate. The evaluator itself does not monitor human intervention or foreground interruptions, so both remain unknown in its report; interruption counts are measured separately by `scripts/verify-quiet.py`, see [Not interrupting the user](#not-interrupting-the-user); mechanism cases such as a single button or a text wait do not count as extra full tasks.

To compare the shared capabilities of two executors, run `compare-providers.py OUTPUT --fixture ABS --bca ABS --orca ABS --runs 3`. Both sides use the same compiled single-window Fixture, alternate execution order, and complete the same read, counter click, CJK text assignment and full read-back; only self-created PIDs are operated, with no screenshots or foreground takeover. It records element-tree bytes for full observations and all responses, durations and raw failures; bytes are not model tokens, and a small-task comparison does not generalize to success rates on complex apps.


## Strict background operation

`bca computer ... --background-only` requires a native helper of the matching version. Only read-only operations and direct text-field edits through Accessibility are allowed; clicks, keys, clipboard, window restore and foreground fallback are refused before the action, and old helpers do not silently downgrade. Ordinary background dispatch can still trigger an app's own dialogs. This mode provides no browser DOM or minimized-browser upload capability.
