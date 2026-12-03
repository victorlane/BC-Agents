# Lead

A Lead is an agent that you start on a long goal. It plans, starts workers, reviews and merges their work, and keeps going for days or weeks. The goal can be free text, an item of a task source (for example a Kaneo task) or a milestone (for example a GitHub milestone).

The Lead does not keep its state in its conversation. It keeps its state in files in its run folder. BC Agents restarts the Lead in **shifts**: each shift is a fresh conversation that reads the files. BC Agents does the waiting: the Lead does not poll. BC Agents wakes the Lead with a message only when something happens.

## Starting a Lead

- **Start Lead…**: File > Start Lead…, the **Start Lead…** button on the Leads page, or the quick switcher.
- `bca lead start "<goal>" [options]` in a terminal. The project defaults to the current folder.

| Field | Meaning |
|---|---|
| Project | A Git repository with at least one commit. |
| Goal | What must be true when the Lead is done. You can leave it empty when you pick a task source. |
| Task source | Optional. A source from [Task Sources](MCP.md#task-sources), with an item id or a milestone. BC Agents reads the source every 10 minutes and wakes the Lead when a new item arrives. |
| Agent | Claude Code (the default) or Codex. The workers use the same agent. |
| Runs on | This computer. Joined machines show as "coming": see [Limits](#limits). |
| Workers at once | The maximum number of workers that run side by side. The default is 2. |
| Daily budget | The number of turns for one day (UTC), for the Lead and its workers together. Empty means no limit. |
| Deadline | Optional. `2027-01-31` (the end of that day, UTC), `2027-01-31T18:00` (UTC), or `14d` from now. At the deadline, BC Agents stops the Lead and its workers. |

`bca lead start` options: `--project dir`, `--agent claude|codex`, `--max-workers N`, `--daily-turns N`, `--deadline D`, `--source NAME [--item ID | --milestone M]`, `--shift-hours N`, `--context-tokens N`, `--checkin-hours N`, `--stop-when-done`.

## The run folder

Each Lead has the folder `<home>/leads/<id>/` (`~/.bca/app/leads/` for the app):

| File | Content |
|---|---|
| `plan.md` | The milestones and work items, each with status, owner and branch. BC Agents writes this file from the plan in `state.json`. The Lead changes the plan with `bca lead plan …`. |
| `journal.md` | What happened, one dated line per event. The file is append-only. The Lead adds its decisions with `bca lead journal`. |
| `handoff.md` | What the next shift must know. The Lead writes it at the end of a shift. |
| `rules.json` | The limits: `max_workers`, `daily_turns`, `accounts`, `deadline`, `context_tokens`, `shift_turns`, `shift_hours`, `checkin_hours`, `goal_turns`, `stop_when_done`. You can edit this file. The Lead can only read it. |
| `state.json` | The Lead's state: shifts, waiting events, requests, workers, budget. It is written atomically under a lock. |
| `STOP` | Optional. When this file exists, BC Agents stops the Lead and its workers. |

`<home>/leads/agents/<conversation>` names the Lead of each Lead conversation. The Lead's tools use it to find their Lead.

## Shifts

The first shift starts as soon as the Lead is created. BC Agents sends the new conversation a brief: the goal, the run folder, the tools and the rules. Then BC Agents sends Claude Code's `/goal`:

```
/goal Milestone <id> (<title>) is done per plan.md (bca lead plan show), or every open work item of it is with a worker or waits for the user, or you have taken 25 turns since this goal was set. …
```

The `/goal` keeps the Lead working between wake-ups. Codex has no `/goal`, so a Codex Lead works one turn for each message.

BC Agents starts a fresh shift when one of these is true:

| Trigger | Rule (in `rules.json`) | Default |
|---|---|---|
| The Lead's context reached the limit | `context_tokens` | 150000 |
| The context is not known, and the shift took this many turns | `shift_turns` | 80 |
| The shift ran this many hours | `shift_hours` (0: never) | 8 |

**How BC Agents knows the context.** When a turn of the Lead ends, the turn-end hook starts `bca lead turn-ended`. For Claude Code, this reads the end of the transcript. The context is the sum of `input_tokens`, `cache_creation_input_tokens` and `cache_read_input_tokens` in the `usage` of the last assistant message: the size of the last request. Claude Code's status line input is not used: BC Agents keeps only the newest status line input of all conversations, so it cannot tell which conversation it is from. Codex transcripts are not read, so a Codex Lead uses the turn count.

**The handoff.** BC Agents sends `/goal clear`, then asks the Lead to write `handoff.md` (`bca lead handoff "<text>"`, or an edit of the file), to make `plan.md` current and to stop. When `handoff.md` has changed and the Lead waits for input, BC Agents ends the conversation (it stays resumable) and starts the next shift. If no handoff comes within 20 minutes, BC Agents ends the shift anyway and writes "handed over without writing handoff.md" in the journal. The next shift is told to read `handoff.md`, the end of `journal.md` and `plan.md`. If the project has a memory bank (project memory, see [MCP servers](MCP.md#how-agents-get-them)), the brief tells the Lead to recall it first.

## Wake-ups

BC Agents keeps a queue of events in `state.json`. When the Lead waits for input, BC Agents sends all events that wait in one message ("BC Agents woke you: …"), then the `/goal` again. While the desktop app runs, messages go through the [queued-input inbox](AUTOPILOT.md#queued-input-and-outcome-progress-037-preview). Without the app, BC Agents pastes the message into the Lead's pane when the Lead waits for input. When no shift is live (for example, the conversation ended), an event starts a new shift, and the brief lists the events.

| Event | Source |
|---|---|
| A worker is done (checked and merged into the run branch) | The workers' Goals run |
| A worker is blocked | The workers' Goals run |
| A worker waits for an approval of a tool call | The worker's status |
| The CI of a pull request changed | `gh pr view` every 5 minutes, for the pull requests from `bca lead pr` |
| A new item in the task source | The source's items every 10 minutes |
| A scheduled check-in | Every `checkin_hours` (default 4), or the time from `bca lead wake` |
| The user wrote to the Lead | The box on the Leads page, or `bca lead tell` |
| The user answered a request | Approve or Deny |

There is no `bca wait`. The brief tells the Lead to end its turn when it has nothing to do: BC Agents wakes it.

## Workers

The workers of a Lead are sub-goals of one [Goals](GOALS.md) run that BC Agents makes when the Lead is created. That run has no planner and no review, and it does not finish by itself. It makes the run branch `bca/lead/<slug>` from the project's current commit. Its `parallel` follows `max_workers` in `rules.json`.

`bca lead spawn --item <id> --goal "<what done looks like>" --check "<command>"` adds a sub-goal. The worker gets the same treatment as a Goals sub-goal: its own worktree branched from the run branch, `/goal <condition>`, the check command that BC Agents runs, the merge into the run branch, a retry in a fresh session, then blocked. The Lead sees its workers with `bca goal status <run>`. It reviews their work with `bca changes` and `bca review`. It acts on a blocked worker with `bca goal retry|skip|edit`. A Lead's blocked workers do not show under Waiting for You: the Lead is woken instead.

## What needs you

| The Lead wants to | What happens |
|---|---|
| Push a branch, open a pull request | The Lead does it (`bca lead pr`, or `git push` and `gh pr create`). |
| Merge into the main branch | The Lead asks with `bca lead request merge`. After your approval, `bca lead merge` merges the run branch into its base. |
| Close a task source item | The Lead asks with `bca lead request close --source S --item ID`. After your approval, `bca lead close <request>` closes it. |
| Spend past the daily budget | BC Agents pauses the Lead and asks you. The Lead can also ask with `bca lead request budget --turns N`. |

Requests show under **Waiting for You** in the sidebar and on the Leads page, with one notification each. Approve or Deny them there, or with `bca lead approve|deny <request> [--lead L]`. The Lead is woken with the answer. An approval counts once.

**The merge is refused without an approval.** `bca lead merge` refuses without an approved request. `bca git merge` also refuses when the conversation that calls it is a Lead, or when the worktree is a Lead's worker, and the base is the Lead's base branch, `main` or `master`. Merges into the run branch need no approval.

## The daily budget

The budget counts the turns of the Lead and of its workers on one UTC day. When the budget is used up:

1. If `rules.json` lists `accounts`, BC Agents tries them first. **Account switching is not built yet**: the hook (`switch_account` in `src/lead/driver.rs`) refuses, and BC Agents goes on to step 2.
2. BC Agents pauses the Lead and its workers and asks you for more turns (half the daily budget, at least 10).
3. When you approve, or press **Resume**, the Lead continues with the extra turns. Otherwise, it continues at the next UTC day, and the request expires.

## Stopping

- **Pause**: the Lead and its workers stop working (`/goal clear`). Events wait. **Resume** continues and tells the Lead.
- **Stop**, or `bca lead stop`: the Lead's conversation and the workers end (they stay resumable). Branches and worktrees stay.
- The deadline, or a `STOP` file in the run folder, stops the Lead too.
- `bca lead done "<why>"`: the Lead says that the goal is done.
- With `stop_when_done` (`--stop-when-done`), the Lead finishes when every work item is done or dropped, no worker runs, and no request or event waits.

## The Leads page

**Leads** in the sidebar (below Goals) lists the Leads. Select one to see:

- The goal, the project, the task source, the run branch, the shift (number, phase, turns, context), the budget used today, the next check-in and the deadline.
- **Pause**, **Resume**, **Stop**, **Open Lead Conversation**, **Open plan.md**.
- The requests that wait for you, with **Approve** and **Deny**.
- A box to talk to the Lead.
- The milestones with their progress and work items.
- The workers: state, branch, turns, **Changes** (the worker's Changes tab) and **Open**.
- The end of the journal.

## The CLI

```
bca lead start "<goal>" [--project dir] [--agent claude|codex] [--max-workers 2] [--daily-turns N] [--deadline D]
               [--source NAME [--item ID | --milestone M]] [--shift-hours 8] [--context-tokens 150000]
               [--checkin-hours 4] [--stop-when-done]
bca lead status [<lead>] [--json]
bca lead pause | resume | stop [<lead>]
bca lead approve | deny <request> [--lead L]
bca lead tell [--lead L] "<message>"
```

The Lead's own tools. In the Lead's conversation they find their Lead. Elsewhere, add `--lead L`.

```
bca lead plan show
bca lead plan milestone <id> "<title>"
bca lead plan item <id> [--title t] [--milestone m] [--status todo|working|review|done|blocked|dropped] [--owner o] [--branch b] [--note n]
bca lead spawn --item <id> --goal "<what done looks like>" [--check command] [--scope path]... [--after item]... [--title t]
bca lead journal "<text>"
bca lead handoff ["<text>" | -]
bca lead request merge [--why text]
bca lead request close --source S --item ID [--why text]
bca lead request budget --turns N [--why text]
bca lead merge
bca lead close <request>
bca lead pr [--title t]
bca lead wake --in 30m|2h|1d | --at <unix seconds>
bca lead done ["<why>"]
```

The tools are commands, so they work for Claude Code and for Codex. `<lead>` is a Lead's id, the start of one, or words from its title.

## How it runs in the background

The engine is a pure state machine (`src/lead/engine.rs`). A driver (`src/lead/driver.rs`) does the work. One driver works on a Lead at a time (`driver.lock`). The following start a driver:

- The `bca lead` commands.
- The turn-end hook of the Lead's conversation.
- The end of each run of the workers' Goals driver.
- The desktop app's agent watcher, every two seconds, for each Lead that has work due.

The app must run for check-ins, CI and task source readings, and the budget's next day. Without the app, a Lead continues at each turn end of the Lead and of its workers. After a crash or a restart, BC Agents reads `state.json` and continues. If the Lead's conversation ended, the next event starts a new shift. A shift that did not start, or that ended within two minutes, makes BC Agents wait 5 minutes before the next one.

## Autopilot

`scripts/autopilot.py` ([Bounded background follow-up](AUTOPILOT.md)) stays as it is. It follows up existing Codex conversations: a Codex model judges each reply against a reviewed goal and receipts. The Lead does not judge replies. It gets events from BC Agents and checks the work with check commands. The two have different safety models (pinned, reviewed authorization and receipts against approvals per action), so moving the script into the Lead would change what its users approved. The Lead takes over the ideas that fit: a deadline, a stop file, queued input through the inbox, and the state in files. Existing autopilot configurations and commands work as before.

## Limits

- **Other machines**: the Start Lead sheet shows joined machines as "coming". A Lead's driver, inbox and files are on this computer. A Lead on another machine needs that machine's BC Agents to run the driver (`fleet::start_on` only starts a conversation there).
- **Account switching**: not built. The budget waits for the next day or your approval.
- **One agent for the Lead and its workers**: `bca lead spawn --agent` must be the Lead's agent.
- **Check-ins** use a next-wake time in `state.json`, which the app's watcher checks. Phase 5's scheduler can replace this later.
- The Lead's own merges into the run branch are the Goals merges (after the worker's check). To change a merged worker, spawn another worker.
