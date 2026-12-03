# Isolated mode: agents in a locked-down Docker container

[Back to BC Agents](../README.md)

An agent normally runs on this computer as you: it can read your files, your SSH keys and cloud credentials, and run anything you can. **Isolated mode** runs it instead in an unprivileged Docker container that sees only its own copy of the project. It is modelled on the Qstars `rootless-agent` dev container, but uses Docker rather than Podman, because most people already have Docker.

## Using it

- **New Task → Run in:** *This computer* (as before) or *Isolated (Docker)*. The choice is stored on the task; every conversation added to the task later runs the same way.
- **Project default:** right-click a project → *Run New Tasks Isolated (Docker)*. New Task starts with the project's default; you can still change it per task.
- **The first isolated start builds the agent image** (`bc-agents/agent:<version>`, a few minutes, once per version); New Task shows its progress. The Setup Checklist has the same build under *Isolated Mode (Docker)*, next to a *Docker* row that says whether Docker is installed, running, rootless or in a virtual machine.
- **Sign in once per project.** Claude Code and Codex inside the container have their own sign-in, kept in a Docker volume per project (`bca-agent-home-<hash>`), so every isolated conversation of that project uses it. Claude asks you to sign in on its first start (it prints a URL and asks for the code). You can also right-click an isolated conversation → *Sign In to Claude / Codex in the Container*, or run `bca sandbox login <project> claude|codex`; Codex uses its device login.
- The sidebar marks isolated conversations with a container icon. *Task Details* shows where the task runs, the image and each conversation's container (`bca-<conversation>`).
- Branch actions (Commit, Rebase, Push, Open Pull Request, Merge, Discard) work as for an own worktree; see below for what differs.

From a terminal:

```sh
bca new claude --isolated --task "Fix the parser"   # started in the desktop app, which must be running
bca sandbox status            # Docker, the image, the isolated conversations
bca sandbox image build       # build the agent image now
bca sandbox shell <conversation>   # a debug shell as dev, in its container (or a new one beside it)
bca sandbox login <project folder> claude
```

## What the container can and cannot reach

| | Isolated agent |
|---|---|
| Your files, home folder, SSH keys, cloud credentials, other projects | **No.** Nothing of the host is mounted except the folders below. |
| The project | Its own clone, mounted read-write at `/workspace`. Not the project folder, not a worktree of it. |
| Its sign-in and agent settings | The project's home volume at `/home/dev` (a Docker volume, not a host folder). |
| Its transcripts | Claude's `~/.claude/projects` and Codex's `~/.codex/sessions` are host folders under `~/.bca/app/sandbox/<conversation>/`, so BC Agents' search, checkpoints and Changes tab read them. |
| BC Agents | Only a spool folder (`/bca/spool`) its hooks write status events into, and a read-only hooks file. |
| The Docker socket, the host network, devices | **Never** mounted or shared. |
| Root | No: it runs as user `dev` (uid 1000), not in sudoers, with every Linux capability dropped, `no-new-privileges` (setuid programs cannot gain privileges), Docker's default seccomp profile, a read-only root filesystem with a private `/tmp`, and limits of 4096 processes and 8 GB of memory. Everything system-wide is installed when the image is built. |
| The network | **Yes.** It needs the model's API. It can also reach anything else on the internet, and `host.docker.internal` (services on this computer). This is the main thing isolation does not cover today. |
| Environment variables, API keys | None of yours, unless you pass one on purpose: `bca sandbox env <conversation> ANTHROPIC_API_KEY` (from its next start). Only the name is kept and passed; Docker takes the value from the app's environment, so it never appears on a command line. |
| MCP servers | Only HTTP servers without headers (project memory included; `localhost` becomes `host.docker.internal`). Servers that run a program (stdio) would need that program in the image, and servers with headers usually carry credentials; both are left out. |

### Why not a worktree, and why git on the host is hardened

A Git worktree's `.git` is a pointer into the host repository's `.git`. An agent that can write there can plant hooks or config (`core.fsmonitor`, a filter driver, `core.hooksPath`) that **run on the host** the next time you, your editor or BC Agents runs git. So an isolated agent gets a standalone clone (`git clone --no-hardlinks`) at the path an own worktree would have (`<repo>-wt/<task>-<agent>`, branch `bca/<task>/<agent>`); its origin is removed, and the host repository is never mounted.

The clone's `.git` is still writable by the agent, so BC Agents treats it as untrusted. Every git command BC Agents runs in it:

