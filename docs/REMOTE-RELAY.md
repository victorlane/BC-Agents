# Connect to another Mac from local BC Agents

[Back to BC Agents](../README.md)

Your local Mac is the controller; the other Mac runs projects and agents. Both connect outward to the same HTTPS relay. The remote Mac needs no public inbound port or Tailscale installation. This provides agent terminal control, not a full remote desktop or file transfer.

## Download and first installation

Open [remote-v0.3.5-preview.1](https://github.com/victorlane/BC-Agents/releases/tag/remote-v0.3.5-preview.1) and download `BCAgents-remote-v0.3.5-apple-silicon.zip`. This preview is for Apple Silicon Macs. It contains `BC Agents.app`, the matching `bin/bca`, an optional Computer Use helper, the follow-up script, setup instructions and file checksums. The app includes the remote gateway, web client and encryption component. Rust is not needed for ordinary sessions. [StepFun](STEPFUN.md) additionally needs Node/Pi and subscription-key setup; follow-up requires a reviewed [AUTOPILOT.md](AUTOPILOT.md) configuration and does not start on installation.

Install Homebrew tmux and your chosen Claude Code or Codex separately, and sign into the agent on the remote Mac. No agents, accounts, projects, sessions, machine identities or relay credentials are included.

1. Use an existing remote desktop connection or local access for initial setup. Download the ZIP and `SHA256SUMS` from the same release. Run `shasum -a 256 -c SHA256SUMS` in the download folder, then unzip.
2. Check that the Mac uses Apple Silicon. Run `shasum -a 256 -c SHA256SUMS` inside the extracted package to verify its files.
3. In Finder, move `BC Agents.app` into your personal Applications folder (`~/Applications`). If BC Agents is already installed, quit the old app and back up both it and `~/.cargo/bin/bca` before replacing them. Do not replace a running app.
4. To use the `bca` command in your terminal, install the CLI the first time by running these commands inside the extracted package (the app carries its matching CLI, so skip the two CLI lines if you only use the app):

   ```sh
   mkdir -p "$HOME/.cargo/bin"
   install -m 755 bin/bca "$HOME/.cargo/bin/bca"
   brew install tmux
   ```

   The app uses its own bundled CLI first and then `~/.cargo/bin/bca`; this does not require Rust. Skip the tmux command if it is already installed. See the [Homebrew website](https://brew.sh/) for Homebrew installation.
5. Open the app. This package is signed with Apple's Developer ID and notarized by Apple; macOS asks once whether to open it. Initial launch, embedded component permissions and native input still need confirmation on the target Mac.
6. Install and sign into the chosen agent, then open a project in remote BC Agents. When first starting Codex through BC Agents, review its displayed hooks before deciding whether to trust them.

BC Agents starts Claude/Codex with the permission setting you chose (in no-confirmation mode if you chose it, or if you upgraded from an earlier version without changing it). Approved devices can enter input into remote agents and create sessions; what an agent can do depends on its login and runtime permissions. Use a dedicated test project for the first connection.

## Relay and pairing

Prepare an HTTPS relay reachable from both ends and its join credential. Your own server administrator supplies these; the repository and package do not provide a public relay account. For self-hosting:

```sh
npm --prefix remote/client ci
npm --prefix remote/client run build
export BCA_RELAY_DOMAIN=relay.example.com
docker compose -f remote/compose.yaml up -d --build
```

These commands assume a dedicated server, your own domain and DNS, and available ports 80/443. With an existing HTTPS service, use the [shared-server instructions](../remote/deploy/README.md) instead of taking its ports. The Docker relay creates its credential at `/data/join-key` in its persistent volume. Transfer it to the remote Mac through your existing secure administration route; never put it in a URL, repository or public screenshot. Use a relay whose web client you trust.

1. **Remote Mac:** in BC Agents' bottom bar, select “Remote Connection → Allow Other Devices to Access This Mac…”. Enter your relay HTTPS URL and join credential, enable it and wait for “Relay connected”. Login startup is optional.
2. **Remote Mac:** select “Pair Device” shortly before connecting. The pairing URL expires after ten minutes; share it only with your own controller.
3. **Local Mac:** select “Remote Connection”, enter a name and pairing URL, then “Connect to Remote Mac”. A controller does not need to enable inbound access to itself.
4. **Remote Mac:** review and approve “BC Agents Controller”. The local Mac can then select a remote session.

Each Mac generates its own identity; do not copy another machine's `~/.bca` directory. “Forget” removes locally saved connection details; “Revoke” on the remote host revokes that device. Keep your existing remote desktop connection for maintenance.

## Daily use

With this version on both Macs, connect locally and choose “New Conversation”, select a registered remote project and installed Claude/Codex, then “Create and Open”. Register a project in remote BC Agents first; install and sign into any missing agent. Model and thinking options use that remote CLI's defaults.

“Disconnect” closes the current connection. Tasks keep running while the remote Mac, tmux and agent remain running. Reconnection does not automatically resend input or repeat session creation. If an input or creation result is uncertain, inspect the terminal or refresh the session list first. A reboot, power loss or system sleep differs from a network disconnection and may end or suspend the process.

Keep the remote Mac running and online. The cup menu can keep it awake; closed-lid operation and unlocking, login and service recovery after reboot need separate confirmation on that machine.

## Preview limits

- Apple Silicon only; no Intel package or Apple notarization.
- Remote logic has been exercised in isolation with test agents. Native first installation of the release package, real Claude/Codex TUIs, cross-country networking and native IME input still need confirmation on the target machines.
- iPhone/Safari and cellular network switching have not been tested. The older [local phone gateway](REMOTE.md) is still separate and does not establish completion of this phone workflow.
- Downloading and installing does not configure your relay, sign into agents or approve pairing automatically.
- This package targets remote agent coding. Prepare the independent computer-use helper separately using the [computer-use guide](COMPUTER-USE.md).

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
