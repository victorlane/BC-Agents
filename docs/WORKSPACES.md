# Workspaces and session recovery

`bca workspace` uses ordinary Git worktrees and a small task note stored in each worktree's Git metadata. It does not copy conversation history or automatically merge, delete, or send messages to agents. Task notes are limited to 16 KiB; artifact references must stay inside the worktree and point to existing files.

```sh
bca workspace list --json
bca workspace init --goal 'Fix the selected issue' --scope src/example.rs
bca workspace brief --json
bca workspace create example ../example-wt --base main \
  --goal 'Fix the selected issue' --scope src/example.rs
bca workspace handoff --done 'Implementation ready' \
  --next 'Review the diff' --artifact src/example.rs
bca workspace plan --base main --json
```

`list` ends each line with the goal the worktree was registered for. A worktree nobody registered is marked `(no task note)` and counted on the last line, with the `init` command that adds the record (`goal` is `null` in `--json`). It only reads the notes; it never guesses a goal.

Use `init` for an existing checkout. Use `create` only when a separate worktree is needed; source directories cannot be placed under build-output directories. A single owner updates a task note at a time. `plan` is a read-only inventory, not authorization to remove worktrees or running sessions.

To restore a desktop agent whose process has exited:

```sh
bca status
bca resume exact-agent-name
```

The command uses the saved conversation ID and model. A live pane is left alone. When its tmux server must be recreated, start it through the desktop app first so macOS permissions belong to the intended app.

## Parallel agents and the merge step

Several agents can change the same repository at once without overwriting each other:

```sh
# Each change starts in its own worktree. A scope that overlaps an unfinished workspace prints a warning.
bca workspace create search-fix ../search-fix-wt --base main --goal 'Fix search jumps' --scope crates/bca-app-core/src/search.rs
# User-visible notes go in this branch's own file instead of CHANGELOG.md, so branches never conflict there.
echo '- Search results jump to the right line.' > changelog.d/bca-search-fix.md
# After committing and self-checking:
bca workspace handoff --done 'Implemented and tested' --next 'Merge' --ready
# One merging agent lands every ready branch:
bca workspace merge --check 'cargo test --release' --check 'cd app && npm test'
```

`merge` works in a fixed integration worktree beside the main checkout. It merges each ready branch with `--no-ff`, moves the `changelog.d/` notes under today's heading in CHANGELOG.md (following the style of the newest dated heading), and runs the checks. Branches that conflict, fail a check, or gained commits after `--ready` are skipped and listed. The base branch then only fast-forwards; if someone's uncommitted edits would be overwritten, Git refuses and the result stays in the integration worktree. `--branch <name>` merges an older branch that has no task note. Nothing is deleted.

Private agent rules that cannot live in a public repository can be registered with `git config bca.rules /path/to/rules.md`; `create` then writes untracked `AGENTS.md` and `CLAUDE.md` pointers into each new worktree and keeps them out of commits.

## An own worktree per agent

Every agent started in a Git project gets a worktree and branch of its own, so parallel agents never edit the same checkout: New Task (and ⌘T, which opens it for the project in front) has **Own worktree** checked by default, and `bca new` does the same unless given `--here`.

- The worktree is `<repo-parent>/<repo>-wt/<task>-<agent>`, on branch `bca/<task>/<agent>`, made from the commit the project is on (uncommitted files are not copied). The task part is the task's name in lowercase with dashes (`Task 3` gives `task-3`); `bca new --task <name>` sets it, and without one the names are `<repo>-wt/<agent>` and `bca/<agent>`. A taken folder or branch gets `-2`, `-3`, …. When the project is a subfolder of the repository, the agent starts in the same subfolder of its worktree.
- It gets a task note like `bca workspace create` makes: the task's name as its goal, the project folder (or `.`) as its scope, and the branch it came from as its base. `bca workspace list` and `brief` show it.
- The choice is stored per task: agents added to it later get their own worktrees too (or not). Tasks from before this version keep sharing the project folder. A folder that is not in a Git repository, or a repository without a commit yet, is used as it is.
- Memory and checkpoints work as before: a worktree uses its repository's memory bank, and a checkpoint records its branch.

The sidebar shows each such conversation's branch under its title, with `↑ahead ↓behind` against its base (read in the background every 15 seconds) and, once there is a pull request, its number and a CI dot: green when the checks pass, yellow while they run, red when one fails.

### Branch actions

Right-click the conversation, or run `bca git <action> <conversation>` (a lead agent can do the same):

| Menu item | `bca git` | Does |
|---|---|---|
| Commit… | `commit <c> [-m <message>]` | Commits every change in the worktree, new files too. The dialog offers a message drafted from the task's goal and `git diff --stat`, which you can edit; `bca git message <c>` prints the draft. |
| Rebase on *base* | `rebase <c>` | Rebases the branch on its base. A conflict stops it and changes nothing; the files are listed. Needs a clean worktree. |
| Push | `push <c>` | `git push -u origin <branch>`. |
| Open Pull Request | `pr <c>` | Pushes, then `gh pr create` into the base, the title from the commit (one commit) or the task's goal, the body from the task note and the commit list. An open pull request is reused. The app opens it in the browser. |
| Merge into *base*… | `merge <c> [--check <cmd>]...` | The merge step of `bca workspace merge` for this branch: merged in the integration worktree, the checks run (every `git config --add bca.check '<command>'` of the repository, plus `--check`), then the base fast-forwards. A conflict or failing check merges nothing. On success the worktree is removed and the conversation ends; the branch is kept. |
| Discard Worktree… | `discard <c> [--delete-branch] [--force]` | Removes the worktree (the app asks first, and drops uncommitted changes; the CLI needs `--force` for that). The branch is kept unless you choose to delete it. The app ends the conversation. |

`bca git status <c> [--json]` shows the branch, its base, the counts and the pull request with its checks. `<c>` is a conversation name or the worktree's folder.

### The pull request and CI loop

While a pushed branch has a pull request, the app reads `gh pr view`, `gh pr checks` and the review's line comments every two minutes in the background. **Send CI and Review Feedback to Agent** queues one short message to the conversation: the failing checks with their log links, and the review comments with `file:line`, ending with "fix these on <branch>, commit and push". **Send Feedback Automatically** (per task) does that by itself for failing checks and comments that were not sent before; what was sent is kept in `pr-feedback.json` in the app's home. `bca git feedback <c>` prints the same message; `--send` queues it, `--new` leaves out what was sent before. Only Claude and Codex conversations take queued messages.

Pull requests and CI need the GitHub CLI, signed in (`gh auth login`). Without it the rest works; Open Pull Request is greyed out with the reason ("needs gh" or "gh not signed in"), and `bca git pr` says what to do.
