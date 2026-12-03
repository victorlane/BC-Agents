# One-time Chrome access

An optional local Chrome component. After enabling it once, an agent attaches in the background to a task's exact tab ID and URL, up to three pages, without clicking the extension on each page. The toolbar shows AUTO; clicking the extension icon pauses or resumes the global connection, and that setting is saved in the current Chrome profile.

The component uses Chrome's public debugger, Native Messaging and storage APIs. It opens no debugging port, copies no personal browser profile and does not scan all tabs. The ordinary `bca browser` entry keeps using the official Playwright CLI; this component uses the separate Node entry below and does not require restarting the desktop app.

## Install and enable

Requires macOS, Chrome 118+ and Node.js. The Chrome channel itself needs no extra npm dependencies.

1. In the repository, run `node browser/chrome-session/cli.mjs chrome-prepare --output /absolute/new-component-directory`; the output directory must not exist yet.
2. The command returns `extensionPath`, `nativeManifest`, `chromeManifestDestination` and `runtime`. Copy the generated host JSON into the returned Chrome user registration directory; if a registration with the same name already exists, check it first and do not overwrite an unknown installation.
3. Open `chrome://extensions`, enable Developer mode and load the generated `extensionPath` directory. When updating an existing component, reload the extension. This version turns automatic access on at first enablement; if you explicitly paused it before, it stays paused until you click the icon once.
4. AUTO means the connection is ready. Chrome may show a debugging banner; Chrome manages that banner.

The component keeps one local Node connection process so later task pages can attach without a click. It creates no browser or login item, and exits after a global pause or an explicit stop. If the connection drops unexpectedly it reconnects the transport a limited number of times; old tasks are kept for inspection and page actions are never replayed automatically.

## Attach to the exact task page

`<CLI>` below is the `runtime` path returned by the prepare command:

```sh
export BCA_BROWSER_HOME="$HOME/.bca/browser-chrome"
node <CLI> status
node <CLI> bindings
node <CLI> request
```

Send JSON on stdin; the tab ID and URL must come from a current observation or a task page you created:

```json
{"method":"attach","task":"application","bindingId":"chrome_123","expectedUrl":"https://example.com/application"}
```

Then send `join`, `claim`, `observe` and `act` in order. `join` returns an actorId, `claim` a lease and `observe` an observationId; an action carries these values, a unique requestId and a sequence that starts at 1 and increases by one. An exact role/name must be unique within the current scope; observe again after a page reload or target replacement. When a result is unknown, inspect first; do not resend with a new requestId.

```json
{"method":"act","task":"application","actorId":"returned-actor","lease":{"epoch":"returned-epoch","generation":1},"observationId":"returned-observation","requestId":"fill-1","sequence":1,"operation":{"type":"fill_form","fields":[{"role":"textbox","name":"Name","value":"Approved application name"}]}}
```

Supported: ordinary text fields, exact native selects, native file inputs, clicks and caller-declared result text. Files must first be approved by the user and registered in `files.json` in the private run directory, as `{"cv":{"path":"/absolute/approved.pdf","sha256":"64-character-sha256"}}`, with file mode 0600. Before each selection the latest registration is read and the hash rechecked; actions use only the fileRef. Selecting a file is not treated as the server having received it. Passwords and other credentials are entered by the user.

User control requests use `request --control`, including `pause`, `inspect`, `resume` and `close`. After pausing, type manually only once inFlight is false; after resuming, the old lease is invalid. `close` releases the connection and the three-page allowance while keeping the actual page and login state; `stop` ends the component after tasks are released and pauses automatic access. New tasks do not need another extension click.

Only HTTP/HTTPS main documents and native forms are supported. Cross-origin iframes, custom upload widgets, components that require a trusted physical click and compatibility with arbitrary sites are not generally guaranteed. If you stop debugging manually in Chrome, that page does not reattach by itself; check the results first. Global authorization does not replace the user's authorization for specific files, terms, sending or final submission. This source module does not update packaged desktop downloads.
