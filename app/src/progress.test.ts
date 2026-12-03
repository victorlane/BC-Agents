import { afterEach, describe, expect, it, vi } from "vitest";
import type { AgentView } from "./format";
import { taskGoalAssign, taskGoalSave, taskGoalTell } from "./api";
import { progressReader } from "./progressrefresh";
import { appendedTaskNotes, GOAL_TEMPLATE, goalRows, parseGoals, parseTaskGoal, percent, ProgressPage, projectProgress, todoProjects, wbRows, wbShown, wbWhen, type WbSession } from "./progress";

vi.mock("./api", () => ({ taskGoalAssign: vi.fn(), taskGoalSave: vi.fn(), taskGoalTell: vi.fn() }));

const agent = (name: string, over: Partial<AgentView> = {}): AgentView => ({
  name,
  kind: "claude",
  cwd: "/w",
  dir_name: "w",
  branch: null,
  title: null,
  status: "running",
  status_since: 0,
  last_message: null,
  exited: false,
  ...over,
});

describe("progress reads", () => {
  it("coalesces slow polls and discards the snapshot read before an edit", async () => {
    const resolves: ((value: { text: string }) => void)[] = [];
    const read = vi.fn(() => new Promise<{ text: string }>(resolve => resolves.push(resolve)));
    const show = vi.fn(), error = vi.fn();
    const refresh = progressReader(read, show, error);
    const first = refresh();
    await refresh();
    await refresh(true);
    await refresh(true);
    expect(read).toHaveBeenCalledTimes(1);
    resolves[0]({ text: "old" });
    await Promise.resolve();
    expect(show).not.toHaveBeenCalled();
    expect(read).toHaveBeenCalledTimes(2);
    resolves[1]({ text: "saved" });
    await first;
    const later = refresh();
    resolves[2]({ text: "saved" });
    await later;
    expect(show).toHaveBeenCalledExactlyOnceWith({ text: "saved" });
    expect(error).not.toHaveBeenCalled();
  });

  it("reports a failed read once and accepts the next successful poll", async () => {
    const error = vi.fn(), show = vi.fn();
    const failure = new Error("temporary failure");
    const read = vi.fn<() => Promise<string>>().mockRejectedValueOnce(failure).mockResolvedValue("available");
    const refresh = progressReader(read, show, error);
    await refresh();
    await refresh();
    expect(error).toHaveBeenCalledExactlyOnceWith(failure);
    expect(show).toHaveBeenCalledExactlyOnceWith("available");
  });
});

describe("parseGoals", () => {
  it("takes the first heading and every checkbox line, nested or not", () => {
    const g = parseGoals("intro\n# BC Agents replaces Orca\n\n## Done\n- [x] **A1** desktop app\n  - [X] sub-item\n* [ ] `C2` garden\n- plain list\n", "/w/bca");
    expect(g.title).toBe("BC Agents replaces Orca");
    expect(g.items).toEqual([
      { done: true, text: "A1 desktop app" },
      { done: true, text: "sub-item" },
      { done: false, text: "C2 garden" },
    ]);
  });

  it("falls back to the folder name", () => {
    expect(parseGoals("- [ ] x", "/w/01_projects/notes").title).toBe("notes");
  });
});

describe("projectProgress", () => {
  const goals = {
    files: [
      { dir: "/w/a", text: "- [x] 1\n- [ ] 2\n- [ ] 3" },
      { dir: "/w/b", text: "- [x] 1" },
      { dir: "/w/prose", text: "# Only prose\nno checkboxes" },
    ],
    agents: { one: "/w/b", gone: "/w/b", two: "/w/a" },
  };

  it("drops projects without checkboxes, counts, places live agents and puts busy projects first", () => {
    const agents = [agent("one"), agent("gone", { exited: true, status: "exited" }), agent("two"), agent("three")];
    const p = projectProgress(goals, agents);
    expect(p.map((x) => [x.dir, x.done, x.total, x.agents.map((a) => a.name)])).toEqual([
      ["/w/a", 1, 3, ["two"]],
      ["/w/b", 1, 1, ["one"]],
    ]);
    expect(percent(1, 3)).toBe(33);
  });
});

