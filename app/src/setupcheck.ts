/** Setup Checklist: what a new Mac still needs (docs/ONBOARDING.md, stage 5), one row each with one action: tmux (shipped
 *  inside BC Agents.app, so normally just a tick), the agent CLIs found on the PATH (`clis_detect`, file checks only)
 *  with Install or Sign in, browser use, Computer Use and notifications. Install, Sign in and browser setup type
 *  their command into a visible BC Agents terminal tab (setup.rs), so the person sees it run and can answer it; the
 *  checklist steps aside meanwhile and comes back by itself once the detection sees the result. Nothing runs
 *  without a click. Shown on the empty page and in the first-run guide until ready, and from the app menu any
 *  time. */
import { type CliFound, type CliReport, type SetupExtras, type SetupTabAction, clipboardWrite, pathOpen, setupExtras, setupNodeRemove, setupOpen, setupTabIdle } from "./api";
import { getClis, onClisChange, refreshClis, splitAgents } from "./models";
import { missingLine } from "./newpopover";
import { reportError } from "./store";

export type CheckState = "ok" | "missing" | "note" | "info";

/** One click: install or sign in to agent `kind`, set up browser use, set up Computer Use or allow it once set up
 *  (both install the helper BC Agents carries if needed and open its permission window), open notification settings;
 *  install, update or remove BC Agents' own Node.js (src/node_runtime.rs). */
export type SetupDo = "install" | "login" | "browser" | "computer" | "allow" | "notifications" | "node" | "node-update" | "node-remove";
export interface SetupAction {
  do: SetupDo;
  kind: string;
  name: string;
}

export interface CheckItem {
  label: string;
  state: CheckState;
  detail: string;
  /** The button for this row. */
  action?: SetupAction;
  /** A second button (Remove next to Update). */
  also?: SetupAction;
  /** A command to copy, only where BC Agents cannot run it (tmux in a build that does not carry it). */
  command?: string;
  url?: string;
}

const TMUX_URL = "https://github.com/tmux/tmux/wiki/Installing";
const NODE_URL = "https://nodejs.org/en/download";

const agentsOf = (report: CliReport): CliFound[] => report.agents.filter((a) => a.kind !== "terminal");

/** Ready for a first agent: tmux and at least one agent CLI. Sign-in does not count: each agent offers it when it
 *  starts. Before the first detection answers nothing is known, so nothing is flagged. */
export function setupReady(report: CliReport | null): boolean {
  return report === null || (report.tmux !== null && agentsOf(report).some((a) => a.path !== null));
}

/** Its one-line installer needs npm, which comes with Node. */
const needsNode = (agent: CliFound): boolean => /^\s*(npm|npx)\s/.test(agent.install_command ?? "");

/** BC Agents can run its one-line installer here: it has one, and npm is there when it needs npm, or BC Agents can download
 *  its own Node first (setup.rs types `bca node install` before the npm line). */
const canInstall = (report: CliReport, agent: CliFound): boolean =>
  Boolean(agent.install_command) && !(needsNode(agent) && !report.npm && !report.node?.supported);

/** A row for an agent that is not installed: Install when BC Agents can run its installer here. */
export function missingItem(report: CliReport, agent: CliFound): CheckItem {
  const base = { label: agent.name, state: "missing" as const, detail: "Not installed", url: agent.install_url || undefined };
  return canInstall(report, agent) ? { ...base, action: { do: "install", kind: agent.kind, name: agent.name } } : base;
}

function agentItem(report: CliReport, agent: CliFound): CheckItem {
  if (agent.path === null) return missingItem(report, agent);
  if (agent.signed_in === false) {
    return { label: agent.name, state: "note", detail: "Sign-in needed", action: { do: "login", kind: agent.kind, name: agent.name } };
  }
  return { label: agent.name, state: "ok", detail: agent.signed_in ? "Installed, signed in" : "Installed" };
}

/** The agents not installed that are offered (extra plain agents and the user's own only once found). */
const missingAgents = (report: CliReport): CliFound[] => agentsOf(report).filter((a) => a.path === null && !a.extra);

/** Sign In rows for the installed agents whose sign-in is known to be missing. */
export const signInItems = (report: CliReport): CheckItem[] =>
  agentsOf(report).filter((a) => a.path !== null && a.signed_in === false).map((a) => agentItem(report, a));

