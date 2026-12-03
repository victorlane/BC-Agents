/** The Progress page: every project with a GOALS.md checklist, how much of it is done, and which agents work there now. */
import { taskGoalAssign, taskGoalSave, taskGoalTell, type GoalNotification } from "./api";
import { type AgentView, agentLabel, statusLabel, viewKey, sortAgents } from "./format";
import { getAgentOrder, reportError } from "./store";
import { inDraggedOrder, projectName, type Task, taskAgents, taskLabel } from "./tasks";

function goalNotificationText(rows: GoalNotification[]): string {
  const labels = {
    queued: "queued, waiting to send",
    written: "written to the terminal, open the conversation to see it",
    unknown: "delivery not confirmed, check the conversation",
    unavailable: "can't receive messages right now",
  };
  return rows.map(row => `${row.previous ? "Previous owner " : ""}${row.agent} ${labels[row.state]}`).join(". ");
}

export interface GoalFile {
  dir: string;
  text: string;
}
/** Mirrors `WbSession` in app/src-tauri/src/workbuddy.rs: a WorkBuddy conversation and the tasks it split into. */
export interface WbSession {
  id: string;
  title: string;
  status: string;
  /** Unix milliseconds. */
  updated_at: number;
  tasks: { subject: string; status: string }[];
}
/** Mirrors `Goals` in app/src-tauri/src/goals.rs. */
export interface Goals {
  files: GoalFile[];
  /** Agent name -> project dir. */
  agents: Record<string, string>;
  workbuddy?: WbSession[];
  workbuddy_error?: string | null;
  todos?: TodoRow[];
  todos_error?: string | null;
}
/** Mirrors `TodoRow` in app/src-tauri/src/goals.rs: one task in the Workspace's .data/tasks.db. */
export interface TodoRow {
  project: string;
  title: string;
  status: string;
  due: string | null;
}

/** Mirrors `TaskGoal` in app/src-tauri/src/taskgoals.rs: a task's goal, focus and checklist file. */
export interface TaskGoal {
  path: string;
  /** Empty when the task has no file yet. */
  text: string;
  read_error?: string;
}

export const GOAL_TEMPLATE = "# Goal\n\n\n# Focus\n\n\n# Checklist\n\n\n# Notes\n\n";

/** The sections by heading; files from before the English headings use the Chinese ones, which still parse. */
const SECTION: Record<string, "goal" | "focus" | "checklist" | "notes"> = {
  goal: "goal", 终点: "goal",
  focus: "focus", 重点: "focus",
  checklist: "checklist", 清单: "checklist",
  notes: "notes", 记录: "notes",
};
const section = (heading: string): string => SECTION[heading.toLowerCase()] ?? heading;

