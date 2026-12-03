import { describe, expect, it } from "vitest";
import type { AgentView } from "./format";
import { findAgents } from "./search";
import type { Task } from "./tasks";

function agent(name: string, since: number, title: string | null, last: string | null = null): AgentView {
  return { name, kind: "claude", cwd: "/w", dir_name: "w", branch: null, title, status: "idle", status_since: since, last_message: last, exited: false };
}
const task = (id: string, name: string, agents: string[]): Task => ({ id, project: "/u/Workspace", name, auto_name: false, created_at: 1, agents });

describe("findAgents", () => {
  const agents = [agent("a", 10, "Photo cloud sync"), agent("b", 30, "Stocks", "Split view is done"), agent("c", 20, "Kimi setup"), agent("orphan", 99, "Split view")];
  const tasks = [task("t1", "Games", ["a"]), task("t2", "BC Agents split view", ["b", "c"])];

  it("puts name matches first, then conversation matches, newest first within each", () => {
    const got = findAgents("split view", tasks, agents, [{ agent: "a", count: 3, snippet: "…talked about split view…", user: true }]);
    // b and c match through their task's name; a only through what was said; orphan has no task.
    expect(got.map((f) => [f.agent.name, f.byName, f.snippet, f.count])).toEqual([
      ["b", true, "Split view is done", 1],
      ["c", true, null, 0],
      ["a", false, "…talked about split view…", 3],
    ]);
  });

  it("ignores case and surrounding spaces, and finds nothing for an empty query", () => {
    expect(findAgents("  kimi ", tasks, agents, []).map((f) => f.agent.name)).toEqual(["c"]);
    expect(findAgents("workspace", tasks, agents, []).length).toBe(3);
    expect(findAgents("   ", tasks, agents, [])).toEqual([]);
  });
});
