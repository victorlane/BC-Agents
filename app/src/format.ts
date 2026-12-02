import { tr } from "./i18n";

export type Status = "starting" | "idle" | "running" | "needs_approval" | "needs_reply" | "exited";

/** A reply in "等你回复" is either new (not looked at yet) or parked (looked at, the agent is just waiting). */
export type Mark = "new" | "parked";

/** What a row shows: the status, with "needs_reply" split by its mark, and a new reply that ends on a question
 *  split off as "asked". */
export type ViewKey = Exclude<Status, "needs_reply"> | Mark | "asked" | "unready";

export const STARTUP_CHECK_SECS = 60;

/** Mirrors `AgentView` in app/src-tauri/src/agents.rs; `mark` is put on by the store (see attention.ts). */
export interface AgentView {
  name: string;
  kind: string;
  cwd: string;
  dir_name: string;
  branch: string | null;
  /** Conversation topic from the terminal title, already cleaned; null when there is none. */
  title: string | null;
  /** The name the user gave it (right-click on its tab); shown in place of the topic. */
  label?: string | null;
  status: Status;
  status_since: number;
  last_message: string | null;
  /** One line on what it waits for: the question asked, the command to approve, or the reply's closing line.
   *  Absent in records an older `bca` wrote. */
  waiting_for?: string | null;
  /** Explicit unanswered questions from this local Codex session, independent of whether it is still running. */
  pending_questions?: string[];
  /** Stable call/question identities, in the same order as pending_questions. */
  pending_question_ids?: string[];
  /** Claude's session id from the hooks; null before the first one. */
  session_id?: string | null;
  exited: boolean;
  progress?: {
    run_id: string;
    batch: string | null;
    completed: number | null;
    verified_total?: number | null;
    target: number;
    last_progress_at: number;
    deadline: string;
    phase: "observing" | "met" | "stalled" | "invalid" | "stopped";
    error: string | null;
    review?: ReviewUsage | null;
    receipt?: { id: string; evidence: string; sha256: string } | null;
  } | null;
  progress_error?: string | null;
  mark?: Mark;
}

export interface ReviewUsage {
  recorded_judgments: number;
  reported_judgments: number;
  input_tokens: number | null;
  cached_input_tokens: number | null;
  output_tokens: number | null;
}

const LABELS = (): Record<ViewKey, string> => ({
  starting: tr("启动中", "Starting"),
  unready: tr("启动待检查", "Check startup"),
  idle: tr("空闲", "Idle"),
  running: tr("运行中", "Running"),
  needs_approval: tr("等你批准", "Needs your approval"),
  new: tr("做完了", "Done"),
  asked: tr("待回复", "Needs reply"),
  parked: tr("停着", "Stopped"),
  exited: tr("已退出", "Exited"),
});

/** Lower number sits higher in the sidebar. */
const RANK: Record<ViewKey, number> = {
  needs_approval: 0,
  asked: 1,
  new: 1,
  running: 2,
  parked: 3,
  starting: 4,
  unready: 4,
  idle: 4,
  exited: 5,
};

/** An unmarked reply counts as new: it is shown rather than hidden. */
/** The last non-empty line ends on a question mark, after trailing Markdown emphasis or code marks. */
function endsOnQuestion(text: string | null): boolean {
  const lines = (text ?? "").trimEnd().split("\n");
  const last = lines.pop() ?? "";
  const plain = last.replace(/^[*_`~\s]+/, "").replace(/[*_`~\s)）]+$/, "").trim();
  // A quote alone, or introduced by a colon, is a sample rather than a request.
  // Keep a request before a quote and questions with an outer question mark.
  const quoted = plain.match(/^(.*)[“「『‘"]([^“”「」『』‘’"\n]*)[”」』’"]$/);
  if (quoted) {
    const lead = quoted[1].replace(/^[\s>]+/, "").trim();
    const previous = lines.reverse().find((line) => line.trim())?.trim() ?? "";
    const direct = /^请回答(?:共 \d+ 问)?[:：]?$/.test(lead || previous);
    return (direct || (!!lead && !/[:：]$/.test(lead))) && /[?？]$/.test(quoted[2]);
  }
  return /[?？]$/.test(plain);
}

type Waits = Pick<AgentView, "status" | "mark" | "last_message" | "waiting_for">;

