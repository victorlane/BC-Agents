# BC Agents web: several agents browsing in parallel

`bca web` lets several agents research at once, each in its own isolated headless page. How many can run at once depends on the machine's free memory; when full, requests queue automatically, and each agent releases its page when done. It does not take over your own browser and keeps no logins; for a visible window, login state or screenshots use [`bca browser`](BROWSER-USE.md).

## Install and start

Needs Node.js 18+ and a Playwright headless Chromium server already running locally (for example `chromium.launchServer({ headless: true, port: 9339, wsPath: 'pw' })`). `bca web` never downloads or starts a browser itself.

```bash
cargo install --path . --locked --force
npm --prefix web ci --ignore-scripts      # installs only a pinned playwright-core
bca web serve --endpoint ws://127.0.0.1:9339/pw
```

The `web/cli.mjs` next to `bca` in the install package is used first; `BCA_WEB_RUNTIME` can point elsewhere. The run directory defaults to `~/.bca/web`; change it with `BCA_WEB_HOME`. Client and server Playwright versions must match.

## Local and private addresses

Task pages cannot open local or private addresses by default: loopback (`127.0.0.0/8`, `localhost`, `::1`), private ranges (`10/8`, `172.16/12`, `192.168/16`, `100.64/10`, `fc00::/7`), link-local and cloud metadata (`169.254.0.0/16`, including `169.254.169.254`; `fe80::/10`, `fd00:ec2::254`), `0.0.0.0`, multicast and reserved ranges, and the IPv6 forms of these addresses (`::ffff:127.0.0.1`, NAT64, 6to4).

All network requests from every task page go through the service's own local proxy: it resolves names itself, checks the address, and connects only to the address it checked. So not just the first URL, but navigations, redirects, images, frames and script requests in the page, and names that only resolve to a private address at lookup time, all fail to reach these addresses. A blocked `open` or `navigate` returns `ADDRESS_BLOCKED` (for a navigation, `navigation_failed` with `code:"ADDRESS_BLOCKED"`), and the task stays usable.

When you really need a local page (for example your own dev server), allow it explicitly when starting the service; it is off by default:

```bash
BCA_WEB_ALLOW_LOCAL=127.0.0.1:3000,localhost:5173 bca web serve --endpoint ws://127.0.0.1:9339/pw
bca web serve --endpoint ws://127.0.0.1:9339/pw --allow-local 127.0.0.1:3000
```

Each entry is `host:port`, or just `host` (any port), comma-separated; `*` allows every local and private address. Use it only when you fully trust the task content.

## How many at once

A quarter of currently available memory at 256 MiB per task, capped at the number of CPU cores, minimum 1. For example, 32 GB, 10 cores and about 70% memory free gives 10. `capacity` in `bca web status` shows the limit, its basis, how many are in use and how many are queued; `BCA_WEB_MAX_TASKS` (1 to 32) fixes the limit.

When full, `open` queues for up to 30 seconds and continues as soon as a task is released or memory frees up; if still full it returns `CAPACITY_REACHED`. Add `"wait":false` to skip the queue.

## One agent's research flow

Each request is one line of JSON on stdin: `printf '%s\n' '<JSON>' | bca web request`.

1. `{"method":"open","task":"t1","url":"https://..."}`: creates this task's own isolated page.
2. `{"method":"join","task":"t1","label":"A"}` returns an `actorId`; `{"method":"claim","task":"t1","actorId":"..."}` returns a `lease`.
3. Read: `{"method":"find",...,"queries":["keyword"],"scope":{"role":"main","name":""}}` returns only body text snippets near the keywords, with source URLs; `observe` returns the page structure (ARIA).
4. Navigate: `{"method":"act",...,"requestId":"nav-1","sequence":1,"operation":{"type":"navigate","url":"..."}}`.
5. Done: `{"method":"close","task":"t1","actorId":"...","lease":{...},"discard":true}` releases the page, and queued tasks continue right away.

A page counts as opened once its response starts, with up to 5 more seconds for loading; `loaded:false` means it is still loading but the body is readable. If the page's head resources never arrive and the body area cannot be built, `find` reads the HTML body received so far instead (returns `source:"html"`) without running scripts, and `observe` returns `PAGE_NOT_READY`. A failed navigation returns `navigation_failed` and a read timeout returns `READ_FAILED`; neither stops the task from being used.

## Filling, clicking and your control

`fill_form` (textbox) and `click` need a role/name that appears exactly once in the current observation, and bind to the control as it was when observed. Observations and action receipts carry `pageId` and `documentId`. If the page reloaded or the old control was replaced, an action stopped before dispatch returns `phase:"not_dispatched"`; observe again, then act with a new `requestId` and the next `sequence`.

If an action's outcome is unknown after it started, it returns `phase:"outcome_unknown"` and the task pauses; the old action is never resent automatically. You check with `bca web request --control`, then `resume` or `close`. Several actors can queue and hand over the same task (`wait`, `yield`); an actor that handed over can no longer write.

When a page is stuck in a script, reads and pre-dispatch checks wait at most 5 seconds and return `PAGE_UNRESPONSIVE` (`not_dispatched`), so a task never stays in flight forever. While calls are still in flight, you can force a release with `close` plus `"force":true`. With many tasks and queued actors, `status` pages its output and marks `truncated:true`; fetch the next page with the returned `nextCursor` as `{"method":"status","cursor":N}`, and add `"task":"t1"` for one task's full status. Body text, observations and the fallback HTML are rejected before being sent back when over the size limit (observations by the snapshot size estimated in the page, HTML by its final size once received). Pages that arrive late after an open timeout still count against capacity until the browser confirms they closed; `cleanup` in `status` lists them, and you can retry closing them with `{"method":"cleanup"}` (`--control`).

This tool records only task and page IDs and execution phases; it never stores page text, filled-in content, cookies or screenshots. The run directory is tightened to `0700` at startup, `control.json` and the socket to `0600`, and `control.json` is written atomically. It is not a multi-user security sandbox: any program running as the same system user can reach the local control endpoint.
