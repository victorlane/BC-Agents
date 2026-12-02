import { invoke } from "@tauri-apps/api/core";
import type { Hit } from "./search";
import type { Resources } from "./memory";
import type { AgentView } from "./format";
import type { Seen } from "./attention";
import type { Limits } from "./limits";
import type { Goals, TaskGoal } from "./progress";
import type { AgentModels } from "./models";
import type { Changed, TaskFile } from "./tasks";
import type { CatAppearance } from "./cattraits";
import type { Grant, PreviewKind } from "./untrusted";

export const agentsList = () => invoke<AgentView[]>("agents_list");
/** Runs before every command that starts an agent's process: on a fresh install it asks the permission question
 *  first (permissions.ts). `kind` is left out where only the agent's name is known. */
let beforeAgentStart: (kind?: string) => Promise<void> = () => Promise.resolve();
export const setBeforeAgentStart = (gate: (kind?: string) => Promise<void>) => {
  beforeAgentStart = gate;
};
const starting = <T>(kind: string | undefined, cmd: string, args: Record<string, unknown>) =>
  beforeAgentStart(kind).then(() => invoke<T>(cmd, args));

export const agentNew = (kind: string, cwd: string) => starting<string>(kind, "agent_new", { kind, cwd });
/** Ends the agent and takes it off its task. */
export const agentKill = (name: string) => invoke<TaskFile>("agent_kill", { name });
/** null before the first start of this version. */
/** Blank goes back to the conversation topic. */
export const agentRename = (name: string, label: string) => invoke<void>("agent_rename", { name, label });
export const seenLoad = () => invoke<Seen | null>("seen_load");
export const seenSave = (seen: Seen) => invoke<void>("seen_save", { seen });
export const setAttention = (count: number) => invoke<void>("set_attention", { count });
/** Shows a macOS notification; clicking it brings the window forward and answers with the `notify-jump` event. */
export const notifySend = (agent: string, title: string, body: string) =>
  invoke<void>("notify_send", { agent, title, body });
/** Takes these agents' notifications out of Notification Center; the others stay. */
export const notifyRemove = (agents: string[]) => invoke<void>("notify_remove", { agents });
/** The end of Jev's waiting log (see jev.ts); null when the file does not exist. */
export const jevLogTail = () => invoke<string | null>("jev_log_tail");
export const limitsGet = () => invoke<Limits>("limits_get");
export const limitsRefresh = () => invoke<void>("limits_refresh");
export const goalsGet = () => invoke<Goals>("goals_get");
export const resourcesGet = () => invoke<Resources>("resources_get");
export type PowerMode = "off" | "system" | "display";
export interface PowerStatus {
  mode: PowerMode;
  until: number | null;
  minutes: number | null;
  lid: { enabled: boolean; active: boolean; ready: boolean; paused: "hot" | "low_battery" | null; error: string | null };
}
export const powerGet = () => invoke<PowerStatus>("power_get");
export const powerSet = (mode: PowerMode) => invoke<PowerStatus>("power_set", { mode });
export const powerTimer = (minutes: number | null) => invoke<PowerStatus>("power_timer", { minutes });
export const powerLid = (enabled: boolean) => invoke<PowerStatus>("power_lid", { enabled });
export const powerLidSetup = () => invoke<PowerStatus>("power_lid_setup");
export type BotId = string;
export interface BotProfile {
  name: string;
  purpose: string;
  appearance: CatAppearance | null;
}
export interface ResidentBot extends BotProfile {
  id: BotId;
  dir: string;
  joined: boolean;
}
export const botList = () => invoke<ResidentBot[]>("bot_list");
export const botJoin = (id: BotId) => invoke<ResidentBot[]>("bot_join", { id });
export const botLeave = (id: BotId) => invoke<ResidentBot[]>("bot_leave", { id });
export const botSave = (id: BotId, profile: BotProfile) => invoke<ResidentBot[]>("bot_save", { id, profile });
export const botOpen = (id: BotId, kind: string, pick: PickArgs) => starting<Changed>(kind, "bot_open", { id, kind, ...pick });

export const pmDir = () => invoke<string>("pm_dir");
/** Why the installed `bca` CLI does not match this app, or null when it does. */
export const cliMismatch = () => invoke<string | null>("cli_mismatch");
/** After an update that changed the signing certificate: whether the chats still run under the old build (F28). */
export const staleTerminalCheck = () => invoke<{ chats: number } | null>("stale_terminal_check");
export const staleTerminalRestart = () => invoke<void>("stale_terminal_restart");
export const staleTerminalDismiss = () => invoke<void>("stale_terminal_dismiss");
export const pmOpen = (kind: string, pick: { model: string | null; effort: string | null }) =>
  starting<Changed>(kind, "pm_open", { kind, ...pick });
