import { tr } from "./i18n";

/** Backend wording of "this conversation has no session to open" (tmux's own, `attachment_target`, `term_attach`). */
const GONE = ["can't find session", "会话还未接回", "conversation not found"];
const CHANGED = "会话窗格已经改变";
const FAILED = " 失败: ";

/**
 * What to tell the person when a conversation's terminal could not be opened: which conversation, and what to do,
 * in the page's language; not tmux's raw "…/tmux 失败: can't find session: …". Each failure names its conversation,
 * so several shown at once stay apart.
 */
/** Starts the backend's error for a conversation left to the terminal workbench, followed by JSON
 *  `{"name", "socket", "tmux"}` (`WORKBENCH_ONLY` in src/app_session.rs). */
const WORKBENCH_ONLY = "workbench-only:";

/** A word for a POSIX shell or zsh: in single quotes unless it is plainly safe. A leading `=` is not: zsh turns
 *  `=name` into the path of the command `name` (`=bca` failed with "bca not found"). */
export function shellWord(word: string): string {
  return /^[A-Za-z0-9_./:@%+-][A-Za-z0-9_./=:@%+-]*$/.test(word) ? word : `'${word.replaceAll("'", `'\\''`)}'`;
}

/**
 * A conversation still in the terminal workbench whose pane carries no identity BC Agents can read (a stock shell): the
 * app leaves it there and names no command that acts on it by its saved pane, since that pane may be another shell.
 * The person opens the workbench with the tmux that runs it and uses, or ends, the shell they see there. `null` for
 * any other error.
 */
export function workbenchOnlyText(raw: string): string | null {
  const at = raw.indexOf(WORKBENCH_ONLY);
  if (at < 0) return null;
  let detail: { name?: string; socket?: string; tmux?: string } = {};
  try {
    detail = JSON.parse(raw.slice(at + WORKBENCH_ONLY.length));
  } catch {
    // an older backend: fall back to plain words
  }
  const name = detail.name ?? "";
  const attach = `${shellWord(detail.tmux || "tmux")} -L ${shellWord(detail.socket || "bca-app")} attach -t ${shellWord("=bca")}`;
  return tr(
    `「${name}」还在终端工作台里。它是系统自带的 shell，BC Agents 读不到它的身份，所以不会把它搬到这里，也不会替你关掉。在终端运行 ${attach} 打开工作台，找到这个 shell 继续用；不要了就在它里面输入 exit。`,
    `${name} is still in the terminal workbench. It runs the system's own shell, whose identity BC Agents can't read, so BC Agents won't move it here or close it for you. Run ${attach} in a terminal to open the workbench and find that shell to keep using it; to end it, type exit in it.`,
  );
}

export function attachErrorText(name: string, raw: string): string {
  const workbench = workbenchOnlyText(raw);
  if (workbench) return workbench;
  if (GONE.some((s) => raw.includes(s))) {
    return tr(`「${name}」的终端会话不在了。它若已结束，在侧栏里恢复它。`, `${name}: its terminal session is gone. If it has ended, resume it from the sidebar.`);
  }
  if (raw.includes(CHANGED)) {
    return tr(`「${name}」的终端换了窗格，正在重新连接。`, `${name}: its terminal moved to another pane; reconnecting.`);
  }
  // tmux's own errors come wrapped as `"…/tmux" 失败: <tmux's English>` (`tmux::run_command`).
  const english = raw.replaceAll(FAILED, " failed: ");
  return tr(`打不开「${name}」的终端：${raw}`, `Couldn't open ${name}'s terminal: ${english}`);
}

/** A notice on screen: its text, and the id that tells two notices with the same text apart in time. */
export type Notice = { id: number; text: string };

/** At most this many notices are shown at once; older ones give way. */
export const MAX_NOTICES = 4;

/**
 * The notices after `text` arrives: a new one is added at the end; the same text again replaces its earlier copy
 * (shown once, its timer restarted) instead of stacking up repeats; the oldest go beyond `MAX_NOTICES`.
 */
export function withNotice(list: readonly Notice[], text: string, id: number): Notice[] {
  return [...list.filter((n) => n.text !== text), { id, text }].slice(-MAX_NOTICES);
}