describe("WorkBuddy", () => {
  const t = (subject: string, status: string) => ({ subject, status });

  it("marks what it is doing; with nothing in progress the first pending step is next", () => {
    expect(wbRows([t("a", "completed"), t("b", "in_progress"), t("c", "pending")]).map((r) => [r.done, r.tag])).toEqual([
      [true, undefined],
      [false, "In progress"],
      [false, undefined],
    ]);
    expect(wbRows([t("a", "completed"), t("b", "pending"), t("c", "pending")]).map((r) => r.tag)).toEqual([undefined, "Next", undefined]);
    expect(wbRows([t("a", "completed"), t("b", "in_progress"), t("c", "in_progress")], true).map((r) => r.tag)).toEqual([undefined, "Stopped here", undefined]);
    expect(goalRows([{ done: true, text: "x" }, { done: false, text: "y" }]).map((r) => r.tag)).toEqual([undefined, "Next"]);
  });

  it("shows conversations with a task list or still running, at most five", () => {
    const s = (id: string, status: string, n: number): WbSession => ({ id, title: id, status, updated_at: 0, tasks: Array(n).fill(t("x", "pending")) });
    const shown = wbShown([s("running", "working", 0), s("chat", "completed", 0), ...["a", "b", "c", "d", "e"].map((id) => s(id, "completed", 2))]);
    expect(shown.map((x) => x.id)).toEqual(["running", "a", "b", "c", "d"]);
  });

  it("dates: clock time today, day otherwise", () => {
    const now = new Date(2026, 10, 9, 15, 0).getTime();
    expect(wbWhen(new Date(2026, 10, 9, 14, 5).getTime(), now)).toBe("Today 14:05");
    expect(wbWhen(new Date(2026, 7, 13, 9, 0).getTime(), now)).toBe("Aug 13");
  });
});

describe("todoProjects", () => {
  const r = (project: string, title: string, status: string, due: string | null = null) => ({ project, title, status, due });

  it("counts done over all, lists open work doing-first then by due date, and sorts projects by nearest due", () => {
    const p = todoProjects([
      r("Alpha", "a", "done"),
      r("Alpha", "b", "todo", "2026-12-01"),
      r("Alpha", "c", "blocked"),
      r("Alpha", "d", "doing"),
      r("Alpha", "e", "todo", "2026-11-20"),
      r("Beta", "f", "todo", "2026-11-15"),
      r("Gamma", "g", "todo"),
    ]);
    expect(p.map((x) => [x.project, x.done, x.total, x.nextDue])).toEqual([
      ["Beta", 0, 1, "2026-11-15"],
      ["Alpha", 1, 5, "2026-11-20"],
      ["Gamma", 0, 1, null],
    ]);
    expect(p[1].rows.map((x) => [x.text, x.tag ?? null])).toEqual([
      ["d", "In progress"],
      ["c", "Blocked"],
      ["e  due 11-20", null],
      ["b  due 12-01", null],
    ]);
  });

  it("keeps undated projects alphabetical and completed tasks out of the open rows", () => {
    const projects = todoProjects([
      r("Gamma", "Finished", "done", "2026-11-01"),
      r("Gamma", "Open", "todo"),
      r("Alpha", "Work", "doing"),
    ]);
    expect(projects.map((p) => [p.project, p.nextDue, p.done, p.total])).toEqual([
      ["Alpha", null, 0, 1],
      ["Gamma", null, 1, 2],
    ]);
    expect(projects[1].rows).toEqual([{ done: false, text: "Open" }]);
  });
});

/** The page's DOM boundary; the tests exercise its real card and refresh logic. */
class Element {
  className = "";
  value = "";
  textContent = "";
  title = "";
  hidden = false;
  innerHTML = "";
  style: Record<string, string> = {};
  children: (Element | string)[] = [];
  attributes = new Map<string, string>();
  listeners = new Map<string, () => void>();
  classList = { contains: (name: string) => this.className.split(" ").includes(name) };
  append(...children: (Element | string)[]): void { this.children.push(...children); }
  replaceChildren(...children: (Element | string)[]): void {
    const dom = document as unknown as { activeElement: Element | null };
    if (this.contains(dom.activeElement)) dom.activeElement = null;
    this.children = children;
  }
  contains(node: unknown): boolean {
    return node === this || this.children.some((c) => c instanceof Element && c.contains(node));
  }
  querySelectorAll(selector: string): Element[] { return this.find(selector.slice(1)); }
  focus(_options?: FocusOptions): void { (document as unknown as { activeElement: Element | null }).activeElement = this; }
  setAttribute(name: string, value: string): void { this.attributes.set(name, value); }
  setRangeText(text: string, start: number, end: number): void { this.value = this.value.slice(0, start) + text + this.value.slice(end); }
  addEventListener(name: string, handler: () => void): void { this.listeners.set(name, handler); }
  find(className: string): Element[] {
    return [
      ...(this.className.split(" ").includes(className) ? [this] : []),
      ...this.children.flatMap((c) => c instanceof Element ? c.find(className) : []),
    ];
  }
}

