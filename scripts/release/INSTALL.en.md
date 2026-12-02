# BC Agents {{VERSION}} preview · Apple Silicon

The app, CLI and optional Computer Use helper are a matching set. Quit BC Agents before replacing it and back up the old app and CLI. Keep existing session and settings directories.

Later upgrades: from this version on BC Agents updates itself (BC Agents → Check for Updates…, plus a quiet check once a day after opening); the CLI inside the app and an installed Computer Use helper come along. Only a CLI installed separately in `~/.cargo/bin` needs reinstalling from the new package.

1. Run `shasum -a 256 -c SHA256SUMS` next to the downloaded archive; unzip and run it again inside this directory.
2. Use Finder to copy `BC Agents.app` into `~/Applications`; create that folder for a first installation.
3. Optional: to use the `bca` command in your own terminal, install the matching CLI from this directory. The app carries the same CLI inside (`BC Agents.app/Contents/Resources/bin/bca`), so conversation status, notifications and the project manager (项目经理) work without this step:

   ```sh
   mkdir -p "$HOME/.cargo/bin"
   install -m 755 bin/bca "$HOME/.cargo/bin/bca"
   rm -rf "$HOME/.cargo/bin/web" && ditto bin/web "$HOME/.cargo/bin/web"
   ```

4. Nothing else to install first: BC Agents carries tmux (`Contents/Resources/bin/tmux`, used only when no tmux is installed) and needs no Rust toolchain. When the app opens, its first screen finds the agents and projects on this Mac; a missing agent installs with one click (Install runs its official installer in a BC Agents terminal tab, where you see it work; npm-based agents need Node.js first), then tick the projects and press Start. BC Agents → Setup Checklist… shows the rest later: Sign In, browser use, Computer Use and notifications, one button each. Permissions default to Agent's own settings; the No confirmation switch on that screen is off. [Remote setup and pairing](docs/REMOTE-RELAY.md) is only for connecting another Mac. The package is signed with Apple's Developer ID and notarized by Apple, so macOS asks only once whether to open it. 0.4.6 and earlier were signed with BC Agents' own certificate: coming from one of those, grant the Computer Use helper Accessibility and Screen Recording once more; from then on every release has the same signature and keeps them.
5. StepFun uses Step Plan subscriptions and additionally requires Node.js 20.6+, isolated Pi 0.73.1 and key setup. See [STEPFUN.md](docs/STEPFUN.md), including desktop-vault compatibility and standalone CLI environment injection. Neither runtime nor keys are bundled.

Optional Computer Use: BC Agents → Setup Checklist… → Computer use → Set Up copies the helper BC Agents carries into `~/Applications` and opens its permission window (the first `bca computer` command, or `bca computer install`, does the same copy). By hand instead: back up an existing `~/Applications/BC Agents Computer Use.app`; stop its bridge with the installed CLI's `bca computer stop` before replacement. In Finder, copy `helpers/BC Agents Computer Use.app` into `~/Applications`. Do not launch a development copy from the package. Run `bca computer doctor`, then `bca computer permissions` only if needed; set Accessibility and Screen Recording permissions yourself. See the [guide](docs/COMPUTER-USE.md). Skip this helper if unused.

The independent `scripts/autopilot.py` needs Python 3.9+, signed-in Codex and a reviewed run configuration. It follows existing Codex sessions, not StepFun. Installation does not start it: read [AUTOPILOT.md](docs/AUTOPILOT.md). Browser Use sets up its runtime on first use (or `bca browser install`, or Setup Checklist → Browser use); it needs Node.js 20+, see [BROWSER-USE.md](docs/BROWSER-USE.md). The `bca web` page pool runtime is in `bin/web` and is installed with the CLI; it also needs Node.js 18+ and a running local Playwright headless Chromium server, see [WEB-POOL.md](docs/WEB-POOL.md).

No accounts, projects, sessions, device identities, server credentials, Pi/Node or browser runtime are included. Native first installation, physical remote Macs and cross-country input still require target-device confirmation. This package does not automatically upgrade a relay or another device.