export const dailyDir = () => invoke<string>("daily_dir");
export const dailyOpen = (kind: string, pick: { model: string | null; effort: string | null }) =>
  starting<Changed>(kind, "daily_open", { kind, ...pick });
export const searchConversations = (query: string) => invoke<Hit[]>("search_conversations", { query });
export const modelsList = () => invoke<AgentModels[]>("models_list");
export const tasksLoad = () => invoke<TaskFile>("tasks_load");
/** An empty `name` makes the backend call the task "任务 N". */
/** `model`/`effort` null = the CLI's own default. */
type PickArgs = { model: string | null; effort: string | null };
export const taskNew = (project: string, name: string, kind: string, pick: PickArgs) =>
  starting<Changed>(kind, "task_new", { project, name, kind, ...pick });
export const taskAddAgent = (id: string, kind: string, pick: PickArgs) =>
  starting<Changed>(kind, "task_add_agent", { id, kind, ...pick });
export const taskRename = (id: string, name: string) => invoke<TaskFile>("task_rename", { id, name });
export const taskSetCurrent = (id: string) => invoke<TaskFile>("task_set_current", { id });
/** Drag an agent's tab onto another task: only its ownership changes, the agent keeps running. */
export const taskMoveAgent = (name: string, toId: string) => invoke<TaskFile>("task_move_agent", { name, toId });
export const taskNewWithAgent = (project: string, name: string) => invoke<TaskFile>("task_new_with_agent", { project, name });
export const taskDelete = (id: string) => invoke<TaskFile>("task_delete", { id });
/** Drag a project folder onto another: the whole displayed order is sent, and only the order changes. */
export const projectReorder = (paths: string[]) => invoke<TaskFile>("project_reorder", { paths });
export const taskReorder = (project: string, ids: string[]) => invoke<TaskFile>("task_reorder", { project, ids });
/** Drag a conversation within its task: the whole displayed order of that task is sent. */
export const agentReorder = (task: string, names: string[]) => invoke<TaskFile>("agent_reorder", { task, names });
/** Each task's 终点／重点／清单 file, by task id. */
export const taskGoalsGet = () => invoke<Record<string, TaskGoal>>("task_goals_get");
/** Saves an edit made on top of `expected`. `saved` is false when the file changed meanwhile: nothing was written
 *  and `goal` is the file as it is now. */
export const taskGoalSave = (id: string, expected: string, text: string) =>
  invoke<{ saved: boolean; goal: TaskGoal }>("task_goal_save", { id, expected, text });
export interface GoalNotification {
  agent: string;
  state: "queued" | "written" | "unknown" | "unavailable";
  previous: boolean;
}
/** Reports submission outcomes, which do not confirm that the native conversation received them. */
export const taskGoalTell = (id: string, draft: boolean) => invoke<{ notifications: GoalNotification[] }>("task_goal_tell", { id, draft });
/** Gives the task's `index`th checklist line (shown as `text`) to the conversation `agent`. */
export const taskGoalAssign = (id: string, index: number, text: string, agent: string) =>
  invoke<{ goal: TaskGoal; notifications: GoalNotification[] }>("task_goal_assign", { id, index, text, agent });
export const appName = () => invoke<string>("app_name");
/** How much of the window top the full-screen menu bar and title bar strip cover (fullscreen.rs). */
export type FullscreenInset = { fullscreen: boolean; top: number };
export const fullscreenInset = () => invoke<FullscreenInset>("fullscreen_inset");
export const pathReveal = (path: string) => invoke<void>("path_reveal", { path });
export const pathsResolve = (paths: string[], cwd: string) =>
  invoke<({ path: string; is_dir: boolean } | null)[]>("paths_resolve", { paths, cwd });
export type CodexFileLink = { label: string; target: string };
export const codexFileLinkLabels = (name: string, sessionId: string) =>
  invoke<CodexFileLink[]>("codex_file_link_labels", { name, sessionId });
export const pathOpen = (target: string) => invoke<void>("path_open", { target });
export const fileRead = (path: string) => invoke<ArrayBuffer>("file_read", { path });
export const docxPreview = (path: string) => invoke<string>("docx_preview", { path });
/** Opens what showing `path` as `kind` needs on the `preview:` protocol, which serves nothing otherwise (preview.rs). */
export const previewAllow = (path: string, kind: PreviewKind) => invoke<Grant>("preview_allow", { path, kind });
export const previewRelease = (id: string) => invoke<void>("preview_release", { id });
export const fileSave = (path: string, expected: string, text: string) => invoke<void>("file_save", { path, expected, text });
/** Raw bytes in the body; the name in a header, percent-encoded because headers are ASCII. */
export const dropSave = (name: string, bytes: ArrayBuffer) =>
  invoke<string>("drop_save", bytes, { headers: { "x-name": encodeURIComponent(name) } });