describe("progress cards", () => {
  afterEach(() => vi.unstubAllGlobals());

  it("keeps the expanded heading focused across toggles, data and agent refreshes without taking outside focus", () => {
    const dom = { activeElement: null as Element | null, createElement: () => new Element() };
    vi.stubGlobal("document", dom);
    const page = new ProgressPage(() => {});
    const root = page.element as unknown as Element;
    root.hidden = false;
    const goals = {
      files: [{ dir: "/w/alpha", text: "# Alpha\n- [ ] First" }],
      agents: {},
      todos: [{ project: "Beta", title: "Next", status: "doing", due: "2026-12-01" }],
    };
    page.setGoals(goals);
    // The GOALS.md list and the to-dos fold into one line until it is opened.
    expect(root.find("goal-head").map((h) => h.attributes.get("aria-expanded"))).toEqual(["false"]);
    expect(root.find("goal-frac")[0].textContent).toBe("Project lists 1   To-dos 1");
    root.find("goal-head")[0].listeners.get("click")!();
    expect(root.find("goal-head").map((h) => h.attributes.get("aria-expanded"))).toEqual(["true", "false", "false"]);
    expect(root.find("goal-items")).toHaveLength(0);

    root.find("goal-head")[2].focus();
    root.find("goal-head")[2].listeners.get("click")!();
    expect(root.find("goal-head").map((h) => h.attributes.get("aria-expanded"))).toEqual(["true", "false", "true"]);
    expect(root.find("goal-text").map((n) => n.textContent)).toEqual(["Next  due 12-01"]);
    expect(dom.activeElement).toBe(root.find("goal-head")[2]);

    page.setGoals({ ...goals, todos: [{ ...goals.todos[0], title: "Updated" }] });
    page.setAgents([]);
    expect(root.find("goal-head").map((h) => h.attributes.get("aria-expanded"))).toEqual(["true", "false", "true"]);
    expect(root.find("goal-text").map((n) => n.textContent)).toEqual(["Updated  due 12-01"]);
    expect(dom.activeElement).toBe(root.find("goal-head")[2]);
    root.find("goal-head")[2].listeners.get("click")!();
    expect(dom.activeElement).toBe(root.find("goal-head")[2]);
    const outside = new Element();
    outside.focus();
    page.setGoals(goals);
    expect(root.find("goal-items")).toHaveLength(0);
    expect(dom.activeElement).toBe(outside);
  });

  it("does not move focus to another card when the focused card disappears", () => {
    const dom = { activeElement: null as Element | null, createElement: () => new Element() };
    vi.stubGlobal("document", dom);
    const page = new ProgressPage(() => {});
    const root = page.element as unknown as Element;
    const goals = { files: [], agents: {}, todos: [
      { project: "Alpha", title: "First", status: "todo", due: null },
      { project: "Beta", title: "Next", status: "todo", due: null },
    ] };
    page.setGoals(goals);
    root.find("goal-head")[0].listeners.get("click")!();
    root.find("goal-head")[1].focus();
    page.setGoals({ ...goals, todos: [goals.todos[1]] });
    expect(root.find("goal-head")).toHaveLength(2);
    expect(dom.activeElement).toBeNull();
  });
});