/** Install rows for the agents BC Agents can install right now, then, without Node, one row for Node.js naming how many
 *  agents wait for it. The agents with only an install page are `pageOnly`. */
export function installItems(report: CliReport): CheckItem[] {
  const missing = missingAgents(report);
  const items = missing.filter((a) => canInstall(report, a)).map((a) => missingItem(report, a));
  const waiting = missing.filter((a) => a.install_command && !canInstall(report, a));
  if (waiting.length > 0) {
    const first = waiting[0].name;
    const detail = waiting.length === 1
      ? `${first} needs it`
      : `Needed by ${first} and ${waiting.length - 1} more`;
    items.push({ label: "Node.js", state: "note", detail, url: NODE_URL });
  }
  return items;
}

/** The agents not installed that have only an install page, for a line of links. */
export const pageOnly = (report: CliReport): CliFound[] => missingAgents(report).filter((a) => !a.install_command);

/** "Not installed: Kimi · Antigravity": each opens its install page; null when there is none. */
export const pageLinks = (report: CliReport): HTMLElement | null => missingLine(pageOnly(report).map((a) => ({ kind: a.kind, name: a.name })));

/** BC Agents' own Node.js: once installed, its version with Update and Remove; with no Node at all, Install (an
 *  npm-based agent's Install also gets it first). Nothing where BC Agents cannot download Node, or the person's own
 *  Node is there and BC Agents' is not. */
export function nodeItem(report: CliReport): CheckItem | null {
  const node = report.node;
  if (!node?.supported) return null;
  if (node.version) {
    const own = Boolean(report.npm && node.dir && !report.npm.startsWith(node.dir));
    const detail = own
      ? `${node.version}, BC Agents' own; your own Node comes first`
      : `${node.version}, BC Agents' own`;
    return {
      label: "Node.js",
      state: "ok",
      detail,
      action: { do: "node-update", kind: "", name: "Node.js" },
      also: { do: "node-remove", kind: "", name: "Node.js" },
    };
  }
  if (report.npm) return null;
  return {
    label: "Node.js",
    state: "info",
    detail: "Not installed; BC Agents downloads it when an npm-based agent needs it",
    action: { do: "node", kind: "", name: "Node.js" },
    url: NODE_URL,
  };
}

function tmuxItem(report: CliReport): CheckItem {
  if (report.tmux) return { label: "tmux", state: "ok", detail: report.tmux_bundled ? "Built in" : "Installed" };
  return { label: "tmux", state: "missing", detail: "Required. Run in Terminal:", command: "brew install tmux", url: TMUX_URL };
}

/** Browser use, Computer Use and notifications; `null` extras while they are being checked. */
export function extraItems(report: CliReport, extras: SetupExtras | null): CheckItem[] {
  const browser: CheckItem = { label: "Browser use", state: "info", detail: "Checking…" };
  const computer: CheckItem = { label: "Computer use", state: "info", detail: "Checking…" };
  if (extras) {
    if (extras.browser) Object.assign(browser, { state: "ok", detail: "Ready" });
    else if (report.npm || report.node?.supported) Object.assign(browser, { state: "note", detail: "Not set up", action: { do: "browser", kind: "", name: "" } });
    else Object.assign(browser, { state: "note", detail: "Needs Node.js", url: NODE_URL });
    if (extras.computer === "ready") Object.assign(computer, { state: "ok", detail: "Ready" });
    else if (extras.computer === "permissions") Object.assign(computer, { state: "note", detail: "Needs permission", action: { do: "allow", kind: "", name: "" } });
    else if (extras.computer === "install") Object.assign(computer, { state: "note", detail: "Not set up", action: { do: "computer", kind: "", name: "" } });
  }
  const notifications: CheckItem = {
    label: "Notifications",
    state: "info",
    detail: "When in background",
    action: { do: "notifications", kind: "", name: "" },
  };
  // A build without the helper (a local one) has no Computer Use row.
  return extras?.computer === "missing" ? [browser, notifications] : [browser, computer, notifications];
}

/** The rows: tmux, the installed agents (with Sign in where it can be told) or, when none is, the agents to
 *  install from; then browser use, Computer Use and notifications. When some agent is installed the others are only
 *  a line of links (`missingLine`), since one agent is enough. */
