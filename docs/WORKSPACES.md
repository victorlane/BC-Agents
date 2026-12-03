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
