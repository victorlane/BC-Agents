# Goals

You describe one goal. A planning conversation splits it into smaller sub-goals. Each sub-goal runs in a fresh conversation, in a worktree of its own, with Claude Code's [`/goal`](https://code.claude.com/docs/en/goal). BC Agents checks each finished sub-goal, merges it into the goal's run branch and starts the sub-goals that waited for it. When every sub-goal is done, you open one pull request for the whole goal.

## Starting a goal

- **New Goal…**: the goal button beside **+** at the top of the sidebar, File > New Goal…, the **New Goal…** button on the Goals page, or **⌘⇧N** on macOS (**Ctrl+Shift+G** on Windows).
- `bca goal new "<goal>" [--project dir] [--agent claude] [--parallel 2] [--budget turns] [--no-review]` in a terminal. The project defaults to the current folder.

You choose:

| Field | Meaning |
|---|---|
| Project | A Git repository with at least one commit. |
| Goal | What should be true when the goal is done. |
| Agent | Claude Code (the default) or Codex. See [Agents without `/goal`](#agents-without-goal). |
| Sub-goals at once | The number of sub-goals that run side by side. The default is 2. |
| Daily budget | The number of sub-goal turns for one day (UTC). When the budget is used up, the run pauses and continues the next day. Empty means no limit. |
| Run without review | Start the sub-goals as soon as the plan is written. Without this, nothing runs until you press **Run**. |

## The plan

The planning conversation is a normal conversation in the project. BC Agents sends it a fixed brief with your goal. The planner writes `plan.json` in the run folder:

```json
{"subgoals": [
  {"id": "api", "title": "API endpoint", "condition": "GET /items returns the stored items and its test passes",
   "check": "cargo test items", "paths": ["src/api"], "depends_on": []},
  {"id": "ui", "title": "Items page", "condition": "The page lists the items from the API",
   "check": "npm test -- items", "depends_on": ["api"]}
], "check": "make ci"}
```

- `id`: lowercase letters, digits and dashes, at most 40 characters. The id becomes part of the branch name.
- `condition`: what done looks like, at most 3000 characters. Claude Code's goal evaluator judges it from the conversation only.
- `check` (optional, strongly encouraged): a shell command that BC Agents runs in the sub-goal's worktree. Exit status 0 means done.
- `depends_on`: the ids that must be done first.
- The top-level `check` (optional) runs on the run branch after all sub-goals are done.

BC Agents validates the file. If an id is used twice, a dependency is unknown or the dependencies form a cycle, BC Agents sends the problem to the planner, and the planner writes the file again.

**Use a check command for every sub-goal you can.** The goal evaluator reads only the transcript and can be fooled. In a real test, a goal that was impossible on purpose came back "met". When a sub-goal has a check, the check must pass before the merge. A sub-goal without a check shows "No check: trusted evaluator only".

## Reviewing the plan

The **Goals** page (in the sidebar, under Progress) lists the runs. Select a run to see its plan. While a sub-goal has not started (or is blocked), you can:

- **Edit…**: change its title, condition or check command.
- **Up** / **Down**: change the order. The order decides which ready sub-goal starts first.
- **Drop**: remove it from the plan. Other sub-goals stop waiting for it.
- **Merge…**, then **Merge into Picked** on a second sub-goal: fold the second sub-goal into the first. The conditions are joined, the checks are joined with `&&`, and sub-goals that waited for the second now wait for the first.
- **Plan Again**: end the planner and plan with a fresh one (only before any sub-goal has started).

Press **Run** to start. BC Agents makes the run branch `bca/goal/<slug>` from the project's current commit. The project's own checkout does not move.

## How a sub-goal runs

1. When the sub-goals that a sub-goal depends on are done, and a slot is free, BC Agents makes a worktree on branch `bca/<goal-slug>/<sub-goal id>` from the run branch. The run branch already holds the merged dependencies. The worktree is in `<repo>-wt/`, as for [own worktrees](WORKSPACES.md#an-own-worktree-per-agent).
2. A fresh conversation starts there. When it can take input, BC Agents sends `/goal <condition>`, followed by context: which goal the sub-goal is part of, the check command, the reason an earlier attempt failed, and "If this is still not met after 30 turns, it is impossible."
3. When each turn ends, the status hook starts `bca goal turn-ended <conversation>` in the background. That command reads the end of the transcript for the evaluator's verdict.
4. **Met**: BC Agents runs the check (time limit 10 minutes). If the check passes, BC Agents commits anything the agent left uncommitted and merges the branch into the run branch with the [workspace merge step](WORKSPACES.md#parallel-agents-and-the-merge-step), including the repository's `bca.check` commands. Then the sub-goal is done, its conversation is ended (it stays resumable, and its worktree is kept), and its dependents can start.
5. **Check failed**: BC Agents sends the last lines of the check output to the agent and sends the `/goal` again, once. If the check fails a second time, the sub-goal has failed.
6. **Failed**: the evaluator judged the goal impossible, the goal was cleared after an unrecoverable error, the check failed twice, the merge conflicted, the session ended, or the session stayed idle for 10 minutes without a verdict. BC Agents tries once more in a fresh session and adds the failure reason to the condition. If the second session also fails, the sub-goal is **blocked**.

A blocked sub-goal shows under **Waiting for You** in the sidebar and sends one notification. On the Goals page, it has these buttons:

- **Retry**: two new attempts.
- **Skip**: sub-goals that depend on it can start.
- **Edit…**: change the sub-goal, then Retry.
- **Ask Planner to Split**: BC Agents asks the planning conversation to rewrite `plan.json` with the sub-goal split into smaller ones. A plan rewritten while the run is under way keeps the sub-goals that started. It replaces the sub-goals that have not started, adds new ones and removes the ones that are no longer in the plan.

When a usage limit pauses the goal ("Goal paused"), Claude Code continues by itself after the limit resets. The sub-goal shows the note, and BC Agents waits.

## Run actions

- **Pause**: no new sub-goals start. BC Agents sends `/goal clear` to the working sessions. **Resume** sends their `/goal` again.
- **Stop**: ends the run. Its sessions are ended, but you can resume them. Its branches and worktrees stay.
- **Open PR**: when every sub-goal is done or skipped, the final check runs (if there is one). Then **Open PR** pushes the run branch to `origin` and opens a pull request into the branch the run started from. If an open pull request exists, BC Agents uses it. You merge the pull request yourself. This needs `gh`, signed in.

## Agents without `/goal`

Codex and other agents do not have `/goal`. BC Agents sends the condition as a normal prompt. After each turn ends, BC Agents runs the check command. If the check fails, BC Agents sends `continue: <the end of the check output>`, up to three times, and then treats the attempt as failed. A sub-goal without a check command cannot run on such an agent: the plan review shows this, and at Run the sub-goal becomes blocked.

## The CLI

```
bca goal new "<goal>" [--project dir] [--agent claude] [--parallel 2] [--budget turns] [--no-review]
bca goal status [<goal>] [--json]      every goal, or one goal's sub-goals and the end of its journal
bca goal plan <goal>                   plan again with a fresh planner
bca goal run <goal>                    run the reviewed plan
bca goal pause | resume | stop <goal>
bca goal retry | skip <goal> <sub-goal>
bca goal edit <goal> <sub-goal> [--title t] [--condition c] [--check command]
bca goal pr <goal>                     open the pull request of a finished goal
```

`<goal>` is a run's id, the start of an id, or words from a run's title.

## Where it is kept

Each run has a folder `<home>/goal-runs/<id>/` (`~/.bca/app/goal-runs/` for the app):

- `state.json`: the run, its sub-goals, their sessions, branches, turns, check results and the messages that wait to be sent. It is written atomically under a lock, so a run continues after a crash or an app restart.
- `plan.json`: the planner's plan.
- `journal.md`: what happened, one dated line per event. The file is append-only.

`<home>/goal-runs/agents/<conversation>` names the run of each goal conversation, so that the turn-end hook can find it quickly.

## How it runs in the background

The engine is a pure state machine (`src/goals/engine.rs`). A driver (`src/goals/driver.rs`) does the work: it starts sessions, sends messages, runs checks and merges. Only one driver works on a run at a time (`driver.lock`). The following start a driver:

- The `bca goal` commands.
- The turn-end hook of a goal conversation.
- The desktop app's agent watcher, every two seconds, for each run that has work due. Examples of work: a conversation that is ready for its `/goal`, a session that has stopped, the next day of a budget. The app must run for Claude's stall detection and for the budget's next day. Without the app, a run continues at each turn end.

While the desktop app runs, messages go through the [queued-input inbox](AUTOPILOT.md#queued-input-and-outcome-progress-037-preview), which waits for an empty input box. Without the app, BC Agents pastes a message into the conversation's pane when the conversation waits for input.

## To verify with a real Claude Code run

The transcript matcher (`src/goals/matcher.rs`) depends on Claude Code's transcript format. One real run of Claude Code 2.1.335 confirmed the part that matters most: when the goal is set, and after each judged turn, there is a top-level line `{"type":"attachment","attachment":{"type":"goal_status","met":…,"condition":"…"}}`. When the goal is set, the line has `"sentinel":true`. When the evaluator found the goal met, the line has `"met":true` with a `"reason"`. The matcher ties a line to a sub-goal by its `condition`.

A real run has not shown these entries yet, so the matcher matches them loosely:

- **Impossible**: assumed to be a `goal_status` with `"met":false`, no sentinel, and a field that says impossible, failed, cleared or error (`"impossible":true`, `"status":"failed"`, …).
- **"Goal paused"**, **"Goal still active"** and **"Goal cleared after an unrecoverable error"**: looked for as system lines that mention them.

Run one goal that fails on purpose, and one that hits a usage limit, and compare their transcripts with the fixtures in `src/goals/matcher.rs`.

## A Lead's workers

A [Lead](LEAD.md) keeps its workers in a Goals run of its own. That run has no planner and no review: it runs from the start, makes the run branch `bca/lead/<slug>`, and gets its sub-goals one at a time from `bca lead spawn`. It does not finish when every sub-goal is done, because the Lead adds more. Its blocked sub-goals wake the Lead instead of showing under Waiting for You. The Goals page lists it like other runs, and `bca goal status|retry|skip|edit` work on it.

## Limits

- Worktrees of done sub-goals are kept, so that their conversations can be resumed. Remove them with the branch menu's Discard, or with `git worktree remove`.
- Sub-goal conversations are adopted into the project's newest task in the sidebar. They are not grouped by goal.
- One driver works on a run at a time. Checks that are due together run side by side, but a long check delays the next start or merge of that run.
- The turn budget counts sub-goal turns, not cost.
