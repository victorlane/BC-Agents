# Change log

Keep a commit record for each change, and update this file with user-visible changes in the same commit. Verify the remote commit after pushing and state separately when download packages are unchanged.

## Source update — 2026-11-18 (not in preview downloads)

- Several agents can work in parallel: overlapping scopes are flagged, notes go in per-branch files, and one merge step lands every ready branch, listing conflicts and failed checks instead of merging them.

- The progress page is now one card per task with its end goal, current focus and checklist; write it on the card or have a conversation draft it, tell the task's conversations with one click (delivered when they are free), and conversations added later are told on their own.
- Drag a task's conversations up or down to reorder them; the order is kept, and new ones go last.
- Click a multi-conversation task's row to fold or unfold its conversations; clicking another task switches to it unfolded.
- Expand or collapse a task's conversations with the arrow without switching tasks.

- Drag a task heading or its grip to reorder tasks within a project. Move an agent by dragging its terminal tab or its expanded agent row.

- Drag project folders up or down in the sidebar, with an insertion line and a saved order.

- Show the Codex composer on white in light themes, with dark input text.

- Expand Usage to see the Codex credits balance whenever Codex reports it.

- In the light theme, Codex input and its placeholder stay readable when the composer keeps a dark background.

- Use the near-black default and improve muted text on sidebar, popover and hover surfaces. Saved theme choices are preserved; users without a saved choice receive the new default. Not installed or included in preview downloads.

## Source update — 2026-11-17 (not in preview downloads)

- Open a plain terminal from the new-task or tab “+” menu, using the default login shell in the task folder, with splits and restart after exit. No model is required. Not installed or included in preview downloads.

## Source update — 2026-11-16 (not in preview downloads)

- Restored Codex conversations start idle instead of spinning indefinitely when no startup callback arrives. Already open conversations with legacy startup records receive the same display correction without restarting their panes. Prompt/tool activity still marks them running, and completed turns keep their normal completion state. Existing app installations are unchanged.

## Unreleased

- A task with a pending follow-up keeps its question-bubble indicator when collapsed, even when another member has completed or been read. Running, starting and approval states retain priority. Not installed or included in current downloads.

- Recognized AI follow-up questions use a blue question-bubble icon. Regular sidebar rows omit the question preview and adjacent status label; hover shows “Awaiting reply”. Reading a conversation retains its question icon until its status changes, without changing attention counts or notifications. Not installed or included in current downloads.

- Sessions without a readiness update after one minute show a static “Check startup” indicator with a prompt to inspect the terminal. Task, pinned-role and tab indicators agree; running, approval and completion states retain their existing behavior. Not installed or included in current downloads.

- The progress page can read an optional workspace task database, group open work by project and nearest deadline, and preserve expanded cards across refreshes. Existing download packages are unchanged.
- Keep keyboard focus on the same progress heading across toggles and refreshes without taking focus from other controls. Not installed yet.

- Preserve judgment time spent before human takeover, stop or expiry; unreported token usage remains null. Existing download packages do not include this change.

- Installation guides now verify extracted contents before moving the app, so verification can find every packaged file.

- Clarified the macOS Claude Code/Codex workbench introduction and made packaged app/CLI installation the default in both languages; source builds remain available for developers, with an interaction demo and social preview image.

- Packaged installation now sets the current shell PATH and explains the full-path command for new terminals, without requiring Rust.

## remote-v0.3.5-preview.1 — 2026-11-16

- Added StepFun Step Plan sessions and exact resume, with separate Node/Pi and key setup.
- Bounded follow-up can report completion/blockers to the original controller, preserving human takeover and uncertain-send stops; read-only artifacts and media metadata are supported.
- Managed developer builds use 8 GiB/3-day defaults, reclaim other inactive caches after failures and keep development app bundles under `.noindex` directories.
- The Apple Silicon preview bundles matching app/CLI, Computer Use helper and the autopilot script. Installation does not start the controller; credentials and sessions are excluded.

## Source update — earlier on 2026-11-16

- Group remote sessions by their actual task ID, keeping tasks with identical names separate and using conversation topics for automatic task titles. Search tasks and sessions; older gateways keep the ungrouped list.
- Show stopped remote sessions as waiting for input, with approval requests displayed separately.
- Preserve task/session keyboard focus across list refreshes. Keep manually collapsed search results closed and restore normal collapse state when search is cleared.

Task grouping requires an updated desktop controller and remote gateway. This entry records source changes; existing preview download packages are unchanged.
