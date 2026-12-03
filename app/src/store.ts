import { workbenchOnlyText } from "./attacherror";
import { markAgents, recordViewed, type Seen } from "./attention";
import { type AgentView, needsYou } from "./format";
import { type Task, type TaskFile, waitingList } from "./tasks";
import { type WaitingSeen, recordWaitingOpened } from "./waitingseen";

type Listener = () => void;

let rawAgents: readonly AgentView[] = [];
/** The agents with their new/parked marks; every reader gets these. */
let agents: readonly AgentView[] = [];
let tasks: readonly Task[] = [];
let projectOrder: readonly string[] = [];
let taskOrder: Readonly<Record<string, readonly string[]>> = {};
let agentOrder: Readonly<Record<string, readonly string[]>> = {};
let currentId: string | null = null;
let seen: Seen = {};
let waitingOpened: WaitingSeen = {};
let activeAgent: string | null = null;
let windowFocused = true;
/** The front panel counts as seen only once it has stayed there this long: opening a conversation first restores
 *  its task's layout, whose front panel may be another conversation waiting for the user (Eddie 11-22). */
const VIEW_SETTLE_MS = 1500;
let viewSettled = false;
/** Marked unread while in front: stays unread until the user switches away and back. */
let unreadHold: string | null = null;
let pinnedTasks: ReadonlySet<string> = new Set();
let savePinned: (ids: string[]) => void = () => {};
let settleTimer: ReturnType<typeof setTimeout> | undefined;
let lastAttention = -1;
const listeners = new Set<Listener>();
const seenListeners = new Set<(seen: Seen) => void>();
const attentionListeners = new Set<(count: number) => void>();
const waitingOpenedListeners = new Set<(seen: WaitingSeen) => void>();

const emit = () => listeners.forEach((l) => l());

export const getAgents = () => agents;
export const getTasks = () => tasks;
export const getWaitingList = () => waitingList(tasks, agents, waitingOpened);
export const getProjectOrder = () => projectOrder;
export const getTaskOrder = () => taskOrder;
export const getAgentOrder = () => agentOrder;
export const getCurrentId = () => currentId;
export const getActiveAgent = () => activeAgent;
export const getCurrentTask = () => tasks.find((t) => t.id === currentId);
export const findAgent = (name: string) => agents.find((a) => a.name === name);

/** Marks the agents, first recording the one in front of the user as seen, then tells whoever listens. */
function refresh(): void {
  const viewed = viewSettled && activeAgent !== unreadHold ? activeAgent : null;
  const next = recordViewed(seen, rawAgents, viewed, windowFocused);
  if (next !== seen) {
    seen = next;
    seenListeners.forEach((l) => l(seen));
  }
  agents = markAgents(rawAgents, seen);
  const attention = agents.filter(needsYou).length;
  if (attention !== lastAttention) {
    lastAttention = attention;
    attentionListeners.forEach((l) => l(attention));
  }
  emit();
}

/** Must come before the first `setAgents`: what the user had seen when the app last ran. */
export function initSeen(initial: Seen): void {
  seen = initial;
}

export function setAgents(next: readonly AgentView[]): void {
  rawAgents = next;
  refresh();
}

export function initWaitingOpened(initial: WaitingSeen): void {
  waitingOpened = initial;
}

/** Called only after a user-requested opening succeeded. Polling and active-panel restoration do not dismiss. */
export function dismissWaitingFor(name: string): void {
  const agent = agents.find((a) => a.name === name);
  if (!agent) return;
  const next = recordWaitingOpened(waitingOpened, agent);
  if (next === waitingOpened) return;
  waitingOpened = next;
  waitingOpenedListeners.forEach((listener) => listener(waitingOpened));
  emit();
}

/** Mark as Unread: the reply counts as new again and returns to Waiting for you. */
export function markUnread(name: string): void {
  const { [name]: _seen, ...restSeen } = seen;
  const { [name]: _opened, ...restOpened } = waitingOpened;
  seen = restSeen;
  waitingOpened = restOpened;
  unreadHold = name;
  seenListeners.forEach((l) => l(seen));
  waitingOpenedListeners.forEach((listener) => listener(waitingOpened));
  refresh();
}

export const getPinnedTasks = () => pinnedTasks;

/** What was pinned when the app last ran, and where to save changes. */
export function initPinnedTasks(ids: readonly string[], save: (ids: string[]) => void): void {
  pinnedTasks = new Set(ids);
  savePinned = save;
}

/** Pin: the task stays first in its project. */
export function setTaskPinned(id: string, pinned: boolean): void {
  const next = new Set(pinnedTasks);
  if (pinned) next.add(id);
  else next.delete(id);
  pinnedTasks = next;
  savePinned([...next]);
  emit();
}

let pickedFolders: readonly string[] = [];

/** Folders picked in the new-task popover this session, newest first; the sidebar shows the ones without a task. */
export const getPickedFolders = () => pickedFolders;

export function addPickedFolder(dir: string): void {
  pickedFolders = [dir, ...pickedFolders.filter((d) => d !== dir)];
  emit();
}

/** A task was made in `dir`, so it is a project now and no longer needs the picked-folder row. */
export function dropPickedFolder(dir: string): void {
  if (!pickedFolders.includes(dir)) return;
  pickedFolders = pickedFolders.filter((d) => d !== dir);
  emit();
}

export const onWaitingOpenedChange = (listener: (seen: WaitingSeen) => void) => waitingOpenedListeners.add(listener);

/** The panel in front (null when there is none). */
export function setActiveAgent(name: string | null): void {
  if (name !== activeAgent) {
    settle();
    unreadHold = null;
  }
  activeAgent = name;
  refresh();
}

export function setWindowFocused(focused: boolean): void {
  if (focused && !windowFocused) settle();
  windowFocused = focused;
  refresh();
}

/** Restart the wait before the panel in front counts as seen. */
function settle(): void {
  viewSettled = false;
  clearTimeout(settleTimer);
  settleTimer = setTimeout(() => {
    viewSettled = true;
    refresh();
  }, VIEW_SETTLE_MS);
}

/** The task list from the backend. The current task is only changed by `setCurrent`, so a reply that was
 *  overtaken by a click cannot flip the sidebar back. */
export function setTaskFile(file: TaskFile): void {
  tasks = file.tasks;
  projectOrder = file.project_order ?? [];
  taskOrder = file.task_order ?? {};
  agentOrder = file.agent_order ?? {};
  if (currentId !== null && !tasks.some((t) => t.id === currentId)) currentId = null;
  emit();
}

export function setCurrent(id: string | null): void {
  currentId = id;
  emit();
}

export function subscribe(l: Listener): () => void {
  listeners.add(l);
  return () => listeners.delete(l);
}

/** Called with the whole map whenever a reply was seen; the owner stores it. */
export const onSeenChange = (l: (seen: Seen) => void) => seenListeners.add(l);
/** Called when the number of agents that need the user changes (and once at the first list). */
export const onAttentionChange = (l: (count: number) => void) => attentionListeners.add(l);

/** Errors from backend commands show in the sidebar footer. */
const errorListeners = new Set<(message: string) => void>();
export const onError = (l: (message: string) => void) => errorListeners.add(l);
export function reportError(e: unknown): void {
  const raw = e instanceof Error ? e.message : String(e);
  // Close and other actions can meet a conversation only the workbench can move; say what to run.
  const message = workbenchOnlyText(raw) ?? raw;
  for (const l of errorListeners) l(message);
}