describe("task cards", () => {
  afterEach(() => vi.unstubAllGlobals());

  it("shows a read error on its own task and restores normal actions after recovery", () => {
    vi.stubGlobal("document", { activeElement: null, createElement: () => new Element() });
    const task = (id: string) => ({ id, name: id, project: "/w", auto_name: false, created_at: 0, agents: [] });
    const page = new ProgressPage(() => {}, () => [task("one"), task("two")]);
    const root = page.element as unknown as Element;
    const valid = { path: "/goals/two.md", text: "# Focus\nReview\n" };
    page.setTaskGoals({ one: { path: "/goals/one.md", text: "", read_error: "cannot read /goals/one.md" }, two: valid });
    expect(root.find("goal-head")).toHaveLength(2);
    root.find("goal-head")[0].listeners.get("click")!();
    expect(root.find("goal-sub")[0].textContent).toContain("one.md");
    expect(root.find("goal-action")).toHaveLength(0);
    expect(root.find("goal-gist")[0].textContent).toBe("Review");
    page.setTaskGoals({ one: { path: "/goals/one.md", text: "# Checklist\n- [ ] Fixed\n" }, two: valid });
    expect(root.find("goal-text")[0].textContent).toBe("Fixed");
    expect(root.find("goal-action")[0].textContent).toBe("Edit");
  });

  it("folded: one line with the count and one with the focus, tasks without a file after, together as one line", () => {
    vi.stubGlobal("document", { activeElement: null, createElement: () => new Element() });
    const task = (id: string, name: string) => ({ id, project: "/w", name, auto_name: false, created_at: 0, agents: ["claude-a"] });
    const page = new ProgressPage(() => {}, () => [task("t-1", "Quick question"), task("t-2", "Job search")]);
    const root = page.element as unknown as Element;
    page.setAgents([agent("claude-a")]);
    page.setTaskGoals({
      "t-1": { path: "/h/goals/t-1.md", text: GOAL_TEMPLATE },
      "t-2": { path: "/h/goals/t-2.md", text: "# Goal\nLand an offer\n\n# Focus\nSend the last applications today\n\n# Checklist\n- [x] Update CV\n- [ ] Apply to ten\n\n# Notes\n- 11-19 Company A stopped hiring\n" },
    });
    const heads = () => root.find("goal-name").map((n) => n.children.at(-1));
    expect(heads()).toEqual(["Job search", "1 task has no goal yet"]);
    expect(root.find("goal-frac").map((n) => n.textContent)).toEqual(["1/2"]);
    expect(root.find("goal-gist").map((n) => n.textContent)).toEqual(["Send the last applications today"]);
    // No conversation chips, notes or checklist until a card is opened.
    expect(root.find("goal-person")).toHaveLength(0);
    expect(root.find("goal-note")).toHaveLength(0);

    root.find("goal-head")[0].listeners.get("click")!();
    expect(root.find("goal-gist")).toHaveLength(0);
    expect(root.find("goal-line-label").map((n) => n.textContent)).toEqual(["Goal", "Focus"]);
    expect(root.find("goal-note").map((n) => n.textContent)).toEqual(["11-19 Company A stopped hiring"]);
    expect(root.find("goal-action").map((n) => n.textContent)).toEqual(["Edit", "Tell This Task's Conversations"]);

    root.find("goal-head")[1].listeners.get("click")!();
    expect(heads()).toEqual(["Job search", "1 task has no goal yet", "Quick question"]);
    root.find("goal-head")[2].listeners.get("click")!();
    expect(root.find("goal-action").map((n) => n.textContent)).toEqual(["Edit", "Tell This Task's Conversations", "Write It Myself", "Ask a Conversation to Draft"]);
  });
});

