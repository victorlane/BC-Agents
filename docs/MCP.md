# MCP servers and task sources

BC Agents gives its agents MCP servers from one place, and can start work items from Kaneo, GitHub or any MCP
server as tasks.

## MCP servers

Open **MCP Servers** in the sidebar (or the switcher, ⌘P). The page has three parts.

**BC Agents' servers.** Servers you add to BC Agents, stored in `<home>/mcp.json` (the app's home is `~/.bca/app`;
the file is readable by you only). Each is one of:

- a command (stdio): a program and its arguments, with environment variables, such as `npx -y some-mcp-server`;
- an `https://` address (streamable HTTP), with headers.

Each server is on for chosen projects or for every project. Pick a project at the top of the page, then use
**On Here / Off Here** for that project and **Every Project** for all of them (with **Every Project** on, Off Here
turns it off for that project only). **Test** starts the server, asks it to `initialize` and lists its tools, then
stops it (the program and every process it started). It waits up to 60 seconds for the start, so a first `npx`
download can finish.

**Keys.** Write `${VAR}` in an env value, a header or an argument instead of the key itself, for example
`Authorization: Bearer ${KANEO_TOKEN}`. The value is read from the environment BC Agents runs in, when an agent
starts and when you click Test. A server whose variable is not set is left out of that launch (its name is
reported, never a value). Values are never shown in lists; `bca added` shows `${VAR}` as written and other values
as `<hidden>`.

