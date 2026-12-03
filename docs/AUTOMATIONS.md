# Automations

An automation is a prompt BC Agents sends on a schedule or when something happens: to a new conversation, to an
existing one, or a `bca` command it runs. Open **Automations** in the sidebar (or the switcher, ⌘P), or use
`bca automation` in a terminal.

**The app must be running.** The scheduler lives in the BC Agents app's background: nothing runs while the app is
closed, and BC Agents installs no launchd job or other system scheduler. A schedule missed while the app was closed
runs **once** when the app starts again (the latest missed minute, looked for up to 35 days back), not once per
missed minute. Keep the Mac awake with the cup menu if runs must happen at night.

## When

An automation has any number of schedules and triggers; with none it runs only when you run it by hand. In the
editor each is one line, and `bca automation add` takes the flags in brackets.

| Line | Flag | Runs |
|---|---|---|
| `daily 09:10` | `--at 09:10` | every day at that time (this computer's time zone) |
| `weekdays 08:30` | `--weekdays 08:30` | Monday to Friday |
| `every 30m`, `every 2h` | `--every 30m` | on the clock: every 60 minutes is on the hour |
| `cron 0 9 * * 1-5` | `--cron '0 9 * * 1-5'` | a 5-field cron expression (minute, hour, day, month, weekday; `*`, numbers, `a-b`, `*/n`, `a-b/n`, lists; 0 or 7 is Sunday; when both day fields are set, either one matches) |
| `on source NAME [PROJECT]` | `--on source:NAME` | a new open item appears in that task source for the project (read every five minutes) |
| `on ci-failed [PROJECT]` | `--on ci-failed` | a conversation's pull request gets a new failing check |
| `on pr-review [PROJECT]` | `--on pr-review` | a conversation's pull request gets a new review comment |
| `on finished [CONVERSATION or PROJECT]` | `--on finished[:NAME]` | a conversation finishes its turn or ends (never one this automation started) |
| `on file PATH` | `--on file:PATH` | the file, or anything in the folder, changes |
| `on webhook` | `--on webhook` | its webhook URL is called |

Triggers take note of what is there when they first look: old items, failures and comments never fire. In the CLI
the project of a trigger is `--project`; without it, any project. Pull requests and CI are those the sidebar follows
(an own worktree's pushed branch, read every two minutes while the window is open, with `gh` signed in).

**Webhooks.** Each webhook trigger has its own secret token. The endpoint is
`http://127.0.0.1:<port>/hook/<token>`; GET and POST work, and a POST body (up to 64 KB) becomes the event the
prompt gets. It listens on 127.0.0.1 only, on a port picked when the app first starts and kept in
`<home>/automations/webhook.json`. The page shows each URL with a Copy button; `bca automation list` prints them.
Reaching it from other computers is your choice and your setup (for example `tailscale serve` on your tailnet, or a
tunnel); BC Agents exposes nothing itself. Anyone with the URL can start the automation, so treat it as a secret and
make a new trigger (a new token) if it leaks.

## What

- **New conversation**: Claude Code or Codex in a project, with a model, in the project folder or in an own worktree
  and branch (named after the automation). The prompt is its first message, delivered by the app once the
  conversation is up (as a task source's item is). The conversation joins its project's task in the sidebar.
- **Send to a conversation**: the prompt is queued to an existing Claude Code or Codex conversation, delivered when
  it is free. Name it by its name or tab label, or `role:daily`, `role:pm`, or `bot:NAME` (that bot's newest open
  run). A conversation waiting for approval, starting or ended cannot take it; the run fails with that reason.
- **Run a bca command**: one of `status`, `tell`, `read`, `inbox`, `ask`, `ls`, `changes`, `review`, `git`,
  `source`, `mcp`, `signs`, `workspace`, `automation`, `bot`. Never a shell: the words go to `bca` as they are. Its
  output (the last 4 KB) is kept in the history. It is stopped after 10 minutes.

In the prompt, `{date}` is today, `{yesterday}` the day before (`YYYY-MM-DD`), and `{event}` what happened (the item,
the failing checks, the comment, the webhook body). A trigger's event is added at the end when the prompt does not
place it.

**Where.** This computer, or a joined machine (Machines). On a machine, a new conversation starts in the project path
you give (as that machine has it) and gets the prompt once it waits for input (up to two minutes); model and own
worktree are this computer's only. Runs on a machine always start from the app: `bca automation run` of one asks the
app to run it.

## Safety

- **Permissions**: the app's setting, or for this automation only *Ask first* (`own`) or *Skip approvals*
  (`bypass`). It is kept beside the conversation (`<home>/automations/agents/<name>.json`), so a resume starts it the
  same way.
- **Runs at once**: 1 by default. A run counts as going while its conversation starts, works, waits for approval or
  has not had its prompt yet, and while its command runs. Events that come meanwhile wait (up to 20) and run in
  order when it is free.
- **Daily cap**: 24 runs a day by default. Once reached, waiting events are dropped and recorded as skipped, with a
  notification. Raise it for frequent schedules (`every 15m` is 96 runs).
- Run Now and `bca automation run` respect both; `--force` ignores them.
- A failed run, a failed command and a reached cap give a notification; clicking it opens this page.

## The page

Each automation shows when it runs, what it does, its next run and its last result (with what its conversation is
doing now), an **On/Off** switch, **Run Now**, **Edit**, **History** and **Delete**. History lists what each run did;
click one that started or was sent to a conversation here to open it. **New Automation** opens the editor sheet.

## bca automation

```sh
bca automation list [--json]
bca automation add 'Morning check' --weekdays 08:30 --new claude --project ~/code/app --worktree \
    --prompt 'Check the overnight CI runs of {yesterday} and fix what broke.'
bca automation add 'Review comments' --on pr-review --project ~/code/app --tell claude-app-3 \
    --prompt 'A reviewer commented: {event}'
bca automation add 'Status mail' --every 2h --command 'status --json'
bca automation add 'Deploy hook' --on webhook --new codex --project ~/code/site --prompt 'Deploy finished: {event}'
bca automation edit <id> [--at …] [--prompt …] [--clear-when] [--daily-cap 48] [--permissions own|bypass|app]
bca automation run <id> [--force]
bca automation enable <id>  |  bca automation disable <id>
bca automation history <id> [--limit 50] [--json]
bca automation remove <id>
```

The id is made from the name. `edit` replaces the parts given: new schedule flags replace all schedules and
triggers.

## Files

- `<home>/automations.json`: the definitions (the app's home is `~/.bca/app`).
- `<home>/automations/runs.jsonl`: one line per run (cut to its newest 2000 lines past 1 MB).
- `<home>/automations/state.json`: what the scheduler remembers (the time it looked up to, what each trigger has
  seen, events waiting).
- `<home>/automations/agents/<conversation>.json`: the automation and bot that started a conversation, and its
  permission, MCP and memory choices.

## Daily Analysis

Daily Analysis is the first built-in automation (`daily-analysis`). It is off until you turn it on (Automations, or
the Daily Analysis card on the Bots page); it cannot be deleted. Daily at 09:10 it sends `Start analysis
<yesterday>` to the open Daily Analysis conversation, as **Request Analysis** does; it never starts or resumes that
conversation. With a reports folder and a first day set, it asks instead for the oldest day whose `YYYY-MM-DD.md` is
missing or empty, at most three times per day, as `scripts/daily-analysis.py` did. See
[DAILY-ANALYSIS.md](DAILY-ANALYSIS.md).

Custom bots are automations with a fixed identity: see [BOTS.md](BOTS.md). A "start a goal" action is not there yet.