describe("handing a checklist line to a conversation", () => {
  afterEach(() => vi.unstubAllGlobals());

  it("lists the task's conversations under the line, asks for that line by position and text, and shows who has it", async () => {
    vi.stubGlobal("document", { activeElement: null, createElement: () => new Element() });
    const text = "# Goal\nLand an offer\n\n# Checklist\n- [x] Update CV\n- [ ] Apply to ten\n- [ ] Ask for referrals @codex-a\n";
    const task = { id: "t-1", project: "/w", name: "Job search", auto_name: false, created_at: 0, agents: ["codex-a", "claude-b", "kimi-c"] };
    const page = new ProgressPage(() => {}, () => [task]);
    const root = page.element as unknown as Element;
    page.setAgents([agent("codex-a", { kind: "codex", title: "Screen roles" }), agent("claude-b", { title: "Update CV" }), agent("kimi-c", { kind: "kimi" })]);
    page.setTaskGoals({ "t-1": { path: "/h/goals/t-1.md", text } });
    root.find("goal-head")[0].listeners.get("click")!();

    // The finished line offers nothing; the open ones offer the button, the third already naming its conversation.
    expect(root.find("goal-text").map((n) => n.textContent)).toEqual(["Update CV", "Apply to ten", "Ask for referrals"]);
    expect(root.find("goal-give").map((n) => n.textContent)).toEqual(["Assign…", "Screen roles"]);
    expect(root.find("goal-pick")).toHaveLength(0);

    root.find("goal-give")[0].listeners.get("click")!();
    // Only conversations that can be sent a queued message are offered.
    const chips = root.find("goal-pick")[0].find("goal-person");
    expect(chips.map((c) => c.find("goal-person-name")[0].textContent)).toEqual(["Update CV", "Screen roles"]);

    const saved = { path: "/h/goals/t-1.md", text: text.replace("Apply to ten", "Apply to ten @claude-b") };
    vi.mocked(taskGoalAssign).mockResolvedValue({ goal: saved, notifications: [{ agent: "claude-b", state: "queued", previous: false }] });
    chips[0].listeners.get("click")!();
    await Promise.resolve();
    await Promise.resolve();
    expect(taskGoalAssign).toHaveBeenCalledWith("t-1", 1, "Apply to ten", "claude-b");
    expect(root.find("goal-pick")).toHaveLength(0);
    expect(root.find("goal-give").map((n) => n.textContent)).toEqual(["Update CV", "Screen roles"]);
    expect(root.find("goal-told")[0].textContent).toBe('Assignment saved: "Apply to ten" goes to Update CV. claude-b queued, waiting to send');
  });
});

describe("goal notification feedback", () => {
  afterEach(() => vi.unstubAllGlobals());
  const page = () => {
    vi.stubGlobal("document", { activeElement: null, createElement: () => new Element() });
    const task = { id: "t-1", project: "/w", name: "task", auto_name: false, created_at: 0, agents: ["codex-a", "claude-b"] };
    const view = new ProgressPage(() => {}, () => [task]);
    view.setAgents([agent("codex-a", { kind: "codex" }), agent("claude-b")]);
    view.setTaskGoals({ "t-1": { path: "/h/t-1.md", text: "# Checklist\n- [ ] work\n" } });
    const root = view.element as unknown as Element;
    root.find("goal-head")[0].listeners.get("click")!();
    return { view, root };
  };
  it("shows a partial batch once without retrying successful submissions", async () => {
    vi.mocked(taskGoalTell).mockClear();
    vi.mocked(taskGoalTell).mockResolvedValue({ notifications: [
      { agent: "codex-a", state: "queued", previous: false },
      { agent: "claude-b", state: "unavailable", previous: false },
    ] });
    const { root } = page();
    root.find("goal-action").find(b => b.textContent === "Tell This Task's Conversations")!.listeners.get("click")!();
    await Promise.resolve(); await Promise.resolve();
    expect(root.find("goal-told")[0].textContent).toBe("codex-a queued, waiting to send. claude-b can't receive messages right now");
    expect(taskGoalTell).toHaveBeenCalledTimes(1);
  });
  it("submits one notification across a double click and a page refresh", async () => {
    let finish!: () => void;
    vi.mocked(taskGoalTell).mockClear();
    vi.mocked(taskGoalTell).mockImplementation(() => new Promise(resolve => {
      finish = () => resolve({ notifications: [{ agent: "codex-a", state: "queued", previous: false }] });
    }));
    const { view, root } = page();
    const tellButton = () => root.find("goal-action")[1];
    const firstClick = tellButton().listeners.get("click")!;
    firstClick();
    view.setGoals({ files: [], agents: {} });
    tellButton().listeners.get("click")!();
    firstClick();
    expect(taskGoalTell).toHaveBeenCalledTimes(1);
    finish();
    await vi.waitFor(() => expect(root.find("goal-told")).toHaveLength(1));
  });

  it("keeps a pending assignment on the original row through a redraw", async () => {
    const { view, root } = page();
    let finish!: () => void;
    vi.mocked(taskGoalAssign).mockClear();
    vi.mocked(taskGoalAssign).mockImplementationOnce(() => new Promise(resolve => {
      finish = () => resolve({ goal: { path: "/h/t-1.md", text: "# Checklist\n- [ ] work @claude-b\n" }, notifications: [] });
    }));
    root.find("goal-give")[0].listeners.get("click")!();
    root.find("goal-person")[0].listeners.get("click")!();
    view.setGoals({ files: [], agents: {} });
    root.find("goal-person")[1].listeners.get("click")!();
    expect(taskGoalAssign).toHaveBeenCalledTimes(1);
    finish();
    await vi.waitFor(() => expect(root.find("goal-give")[0].textContent).toBe("claude-b"));
  });
  it("keeps saved ownership while showing uncertain direct send and failed previous-owner notice", async () => {
    vi.mocked(taskGoalAssign).mockResolvedValue({ goal: { path: "/h/t-1.md", text: "# Checklist\n- [ ] work @codex-a\n" }, notifications: [
      { agent: "codex-a", state: "unknown", previous: false },
      { agent: "claude-b", state: "unavailable", previous: true },
    ] });
    const { root } = page();
    root.find("goal-give")[0].listeners.get("click")!();
    root.find("goal-person")[0].listeners.get("click")!();
    await Promise.resolve(); await Promise.resolve();
    expect(root.find("goal-give")[0].textContent).toBe("codex-a");
    expect(root.find("goal-told")[0].textContent).toContain("Assignment saved");
    expect(root.find("goal-told")[0].textContent).toContain("delivery not confirmed");
    expect(root.find("goal-told")[0].textContent).toContain("Previous owner claude-b can't receive messages right now");
  });
});

