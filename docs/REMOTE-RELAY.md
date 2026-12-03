# Connect to another Mac from local BC Agents

[Back to BC Agents](../README.md)

Your local Mac is the controller; the other Mac runs projects and agents. Both connect outward to the same HTTPS relay. The remote Mac needs no public inbound port or Tailscale installation. This provides agent terminal control, not a full remote desktop or file transfer.

## Install on both computers

Install BC Agents on the computer you sit at and on the one that runs the agents, as in [the install guide](INSTALL.md). The app includes the remote gateway, its web panel and the `bca-remote` CLI; nothing else is needed. On the computer that runs agents, install and sign in to the agents you will use there.

## Over your tailnet (no relay)

If both computers are signed in to the same [Tailscale](https://tailscale.com) account:

1. **On the computer that runs the agents:** Machines → This Computer → Turn On (or `bca remote expose tailnet`). BC Agents publishes itself at `https://<machine>.<tailnet>.ts.net` through Tailscale Serve, reachable only from your tailnet. HTTPS certificates must be enabled for the tailnet (Tailscale admin console → DNS).
2. **On the computer you sit at:** Machines → Search Tailnet, then Ask to Join next to the machine. The page shows a six-digit code and waits.
3. **Approve the request** where you trust it: on that machine's Remote Access page (Needs Approval, or `bca remote approve <request>`), or from a device that machine already approved (Machines page, or `bca remote allow <request> --mac <name>`). Approve only if the code shown there matches. Requests expire after ten minutes; at most three wait at once.

Being signed in to your Tailscale account only lets a device ask; nothing is granted until a person approves it. Revoke a device on its host at any time.

## Relay and pairing

Prepare an HTTPS relay reachable from both ends and its join credential. Your own server administrator supplies these; the repository and package do not provide a public relay account. For self-hosting:

```sh
npm --prefix remote/client ci
npm --prefix remote/client run build
export BCA_RELAY_DOMAIN=relay.example.com
docker compose -f remote/compose.yaml up -d --build
```

These commands assume a dedicated server, your own domain and DNS, and available ports 80/443. With an existing HTTPS service, use the [shared-server instructions](../remote/deploy/README.md) instead of taking its ports. The Docker relay creates its credential at `/data/join-key` in its persistent volume. Transfer it to the remote Mac through your existing secure administration route; never put it in a URL, repository or public screenshot. Use a relay whose web client you trust.

1. **Computer that runs the agents:** open Remote Access in the sidebar, enter your relay HTTPS URL and join credential, Save, then Turn On and wait for the relay to show as connected. Start at login is optional.
2. **Same computer:** press Pair Device shortly before connecting. The pairing address expires after ten minutes; share it only with your own controller.
3. **Computer you sit at:** joining by pairing address is not in the native app yet (it joins over the tailnet, above). Until it is, use the web panel: open the pairing address in a browser.
4. **Computer that runs the agents:** review the request under Needs Approval and approve it.

Each Mac generates its own identity; do not copy another machine's `~/.bca` directory. “Forget” removes locally saved connection details; “Revoke” on the remote host revokes that device. Keep your existing remote desktop connection for maintenance.

## Daily use

On the computer you sit at, Machines lists each joined machine with its conversations. Register a project in remote BC Agents first; install and sign into any missing agent. Model and thinking options use that remote CLI's defaults.

“Disconnect” closes the current connection. Tasks keep running while the remote Mac, tmux and agent remain running. Reconnection does not automatically resend input or repeat session creation. If an input or creation result is uncertain, inspect the terminal or refresh the session list first. A reboot, power loss or system sleep differs from a network disconnection and may end or suspend the process.

Keep the remote Mac running and online. The cup menu can keep it awake; closed-lid operation and unlocking, login and service recovery after reboot need separate confirmation on that machine.

## Preview limits

- macOS on Apple Silicon and Windows; the Mac app is not notarized (see the [install guide](INSTALL.md)).
- Remote logic has been exercised in isolation with test agents. Native first installation of the release package, real Claude/Codex TUIs, cross-country networking and native IME input still need confirmation on the target machines.
- iPhone/Safari and cellular network switching have not been tested. The older [local phone gateway](REMOTE.md) is still separate and does not establish completion of this phone workflow.
- Downloading and installing does not configure your relay, sign into agents or approve pairing automatically.
- Remote access targets agent coding. Computer Use is set up separately; see the [computer-use guide](COMPUTER-USE.md).

## CLI and MCP

Once a remote Mac is paired in the desktop app, the same computer can control it from the command line without switching or changing the local BC Agents window:

| Command | Purpose |
|---|---|
| `bca remote agents [--all]` | List remote sessions and their status (`--all` includes exited ones) |
| `bca remote new <project> [claude\|codex]` | Start a session in an existing remote project |
| `bca remote tell <session> <text…> [--done [s]]` | Send text and press Enter; `--done` waits until it stops and returns the screen |
| `bca remote keys <session> <key…> [--done [s]]` | Press keys to answer prompts: enter esc tab up down left right space backspace ctrl-c or a single character |
| `bca remote wait <session…> [--all] [--timeout s]` | Wait for one or more sessions to stop (needs reply, needs approval or exited) and return their screens |
| `bca remote read <session>` | Read the current screen |
| `bca remote close <session>` | Make the Claude or Codex agent in that session exit |

`bca remote mcp` serves the same seven tools over stdio MCP:

```
claude mcp add --scope user bca-remote -- ~/.bca/remote/bin/bca-remote mcp
codex mcp add bca-remote -- ~/.bca/remote/bin/bca-remote mcp
```

Codex times out tool calls fairly early by default; for long waits add `tool_timeout_sec = 3600` under `[mcp_servers.bca-remote]` in `~/.codex/config.toml`.

Limits: `read` returns only the current screen, not earlier output; the remote protocol cannot delete records of exited sessions.