export function setupChecks(report: CliReport, extras: SetupExtras | null = null): CheckItem[] {
  const items: CheckItem[] = [tmuxItem(report)];
  const installed = agentsOf(report).filter((a) => a.path !== null);
  if (installed.length > 0) items.push(...installed.map((a) => agentItem(report, a)));
  else items.push({ label: "Agent", state: "missing", detail: "None found. Install one:" }, ...installItems(report));
  const node = nodeItem(report);
  if (node) items.push(node);
  return [...items, ...extraItems(report, extras)];
}

const MARKS: Record<CheckState, string> = { ok: "✓", missing: "✕", note: "!", info: "·" };

function button(text: string, className: string, onClick: () => void): HTMLButtonElement {
  const b = Object.assign(document.createElement("button"), { type: "button", className, textContent: text });
  b.addEventListener("click", onClick);
  return b;
}

export function actionText(action: SetupAction): string {
  switch (action.do) {
    case "install":
    case "node":
      return "Install";
    case "node-update":
      return "Update";
    case "node-remove":
      return "Remove…";
    case "login":
      return "Sign In";
    case "allow":
      return "Allow";
    case "browser":
    case "computer":
      return "Set Up";
    case "notifications":
      return "Settings…";
  }
}

/** The tab (and, with no task yet, the task) a terminal action opens in. */
export function tabLabel(action: SetupAction): string {
  if (action.do === "install") return `Install ${action.name}`;
  if (action.do === "login") return `Sign in to ${action.name}`;
  if (action.do === "node") return "Install Node.js";
  if (action.do === "node-update") return "Update Node.js";
  return "Browser Setup";
}

/** Opens a terminal action's tab (main.ts: setup_run, then shows it); the tab's agent name. */
type OpenTab = (kind: string, action: SetupTabAction, label: string) => Promise<string | null>;
let openTab: OpenTab = () => Promise.reject(new Error("not ready"));
export function setSetupTabOpener(open: OpenTab): void {
  openTab = open;
}

/** Whether the detection now shows what `action` was for. An update has no such sign (it may find nothing newer):
 *  it is done when its command exits. */
function done(action: SetupAction, extras: SetupExtras | null): boolean {
  const agent = getClis()?.agents.find((a) => a.kind === action.kind);
  if (action.do === "install") return agent?.path != null;
  if (action.do === "login") return agent?.signed_in !== false;
  if (action.do === "node") return getClis()?.node?.version != null;
  if (action.do === "node-update") return false;
  return extras?.browser === true;
}

/** The terminal action whose tab's shell is watched for the command exiting. */
const watchesTab = (action: SetupAction): boolean => action.do === "install" || action.do === "node" || action.do === "node-update";

const POLL_MS = 3000;
const POLL_FOR_MS = 20 * 60 * 1000;
/** A shell that never looked busy may still be loading its rc files when the command is typed. */
const START_GRACE_MS = 10_000;
/** Which action is under way, shown on its row. */
let running: SetupAction | null = null;
/** A terminal action's tab is being opened: a second click meanwhile would open a second tab. */
let opening = false;
/** The install whose command exited without the agent showing up (offline, a proxy, an npm error). */
let stalled: SetupAction | null = null;

/** An install has stopped short: its tab's shell is back at the prompt (after it was seen busy, or after the grace
 *  time for a command that failed at once) and the agent is still not found. */
export function installStalled(idle: boolean | null, seenBusy: boolean, elapsedMs: number): boolean {
  return idle === true && (seenBusy || elapsedMs >= START_GRACE_MS);
}

/** One terminal action's run. Its polls answer late: one may land after Back and a newer action has started. */
export interface SetupRun {
  /** Still the latest run and not finished: its poll results still count. */
  live(): boolean;
  /** Ends the run once; later calls do nothing. */
  finish(): void;
}
let latestRun = 0;

/** Starts a run; `end` is called once, told whether the run is still the latest (only then may it touch the shared
 *  setup state: `running`, the overlay). */
export function startSetupRun(end: (latest: boolean) => void): SetupRun {
  const token = ++latestRun;
  let over = false;
  return {
    live: () => !over && token === latestRun,
    finish: () => {
      if (over) return;
      over = true;
      end(token === latestRun);
    },
  };
}

const STALLED = (): string => "Install didn't finish — see the tab";

/** Runs `action`. Terminal ones hide `overlay` behind a small Back button and check every few seconds; once the
 *  agent is found (signed in, the runtime installed) the overlay comes back by itself. */
