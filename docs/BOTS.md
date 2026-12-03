# Bots

Open **Bots** in the sidebar. The page has three parts:

- **Built-in roles**: the Project Manager and Daily Analysis, each a resident conversation in its own folder
  (`<home>/pm`, `<home>/daily`) whose `CLAUDE.md` / `AGENTS.md` hold its duties. Start or open them as before, and
  pick the agent each one runs. The Daily Analysis card also shows its schedule (the built-in automation
  `daily-analysis`, off until you turn it on), with On/Off, Run Now and **Edit Schedule**, which opens Automations.
- **Custom bots**: named agent setups for a recurring job (below).
- **My Bots**: the companion bots, as before.

## Custom bots

A custom bot is an automation with a fixed identity ([AUTOMATIONS.md](AUTOMATIONS.md)). Each one has:

| Setting | |
|---|---|
| Name | lowercase letters, digits and dashes; it is also its file name |
| Project, agent, model | Claude Code or Codex, in that project; optionally an own worktree and branch per run |
| Instructions | standing instructions, put before every run's prompt (with "You are the bot …") |
| Each run | what a run is asked to do; `{date}`, `{yesterday}` and `{event}` are filled in |
| When | schedules and triggers, as for automations; none: only when run by hand |
| MCP servers | which of BC Agents' servers (MCP Servers page) it gets. A run gets **exactly** these, plus memory, instead of the project's servers and the task sources' |
| Memory | the project's bank, or a bank of its own, `bot-<name>`, while memory is on (Memory page) |
| Permissions | the app's setting, *Ask first* or *Skip approvals*, for its runs only |
| bca commands | which `bca` subcommands it may run (from the automations' allowlist). Written into its instructions as `bca status`, `bca tell` …; **not enforced**: an agent that ignores its instructions can still run other commands, so keep its permissions at *Ask first* if that matters |
| Limits | runs at once (1) and runs a day (24) |

Each run is a new conversation tagged with the bot: `<home>/automations/agents/<conversation>.json` records the bot,
its permission choice, its MCP servers and its memory bank, so resuming the conversation starts it the same way, and
its memory notes name the bot's bank. Its card shows its next run and last result (click it to open the
conversation), with **Run Now**, **Pause** / **Resume**, **Edit** and **Delete**. Deleting a bot leaves its
conversations alone.

Bots are files: `<home>/bots/<name>.json` (the app's home is `~/.bca/app`), so a plugin or a teammate can ship one.
A file whose `name` does not match its file name, or that cannot be read, is left out with a message on stderr. The
companion bots' folders live beside them in `<home>/bots/`.

## bca bot

```sh
bca bot list [--json]
bca bot add triage --project ~/code/app --agent claude \
    --instructions 'You triage new GitHub issues: label them and propose an owner.' \
    --prompt 'Go through the issues opened since yesterday.' \
    --weekdays 08:30 --mcp github --own-memory --permissions own --allow status,tell
bca bot edit triage --every 4h --clear-mcp --mcp kaneo
bca bot run triage [--force]
bca bot pause triage  |  bca bot resume triage
bca bot remove triage
```

`edit` replaces what is given (`--clear-when`, `--clear-mcp`, `--clear-allow` empty a list; `--no-worktree` and
`--shared-memory` turn those off). `bca automation list` and `history` show a bot as `bot:<name>`.

## Limits of this version

- A bot runs on this computer; automations can run on a joined machine, bots not yet.
- Accounts are not chosen per bot: BC Agents has no per-agent accounts to pick from.
- The companion bots and the built-in roles cannot be edited into scheduled bots; make a custom bot for that.
