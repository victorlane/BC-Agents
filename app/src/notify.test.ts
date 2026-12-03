import { describe, expect, it } from "vitest";
import type { AgentView, Mark, Status } from "./format";
import { bodyOf, currentlyNeeding, nextNotices, staleNotices } from "./notify";

function agent(name: string, status: Status, since: number, extra: Partial<AgentView> = {}): AgentView {
  return { name, kind: "claude", cwd: "/w", dir_name: "w", branch: null, title: null, status, status_since: since, last_message: null, exited: false, ...extra };
}
const withMark = (a: AgentView, mark: Mark): AgentView => ({ ...a, mark });

describe("nextNotices", () => {
  it("announces a change once; the same state in later lists, and in the start-up list, stays quiet", () => {
    const start = [agent("old", "needs_reply", 1, { mark: "new" })];
    let notified = currentlyNeeding(start);
    expect(nextNotices(notified, start, false).notices).toEqual([]);

    const later = [...start, agent("a", "needs_approval", 5, { title: "Topic A" })];
    const first = nextNotices(notified, later, false);
    expect(first.notices).toEqual([{ agent: "a", title: "Topic A", body: "Needs your approval" }]);
    notified = first.notified;
    expect(nextNotices(notified, later, false).notices).toEqual([]);

    // the same agent moving on to a new state is a new change
    const again = [...start, agent("a", "needs_reply", 9, { last_message: "Ready", mark: "new" })];
    expect(nextNotices(notified, again, false).notices.map((n) => [n.title, n.body])).toEqual([["a", "Ready"]]);
  });

  it("window in front: nothing is sent, and the change is not announced later either", () => {
    const list = [agent("a", "needs_approval", 5)];
    const shown = nextNotices(new Set(), list, true);
    expect(shown.notices).toEqual([]);
    expect(nextNotices(shown.notified, list, false).notices).toEqual([]);
  });

  it("only a new Claude reply with a known session asks Jev first", () => {
    const list = [
      agent("reply", "needs_reply", 7, { session_id: "s-reply", mark: "new" }),
      agent("approve", "needs_approval", 8, { session_id: "s-approve" }),
      agent("nosession", "needs_reply", 9, { mark: "new" }),
      agent("codex", "needs_reply", 10, { kind: "codex", session_id: "s-codex", mark: "new" }),
    ];
    const jev = Object.fromEntries(nextNotices(new Set(), list, false).notices.map((n) => [n.agent, n.jev]));
    expect(jev).toEqual({ reply: { session: "s-reply", since: 7 }, approve: undefined, nosession: undefined, codex: undefined });
  });

  it("parked, running and exited agents are not announced", () => {
    const list = [withMark(agent("p", "needs_reply", 3), "parked"), agent("r", "running", 4), agent("x", "exited", 5)];
    expect(nextNotices(new Set(), list, false).notices).toEqual([]);
  });
});

describe("bodyOf", () => {
  it("shows the last reply cut to 80 characters, or Done when there is none", () => {
    expect(bodyOf(agent("a", "needs_reply", 1, { last_message: "  first line\nsecond line  " }))).toBe("first line second line");
    expect(bodyOf(agent("a", "needs_reply", 1, { last_message: "x".repeat(100) }))).toBe(`${"x".repeat(80)}…`);
    expect(bodyOf(agent("a", "needs_reply", 1, { last_message: "  " }))).toBe("Done");
    expect(bodyOf(agent("a", "needs_reply", 1))).toBe("Done");
    expect(bodyOf(agent("a", "needs_approval", 1))).toBe("Needs your approval");
    expect(bodyOf(agent("a", "needs_approval", 1, { waiting_for: "Bash: npm publish" }))).toBe("Needs your approval: Bash: npm publish");
  });
});

describe("staleNotices", () => {
  const waiting = [agent("a", "needs_approval", 5), agent("b", "needs_reply", 6, { mark: "new" })];

  it("opening one waiting session takes out only its own notification", () => {
    expect(staleNotices(new Set(["a", "b"]), waiting, "a", true)).toEqual(["a"]);
  });

  it("window in the back: the session in front keeps its notification", () => {
    expect(staleNotices(new Set(["a", "b"]), waiting, "a", false)).toEqual([]);
  });

  it("an agent that no longer needs the user, or is gone, loses its notification", () => {
    const later = [agent("a", "running", 9)];
    expect(staleNotices(new Set(["a", "b"]), later, null, false)).toEqual(["a", "b"]);
  });
});
