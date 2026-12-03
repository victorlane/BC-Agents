# Connecting to BC Agents from your phone

Your phone connects to BC Agents conversations already running on your computer. The computer runs the agents; the phone shows the same terminal and sends input. If the phone closes the page or drops off the network briefly, the agent keeps running.

## Start locally

Install once from the project directory:

```sh
bash scripts/install-remote.sh
bca remote start
```

Open `http://127.0.0.1:3842` in the computer's browser. Run the following in a terminal on the computer to see the access code, then enter it on the page:

```sh
bca remote code
```

The access code is only shown on this machine and never put in the URL. A web login lasts 12 hours; after restarting the remote service you log in again. The service listens only on the local address.

## Connecting from your phone over the internet

1. Install [Tailscale](https://tailscale.com/download) on the computer and the phone, sign in to the same account and connect. You approve the macOS network extension and sign in yourself.
2. In a terminal on the computer run:

   ```sh
   tailscale serve status
   tailscale serve --bg 3842
   ```

   Check the existing configuration first; if Serve already shares other services, keep their entries and pick another HTTPS port for BC Agents, for example `tailscale serve --bg --https=8443 3842`.
3. Open the `https://…ts.net` address the command prints in the phone's browser and enter the BC Agents access code from the computer. Use the browser's "Add to Home Screen" to keep a shortcut.

This uses Tailscale Serve's private HTTPS entry point, so both the computer and the phone must be connected to Tailscale. See the [Serve documentation](https://tailscale.com/docs/features/tailscale-serve) and the [command reference](https://tailscale.com/docs/reference/tailscale-cli/serve).

## Using it on the phone

- Conversations are grouped by task and show states such as running, waiting for your reply and waiting for your approval; tap one to see its terminal.
- Type text, including multiple lines, in the reply box at the bottom and tap "Send". The draft clears once the terminal confirms the write; new text you type while waiting is kept.
- Answer approval requests the way the agent's own interface expects, using the terminal keyboard or the arrow, Enter, Esc and other keys below it.
- The terminal keeps the desktop's width; scroll sideways on the phone to see it. A remote client never squeezes another connected desktop client narrower.
- The page reconnects automatically. While disconnected you cannot send; an unconfirmed reply stays on the page. Look at the terminal before deciding whether to resend. The page never resends input on its own.
- "Log out" revokes this login and closes the connection; the agent keeps running.

## Stop and update

```sh
bca remote status
bca remote stop
```

Stopping the service closes all remote connections and keeps the BC Agents sessions. The web page and standalone service are installed in `~/.bca/remote`, with the log at `~/.bca/remote/server.log`. The access code is stored in a file only the current user can read; do not share the access code or the directory.

To update, stop the remote entry point first, then run the install command again. Installation keeps the previous CLI, remote service and web components, and does not replace BC Agents.app.

The computer must be on, online and awake; while it sleeps you cannot connect. Use BC Agents' cup button to keep it awake. After restarting the computer, run `bca remote start` again. The first version does not include push notifications, file transfer, remote desktop or its own QR pairing/relay.

## Development

```sh
cargo build --bin bca
cargo build --manifest-path remote/Cargo.toml
npm --prefix remote/client ci && npm --prefix remote/client run build
npm --prefix remote/client test
node remote/tests/acceptance.cjs
```

The acceptance check uses a separate tmux socket and its own test program, state directory and browser context, and never types into a real agent. Screenshots and results go to `target/remote-acceptance/` by default.