/** `last_message` keeps only the start of a long reply, so the closing line is asked first when it is known. */
const asks = (agent: Pick<AgentView, "last_message" | "waiting_for">): boolean =>
  endsOnQuestion(agent.waiting_for && !agent.last_message?.trimEnd().endsWith(agent.waiting_for)
    ? agent.waiting_for : agent.last_message || agent.waiting_for || null);

export function viewKey(agent: Waits): ViewKey {
  if (agent.status !== "needs_reply") return agent.status;
  if (agent.mark === "parked") return "parked";
  return asks(agent) ? "asked" : "new";
}

/** `bca hook` keeps this many characters of a reply in `last_message` (LAST_MESSAGE_CHARS in src/hook.rs). */
const SAVED_REPLY_CHARS = 300;

/** A line that points at something instead of saying something: a Codex directive, a lone link, URL or path, or
 *  the label above such a list. Mirrors `points_elsewhere` in src/hook.rs, for records written before it. */
const pointsElsewhere = (line: string): boolean =>
  /^:+[A-Za-z][^{]*\{.*\}$/.test(line) || /^\[[^\]]*\]\([^)]*\)$/.test(line) || /^(https?:\/\/|\/|~\/)\S*$/.test(line) || /[:：]$/.test(line);

/** What a waiting agent wants, in one line; empty when it does not wait or nothing says. */
export function waitingFor(agent: Pick<AgentView, "status" | "last_message" | "waiting_for">): string {
  if (agent.status !== "needs_approval" && agent.status !== "needs_reply") return "";
  if (agent.status === "needs_approval") return agent.waiting_for ?? "";
  if (agent.waiting_for && !pointsElsewhere(agent.waiting_for)) return agent.waiting_for;
  // A record from an older `bca`: the saved start of a reply ends where the reply does only when it was short.
  const reply = agent.last_message ?? "";
  if ([...reply].length >= SAVED_REPLY_CHARS) return "";
  const lines = reply.split("\n").map((l) => l.replace(/\*\*|__|`/g, "").replace(/^[\s>#*+-]+/, "").trim()).filter((l) => l && !pointsElsewhere(l));
  return lines[lines.length - 1] ?? "";
}

/** Tools whose approval is about a command, a file change, a file read, a page or a search, by the names Claude
 *  Code, Codex, Kimi, Qwen and opencode give them in `PermissionRequest` (see `tool_detail` in src/hook.rs). */
const RUNS = new Set(["Bash", "bash", "shell", "Shell", "exec_command", "local_shell", "run_shell_command", "terminal"]);
const EDITS = new Set(["Edit", "MultiEdit", "Write", "NotebookEdit", "apply_patch", "edit", "write", "write_file", "replace", "patch"]);
const READS = new Set(["Read", "read", "read_file", "Glob", "glob", "Grep", "grep", "LS", "list", "list_directory"]);
const FETCHES = new Set(["WebFetch", "web_fetch", "webfetch", "fetch"]);
const SEARCHES = new Set(["WebSearch", "web_search", "websearch", "google_web_search"]);

/** An approval in words: `src/hook.rs` records it as "<tool>：<what it touches>" ("Bash：git push"); this says
 *  "要运行：git push". Text that is not in that form (Kimi's own wording, older records) is kept as it is. */
export function approvalSummary(what: string): string {
  const text = what.trim();
  const split = text.match(/^([A-Za-z_][\w.:-]*)：([\s\S]*)$/);
  const [tool, detail] = split ? [split[1], split[2].trim()] : /^[A-Za-z_][\w.:-]*$/.test(text) ? [text, ""] : ["", text];
  if (!tool) return detail;
  const command = detail.replace(/^(?:\S*\/)?(?:ba|z)?sh\s+-l?c\s+/, "");
  const say = (verb: string, alone: string, shown = detail) => (detail ? tr(`${verb}：${shown}`, `${verb}: ${shown}`) : alone);
  if (RUNS.has(tool)) return say(tr("要运行", "Run"), tr("要运行命令", "Run a command"), command);
  if (EDITS.has(tool)) return say(tr("要改", "Edit"), tr("要改文件", "Edit a file"));
  if (READS.has(tool)) return say(tr("要读", "Read"), tr("要读文件", "Read a file"));
  if (FETCHES.has(tool)) return say(tr("要访问", "Open"), tr("要访问网页", "Open a web page"));
  if (SEARCHES.has(tool)) return say(tr("要搜索", "Search"), tr("要上网搜索", "Search the web"));
  if (tool === "ExitPlanMode" || tool === "exit_plan_mode") return tr("计划写好了，等你批准", "Plan ready, needs your approval");
  const mcp = tool.match(/^mcp__(.+?)__(.+)$/);
  const name = mcp ? tr(`${mcp[1]} 的 ${mcp[2]}`, `${mcp[2]} from ${mcp[1]}`) : tool;
  return detail ? tr(`要用 ${name}：${detail}`, `Use ${name}: ${detail}`) : tr(`要用 ${name}`, `Use ${name}`);
}

/** One line of at most `max` characters, whitespace collapsed. A command or path is cut at its end; a sentence
 *  keeps its end, where the question is ("…要我现在合并吗？"). */
export function clip(text: string, max: number, keep: "start" | "end"): string {
  const flat = text.replace(/\s+/g, " ").trim();
  const chars = [...flat];
  if (chars.length <= max) return flat;
  return keep === "start" ? `${chars.slice(0, max - 1).join("").trimEnd()}…` : `…${chars.slice(chars.length - max + 1).join("").trimStart()}`;
}

/** Reading a follow-up is not answering it. Keep its icon until the reported status changes.
 *  A missing readiness callback is a reason to inspect the terminal, not proof of idle or an approval. */
export function displayKey(agent: AgentView, nowSecs = Math.floor(Date.now() / 1000)): ViewKey {
  if (agent.status === "needs_reply" && asks(agent)) return "asked";
  return agent.status === "starting" && nowSecs - agent.status_since >= STARTUP_CHECK_SECS
    ? "unready" : viewKey(agent);
}

export const statusLabel = (key: ViewKey): string => LABELS()[key];

export const statusHint = (key: ViewKey): string =>
  key === "unready" ? tr("尚未收到就绪状态，打开终端查看提示。", "No ready signal yet. Open the terminal to check.")
    : key === "asked" ? tr("打开会话回复追问。", "Open the conversation to answer the follow-up question.")
    : key === "exited" ? tr("点开会自动恢复，也可右键选「恢复会话」。", "Click to resume, or right-click and choose \"Resume Conversation\".") : "";

export const viewRank = (agent: Waits): number => RANK[viewKey(agent)];

/** The name to show for an agent: the user's own name for it, else its topic, else the session name. */
export const agentLabel = (agent: Pick<AgentView, "label" | "title" | "name">): string =>
  agent.label || agent.title || agent.name;

export function ageText(secs: number): string {
  if (secs < 60) return tr("刚刚", "just now");
  if (secs < 3600) return tr(`${Math.floor(secs / 60)} 分钟`, `${Math.floor(secs / 60)}m`);
  if (secs < 86400) return tr(`${Math.floor(secs / 3600)} 小时`, `${Math.floor(secs / 3600)}h`);
  return tr(`${Math.floor(secs / 86400)} 天`, `${Math.floor(secs / 86400)}d`);
}

export function statusLine(agent: AgentView, nowSecs: number): string {
  const key = displayKey(agent, nowSecs);
  const age = ageText(nowSecs - agent.status_since);
  return key === "asked" ? age : `${statusLabel(key)} ${age}`;
}

export function sortAgents(agents: readonly AgentView[]): AgentView[] {
  return [...agents].sort(
    (a, b) => viewRank(a) - viewRank(b) || a.status_since - b.status_since || a.name.localeCompare(b.name),
  );
}

/** Needs the user now: waiting for an approval, or a reply not looked at yet. Parked replies do not. */
export function needsYou(agent: Waits): boolean {
  const key = viewKey(agent);
  return key === "needs_approval" || key === "new" || key === "asked";
}

/** The last three folders of a path, for places too narrow for the whole thing. */
export function shortPath(path: string, keep = 3): string {
  const sep = path.includes("\\") && !path.includes("/") ? "\\" : "/";
  const parts = path.split(/[\\/]/).filter(Boolean);
  return parts.length <= keep ? path.replace(/[\\/]$/, "") : `…${sep}${parts.slice(-keep).join(sep)}`;
}