- first checks the clone: `.git` must be a real folder (not a link or a `gitdir:` file), with no `commondir`, no object alternates and no links where git writes, and its config may not set anything that runs a command or points elsewhere (`include`, `includeIf`, filter and diff drivers, merge drivers, `core.worktree`, `extensions.worktreeConfig`). A clone that fails is refused, with a message;
- runs with the git and work folders pinned (`GIT_DIR`, `GIT_WORK_TREE`), no system config, no replace refs, and `-c core.hooksPath=/dev/null -c core.fsmonitor=false -c protocol.file.allow=never` plus pagers, editors, SSH commands, credential helpers and signing switched off.

The task note (goal, base) of an isolated clone is kept on the host (`~/.bca/app/sandbox/<conversation>/bca-task.json`), not in its `.git`, so the agent cannot change what Rebase or Merge go back to.

### Credentials stay on the host

Push, Open Pull Request and Merge never run in the container. The host repository fetches the clone's branch (a fetch from the checked clone; no hooks run on either side), then pushes or merges from there with your usual credentials and `gh`. Rebase fetches the host's current base into the clone and rebases there, hardened. **Merge does not run the repository's configured checks** (`git config bca.check`) for an isolated branch: they would run the agent's code on this computer. Checks you pass explicitly (`bca git merge <c> --check …`) do run.

### Hooks from inside the container

The agent's hooks call the image's own `bca`, which (with `BCA_SPOOL` set) writes each event as a JSON file into the spool. The app takes them in a few times a second, applies them exactly as a host `bca hook` would (status, waiting line, session id, turn snapshots, checkpoints) and deletes them. A spool file is untrusted: the conversation is the one whose folder it is in (never a name in the file), it must be a regular file under 256 KiB, an event BC Agents hooks, of the conversation's own kind, and paths in it are mapped from `/workspace` to the clone (anything else is not). Malformed files are dropped and logged in `hook-errors.log`. Without the app, `bca sandbox ingest [--watch]` applies them.

Isolated conversations do not get BC Agents' startup notes (the task file, `bca ask`/`bca tell`), since those commands do not work from inside the container.

## Docker on each system

| System | Engine | Boundary |
|---|---|---|
| macOS | Docker Desktop, OrbStack, Colima (all give the `docker` command) | The container runs in a Linux virtual machine: an escape from the container still lands in the VM, not on your Mac. |
| Windows | Docker Desktop with the WSL 2 backend | Also a virtual machine. Not tested yet; see below. |
| Linux, rootless Docker | Preferred. Install: `curl -fsSL https://get.docker.com/rootless \| sh` ([docs](https://docs.docker.com/engine/security/rootless/)) | The daemon itself runs as you: an escape gets your user, not root. |
| Linux, rootful Docker | The distribution's `docker` package | Works, but the daemon runs as root: a container escape would be root on the host. The Setup Checklist flags it. |

BC Agents detects this with `docker info` (`SecurityOptions` containing `rootless` or `name=userns`, and the operating system name for the VM engines). It never installs Docker; when Docker is missing or not running, starting an isolated task says how to install or start it.

Podman's `--userns=nomap` (the container user has no mapping to your user at all) has no Docker equivalent; running as uid 1000 with no capabilities and no new privileges, inside a VM or rootless daemon, is the Docker counterpart.

## The image

`packaging/agent-image/Dockerfile`: Debian (trixie) slim with git, curl, ripgrep, jq, Python 3 and Node.js, Claude Code and Codex installed with pinned versions, and a Linux `bca` built from source in a multi-stage Rust build (only the CLI). `bca sandbox image build` builds it from the BC Agents checkout the app was built from when that is still there (`BCA_SOURCE_DIR` names another), otherwise from the release's source on GitHub. `BCA_SANDBOX_IMAGE` replaces the image (a registry image later, or a test image). Pulling a published image from a registry is planned; the tag and `BCA_SANDBOX_IMAGE` are where it fits in.

The build leaves Docker's build cache (the Rust and npm layers) in Docker; `docker builder prune` clears it.

## Not covered yet

- **Network:** the container can reach the internet and this computer's services. A "no network except the model API" mode is planned; the placement already has a `network` field for it.
- **A semi-sandbox** (the agent sees your project folder read-only, or works on the host with a narrower set of permissions) is planned as a third choice next to *This computer* and *Isolated*.
- **Windows** has not been tested: the launch line is a POSIX shell line, as on macOS and Linux.
- **Linux rootless Docker** has not been tested on a real machine: files the agent writes in the clone are owned by a sub-uid on the host there, which BC Agents' own git commands can read but you may not be able to delete without `podman unshare`/`rootlesskit`-style tools.
- Other agents (Kimi, Antigravity, opencode, Pi, Qwen, StepFun) write their hook setup into files on the host; they cannot run isolated yet. Claude Code, Codex, a terminal and plain commands present in the image can.