export async function runAction(action: SetupAction, overlay: HTMLElement, repaint: () => void): Promise<void> {
  if (action.do === "computer" || action.do === "allow" || action.do === "notifications") {
    await setupOpen(action.do === "notifications" ? "notifications" : "computer");
    repaint();
    return;
  }
  if (action.do === "node-remove") {
    await setupNodeRemove();
    await refreshClis();
    repaint();
    return;
  }
  if (running || opening) return;
  opening = true;
  let tab: string | null;
  try {
    tab = await openTab(action.kind, action.do as SetupTabAction, tabLabel(action));
  } finally {
    opening = false;
  }
  running = action;
  stalled = null;
  overlay.hidden = true;
  const backText = "Back to Setup";
  const run = startSetupRun((latest) => {
    window.clearInterval(timer);
    back.remove();
    if (!latest) return;
    running = null;
    overlay.hidden = false;
    repaint();
  });
  const back = button(backText, "btn primary setup-back", () => run.finish());
  document.body.append(back);
  const started = Date.now();
  let seenBusy = false;
  const timer = window.setInterval(() => {
    if (!run.live()) return window.clearInterval(timer);
    // Given up: bring the overlay back rather than leave the row "in progress" and the Back button up for good.
    if (Date.now() - started > POLL_FOR_MS) return run.finish();
    const extras = action.do === "browser" ? setupExtras().catch(() => null) : Promise.resolve(null);
    // Asked before the detection, so a command that exited after installing is seen installed, not stalled.
    const idle = watchesTab(action) && tab ? setupTabIdle(tab).catch(() => null) : Promise.resolve(null);
    void idle.then((i) => Promise.all([i, refreshClis(), extras])).then(([i, , e]) => {
      // A poll that answers after Back (or after a newer action started) changes nothing.
      if (!run.live()) return;
      if (done(action, e)) return run.finish();
      if (i === false) seenBusy = true;
      const exited = installStalled(i, seenBusy, Date.now() - started);
      // An update that exited is over, whatever it found; its tab says what it did.
      if (exited && action.do === "node-update") return run.finish();
      stalled = exited ? action : null;
      back.textContent = stalled ? `${STALLED()} · ${backText}` : backText;
    }).catch(() => undefined);
  }, POLL_MS);
}

function row(item: CheckItem, overlay: HTMLElement | null, repaint: () => void): HTMLElement {
  const li = document.createElement("li");
  li.className = `setup-item ${item.state}`;
  const head = document.createElement("div");
  head.className = "setup-item-head";
  const same = (a: SetupAction | null): boolean => Boolean(item.action && a?.do === item.action.do && a.kind === item.action.kind);
  const detail = same(stalled) ? STALLED() : same(running) ? "In progress…" : item.detail;
  head.append(
    Object.assign(document.createElement("span"), { className: "setup-mark", textContent: MARKS[item.state], ariaHidden: "true" }),
    Object.assign(document.createElement("span"), { className: "setup-label", textContent: item.label }),
    Object.assign(document.createElement("span"), { className: "setup-detail", textContent: detail }),
  );
  const detailEl = head.lastElementChild as HTMLElement;
  for (const action of overlay ? [item.action, item.also] : []) {
    if (!action || !overlay) continue;
    const go = button(actionText(action), "btn setup-go", () => {
      // Removing takes the agents installed with it too: a second click confirms, after saying so.
      if (action.do === "node-remove" && !go.dataset.armed) {
        go.dataset.armed = "1";
        go.textContent = "Confirm Remove";
        detailEl.textContent = removeWarning(getClis()?.node?.agents ?? []);
        return;
      }
      go.disabled = true;
      runAction(action, overlay, repaint).catch(reportError).finally(() => (go.disabled = false));
    });
    head.append(go);
  }
  // nodejs.org stays next to BC Agents' own Install: the way to do it by hand when the download cannot be made.
  if (item.url && (!item.action || !overlay || item.action.do === "node")) {
    const url = item.url;
    const link = button(item.url === NODE_URL ? "nodejs.org" : "Install guide", "link-btn", () => pathOpen(url).catch(reportError));
    link.title = url;
    head.append(link);
  }
  li.append(head);
  if (item.command) {
    const command = item.command;
    const line = document.createElement("div");
    line.className = "setup-command";
    const copy = button("Copy", "btn", () => {
      clipboardWrite(command).then(() => (copy.textContent = "Copied")).catch(reportError);
    });
    line.append(Object.assign(document.createElement("code"), { textContent: command }), copy);
    li.append(line);
  }
  return li;
}