export const agentResume = (name: string) => starting<void>(undefined, "agent_resume", { name });
/** Starts an agent that ended at its launch again, fresh (see `retry_agent`). */
export const agentRetry = (name: string) => starting<void>(undefined, "agent_retry", { name });

/** Why an agent ended right after it started (src/launch_failure.rs). */
export interface LaunchFailure {
  reason: "not_found" | "login" | "node" | "other";
  message: string;
  command: string | null;
  install_url: string | null;
  output: string[];
}
export const agentLaunchFailure = (name: string) => invoke<LaunchFailure | null>("agent_launch_failure", { name });
export const agentReveal = (name: string) => invoke<void>("agent_reveal", { name });
export const recentDirs = () => invoke<string[]>("recent_dirs");
/**
 * This loaded document. Each attachment carries it, so after a reload the native side retires the terminal clients
 * the previous document attached (they would otherwise stay attached, stalled on acknowledgements nobody sends).
 */
export const PAGE_OWNER: string =
  globalThis.crypto?.randomUUID?.() ?? `${Date.now().toString(36)}-${Math.random().toString(36).slice(2)}`;
/** When this document's navigation started: orders claims, so a late claim from an older document cannot win. */
export const PAGE_STARTED: number = globalThis.performance?.timeOrigin ?? Date.now();
export const ptyClaim = () => invoke<void>("pty_claim", { owner: PAGE_OWNER, navigatedAt: PAGE_STARTED });
export const termAttach = (name: string, cols: number, rows: number) =>
  invoke<number>("term_attach", { name, cols, rows, owner: PAGE_OWNER });
export const ptyWrite = (id: number, data: string) => invoke<void>("pty_write", { id, data });
export const ptyResize = (id: number, cols: number, rows: number) => invoke<void>("pty_resize", { id, cols, rows });
export const ptyKill = (id: number) => invoke<void>("pty_kill", { id });
export const layoutSave = (taskId: string, json: string) => invoke<void>("layout_save", { taskId, json });
export const layoutLoad = (taskId: string) => invoke<string | null>("layout_load", { taskId });
export const clipboardWrite = (text: string) => invoke<void>("clipboard_write", { text });
export const termShiftEnter = (name: string, id?: number) => invoke<void>("term_shift_enter", { name, id });
export const termLeaveScroll = (name: string, id?: number) => invoke<void>("term_leave_scroll", { name, id });

/** Drag payload type for a sidebar row; the value is the agent name. */
export const AGENT_MIME = "application/x-bca-agent";

export interface RemoteStatus {
  available: boolean;
  running: boolean;
  managed: boolean;
  compatible: boolean;
  autostart: boolean;
  port: number | null;
  relay: string | null;
  host: string | null;
  status: {state: "connecting" | "online" | "offline"; error: string | null} | null;
  devices: {id: string; name: string; revoked: boolean}[];
  pending: {id: string; name: string}[];
}
export interface RemotePair { url: string; svg: string; expires: number }
export const remoteStatus = () => invoke<RemoteStatus>("remote_status");
export const remoteStart = () => invoke<RemoteStatus>("remote_start");
export const remoteStop = () => invoke<RemoteStatus>("remote_stop");
export const remoteConfigure = (relay: string, token: string) => invoke<void>("remote_configure", {relay, token});
export const remotePair = () => invoke<RemotePair>("remote_pair");
export const remoteApprove = (id: string) => invoke<void>("remote_approve", {id});
export const remoteRevoke = (id: string) => invoke<void>("remote_revoke", {id});
export const remoteAutostart = (enabled: boolean) => invoke<RemoteStatus>("remote_autostart", {enabled});

export interface RemoteMac {
  name: string; relay: string; host: string; credential: {id: string; key: string};
}
export const remoteMacsLoad = () => invoke<RemoteMac[]>("remote_macs_load");
export const remoteMacsSave = (mac: RemoteMac) => invoke<void>("remote_macs_save", {mac});
export const remoteMacsForget = (relay: string, host: string) => invoke<void>("remote_macs_forget", {relay, host});


