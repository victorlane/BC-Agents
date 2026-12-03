import { describe, expect, it } from "vitest";
import type { CliReport } from "./api";
import { AGENTS } from "./models";
import {
  PRESELECT,
  canStart,
  emptyProjectsText,
  guideAgents,
  guideKind,
  guideLead,
  mergeProjects,
  partialNote,
  preselected,
  searchLabel,
  shouldShowGuide,
  startBlocker,
} from "./onboarding";

const report = (found: string[]): CliReport => ({
  agents: AGENTS.filter((a) => a.kind !== "terminal").map(({ kind }) => ({
    kind,
    name: kind,
    path: found.includes(kind) ? `/bin/${kind}` : null,
    install_url: `https://example.com/${kind}`,
  })),
  tmux: "/bin/tmux",
  shell_read: true,
});

describe("first-run guide", () => {
  it("shows only on a fresh start that was neither finished nor skipped", () => {
    expect(shouldShowGuide(0, false)).toBe(true);
    expect(shouldShowGuide(0, true)).toBe(false);
    expect(shouldShowGuide(1, false)).toBe(false);
  });

  it("offers the installed agents but not the plain terminal", () => {
    expect(guideAgents(report(["codex", "kimi"])).map((a) => a.kind)).toEqual(["codex", "kimi"]);
    expect(guideAgents(report([]))).toEqual([]);
  });

  it("keeps the default while it is installed, else takes the first found", () => {
    const agents = guideAgents(report(["codex", "kimi"]));
    expect(guideKind(agents, "kimi")).toBe("kimi");
    expect(guideKind(agents, "claude")).toBe("codex");
    expect(guideKind([], "claude")).toBeNull();
  });

  it("starts only with a ticked project, an agent and tmux", () => {
    const agents = guideAgents(report(["claude"]));
    expect(canStart(0, agents, report(["claude"]))).toBe(false);
    expect(canStart(1, [], report([]))).toBe(false);
    expect(canStart(1, agents, null)).toBe(false);
    expect(canStart(1, agents, { ...report(["claude"]), tmux: null })).toBe(false);
    expect(canStart(2, agents, report(["claude"]))).toBe(true);
  });

  it("ticks only the most recently changed project, so Start starts one agent", () => {
    const found = Array.from({ length: 8 }, (_, i) => ({ path: `/p${i}`, name: `p${i}`, git: true, modified: i }));
    expect(PRESELECT).toBe(1);
    expect(preselected(found)).toEqual(["/p7"]);
    expect(preselected([])).toEqual([]);
  });

  it("says why Start is greyed, in the order it is fixed", () => {
    const agents = guideAgents(report(["claude"]));
    expect(startBlocker(1, agents, null)).toBe("Looking for agents…");
    expect(startBlocker(1, agents, { ...report(["claude"]), tmux: null })).toBe("Install tmux first");
    expect(startBlocker(1, [], report([]))).toBe("Install an agent first");
    expect(startBlocker(0, agents, report(["claude"]))).toBe("Tick a project first");
    expect(startBlocker(1, agents, report(["claude"]))).toBeNull();
    expect(startBlocker(0, [], report([]))).toBe("Install an agent first");
  });

  it("greys Start exactly when there is a reason", () => {
    const cases: [number, string[], boolean][] = [
      [0, ["claude"], true],
      [1, [], true],
      [1, ["claude"], true],
      [1, ["claude"], false],
    ];
    for (const [n, have, tmux] of cases) {
      const r = { ...report(have), tmux: tmux ? "/bin/tmux" : null };
      expect(canStart(n, guideAgents(r), r)).toBe(startBlocker(n, guideAgents(r), r) === null);
    }
  });

  it("names every guarded folder the search button opens, Downloads included", () => {
    expect(searchLabel(["Desktop", "Documents", "Downloads"])).toBe("Search Desktop, Documents & Downloads");
    expect(searchLabel(["Desktop", "Downloads"])).toBe("Search Desktop & Downloads");
    expect(searchLabel(["Documents"])).toBe("Search Documents");
  });

  it("says nothing was found and what to do next", () => {
    expect(emptyProjectsText(["Desktop", "Documents", "Downloads"])).toBe(
      "No projects in the usual code folders. Search Desktop, Documents & Downloads, or choose a folder.",
    );
    expect(emptyProjectsText([])).toBe("No projects found. Choose a folder to start.");
  });

  it("does not call a scan that ran out of time empty", () => {
    expect(emptyProjectsText(["Desktop", "Documents", "Downloads"], true)).toBe(
      "The search stopped before it finished, with no projects found yet. Search Desktop, Documents & Downloads, or choose a folder.",
    );
    // After the guarded folders were searched too (nothing left), it still points at the folder picker.
    expect(emptyProjectsText([], true)).toBe("The search stopped before it finished, with no projects found yet. Choose a folder to start.");
    for (const left of [[], ["Desktop"]]) expect(emptyProjectsText(left, true)).not.toMatch(/No projects/);
    expect(partialNote()).toBe("The search stopped early; some projects may not be listed.");
    expect(emptyProjectsText([], true)).not.toBe(emptyProjectsText([]));
  });

  it("does not promise that agents ask before acting: their own settings decide", () => {
    expect(guideLead()).toContain("each agent's own settings decide when it asks");
    expect(guideLead()).not.toMatch(/asks before/);
  });

  it("lists a folder found twice once", () => {
    const a = { path: "/a", name: "a", git: true, modified: 1 };
    const b = { path: "/b", name: "b", git: false, modified: 2 };
    expect(mergeProjects([a], [{ ...a, modified: 9 }, b])).toEqual([a, b]);
  });
});