/** What removing BC Agents' Node also removes. */
export function removeWarning(agents: string[]): string {
  if (agents.length === 0) return "Remove BC Agents' own Node.js?";
  const names = agents.join(", ");
  return `Remove it along with ${names}, installed with it?`;
}

/** A list of rows; buttons act and hide `overlay` while a terminal action runs. */
export function rowsElement(items: CheckItem[], overlay: HTMLElement | null, repaint: () => void): HTMLUListElement {
  const list = document.createElement("ul");
  list.className = "setup-list";
  list.append(...items.map((item) => row(item, overlay, repaint)));
  return list;
}

/** The checklist for `report`, with the line of other agents' install pages when one is already installed. */
export function checklistElement(report: CliReport, overlay: HTMLElement | null, extras: SetupExtras | null, repaint: () => void): HTMLElement {
  const box = document.createElement("div");
  box.className = "setup-check";
  box.append(rowsElement(setupChecks(report, extras), overlay, repaint));
  const line = agentsOf(report).some((a) => a.path !== null) ? missingLine(splitAgents(report).missing) : pageLinks(report);
  if (line) box.append(line);
  return box;
}

/** For the empty page: a button to the checklist until ready, then just what was found. */
export function setupNotes(report: CliReport | null): HTMLElement[] {
  if (!report) return [];
  if (!setupReady(report)) {
    const open = button("Setup Checklist…", "btn primary", () => showSetupChecklist());
    return [Object.assign(document.createElement("div"), { className: "empty-note", textContent: "No agent yet." }), open];
  }
  const note = document.createElement("div");
  note.className = "empty-note";
  note.textContent = `Found: ${agentsOf(report).filter((a) => a.path !== null).map((a) => a.name).join(", ")}`;
  const notes: HTMLElement[] = [note];
  const line = missingLine(splitAgents(report).missing);
  if (line) notes.push(line);
  return notes;
}

let openClose: (() => void) | null = null;

/** The checklist over the window, from the menu or at start while something is missing. Repainted whenever the
 *  detection answers again (Check Again, coming back to the window, an action finishing). */
export function showSetupChecklist(): void {
  if (openClose) return;
  const overlay = document.createElement("div");
  overlay.className = "guide setup-overlay";
  const card = document.createElement("div");
  card.className = "guide-card";
  card.setAttribute("role", "dialog");
  card.setAttribute("aria-label", "Setup Checklist");
  const body = document.createElement("div");
  body.className = "guide-body";
  const lead = Object.assign(document.createElement("p"), { className: "guide-lead" });
  let extras: SetupExtras | null = null;
  const paint = () => {
    const report = getClis();
    lead.textContent = setupReady(report)
      ? "Ready to go."
      : report?.tmux === null
        ? "Needs tmux and one agent."
        : "Install one agent to start.";
    body.replaceChildren(...(report ? [checklistElement(report, overlay, extras, refresh)] : []));
  };
  const refresh = () => {
    paint();
    checkExtras();
  };
  const checkExtras = () => {
    if (overlay.hidden) return;
    setupExtras().then((e) => {
      extras = e;
      paint();
    }).catch(reportError);
  };
  const stop = onClisChange(paint);
  const onKey = (e: KeyboardEvent) => {
    if (e.key === "Escape" && !e.isComposing && !overlay.hidden) close();
  };
  // Permissions are granted in System Settings: look again on coming back.
  window.addEventListener("focus", checkExtras);
  const close = () => {
    stop();
    window.removeEventListener("keydown", onKey, true);
    window.removeEventListener("focus", checkExtras);
    overlay.remove();
    openClose = null;
  };
  const recheck = button("Check Again", "btn", () => {
    void refreshClis().catch(reportError);
    checkExtras();
  });
  const doneBtn = button("Close", "btn primary", close);
  const foot = document.createElement("div");
  foot.className = "guide-foot";
  foot.append(recheck, doneBtn);
  card.append(Object.assign(document.createElement("h1"), { className: "guide-title", textContent: "Setup Checklist" }), lead, body, foot);
  overlay.append(card);
  window.addEventListener("keydown", onKey, true);
  paint();
  checkExtras();
  document.body.append(overlay);
  openClose = close;
  doneBtn.focus();
}