**Configured by the agents.** Read-only: the servers Claude Code has in `~/.claude.json` (user scope and the chosen
project's scope; `$CLAUDE_CONFIG_DIR/.claude.json` when that is set) and in the project's `.mcp.json`, and those
Codex has under `[mcp_servers.*]` in `~/.codex/config.toml` (`$CODEX_HOME/config.toml`). BC Agents never writes
these files; each agent keeps using its own servers as before.

### How agents get them

At each start or resume of a conversation, BC Agents adds, in this order (a name already added is skipped):

1. project memory (`hindsight`), while it is on ([Memory](../README.md));
2. BC Agents' servers that are on for the conversation's project;
3. the MCP server of each task source of that project.

They go to Claude Code as `--mcp-config` (before `--settings`), to Codex as one `-c mcp_servers.<name>…` override
per server (after BC Agents' hook overrides), and to opencode in `OPENCODE_CONFIG_CONTENT`'s `mcp`. Nothing of your
own configuration is written. Other agents get none. A change applies to conversations started or resumed after
it. A project is the repository's main checkout, so a task's own worktrees count as the project.

A custom bot's runs are the exception: they get exactly the servers the bot chose, plus memory (its own bank or the
project's), instead of the list above ([BOTS.md](BOTS.md)).

### `bca mcp`

```
bca mcp list [--project DIR] [--json]
bca mcp add <name> [--all | --project DIR] [--env K=V]... -- <command> [args...]
bca mcp add <name> [--all | --project DIR] [--header 'K: V']... <url>
bca mcp remove <name>
bca mcp enable <name> [--all | --project DIR]
bca mcp disable <name> [--all | --project DIR]
bca mcp test <name> [--json]
```

Without `--all` or `--project`, `add`, `enable` and `disable` mean the current folder's project. Names are letters,
digits, `-` and `_`; `hindsight` is project memory's. Example:

```
bca mcp add kaneo --all --header 'Authorization: Bearer ${KANEO_TOKEN}' https://kaneo.example.com/mcp
bca mcp test kaneo
```

## Task sources

A task source is an MCP server plus a mapping of its tools: which tool lists items, which reads one, which changes
an item's status and which comments, and which fields of their results are the item's id, title, status, assignee,
link, body and labels. Sources are stored in `<home>/sources.json`; credentials stay with the MCP server's settings
(or with `gh`), BC Agents keeps only the address or command and the mapping.

Open **Task Sources** in the sidebar.

### Adding a source

Under **Add a Source**, pick the kind:

- **Kaneo**: give the address of your Kaneo MCP server (and a header with its key, such as
  `Authorization: Bearer ${KANEO_TOKEN}`), or pick one of BC Agents' servers, and the Kaneo project id whose tasks
  to list. It uses `list_tasks` (with `projectId`), `get_task`, `update_task_status` (`in-progress` when started,
  `done` when merged) and `create_task_comment`. An address adds an MCP server of the source's name.
- **GitHub**: issues through the GitHub CLI (`gh`) and its own sign-in; no MCP server or token is needed. Give
  `owner/name`, or leave it empty for the project's own repository. Open issues are listed; a merge comments and
  closes the issue. GitHub has no In progress, so the started status is a label to add (empty: none).
  `gh` was chosen over the GitHub MCP server because it is simpler and already signed in where pull requests and CI
  are followed; set `BCA_GH` to use another `gh`.
- **Generic MCP**: pick one of BC Agents' servers and click **Load Tools**. BC Agents lists its tools and suggests
  the mapping (a `list…task`/`issue` tool to list, `get…` to read, a `…status`/`move`/`transition` tool and a
  `create`/`add…comment` tool), with their required arguments filled with `{id}`, `{status}` and `{comment}`.
  Confirm or change each tool, give the list tool's other arguments as JSON (for example the project id), and the
  result fields as `id=number, assignee=assignees.login, …`. A path reaches into objects and across lists
  (`labels.name`). A list result may be an array or an object holding one (`data`, `tasks`, `items`, `issues`,
  `results`, `nodes`). Items whose status is done, closed, completed, cancelled or resolved are not listed.

For every kind: the started and done statuses (empty leaves the item as it is), **Comment with the branch** (a
comment when the work starts, naming the conversation and branch, and when it is merged), and whether the source
is for the chosen project only or for every project.

### The Tasks panel

At the top of Task Sources, pick a project: its sources' open items are listed (each source is read on its own,
off the window's thread; **Refresh** reads them again). Filter with words: a status, `@assignee` or `#label`.

**Start** on an item, with Claude Code or Codex chosen:

1. makes a task named after the item (`<id> <title>`), whose conversation works in its own worktree and branch
   (`bca/<id>-<title>/<conversation>`);
2. records the link back (source, item, link, task, conversation, branch) in `<home>/sources/started.json`;
3. sends the item's title, body and link as the conversation's first message, through the same queued-input path
   as other messages, once the conversation can take it (for a fresh Codex, typed into its welcome prompt);
4. moves the item to its started status, with a comment, as the source says.

When the conversation's branch is merged from its right-click menu (**Merge**), each item started in that task
moves to its done status, with a comment. The source's MCP server is given to the project's agents, so a worker
can read its item and its comments.

### `bca source`

```
bca source list [--json]
bca source add <name> --kaneo --server <mcp server> --project-id <id> [--for DIR]
bca source add <name> --kaneo --url <address> [--header 'K: V']... --project-id <id> [--for DIR]
bca source add <name> --github [--repo owner/name] [--for DIR]
bca source add <name> --mcp <server> [--list TOOL] [--get TOOL] [--status TOOL] [--comment TOOL]
               [--arg list.KEY=VALUE]... [--field id=PATH]... [--for DIR]
bca source remove <name>
bca source items <source> [--status S] [--assignee A] [--label L] [--json] [--dir DIR]
bca source start <source> <item> [--agent claude|codex] [--dir DIR]
```

`--mcp` without `--list` starts the server and saves the suggested mapping, which it prints. `bca source start`
starts the conversation in the desktop app's session, in a worktree named after the item; the app delivers the
first message and files the conversation under the project's newest task (a Start from the Tasks panel makes a
task of its own).

## Limits

- Only Claude Code, Codex and opencode take extra MCP servers at launch; only Claude Code and Codex take an item's
  text as a first message.
- Moving an item to done follows a merge from the app's menu; `bca git merge` in a terminal does not move it.
- OAuth sign-in to an HTTP MCP server is not supported: give a key in a header.
