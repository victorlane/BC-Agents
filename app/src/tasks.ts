import { type WaitingSeen, type WaitingAgent, unseenWaitingAgent } from "./waitingseen";
import { tr } from "./i18n";
import { type AgentView, approvalSummary, clip, displayKey, needsYou, sortAgents, statusLabel, waitingFor, type ViewKey } from "./format";

/** Mirrors `Task` / `TaskFile` in app/src-tauri/src/tasks.rs. */
export interface Task {
  id: string;
  project: string;
  name: string;
  /** `name` was made by the app, so the first agent's topic is shown instead. A hand-made name sets this false. */
  auto_name: boolean;
  created_at: number;
  agents: string[];
}

export interface TaskFile {
  current: string | null;
  tasks: Task[];
  /** The dragged order of project folders, by path. Absent in files written before dragging existed. */
  project_order?: string[];
  task_order?: Record<string, string[]>;
  /** The dragged order of each task's conversations, by task id. */
  agent_order?: Record<string, string[]>;
}

/** Reply of the commands that start an agent: the new state and the agent's name. */
export interface Changed {
  file: TaskFile;
  agent: string | null;
}

export interface Project {
  path: string;
  name: string;
  /** A folder's saved order, then newest first for any unranked tasks. */
  tasks: Task[];
}

/** A project is named after its top-level folder: `SAN` for `/Users/v/Projects/SAN` or `C:\Users\v\Projects\SAN`. */
export const projectName = (path: string): string => path.split(PATH_SEPARATORS).filter(Boolean).pop() ?? path;

/** Both macOS (`/`) and Windows (`\`) folder separators. */
export const PATH_SEPARATORS = /[\\/]/;

const newestFirst = (a: Task, b: Task) => b.created_at - a.created_at || b.id.localeCompare(a.id);

/** A folder with tasks is a project. The dragged order comes first; folders it does not name follow newest-first,
 *  so a project created after the last drag still shows up rather than disappearing. */
export function projectsOf(
  tasks: readonly Task[],
  order: readonly string[] = [],
  taskOrder: Readonly<Record<string, readonly string[]>> = {},
  pinned: ReadonlySet<string> = new Set(),
): Project[] {
  const byPath = new Map<string, Task[]>();
  for (const t of tasks) byPath.set(t.project, [...(byPath.get(t.project) ?? []), t]);
  const rank = (path: string) => {
    const at = order.indexOf(path);
    return at < 0 ? order.length : at;
  };
  const projects = [...byPath]
    .map(([path, list]) => ({ path, name: projectName(path), tasks: [...list].sort(newestFirst) }))
    .sort((a, b) => rank(a.path) - rank(b.path) || newestFirst(a.tasks[0], b.tasks[0]));
  for (const project of projects) {
    const ids = taskOrder[project.path];
    if (!ids?.length) continue;
    const ranks = new Map(ids.map((id, index) => [id, index]));
    project.tasks.sort((a, b) => (ranks.get(a.id) ?? ids.length) - (ranks.get(b.id) ?? ids.length));
  }
  // 置顶 beats the dragged order; the sort is stable, so each side keeps its own order.
  for (const project of projects) project.tasks.sort((a, b) => Number(pinned.has(b.id)) - Number(pinned.has(a.id)));
  return projects;
}

/** Folders picked with 选择文件夹… that have no task yet, after the projects: they would not show up otherwise,
 *  since a project is a folder with tasks. `leaveOut` holds folders shown elsewhere (the pinned roles). */
export function withPickedFolders(projects: readonly Project[], picked: readonly string[], leaveOut: ReadonlySet<string | null> = new Set()): Project[] {
  const shown = new Set(projects.map((p) => p.path));
  const empty = picked
    .filter((path, i) => !shown.has(path) && !leaveOut.has(path) && picked.indexOf(path) === i)
    .map((path) => ({ path, name: projectName(path), tasks: [] }));
  return [...projects, ...empty];
}

/** The new-task popover's folders once `dir` was picked: it goes first, and is the one selected. */
export function pickFolder(folders: readonly string[], dir: string): { folders: string[]; selected: string } {
  return { folders: [dir, ...folders.filter((f) => f !== dir)], selected: dir };
}

export const taskOfAgent = (tasks: readonly Task[], name: string): Task | undefined =>
  tasks.find((t) => t.agents.includes(name));

/** The task's agents that still exist, most urgent first. */
export function taskAgents(task: Task, agents: readonly AgentView[]): AgentView[] {
  return sortAgents(agents.filter((a) => task.agents.includes(a.name)));
}

/** A dragged order wins; conversations it does not name yet follow in the status-first default. */
export function inDraggedOrder(agents: readonly AgentView[], order: readonly string[] | undefined): AgentView[] {
  if (!order?.length) return [...agents];
  const rank = (a: AgentView) => { const i = order.indexOf(a.name); return i < 0 ? order.length : i; };
  return agents.map((a, i) => ({ a, i })).sort((x, y) => rank(x.a) - rank(y.a) || x.i - y.i).map(({ a }) => a);
}