describe("saving a task's file while its conversations edit it", () => {
  afterEach(() => vi.unstubAllGlobals());

  it("recognizes only complete appended notes when every draft preserves the original section", () => {
    const base = "# Focus\nDraft\n# Notes\n- Old\n";
    const draft = base.replace("Draft", "Verify");
    const notes = "- Result one\n\n* Result two\n";
    expect(appendedTaskNotes(base, base + notes, draft)).toBe(notes);
    const crlf = (text: string) => text.replace(/\n/g, "\r\n");
    expect(appendedTaskNotes(crlf(base), crlf(base + notes), draft)).toBe(notes);
    for (const extra of ["- Partial", "- [ ] Another checklist item\n", "# Extra\n- Result\n", "\n"]) {
      expect(appendedTaskNotes(base, base + extra, draft)).toBeUndefined();
    }
    expect(appendedTaskNotes(base, base.replace("Old", "Changed") + notes, draft)).toBeUndefined();
    expect(appendedTaskNotes(base, base + notes, draft, draft.replace("Old", "My edit"))).toBeUndefined();
    const checklistLast = base + "# Checklist\n";
    expect(appendedTaskNotes(checklistLast, checklistLast + notes, checklistLast)).toBeUndefined();
  });

  it("merges a shared note into pending typing and stops the retry when a second writer changes the checklist", async () => {
    vi.stubGlobal("document", { activeElement: null, createElement: () => new Element() });
    vi.stubGlobal("queueMicrotask", () => {});
    const task = { id: "t", project: "/w", name: "Shared", auto_name: false, created_at: 0, agents: [] };
    const page = new ProgressPage(() => {}, () => [task]);
    const root = page.element as unknown as Element;
    const base = "# Focus\nFirst\n# Checklist\n- [ ] Check\n# Notes\n";
    const note = "- Another conversation verified the result.\n";
    const submitted = base.replace("First", "Second");
    const typed = submitted.replace("Second", "Third");
    const ticked = (base + note).replace("- [ ]", "- [x]");
    const goal = (text: string) => ({ saved: false, goal: { path: "/goals/t.md", text } });
    vi.mocked(taskGoalSave).mockReset().mockResolvedValueOnce(goal(base + note)).mockResolvedValueOnce(goal(ticked));
    page.setTaskGoals({ t: goal(base).goal });
    root.find("goal-head")[0].listeners.get("click")!();
    root.find("goal-action")[0].listeners.get("click")!();
    const area = root.find("goal-editor-text")[0];
    area.value = submitted;
    const send = root.find("goal-editor")[0].listeners.get("submit") as unknown as (e: { preventDefault(): void }) => Promise<void>;
    const pending = send({ preventDefault() {} });
    area.value = typed;
    await pending;
    expect(vi.mocked(taskGoalSave).mock.calls).toEqual([["t", base, submitted], ["t", base + note, submitted + note]]);
    expect(root.find("goal-editor-text").map(text => text.value)).toEqual([typed + note, ticked]);
  });

  it("keeps text typed during a slow save and submits that text against the saved version", async () => {
    vi.stubGlobal("document", { activeElement: null, createElement: () => new Element() });
    vi.stubGlobal("queueMicrotask", () => {});
    const task = { id: "t", project: "/w", name: "Drafts", auto_name: false, created_at: 0, agents: [] };
    const page = new ProgressPage(() => {}, () => [task]);
    const root = page.element as unknown as Element;
    const original = "# Focus\nOriginal\n";
    page.setTaskGoals({ t: { path: "/goals/t.md", text: original } });
    root.find("goal-head")[0].listeners.get("click")!();
    root.find("goal-action")[0].listeners.get("click")!();
    const form = root.find("goal-editor")[0];
    const area = root.find("goal-editor-text")[0] as unknown as { value: string };
    const send = form.listeners.get("submit") as unknown as (e: { preventDefault(): void }) => void;
    const submit = () => send({ preventDefault() {} });
    const saved = "# Focus\nFirst";
    const more = saved + " and second";
    let finish!: () => void;
    vi.mocked(taskGoalSave).mockClear();
    vi.mocked(taskGoalSave).mockImplementation(() => new Promise(resolve => {
      finish = () => resolve({ saved: true, goal: { path: "/goals/t.md", text: saved + "\n" } });
    }));
    area.value = saved;
    submit();
    area.value = more;
    submit();
    expect(taskGoalSave).toHaveBeenCalledTimes(1);
    finish();
    await Promise.resolve(); await Promise.resolve();
    expect(root.find("goal-editor")[0]).toBe(form);
    expect(area.value).toBe(more);
    vi.mocked(taskGoalSave).mockResolvedValueOnce({ saved: true, goal: { path: "/goals/t.md", text: more + "\n" } });
    submit();
    await Promise.resolve(); await Promise.resolve();
    expect(taskGoalSave).toHaveBeenLastCalledWith("t", saved + "\n", more);
    expect(root.find("goal-editor")).toHaveLength(0);
  });

  it("keeps the typing, shows the file as it is now, and saves on top of that the second time", async () => {
    vi.stubGlobal("document", { activeElement: null, createElement: () => new Element() });
    vi.stubGlobal("queueMicrotask", () => {});
    const opened = "# Checklist\n- [ ] Apply to ten\n";
    const ticked = "# Checklist\n- [x] Apply to ten\n";
    const task = { id: "t-1", project: "/w", name: "Job search", auto_name: false, created_at: 0, agents: [] };
    const page = new ProgressPage(() => {}, () => [task]);
    const root = page.element as unknown as Element;
    page.setTaskGoals({ "t-1": { path: "/h/goals/t-1.md", text: opened } });
    root.find("goal-head")[0].listeners.get("click")!();
    root.find("goal-action").find((b) => b.textContent === "Edit")!.listeners.get("click")!();

    const area = root.find("goal-editor-text")[0] as unknown as { value: string };
    const mine = "# Goal\nLand an offer\n\n" + opened;
    area.value = mine;
    // A slow project scan finishes independently from the task-file and agent polls.
    page.setGoals({ files: [], agents: {} });
    page.setTaskGoals({ "t-1": { path: "/h/goals/t-1.md", text: ticked } });
    expect(root.find("goal-editor-text")[0]).toBe(area);
    const submit = () => (root.find("goal-editor")[0].listeners.get("submit") as unknown as (e: { preventDefault(): void }) => void)({ preventDefault() {} });

    vi.mocked(taskGoalSave).mockResolvedValue({ saved: false, goal: { path: "/h/goals/t-1.md", text: ticked } });
    submit();
    await Promise.resolve();
    await Promise.resolve();
    expect(taskGoalSave).toHaveBeenLastCalledWith("t-1", opened, mine);
    // Still editing, typing intact, and the current file is shown beside it.
    const shown = root.find("goal-editor-text") as unknown as { value: string; readOnly?: boolean }[];
    expect(shown.map((a) => [a.value, a.readOnly === true])).toEqual([[mine, false], [ticked, true]]);
    expect(root.find("goal-conflict")[0].hidden).toBe(false);

    const merged = mine.replace("- [ ]", "- [x]");
    area.value = merged;
    vi.mocked(taskGoalSave).mockResolvedValue({ saved: true, goal: { path: "/h/goals/t-1.md", text: merged } });
    submit();
    await Promise.resolve();
    await Promise.resolve();
    expect(taskGoalSave).toHaveBeenLastCalledWith("t-1", ticked, merged);
    expect(root.find("goal-editor")).toHaveLength(0);
  });
});

