/** The first-run guide (docs/ONBOARDING.md): one screen shown on first open, while there are no tasks and it was
 *  neither finished nor skipped. Scan, show what was found, tick, go: the agents found on this Mac (one is the
 *  default), the projects found in the usual code folders (the newest one ticked), one Permissions toggle, and Start, which
 *  creates a task per ticked project with the default agent and opens the first. Nothing is saved on Skip except
 *  that the guide was seen; Permissions and the default agent are saved on Start only. Words are kept to a minimum: one lead
 *  line says what Start does, an empty project list says what to do next, and a greyed Start says why. */
import { open } from "@tauri-apps/plugin-dialog";
import {
  type CliReport,
  type FoundProject,
  type Permissions,
  clipboardWrite,
  guideDoneSet,
  permissionsGet,
  permissionsSet,
  projectsScan,
} from "./api";
import { shortPath } from "./format";
import { type AgentSpec, getClis, onClisChange, splitAgents } from "./models";
import { currentDefaultKind, setDefaultKind } from "./newpopover";
import { reportError } from "./store";
import { installItems, pageLinks, pageOnly, rowsElement, signInItems } from "./setupcheck";
import { projectName } from "./tasks";
import { markFor, vendorIcon } from "./vendoricons";

/** Shown only on a fresh start: nothing created yet and the guide not done. */
export const shouldShowGuide = (taskCount: number, done: boolean): boolean => taskCount === 0 && !done;

/** The agents to pick a default from: the installed ones (agents.json ones included), without the plain terminal. */
export const guideAgents = (report: CliReport | null): AgentSpec[] =>
  splitAgents(report).installed.filter((a) => a.kind !== "terminal");

/** The agent the tasks start with: the default while it is installed, else the first found. */
export function guideKind(agents: readonly AgentSpec[], current: string): string | null {
  return agents.find((a) => a.kind === current)?.kind ?? agents[0]?.kind ?? null;
}

/** How many of the found projects start ticked: the most recently changed one. Each task starts an agent, and each
 *  agent's own first run (theme, sign-in, "trust this folder") would repeat once per task, so Start opens one; the
 *  others stay listed to tick (#283). */
export const PRESELECT = 1;

/** The projects ticked before the person touches anything: the newest `PRESELECT` (the scan sorts newest first). */
export const preselected = (found: readonly FoundProject[]): string[] =>
  [...found].sort((a, b) => b.modified - a.modified).slice(0, PRESELECT).map((p) => p.path);

/** Found projects joined with the ones seen before; a path is listed once, the earlier listing wins. */
export function mergeProjects(have: readonly FoundProject[], more: readonly FoundProject[]): FoundProject[] {
  const seen = new Set(have.map((p) => p.path));
  return [...have, ...more.filter((p) => !seen.has(p.path))];
}

/** Start needs a ticked project, an installed agent and tmux (every conversation runs in it). Before detection
 *  answers nothing is known, so it waits. */
export function canStart(ticked: number, agents: readonly AgentSpec[], report: CliReport | null): boolean {
  return ticked > 0 && agents.length > 0 && report !== null && report.tmux !== null;
}

/** Why Start is greyed, or null when it can go. The same checks as `canStart`, in the order a person fixes them. */
export function startBlocker(ticked: number, agents: readonly AgentSpec[], report: CliReport | null): string | null {
  if (report === null) return "Looking for agents…";
  if (report.tmux === null) return "Install tmux first";
  if (agents.length === 0) return "Install an agent first";
  if (ticked === 0) return "Tick a project first";
  return null;
}

/** The guarded folders a tap would look through, named as the Finder does: "Desktop, Documents & Downloads". Only the ones that exist here and were not looked through (`protected_left`). */
export function placesText(left: readonly string[]): string {
  if (left.length <= 1) return left.join("");
  return `${left.slice(0, -1).join(", ")} & ${left[left.length - 1]}`;
}

/** The button that looks through the guarded folders: it names every folder it opens, since each one makes macOS ask. */
export const searchLabel = (left: readonly string[]): string => `Search ${placesText(left)}`;

/** Shown when the scan found nothing: says so, and what to do next (the buttons are just below). A `partial` scan
 *  ran out of time with folders left (projectscan.rs), so it does not say nothing is there. */
export function emptyProjectsText(left: readonly string[], partial = false): string {
  const next = left.length > 0 ? `Search ${placesText(left)}, or choose a folder.` : null;
  if (partial) {
    return "The search stopped before it finished, with no projects found yet. " + (next ?? "Choose a folder to start.");
  }
  return next
    ? "No projects in the usual code folders. " + next
    : "No projects found. Choose a folder to start.";
}