/** A task stays active while any member works; attention ordering belongs to the child rows. */
export function taskStatus(task: Task, agents: readonly AgentView[], nowSecs = Math.floor(Date.now() / 1000)): ViewKey | null {
  const mine = taskAgents(task, agents);
  if (mine.some((agent) => agent.status === "running")) return "running";
  const starting = mine.filter((agent) => agent.status === "starting");
  if (starting.length) return starting.some((agent) => displayKey(agent, nowSecs) === "starting") ? "starting" : "unready";
  if (mine.some((agent) => agent.status === "needs_approval")) return "needs_approval";
  // Reading a question does not answer it, even when a completion comes first in unread ordering.
  if (mine.some((agent) => displayKey(agent, nowSecs) === "asked")) return "asked";
  const first = mine[0];
  return first ? displayKey(first, nowSecs) : null;
}

/** The name to show for a task: one the user typed, else the topic of its first agent that has one, else `name`. */
export function taskLabel(task: Task, agents: readonly AgentView[]): string {
  if (!task.auto_name) return task.name;
  for (const name of task.agents) {
    const agent = agents.find((a) => a.name === name);
    const title = agent?.label || agent?.title;
    if (title) return title;
  }
  return task.name;
}

/** A task with an agent that needs the user (approval or a new reply): its name is bold. */
export const taskNeedsYou = (task: Task, agents: readonly AgentView[]): boolean =>
  taskAgents(task, agents).some(needsYou);

export interface Waiting {
  agent: WaitingAgent;
  task: Task;
}

/** The waiting area's state can ask for an answer while the conversation itself continues working. */
export function waitingPresentation(agent: WaitingAgent, nowSecs?: number): { status: ViewKey; text: string } {
  const questions = agent.kind === "codex" && !agent.exited && agent.status !== "exited" ? agent.pending_questions ?? [] : [];
  const approval = agent.status === "needs_approval" && !agent.waiting_state_seen;
  const status = questions.length > 0 && !approval ? "asked" : displayKey(agent, nowSecs);
  const what = waitingFor(agent);
  const text = questions.length > 0
    ? [...(approval && what ? [what] : []), ...questions].join("\n")
    : what;
  return { status, text };
}

/** How urgent a waiting row is, most urgent first: blocked on an approval, asking the user something, finished
 *  with a result to look at. `label` is the quiet heading the sidebar shows over each group. */
export const WAITING_GROUPS = [
  { key: "needs_approval", get label() { return statusLabel("needs_approval"); } },
  { key: "asked", get label() { return statusLabel("asked"); } },
  { key: "new", get label() { return statusLabel("new"); } },
] as const;
export type WaitingGroup = (typeof WAITING_GROUPS)[number]["key"];

/** A row's group. Approvals are told apart by the hooks (PermissionRequest); a question is an explicit question
 *  tool or a turn that ended on a question mark (`displayKey`), the rest of the finished turns are results. */
export function waitingGroup(agent: WaitingAgent): WaitingGroup {
  const status = waitingPresentation(agent).status;
  return status === "needs_approval" ? "needs_approval" : status === "asked" ? "asked" : "new";
}

/** Characters in a row's one line; the whole text is in its tooltip. */
const SUMMARY_CHARS = 72;

/** What a waiting row says under its name, from the record the hooks wrote (`waiting_for`, the same field
 *  `bca status` prints as 在等): the approval in words ("要运行：git push"), the question asked, or the closing
 *  line of the reply. `line` is clipped to one short line per item; `full` is for the tooltip. Never fetched. */
export function waitingSummary(agent: WaitingAgent, nowSecs?: number): { status: ViewKey; line: string; full: string } {
  const { status, text } = waitingPresentation(agent, nowSecs);
  const approval = agent.status === "needs_approval" && !agent.waiting_state_seen;
  let items = text ? text.split("\n") : [];
  if (approval) items = items.length ? [approvalSummary(items[0]), ...items.slice(1)] : [tr("要你批准一个操作", "Needs your approval for an action")];
  // An older record or a long reply leaves no closing line; its saved start still says what happened.
  if (!items.length && agent.last_message?.trim()) items = [agent.last_message];
  const line = items.map((item, i) => clip(item, SUMMARY_CHARS, approval && i === 0 ? "start" : "end")).join("\n");
  return { status, line, full: items.join("\n") };
}

/** "在等你": approvals first, then questions, then finished replies; the longest wait first in each. The order
 *  depends only on each record (state, `status_since`, name), so rows do not jump about between polls. */
export function waitingList(tasks: readonly Task[], agents: readonly AgentView[], opened: WaitingSeen = {}): Waiting[] {
  const out: Waiting[] = [];
  for (const agent of agents) {
    const task = taskOfAgent(tasks, agent.name);
    if (!task || (!needsYou(agent) && waitingPresentation(agent).status !== "asked")) continue;
    const unseen = unseenWaitingAgent(agent, opened);
    if (unseen) out.push({ agent: unseen, task });
  }
  const rank = (w: Waiting) => WAITING_GROUPS.findIndex((g) => g.key === waitingGroup(w.agent));
  return out.sort(
    (a, b) => rank(a) - rank(b) || a.agent.status_since - b.agent.status_since || a.agent.name.localeCompare(b.agent.name),
  );
}