/** Return only complete notes appended to the shared file while the editor kept its original notes section. */
export function appendedTaskNotes(base: string, disk: string, ...drafts: string[]): string | undefined {
  if (!base.endsWith("\n") || !disk.startsWith(base)) return;
  // Textareas normalize CRLF when the file is first displayed.
  const original = base.replace(/\r\n/g, "\n");
  const heading = [...original.matchAll(/^#+[^\n]*/gm)].at(-1);
  if (!heading || section(heading[0].replace(/^#+/, "").trim()) !== "notes") return;
  const notes = "\n" + original.slice(heading.index);
  if (drafts.some(draft => !("\n" + draft).endsWith(notes))) return;
  const extra = disk.slice(base.length).replace(/\r\n/g, "\n");
  const lines = extra.split("\n").filter(line => line.trim());
  if (!extra.endsWith("\n") || !lines.length || lines.some(line => !/^[-*+]\s+\S/.test(line) || ITEM.test(line))) return;
  return extra;
}

export interface ParsedTaskGoal {
  /** What done looks like. */
  end: string;
  /** The one thing to push now. */
  focus: string;
  items: GoalItem[];
  /** What the task's conversations wrote down for each other: findings, decisions, pitfalls. Oldest first. */
  notes: string[];
}

/** ` @conversation` at the end of a checklist line: the conversation that line was given to. */
const OWNER = /\s@(\S+)$/;

/** Text under `# Goal` and `# Focus`; one note per line under `# Notes`; checklist lines from anywhere in the file,
 *  each without the owner it may end in. */
export function parseTaskGoal(text: string): ParsedTaskGoal {
  const sections: Record<string, string[]> = {};
  let current = "";
  for (const line of text.split("\n")) {
    const heading = /^#+\s*(.+?)\s*$/.exec(line);
    if (heading) current = section(heading[1]);
    else if (line.trim() && !ITEM.test(line)) (sections[current] ??= []).push(line.trim());
  }
  return {
    end: (sections.goal ?? []).join(" "),
    focus: (sections.focus ?? []).join(" "),
    items: parseGoals(text, "").items.map((item) => {
      const owner = OWNER.exec(item.text);
      const rest = owner ? item.text.slice(0, owner.index).trim() : "";
      return owner && rest ? { ...item, text: rest, owner: owner[1] } : item;
    }),
    notes: (sections.notes ?? []).map((l) => l.replace(/^[-*+]\s+/, "").replace(/\*\*|__|`/g, "").trim()).filter(Boolean),
  };
}

/** A task file says something beyond its empty headings. */
const written = (g: ParsedTaskGoal): boolean => Boolean(g.end || g.focus || g.items.length || g.notes.length);

export interface GoalItem {
  done: boolean;
  text: string;
  /** Task files only: the name of the conversation this line was given to. */
  owner?: string;
}
export interface GoalList {
  title: string;
  items: GoalItem[];
}

const ITEM = /^\s*[-*+] \[([ xX])\]\s+(.+)$/;

/** Title from the first `# ` heading (else the folder name); items from `- [ ]` / `- [x]` lines anywhere. */
export function parseGoals(text: string, dir: string): GoalList {
  const lines = text.split("\n");
  const heading = lines.find((l) => l.startsWith("# "));
  const items = lines.flatMap((l) => {
    const m = ITEM.exec(l);
    return m ? [{ done: m[1] !== " ", text: m[2].replace(/\*\*|`/g, "").trim() }] : [];
  });
  return { title: heading ? heading.slice(2).trim() : projectName(dir), items };
}

export interface ProjectProgress {
  dir: string;
  list: GoalList;
  done: number;
  total: number;
  /** Agents placed in this project that have not exited, in sidebar order. */
  agents: AgentView[];
}

/** Projects with at least one checkbox; the ones with agents at work first, then by folder. */
export function projectProgress(goals: Goals, agents: readonly AgentView[]): ProjectProgress[] {
  return goals.files
    .map((f) => {
      const list = parseGoals(f.text, f.dir);
      const here = agents.filter((a) => !a.exited && a.status !== "exited" && goals.agents[a.name] === f.dir);
      return { dir: f.dir, list, done: list.items.filter((i) => i.done).length, total: list.items.length, agents: sortAgents(here) };
    })
    .filter((p) => p.total > 0)
    .sort((a, b) => b.agents.length - a.agents.length || a.dir.localeCompare(b.dir));
}

/** How many WorkBuddy conversations the page shows. */
export const WB_SHOWN = 5;

/** A checklist row as the page draws it; `tag` marks the step being worked on or the next one. */
export interface Row {
  done: boolean;
  text: string;
  owner?: string;
  tag?: "In progress" | "Next" | "Stopped here" | "Blocked";
}

/** GOALS.md: the first unchecked item is the next step. */
export function goalRows(items: readonly GoalItem[]): Row[] {
  const next = items.findIndex((i) => !i.done);
  return items.map((i, n) => (n === next ? { ...i, tag: "Next" } : { ...i }));
}

/** WorkBuddy: tasks it marked in progress are "In progress"; with none, the first pending one is "Next". A conversation that
 *  has ended can still have steps marked in progress (it stopped there), so it only marks where it stopped. */
export function wbRows(tasks: WbSession["tasks"], ended = false): Row[] {
  if (ended) {
    const stop = tasks.findIndex((t) => t.status !== "completed");
    return tasks.map((t, n) => (n === stop ? { done: false, text: t.subject, tag: "Stopped here" } : { done: t.status === "completed", text: t.subject }));
  }
  const doing = tasks.some((t) => t.status === "in_progress");
  const next = doing ? -1 : tasks.findIndex((t) => t.status !== "completed");
  return tasks.map((t, n) => {
    const row: Row = { done: t.status === "completed", text: t.subject };
    if (t.status === "in_progress") row.tag = "In progress";
    else if (n === next) row.tag = "Next";
    return row;
  });
}

/** Conversations worth showing: the ones with a task list or still running, newest first. */
export function wbShown(sessions: readonly WbSession[]): WbSession[] {
  return sessions.filter((s) => s.tasks.length > 0 || s.status === "working").slice(0, WB_SHOWN);
}

export interface TodoProject {
  project: string;
  done: number;
  total: number;
  /** Earliest due date (YYYY-MM-DD) among the open tasks. */
  nextDue: string | null;
  /** Open tasks only: doing, then blocked, then todo; within each, earliest due first. */
  rows: Row[];
}

const OPEN_ORDER: Record<string, number> = { doing: 0, blocked: 1, todo: 2 };
const byDue = (a: string | null, b: string | null): number => (a ?? "9999").localeCompare(b ?? "9999");
/** "2026-11-20" -> "11-20". */
const shortDate = (d: string): string => d.slice(5, 10);

/** tasks.db rows grouped by project; projects with the nearest deadline first, undated ones by name after. */
export function todoProjects(rows: readonly TodoRow[]): TodoProject[] {
  const groups = new Map<string, TodoRow[]>();
  for (const r of rows) groups.set(r.project, [...(groups.get(r.project) ?? []), r]);
  return [...groups].map(([project, tasks]) => {
    const open = tasks
      .filter((t) => t.status in OPEN_ORDER)
      .sort((a, b) => OPEN_ORDER[a.status] - OPEN_ORDER[b.status] || byDue(a.due, b.due));
    const dues = open.flatMap((t) => (t.due ? [t.due] : [])).sort();
    return {
      project,
      done: tasks.filter((t) => t.status === "done").length,
      total: tasks.length,
      nextDue: dues[0] ?? null,
      rows: open.map((t): Row => {
        const row: Row = { done: false, text: t.due ? `${t.title}  due ${shortDate(t.due)}` : t.title };
        if (t.status === "doing") row.tag = "In progress";
        else if (t.status === "blocked") row.tag = "Blocked";
        return row;
      }),
    };
  }).sort((a, b) => byDue(a.nextDue, b.nextDue) || a.project.localeCompare(b.project));
}

const wbStatus = (status: string): string =>
  ({ planning: "Planning", working: "In progress", completed: "Ended" } as Record<string, string>)[status] ?? status;

/** "Today 14:15" or "Aug 13". */
export function wbWhen(ms: number, nowMs: number): string {
  const d = new Date(ms);
  const today = new Date(nowMs);
  const pad = (n: number) => String(n).padStart(2, "0");
  const time = `${pad(d.getHours())}:${pad(d.getMinutes())}`;
  return d.toDateString() === today.toDateString() ? `Today ${time}`
    : d.toLocaleDateString("en-US", { month: "short", day: "numeric" });
}

export const percent = (done: number, total: number): number => (total === 0 ? 0 : Math.round((done / total) * 100));

function el(tag: string, className: string, text?: string): HTMLElement {
  const e = document.createElement(tag);
  e.className = className;
  if (text !== undefined) e.textContent = text;
  return e;
}

const CHECK = `<svg viewBox="0 0 12 12" aria-hidden="true"><path d="M2.5 6.2 5 8.5l4.5-5" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"/></svg>`;

interface Card {
  /** Identifies the card across refreshes (keeps it open) and shows as its tooltip. */
  key: string;
  title: string;
  sub: string | null;
  rows: Row[];
  agents: AgentView[];
  /** Defaults to the rows' own count; the task cards count finished tasks they no longer list. */
  done?: number;
  total?: number;
  /** A BC Agents task's card: its goal and focus show under the title, and opening it offers editing and telling. */
  goal?: { id: string; parsed: ParsedTaskGoal; text: string; readError?: string };
}

export class ProgressPage {
  readonly element = el("div", "progress-page");
  private goals: Goals = { files: [], agents: {} };
  private agents: readonly AgentView[] = [];
  /** Cards start folded; these are the ones opened by a click. */
  private readonly open = new Set<string>();
  private taskGoals: Record<string, TaskGoal> = {};
  /** The task whose file is being edited on the page. */
  private editing: { id: string; form: HTMLFormElement } | null = null;
  /** The last thing an Ask to Draft, Tell or Assign click did, per task. */
  private readonly told = new Map<string, string>();
  private readonly pendingActions = new Set<string>();
  /** The checklist row whose conversations are listed to pick from: `<task id>:<row>`. */
  private picking: string | null = null;
  /** GOALS.md lists, the Workspace to-do table and WorkBuddy: folded under one line unless opened. */
  private others = false;
  /** Tasks without a written file: folded under one line unless opened. */
  private bareOpen = false;

  constructor(
    private readonly openAgent: (name: string) => void,
    /** Tasks in sidebar order. */
    private readonly tasks: () => Task[] = () => [],
    private readonly reloadTaskGoals: () => void = () => {},
  ) {
    this.element.hidden = true;
  }

  setTaskGoals(goals: Record<string, TaskGoal>): void {
    this.taskGoals = goals;
    // Polling must not throw away what the user is typing.
    if (this.editing === null) this.render();
  }

  setGoals(goals: Goals): void {
    this.goals = goals;
    if (this.editing === null) this.render();
  }

  setAgents(agents: readonly AgentView[]): void {
    this.agents = agents;
    if (!this.element.hidden && this.editing === null) this.render();
  }

  private async submitAction(key: string, submit: () => Promise<void>): Promise<void> {
    if (this.pendingActions.has(key)) return;
    this.pendingActions.add(key);
    if (!this.editing) this.render();
    try {
      await submit();
    } catch (error) {
      reportError(error);
    } finally {
      this.pendingActions.delete(key);
      if (!this.editing) this.render();
    }
  }

  render(): void {
    const active = document.activeElement;
    const focusedKey = active && this.element.contains(active) && active.classList.contains("goal-head")
      ? (active as HTMLButtonElement).title : null;
    const projects = projectProgress(this.goals, this.agents);
    const body = el("div", "progress-body");
    body.append(el("h1", "progress-title", "Progress"));
    const todos = todoProjects(this.goals.todos ?? []);
    const sessions = wbShown(this.goals.workbuddy ?? []);
    // Tasks that say where they are going come first; the rest fold under one line until someone writes theirs.
    const cards = this.tasks().map((task) => {
      const text = this.taskGoals[task.id]?.text ?? "";
      const readError = this.taskGoals[task.id]?.read_error;
      const parsed = parseTaskGoal(text);
      const agents = inDraggedOrder(taskAgents(task, this.agents), getAgentOrder()[task.id]).filter((a) => !a.exited && a.status !== "exited");
      const title = taskLabel(task, this.agents);
      return { written: Boolean(readError) || written(parsed), card: () => this.card({
        key: `task:${task.id}`, title, sub: null,
        rows: goalRows(parsed.items), agents, goal: { id: task.id, parsed, text, readError },
      }) };
    });
    for (const c of cards.filter((c) => c.written)) body.append(c.card());
    const bare = cards.filter((c) => !c.written);
    if (bare.length > 0) body.append(this.bareHead(bare.length));
    if (this.bareOpen) for (const c of bare) body.append(c.card());
    const other = projects.length + todos.length + sessions.length;
    const otherError = this.goals.todos_error || this.goals.workbuddy_error;
    if (cards.length === 0 && other === 0 && !otherError) body.append(el("div", "progress-empty", "No tasks yet"));
    if (other > 0 || otherError) body.append(this.othersHead(projects.length, todos.length, sessions.length));
    if (this.others) this.renderOthers(body, projects, todos, sessions);
    this.element.replaceChildren(body);
    // Toggling and polling rebuild the cards; keep keyboard navigation on the same heading.
    if (focusedKey !== null) {
      Array.from(this.element.querySelectorAll<HTMLButtonElement>(".goal-head"))
        .find((head) => head.title === focusedKey)?.focus({ preventScroll: true });
    }
  }

  /** The one line the tasks without a written file fold into. */
  private bareHead(count: number): HTMLElement {
    const head = el("button", "goal-head progress-bare") as HTMLButtonElement;
    head.type = "button";
    head.title = "bare";
    head.setAttribute("aria-expanded", String(this.bareOpen));
    const name = el("div", "goal-name");
    name.append(el("span", "goal-caret", this.bareOpen ? "▾" : "▸"), `${count} ${count === 1 ? "task has" : "tasks have"} no goal yet`);
    head.append(name);
    head.addEventListener("click", () => { this.bareOpen = !this.bareOpen; this.render(); });
    return head;
  }

  /** The one line the other lists fold into; says how many of each it holds. */
  private othersHead(projects: number, todos: number, sessions: number): HTMLElement {
    const head = el("button", "goal-head progress-others") as HTMLButtonElement;
    head.type = "button";
    head.title = "others";
    head.setAttribute("aria-expanded", String(this.others));
    const name = el("div", "goal-name");
    name.append(el("span", "goal-caret", this.others ? "▾" : "▸"), "Other Lists");
    const parts = [["Project lists", projects], ["To-dos", todos], ["WorkBuddy", sessions]].filter(([, n]) => n).map(([l, n]) => `${l} ${n}`);
    head.append(name, el("div", "goal-frac", parts.join("   ")));
    head.addEventListener("click", () => { this.others = !this.others; this.render(); });
    return head;
  }

  private renderOthers(body: HTMLElement, projects: ProjectProgress[], todos: TodoProject[], sessions: WbSession[]): void {
    if (projects.length > 0) body.append(el("h2", "progress-section", "Project Lists (GOALS.md)"));
    for (const p of projects) body.append(this.card({ key: p.dir, title: p.list.title, sub: null, rows: goalRows(p.list.items), agents: p.agents }));

    if (todos.length > 0 || this.goals.todos_error) {
      body.append(el("h2", "progress-section", "To-dos"));
      if (this.goals.todos_error) body.append(el("div", "progress-empty", this.goals.todos_error));
      for (const t of todos) {
        const sub = `${t.rows.length} open${t.nextDue ? `  next due ${t.nextDue.slice(5, 10)}` : ""}`;
        body.append(this.card({ key: `todo:${t.project}`, title: t.project, sub, rows: t.rows, agents: [], done: t.done, total: t.total }));
      }
    }

    if (sessions.length > 0 || this.goals.workbuddy_error) {
      body.append(el("h2", "progress-section", "WorkBuddy"));
      if (this.goals.workbuddy_error) body.append(el("div", "progress-empty", this.goals.workbuddy_error));
      const now = Date.now();
      for (const s of sessions) {
        const sub = `${wbStatus(s.status)}  ${wbWhen(s.updated_at, now)}${s.tasks.length === 0 ? "  not split into tasks yet" : ""}`;
        body.append(this.card({ key: s.id, title: s.title || "(Untitled)", sub, rows: wbRows(s.tasks, s.status === "completed"), agents: [] }));
      }
    }
  }

  private card({ key, title, sub, rows, agents, goal, done = rows.filter((r) => r.done).length, total = rows.length }: Card): HTMLElement {
    const opened = this.open.has(key);
    const box = el("section", opened ? "goal-project open" : "goal-project");
    const head = el("button", "goal-head");
    head.setAttribute("aria-expanded", String(opened));
    head.title = key;
    head.addEventListener("click", () => {
      if (!this.open.delete(key)) this.open.add(key);
      this.render();
    });
    const name = el("div", "goal-name");
    name.append(el("span", "goal-caret", opened ? "▾" : "▸"), title);
    const unwritten = goal && !written(goal.parsed);
    head.append(name, el("div", "goal-frac", !unwritten && total > 0 ? `${done}/${total}` : ""));
    box.append(head);
    if (goal?.readError) {
      box.append(el("div", "goal-sub", opened ? goal.readError : "Couldn't read the task file"));
      if (opened && this.editing?.id === goal.id) box.append(this.editing.form);
      return box;
    }
    if (sub) box.append(el("div", "goal-sub", sub));
    if (goal && !unwritten) {
      const { end, focus } = goal.parsed;
      // Folded: the one thing to push now (or where it is going). Opened: both, labelled.
      if (!opened) {
        if (focus || end) box.append(el("div", "goal-gist", focus || end));
      } else {
        if (end) box.append(this.goalLine("Goal", end));
        if (focus) box.append(this.goalLine("Focus", focus));
      }
    }

    if (!opened) return box;
    // Two conversations can carry the same topic; then their names tell them apart.
    const labels = agents.map(agentLabel);
    const called = (a: AgentView): string => {
      const label = agentLabel(a);
      return labels.filter((l) => l === label).length > 1 ? `${label} · ${a.name}` : label;
    };
    if (goal && this.editing?.id === goal.id) {
      box.append(this.editing.form);
      return box;
    }
    // Only Claude and Codex conversations can be handed a line: the others cannot be sent a queued message.
    // By name, not by status: the list must not reorder while the user is choosing from it.
    const hands = goal
      ? agents.filter((a) => a.kind === "claude" || a.kind === "codex").sort((a, b) => a.name.localeCompare(b.name, undefined, { numeric: true }))
      : [];
    const list = el("ol", "goal-items");
    rows.forEach((row, index) => {
      const li = el("li", row.done ? "goal-item done" : row.tag ? "goal-item next" : "goal-item");
      const mark = el("span", "goal-mark");
      if (row.done) mark.innerHTML = CHECK;
      li.append(mark, el("span", "goal-text", row.text));
      if (row.tag) li.append(el("span", "goal-tag", row.tag));
      list.append(li);
      if (!goal || (row.done && !row.owner)) return;
      const owner = agents.find((a) => a.name === row.owner);
      const who = owner ? called(owner) : row.owner;
      if (row.done || hands.length === 0) {
        if (!who) return;
        // A finished line's conversation opens on click, to see how it was done.
        const done = el("button", "goal-owner goal-give", who) as HTMLButtonElement;
        done.type = "button";
        if (owner) done.addEventListener("click", () => this.openAgent(owner.name));
        else done.disabled = true;
        li.append(done);
        return;
      }
      const pickKey = `${goal.id}:${index}`;
      const give = el("button", who ? "goal-owner goal-give" : "goal-give", who ?? "Assign…") as HTMLButtonElement;
      give.type = "button";
      give.disabled = this.pendingActions.has(pickKey);
      give.title = who ? "Give it to another conversation" : "Give this item to a conversation in the task";
      give.addEventListener("click", () => {
        this.picking = this.picking === pickKey ? null : pickKey;
        this.render();
      });
      li.append(give);
      if (this.picking !== pickKey) return;
      const pick = el("li", "goal-pick");
      for (const a of hands) {
        const chip = el("button", "goal-person") as HTMLButtonElement;
        chip.type = "button";
        chip.disabled = this.pendingActions.has(pickKey);
        chip.append(el("span", `dot s-${viewKey(a)}`), el("span", "goal-person-name", called(a)), el("span", "goal-person-state", statusLabel(viewKey(a))));
        chip.addEventListener("click", () => void this.submitAction(pickKey, async () => {
          const saved = await taskGoalAssign(goal.id, index, row.text, a.name);
          if (this.picking === pickKey) this.picking = null;
          this.told.set(goal.id, `Assignment saved: "${row.text}" goes to ${called(a)}. ${goalNotificationText(saved.notifications)}`);
          if (this.taskGoals[goal.id]?.text === goal.text) {
            this.taskGoals = { ...this.taskGoals, [goal.id]: saved.goal };
          }
          this.reloadTaskGoals();
        }));
        pick.append(chip);
      }
      list.append(pick);
    });
    box.append(list);
    if (goal && goal.parsed.notes.length > 0) {
      box.append(el("div", "goal-notes-label", "Notes"));
      const notes = el("ul", "goal-notes");
      for (const note of goal.parsed.notes) notes.append(el("li", "goal-note", note));
      box.append(notes);
    }
    if (goal) box.append(this.goalActions(goal.id, !unwritten));
    return box;
  }

  private goalLine(label: string, text: string): HTMLElement {
    const line = el("div", "goal-line");
    line.append(el("span", "goal-line-label", label), el("span", "goal-line-text", text));
    return line;
  }

  private goalActions(id: string, isWritten: boolean): HTMLElement {
    const bar = el("div", "goal-actions");
    const button = (label: string, run: () => void, disabled = false) => {
      const b = el("button", "goal-action", label) as HTMLButtonElement;
      b.type = "button";
      b.disabled = disabled;
      b.addEventListener("click", run);
      bar.append(b);
    };
    button(isWritten ? "Edit" : "Write It Myself", () => {
      this.editing = { id, form: this.editor(id, this.taskGoals[id]?.text ?? "") };
      this.render();
    });
    const key = `tell:${id}`;
    button(isWritten ? "Tell This Task's Conversations" : "Ask a Conversation to Draft", () => void this.submitAction(key, async () => {
      const result = await taskGoalTell(id, !isWritten);
      this.told.set(id, `${isWritten ? "" : "Draft request handled. "}${goalNotificationText(result.notifications)}`);
      this.reloadTaskGoals();
    }), this.pendingActions.has(key));
    const note = this.told.get(id);
    if (note) bar.append(el("span", "goal-told", note));
    return bar;
  }

  private editor(id: string, text: string): HTMLFormElement {
    const form = el("form", "goal-editor") as HTMLFormElement;
    const area = el("textarea", "goal-editor-text") as HTMLTextAreaElement;
    area.value = text.trim() ? text : GOAL_TEMPLATE;
    area.rows = 12;
    area.spellcheck = false;
    const save = el("button", "goal-action primary", "Save") as HTMLButtonElement;
    save.type = "submit";
    const cancel = el("button", "goal-action", "Cancel") as HTMLButtonElement;
    cancel.type = "button";
    const done = () => {
      if (this.editing?.form !== form) return;
      this.editing = null;
      this.render();
    };
    cancel.addEventListener("click", done);
    // The file the typing is on top of. The task's conversations tick and annotate the same file.
    let expected = text;
    const conflict = el("div", "goal-conflict");
    conflict.hidden = true;
    form.addEventListener("submit", async (e) => {
      e.preventDefault();
      if (save.disabled) return;
      let submitted = area.value;
      save.disabled = true;
      form.setAttribute("aria-busy", "true");
      try {
        let result = await taskGoalSave(id, expected, submitted);
        if (!result.saved && this.editing?.form === form) {
          const extra = appendedTaskNotes(expected, result.goal.text, submitted, area.value);
          if (extra) {
            expected = result.goal.text;
            area.setRangeText(extra, area.value.length, area.value.length, "preserve");
            submitted += extra;
            // One compare-and-save. Another concurrent change is shown for manual review.
            result = await taskGoalSave(id, expected, submitted);
          }
        }
        const { saved, goal } = result;
        this.taskGoals = { ...this.taskGoals, [id]: goal };
        this.reloadTaskGoals();
        if (this.editing?.form !== form) {
          if (!this.editing) this.render();
          return;
        }
        expected = goal.text;
        if (saved) {
          if (area.value === submitted) { done(); return; }
          conflict.replaceChildren(el("div", "goal-conflict-note", "The previous version was saved. Keep editing, then save what you just typed."));
        } else {
          const now = el("textarea", "goal-editor-text") as HTMLTextAreaElement;
          now.value = goal.text;
          now.readOnly = true;
          now.rows = 8;
          now.setAttribute("aria-label", "Current file contents");
          conflict.replaceChildren(el("div", "goal-conflict-note", "A conversation changed this file while you were editing, so it wasn't saved. Below is the file as it is now; merge what you want to keep into the editor above, then save."), now);
        }
        conflict.hidden = false;
      } catch (error) {
        reportError(error);
      } finally {
        save.disabled = false;
        form.setAttribute("aria-busy", "false");
      }
    });
    const bar = el("div", "goal-actions");
    bar.append(save, cancel);
    form.append(area, conflict, bar);
    queueMicrotask(() => area.focus());
    return form;
  }
}
