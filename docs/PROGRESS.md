# Progress page

The progress page shows the `GOALS.md` checklists of workspace projects, optional workspace to-dos, and WorkBuddy tasks. Cards start collapsed; click a title to expand it, and data refreshes within the same window keep the expanded state. Tasks and agents themselves are not affected by collapsing.

The workspace root still comes from `BCA_GOALS_ROOT` and defaults to `~/Desktop/Workspace`. If the root contains `.data/tasks.db`, BC Agents queries it read-only with the system `sqlite3`; it never creates, migrates or modifies the database. Without that file the to-do source is skipped.

The to-do database needs these columns:

- `projects`: `id`, `name`
- `tasks`: `id`, `project_id`, `title`, `status`, `due_date`

`status` is one of `todo`, `doing`, `blocked`, `done`, `cancelled`; `due_date` is a nullable `YYYY-MM-DD` date. The page lists only projects that still have unfinished tasks; the done count includes those projects' completed tasks, and cancelled tasks are not counted. Projects are sorted by nearest due date, with undated projects after them by name. Within a project, tasks in progress come first, then blocked, then to-do, each sorted by due date.

If the database cannot be queried, the page shows the error instead of treating the read failure as an empty task list. This source offers no way to create or edit to-dos.