describe("conversations with the same topic", () => {
  afterEach(() => vi.unstubAllGlobals());

  it("are told apart by name on the card, on the line and in the list to pick from, which keeps its order", () => {
    vi.stubGlobal("document", { activeElement: null, createElement: () => new Element() });
    const task = { id: "t-1", project: "/w", name: "Summary", auto_name: false, created_at: 0, agents: ["codex-3", "codex-2", "claude-1"] };
    const page = new ProgressPage(() => {}, () => [task]);
    const root = page.element as unknown as Element;
    const agents = [
      agent("codex-3", { kind: "codex", title: "Awaiting split", status: "running" }),
      agent("codex-2", { kind: "codex", title: "Awaiting split", status: "idle" }),
      agent("claude-1", { title: "Merge drafts", status: "idle" }),
    ];
    page.setAgents(agents);
    page.setTaskGoals({ "t-1": { path: "/h/goals/t-1.md", text: "# Checklist\n- [ ] Sum totals @codex-3\n- [ ] Rank\n" } });
    root.find("goal-head")[0].listeners.get("click")!();
    expect(root.find("goal-give").map((n) => n.textContent)).toEqual(["Awaiting split · codex-3", "Assign…"]);

    root.find("goal-give")[1].listeners.get("click")!();
    const offered = () => root.find("goal-pick")[0].find("goal-person-name").map((n) => n.textContent);
    expect(offered()).toEqual(["Merge drafts", "Awaiting split · codex-2", "Awaiting split · codex-3"]);
    // The conversations change state while the list is open; it stays in the same order.
    page.setAgents(agents.map((a) => ({ ...a, status: a.name === "codex-2" ? "running" : "idle" })));
    expect(offered()).toEqual(["Merge drafts", "Awaiting split · codex-2", "Awaiting split · codex-3"]);
  });
});