/** Under a list from a scan that ran out of time: there may be more than what is listed. */
export const partialNote = (): string => "The search stopped early; some projects may not be listed.";

/** The line under the title: what BC Agents does and what Start does. Whether an agent asks before acting is up to its own
 *  settings (permissions.ts, "Agent's own settings"; Pi never asks), so it promises no prompt. */
export const guideLead = (): string =>
  "BC Agents runs coding agents in your projects. Start opens the ticked project with the chosen agent; each agent's own settings decide when it asks you. You can change all of this later.";

/** Creates one task per folder with `kind`, in order, and opens the first. Resolves with how many were made. */
export type CreateTasks = (projects: string[], kind: string) => Promise<number>;

function el<K extends keyof HTMLElementTagNameMap>(tag: K, className: string, text = ""): HTMLElementTagNameMap[K] {
  const e = document.createElement(tag);
  e.className = className;
  if (text) e.textContent = text;
  return e;
}

function btn(text: string, className: string, onClick: () => void): HTMLButtonElement {
  const b = el("button", className, text);
  b.type = "button";
  b.addEventListener("click", onClick);
  return b;
}

/** Puts the guide over the window. Finishing or skipping saves `guide_done`, so it does not come back. */
export function showGuide(createTasks: CreateTasks): void {
  const overlay = el("div", "guide");
  const card = el("div", "guide-card guide-scan");
  card.setAttribute("role", "dialog");
  card.setAttribute("aria-label", "Welcome to BC Agents");
  overlay.append(card);

  let kind: string | null = null;
  let found: FoundProject[] = [];
  const ticked = new Set<string>();
  let touched = false;
  let scanning = true;
  let protectedLeft: string[] = [];
  let partial = false;
  let busy = false;
  let moreOpen = false;
  const close = () => {
    stop();
    overlay.remove();
    guideDoneSet().catch(reportError);
  };

  // Agents: repainted when detection answers (it can come after the guide opened) and on return to the window.
  const agentBox = el("div", "guide-body");
  const paintAgents = () => {
    const report = getClis();
    const agents = guideAgents(report);
    kind = guideKind(agents, kind ?? currentDefaultKind());
    agentBox.replaceChildren();
    if (!report) {
      agentBox.append(el("div", "guide-note", "Looking…"));
      paintStart();
      return;
    }
    if (report.tmux === null) {
      const line = el("div", "guide-tmux");
      const command = "brew install tmux";
      const copy = btn("Copy", "btn", () => {
        clipboardWrite(command).then(() => (copy.textContent = "Copied")).catch(reportError);
      });
      line.append(el("span", "guide-warn", "Needs tmux:"), el("code", "", command), copy);
      agentBox.append(line);
    }
    // Install and Sign In open a terminal tab and step the guide aside until it is done (setupcheck.ts).
    if (agents.length === 0) {
      agentBox.append(el("div", "guide-warn", "No agent found. Install one:"), rowsElement(installItems(report), overlay, paintAgents));
      const links = pageLinks(report);
      if (links) agentBox.append(links);
    } else {
      const chips = el("div", "guide-chips");
      chips.setAttribute("role", "radiogroup");
      for (const spec of agents) {
        const chip = btn("", "guide-chip", () => {
          kind = spec.kind;
          paintAgents();
        });
        chip.setAttribute("role", "radio");
        chip.setAttribute("aria-checked", String(spec.kind === kind));
        // A missing sign-in has its own Sign In row below.
        chip.append(vendorIcon(markFor(spec.kind), "agent-mark"), el("span", "", spec.name));
        chips.append(chip);
      }
      agentBox.append(chips);
      const signIn = signInItems(report);
      if (signIn.length > 0) agentBox.append(rowsElement(signIn, overlay, paintAgents));
      const more = installItems(report);
      if (more.length > 0 || pageOnly(report).length > 0) {
        const details = el("details", "guide-more");
        details.open = moreOpen;
        details.addEventListener("toggle", () => (moreOpen = details.open));
        details.append(el("summary", "", "More agents"), rowsElement(more, overlay, paintAgents));
        const links = pageLinks(report);
        if (links) details.append(links);
        agentBox.append(details);
      }
    }
    paintStart();
  };

  // Projects: what the scan found, newest first, the newest few ticked, plus any folder picked by hand.
  const projectList = el("div", "guide-projects");
  const projectFoot = el("div", "guide-row");
  const paintProjects = () => {
    projectList.replaceChildren();
    if (scanning) projectList.append(el("div", "guide-note", "Looking…"));
    else if (found.length === 0) projectList.append(el("div", "guide-note guide-empty", emptyProjectsText(protectedLeft, partial)));
    for (const p of found) {
      const row = el("label", "guide-project");
      const box = Object.assign(document.createElement("input"), { type: "checkbox", checked: ticked.has(p.path) });
      box.addEventListener("change", () => {
        touched = true;
        if (box.checked) ticked.add(p.path);
        else ticked.delete(p.path);
        paintStart();
      });
      const where = el("span", "guide-tag", shortPath(p.path.replace(/\/[^/]+\/?$/, ""), 2));
      row.title = p.path;
      row.append(box, el("span", "guide-project-name", p.name || projectName(p.path)), where);
      projectList.append(row);
    }
    if (!scanning && partial && found.length > 0) projectList.append(el("div", "guide-note guide-partial", partialNote()));
    // With nothing listed the button is the way in, not an alternative, and the empty line says "choose a folder".
    other.textContent = found.length > 0 ? "Other Folder…" : "Choose Folder…";
    projectFoot.replaceChildren(other);
    if (protectedLeft.length > 0 && !scanning) {
      searchProtected.textContent = searchLabel(protectedLeft);
      projectFoot.append(searchProtected);
    }
    paintStart();
  };
  const runScan = async (protectedToo: boolean) => {
    scanning = true;
    paintProjects();
    try {
      const result = await projectsScan(protectedToo);
      found = mergeProjects(found, result.projects);
      protectedLeft = result.protected_left;
      // The latest scan's: a search of the guarded folders looks through the usual ones again, as a whole.
      partial = result.partial;
      if (!touched) {
        ticked.clear();
        for (const path of preselected(found)) ticked.add(path);
      }
    } catch (e) {
      reportError(e);
    } finally {
      scanning = false;
      paintProjects();
    }
  };
  const other = btn("Other Folder…", "btn", async () => {
    try {
      const dir = await open({ directory: true, multiple: false, title: "Choose a Project Folder" });
      if (typeof dir !== "string") return;
      touched = true;
      found = [{ path: dir, name: projectName(dir), git: false, modified: Date.now() / 1000 }, ...found.filter((p) => p.path !== dir)];
      ticked.add(dir);
      paintProjects();
    } catch (e) {
      reportError(e);
    }
  });
  // Desktop, Documents and Downloads are guarded by macOS, which asks before an app may look inside: only on a tap.
  // The label names each folder it will open (searchLabel), since each one is its own macOS prompt.
  const searchProtected = btn("", "link-btn", () => void runScan(true));

  // Permissions: one toggle, saved on Start only. Off is "Agent's own settings", the recommended and fresh-install default.
  const permBox = Object.assign(document.createElement("input"), { type: "checkbox", disabled: true });
  let permKnown = false;
  permissionsGet()
    .then((mode) => {
      permBox.checked = mode === "bypass";
      permBox.disabled = false;
      permKnown = true;
    })
    .catch(reportError);
  const perm = el("label", "guide-perm");
  perm.append(
    permBox,
    el("span", "guide-perm-label", "No confirmation"),
    el("span", "guide-tag", "agents edit and run commands without asking"),
  );

  const skip = btn("Skip", "btn", close);
  const start = btn("Start", "btn primary", async () => {
    const report = getClis();
    const chosen = guideKind(guideAgents(report), kind ?? "");
    const projects = found.map((p) => p.path).filter((path) => ticked.has(path));
    if (!chosen || !canStart(projects.length, guideAgents(report), report)) return;
    busy = true;
    paintStart();
    try {
      // The toggle is the answer to the first-run permission question, so it is not asked again.
      if (permKnown) await permissionsSet((permBox.checked ? "bypass" : "own") as Permissions);
      setDefaultKind(chosen);
      if ((await createTasks(projects, chosen)) > 0) close();
      else {
        busy = false;
        paintStart();
      }
    } catch (e) {
      reportError(e);
      busy = false;
      paintStart();
    }
  });
  // A greyed Start says why, next to it.
  const why = el("span", "guide-why");
  function paintStart(): void {
    const reason = startBlocker(ticked.size, guideAgents(getClis()), getClis());
    start.disabled = busy || reason !== null;
    why.textContent = busy ? "" : (reason ?? "");
    start.title = busy ? "" : (reason ?? "");
  }
  const foot = el("div", "guide-foot");
  foot.append(why, skip, start);

  card.append(
    el("h1", "guide-title", "Welcome to BC Agents"),
    el("p", "guide-lead", guideLead()),
    el("div", "guide-step-title", "Agent"),
    agentBox,
    el("div", "guide-step-title", "Projects"),
    projectList,
    projectFoot,
    perm,
    foot,
  );
  const stop = onClisChange(paintAgents);
  paintAgents();
  void runScan(false);
  document.body.append(overlay);
}
