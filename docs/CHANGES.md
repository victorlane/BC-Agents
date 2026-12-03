# Changes and reviews

Every conversation has a **Changes** tab beside its terminal: what each of its turns changed, and what its branch would merge. Comment on lines there and send the comments to the agent as one review.

## Opening it

- The **Terminal | Changes** switch at the right of the tab bar, for the conversation in front.
- **⌘D** on macOS, **Ctrl+Shift+D** on Windows (also Go > Terminal or Changes). Press it again for the terminal.
- Right-click a conversation in the sidebar > **Show Changes**.

The tab reads its data again each time it is shown; **Refresh** reads it again while it is open.

## Turns

When a turn ends (the agent was working, then stops for you), the status hook runs `bca turn-snapshot <conversation>` in the background. It commits the conversation's folder as it is, tracked and new files alike, with a temporary index, as checkpoints do: the checkout, its index and stash are never touched, and ignored files and usual secret files (`.env`, keys) are left out. The commit is kept under `refs/bca/turns/<conversation>/<n>` in that repository, so `git gc` keeps it and every worktree sees it; no branch points at it.

- A turn is compared with the newest snapshot taken on the same branch, by any conversation (agents sharing a folder take turns). A conversation's first turn is compared with where its own worktree branched off its base, or with HEAD in any other folder.
- A turn that changed nothing records nothing, so turn numbers count the turns that changed files. The commit message records the turn, the conversation, the time, the branch, what it is compared with and its file and line counts.
- The newest 200 snapshots per conversation are kept; older ones are deleted when a new one is taken. Delete them all with `git for-each-ref --format='delete %(refname)' refs/bca/turns/ | git update-ref --stdin`.
- A folder that is not in a Git repository, or a repository without a commit, gets no snapshots.

The **Turns** view lists the turns, newest first, with their time and counts; the diff shows the one picked (the latest at first). The sidebar shows the last turn's counts under the conversation's title, beside its branch: `4 files, +120 -18`.

## Branch

The **Branch** view shows what the branch would merge: an agent's own worktree against its base, from where the two meet (`git merge-base`), with committed and uncommitted work and new files. For a conversation that works in a folder of its own choosing it shows the working tree against HEAD.

Each hunk carries a small label with the conversation and turn that last changed it (`claude-proj · turn 7`): the newest of the latest 100 snapshots on that branch whose own diff added the same lines (for a hunk that only removes, removed them). This is a best effort: lines too short to tell apart (a lone `}`) are ignored when the hunk has others, edits made between turns (by you, or a commit from elsewhere) have no turn, and a hunk no snapshot explains has no label.

## The diff

- **Unified** or **Side by Side**. Unchanged regions are folded around each change; click a fold to show more lines. File headers fold a whole file.
- Code is coloured with the same small highlighter as the file preview (keywords, strings, comments, numbers for the common languages).
- The list on the left has every changed file with its counts; click one to scroll to it. A file with more than 5,000 changed lines or larger than 1 MB is not drawn: the list marks it "too large to show" and a click opens it in your editor. Binary files show as binary.
- **Open in Editor** on a file's header opens it at its first change: in `$VISUAL` or `$EDITOR` when that is an editor with a window of its own (VS Code, Cursor, Windsurf, Zed, Sublime Text, TextMate, JetBrains IDEs), else in the default text editor (macOS) or the file's default app (Windows). It opens the file as it is now, also from a turn's view.
- Git runs, and diffs are read, in the background; the list draws only the lines on screen, so large diffs stay smooth.

## Reviews

Click a line number to select a line, shift-click another to select the lines between (or drag), or use the **+** beside a line. A comment box opens in the **Review** panel on the right; **Add Comment** adds it to the pending review. Comments show under their lines and in the panel, where you can edit or delete them; click a comment's place to scroll to it. The pending review is kept per conversation in the app's home (`reviews/<conversation>.json`), so it survives restarts.

Pick a verdict (**Comment**, **Request changes** or **Approve**) and **Send Review**. The agent gets one message: the verdict, each comment with its `file:line` and the lines it is about (up to 12 per comment), and what to do next. It is queued like `bca tell --queue` and pull request feedback: typed in once the agent can take input, never over what you are typing. Only Claude and Codex conversations take queued messages.

On the Branch view, **Approve** offers **Record sign-off**: it records a sign-off for the conversation's task (as `bca sign --master` does) with the branch's commit, after you confirm with Touch ID or your password (macOS) or Windows Hello. The Progress page and `bca signs` show it.

## From a terminal

```text
bca changes <conversation>                  its turns: number, time, files and lines changed
bca changes <conversation> --turn N|last    the diff of one turn
bca changes <conversation> --branch         the branch against its base (a folder works too)
            … --stat                        files and line counts instead of the diff

bca review <conversation> --comment 'src/lib.rs:12: Use a constant here' \
                          --comment 'README.md:3-5: Out of date' \
                          [--approve | --request-changes] [--sign] [--turn N]
```

`bca review` quotes the lines as the file is now (with `--turn N`, as that turn left them) and queues the same message as the app. `--sign` (with `--approve`) records the task's sign-off: by the conversation running the command when it is one of the task's (a lead in that task), else as the master from your own terminal, confirmed as above.