/** Mirrors `Found` in src/clis.rs and `Report` in app/src-tauri/src/clis.rs. */
export interface CliFound {
  kind: string;
  name: string;
  /** Full path of the program; null when it is not installed. */
  path: string | null;
  install_url: string;
  /** One terminal command that installs it, when there is one. */
  install_command?: string | null;
  /** The command that signs in, for agents that have one (the others sign in inside the agent). */
  login_command?: string | null;
  /** Sign-in found in the file the CLI keeps it in; null when it cannot be told without guessing. */
  signed_in?: boolean | null;
  /** "built-in" (status hooks), "plain" (no hooks) or "agents.json" (the user's own). */
  source?: string;
  /** How it reports status; "none" for plain agents. */
  hooks?: string;
  /** Offered only when found; not named under 未安装 when missing. */
  extra?: boolean;
}
export interface CliReport {
  agents: CliFound[];
  tmux: string | null;
  /** That tmux is the one shipped inside BC Agents.app. */
  tmux_bundled?: boolean;
  /** npm, which most agents' one-line installers need; null without Node. */
  npm?: string | null;
  shell_read: boolean;
  /** BC Agents' own Node (src/node_runtime.rs); missing from an older backend. */
  node?: ManagedNode | null;
}
/** Mirrors `node_runtime::Status`. */
export interface ManagedNode {
  /** BC Agents can download Node for this Mac. */
  supported: boolean;
  /** The version in use ("v24.11.0"); null when BC Agents' Node is not installed. */
  version: string | null;
  dir?: string;
  /** Programs of the agents installed with it, which go when it is removed. */
  agents: string[];
}
/** The setup actions that type a command into a terminal tab. */
export type SetupTabAction = "install" | "login" | "browser" | "node" | "node-update";
/** The setup checklist's one-click actions (setup.rs). A terminal action opens a tab in task `task` (or, with none,
 *  a new task named `label` in the home folder) and types the command the backend picks for `kind` and `action`. */
export const setupRun = (kind: string, action: SetupTabAction, task: string | null, label: string) =>
  invoke<Changed>("setup_run", { kind, action, task, label });
/** `computer`: "ready", "permissions" (installed, not allowed yet), "install" (carried, not installed) or "missing". */
export interface SetupExtras {
  browser: boolean;
  computer: "ready" | "permissions" | "install" | "missing";
}
export const setupExtras = () => invoke<SetupExtras>("setup_extras");
export const setupOpen = (what: "computer" | "notifications") => invoke<void>("setup_open", { what });
/** Removes BC Agents' own Node and the agents installed with it; the version removed, null when there was none. */
export const setupNodeRemove = () => invoke<string | null>("setup_node_remove");
/** Whether terminal tab `agent`'s shell is back at its prompt (the typed command exited); null when the tab is gone. */
export const setupTabIdle = (agent: string) => invoke<boolean | null>("setup_tab_idle", { agent });
/** Which agent CLIs (and tmux) are installed here: file checks only, nothing is started. */
export const clisDetect = () => invoke<CliReport>("clis_detect");

/** How agents start: "bypass" adds each CLI's no-approval flag, "own" leaves it to the agent's own settings.
 *  Mirrors `launch::Permissions`; applies to every new or resumed agent. A fresh install reads "own" until the
 *  user answers the first-run question (`permissionsChosen` false until then); earlier users keep "bypass". */
export type Permissions = "bypass" | "own";
export const permissionsGet = () => invoke<Permissions>("permissions_get");
export const permissionsChosen = () => invoke<boolean>("permissions_chosen");
export const permissionsSet = (mode: Permissions) => invoke<void>("permissions_set", { mode });
/** Whether the first-run guide was finished or skipped (`guide_done` in settings.json). */
export const guideDoneGet = () => invoke<boolean>("guide_done_get");
export const guideDoneSet = () => invoke<void>("guide_done_set");

/** Whether the window is Chinese: the language chosen in BC Agents → Language, else the Mac's; see i18n.ts. */
export const uiChinese = () => invoke<boolean>("ui_chinese");
/** The stored language choice (language.ts): follow the Mac, English or Chinese. */
export type LanguageChoice = "system" | "en" | "zh";
export const languageGet = () => invoke<LanguageChoice>("language_get");
/** Stores the choice; answers whether the window will be Chinese after a restart. */
export const languageSet = (choice: LanguageChoice) => invoke<boolean>("language_set", { choice });
/** Restarts BC Agents (agents keep running in tmux). */
export const appRelaunch = () => invoke<void>("app_relaunch");

/** A folder the first-run scan found (projectscan.rs): only names and times were read. */
export interface FoundProject {
  path: string;
  name: string;
  git: boolean;
  modified: number;
}
export interface ProjectScan {
  projects: FoundProject[];
  /** Desktop, Documents, Downloads where they exist and were not looked through (macOS asks first). */
  protected_left: string[];
  partial: boolean;
}
/** `protectedToo` also looks through Desktop, Documents and Downloads, which makes macOS ask the first time. */
export const projectsScan = (protectedToo: boolean) => invoke<ProjectScan>("projects_scan", { protected: protectedToo });