describe("parseTaskGoal", () => {
  it("takes a trailing @name off a checklist line as the conversation it was given to", () => {
    const got = parseTaskGoal("# Checklist\n- [ ] Apply to ten @codex-Workspace-8\n- [x] Mail to a@b.com\n- [ ] @nameonly\n");
    expect(got.items).toEqual([
      { done: false, text: "Apply to ten", owner: "codex-Workspace-8" },
      { done: true, text: "Mail to a@b.com" },
      { done: false, text: "@nameonly" },
    ]);
  });

  it("still reads the legacy Chinese headings of older files", () => {
    const got = parseTaskGoal("# 终点\nLand 3 offers\npick one\n\n# 重点\nSend the last applications today\n\n# 清单\n- [x] Update CV\n- [ ] Apply to ten\n\n# 记录\n- 11-19 Company A stopped hiring\n");
    expect(got.end).toBe("Land 3 offers pick one");
    expect(got.focus).toBe("Send the last applications today");
    expect(got.items).toEqual([{ done: true, text: "Update CV" }, { done: false, text: "Apply to ten" }]);
    expect(got.notes).toEqual(["11-19 Company A stopped hiring"]);
  });

  it("an empty template has no end, focus, items or notes", () => {
    expect(parseTaskGoal(GOAL_TEMPLATE)).toEqual({ end: "", focus: "", items: [], notes: [] });
    expect(GOAL_TEMPLATE).toContain("# Notes");
  });

  it("reads what the task's conversations left for each other under Notes, one note per line", () => {
    const got = parseTaskGoal("# Goal\nLaunch\n\n# Checklist\n- [ ] Deploy\n\n# Notes\n- 11-19 The API allows 60 calls a minute; page the batches\n* 11-20 **Decided**: test on the `staging` database\n\n11-21 A line without a bullet\n- [x] A ticked line belongs to the checklist, not the notes\n");
    expect(got.notes).toEqual(["11-19 The API allows 60 calls a minute; page the batches", "11-20 Decided: test on the staging database", "11-21 A line without a bullet"]);
    expect(got.items).toEqual([{ done: false, text: "Deploy" }, { done: true, text: "A ticked line belongs to the checklist, not the notes" }]);
    expect(got.end).toBe("Launch");
  });
});
