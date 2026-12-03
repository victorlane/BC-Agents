import { describe, expect, it } from "vitest";
import { ageText, agentLabel, displayKey, needsYou, shortPath, sortAgents, statusHint, statusLabel, statusLine, viewKey, waitingFor, type AgentView, type Mark, type Status } from "./format";

function agent(name: string, status: Status, since: number, mark?: Mark, title: string | null = null, last: string | null = null): AgentView {
  return {
    name,
    kind: "claude",
    cwd: "/w/" + name,
    dir_name: name,
    branch: null,
    title,
    status,
    status_since: since,
    last_message: last,
    exited: status === "exited",
    mark,
  };
}

describe("ageText", () => {
  it("rounds down to the largest whole unit", () => {
    expect(ageText(0)).toBe("just now");
    expect(ageText(59)).toBe("just now");
    expect(ageText(60)).toBe("1m");
    expect(ageText(179)).toBe("2m");
    expect(ageText(3599)).toBe("59m");
    expect(ageText(3600)).toBe("1h");
    expect(ageText(86399)).toBe("23h");
    expect(ageText(86400 * 3 + 5)).toBe("3d");
  });

  it("treats a clock that is slightly behind as just now", () => {
    expect(ageText(-5)).toBe("just now");
  });
});

describe("statusLabel / statusLine", () => {
  it("names every status", () => {
    expect(statusLabel("needs_approval")).toBe("Needs your approval");
    expect(statusLabel("new")).toBe("Done");
    expect(statusLabel("asked")).toBe("Needs reply");
    expect(statusLabel("parked")).toBe("Stopped");
    expect(statusLabel("running")).toBe("Running");
    expect(statusLabel("idle")).toBe("Idle");
    expect(statusLabel("starting")).toBe("Starting");
    expect(statusLabel("unready")).toBe("Check startup");
    expect(statusLabel("exited")).toBe("Exited");
  });

  it("puts the wait time after the label", () => {
    expect(statusLine(agent("a", "needs_approval", 1000), 1000 + 180)).toBe("Needs your approval 3m");
    expect(statusLine(agent("a", "running", 1000), 1010)).toBe("Running just now");
  });

  it("offers a startup check after one minute without changing the reported status or attention", () => {
    const starting = agent("a", "starting", 1000);
    expect(displayKey(starting, 995)).toBe("starting");
    expect(displayKey(starting, 1059)).toBe("starting");
    expect(statusLine(starting, 1059)).toBe("Starting just now");
    expect(displayKey(starting, 1060)).toBe("unready");
    expect(statusLine(starting, 1060)).toBe("Check startup 1m");
    expect(statusHint(displayKey(starting, 1060))).toContain("Open the terminal");
    expect(starting.status).toBe("starting");
    expect(viewKey(starting)).toBe("starting");
    expect(needsYou(starting)).toBe(false);
  });

  it("keeps real running, approval, completion and exit states regardless of age", () => {
    for (const status of ["running", "idle", "needs_approval", "needs_reply", "exited"] as const) {
      const a = agent("a", status, 1000);
      expect(displayKey(a, 100_000)).toBe(viewKey(a));
      expect(statusHint(displayKey(a, 100_000))).toBe(status === "exited" ? "Click to resume, or right-click and choose \"Resume Conversation\"." : "");
    }
    expect(displayKey(agent("a", "needs_reply", 1000, "parked"), 100_000)).toBe("parked");
    expect(displayKey(agent("a", "needs_reply", 1000, "new", null, "继续吗？"), 100_000)).toBe("asked");
  });

  it("splits a reply into new and parked; a reply nobody marked counts as new", () => {
    expect(statusLine(agent("a", "needs_reply", 1000, "new"), 1000 + 180)).toBe("Done 3m");
    expect(statusLine(agent("a", "needs_reply", 1000, "parked"), 1000 + 86400 * 2)).toBe("Stopped 2d");
    expect(viewKey(agent("a", "needs_reply", 1))).toBe("new");
  });

  it("a new reply whose last line asks something is a question; looked-at ones stay parked", () => {
    const reply = (last: string, mark: Mark = "new") => viewKey(agent("a", "needs_reply", 1, mark, null, last));
    expect(reply("要我接着把正式版也装上吗？")).toBe("asked");
    expect(reply("Which one should I keep?\n\n")).toBe("asked");
    expect(reply("先做 A 还是 B？**")).toBe("asked");
    expect(reply("要不要推？\n\n改动都在 HANDOFF 里。")).toBe("new");
    expect(reply("已经装好了。")).toBe("new");
    expect(reply("要我接着装吗？", "parked")).toBe("parked");
    expect(needsYou(agent("a", "needs_reply", 1, "new", null, "装吗？"))).toBe(true);
  });

  it("parks quoted samples while keeping their new-reply notification", () => {
    for (const text of [
      '资料里没有设备编号。\n可以这样问管理员：\n“设备 A 的使用编号是多少？”',
      '资料里没有设备编号。可以这样问管理员：“设备 A 的使用编号是多少？”',
      '> “设备 A 的使用编号是多少？”',
      '**“设备 A 的使用编号是多少？”**',
      '报告称“A”。可以这样问：“编号是多少？”',
      '“设备 A 的使用编号是多少？”',
    ]) {
      for (const waiting of [undefined, text.split("\n").at(-1)]) {
        const reply = { ...agent("a", "needs_reply", 1, "new", null, text), waiting_for: waiting };
        expect(displayKey(reply)).toBe("new");
        expect(needsYou(reply)).toBe(true);
        expect(displayKey({ ...reply, mark: "parked" })).toBe("parked");
        expect(needsYou({ ...reply, mark: "parked" })).toBe(false);
      }
    }
    const long = { ...agent("a", "needs_reply", 1, "parked", null, "字".repeat(300)), waiting_for: '“设备 A 的使用编号是多少？”' };
    expect(displayKey(long)).toBe("parked");
  });

  it("keeps direct requests, outer questions and follow-ups after samples", () => {
    for (const text of [
      "请回答‘设备 A 的编号是多少？’",
      '请回答：“编号是多少？”',
      '请回答共 2 问：“编号是多少？”',
      '请回答：\n“编号是多少？”',
      '我应该填「A」还是「B」？',
      '“设备 A 的编号是多少？”\n你要我继续查吗？',
      '请回答“设备 A 的编号是多少？”',
    ]) {
      expect(displayKey(agent("a", "needs_reply", 1, "parked", null, text))).toBe("asked");
    }
  });

  it("keeps a follow-up icon after reading, with only its age beside it", () => {
    for (const mark of ["new", "parked"] as const) {
      const followup = agent("a", "needs_reply", 1000, mark, null, "接下来选哪一项？");
      expect(displayKey(followup, 1180)).toBe("asked");
      expect(statusLine(followup, 1180)).toBe("3m");
      expect(statusHint(displayKey(followup, 1180))).toBe("Open the conversation to answer the follow-up question.");
      expect(needsYou(followup)).toBe(mark === "new");
      expect(displayKey({ ...followup, status: "running" }, 1180)).toBe("running");
      expect(displayKey({ ...followup, status: "idle" }, 1180)).toBe("idle");
      expect(displayKey({ ...followup, last_message: "已经完成。" }, 1180)).toBe(mark === "new" ? "new" : "parked");
    }
  });
});

describe("sortAgents", () => {
  it("orders by status group, then the longest wait first, then name", () => {
    const list = [
      agent("exited", "exited", 1),
      agent("idle", "idle", 5),
      agent("run-new", "running", 50),
      agent("reply-old", "needs_reply", 10, "new"),
      agent("parked-old", "needs_reply", 2, "parked"),
      agent("approve-new", "needs_approval", 90),
      agent("approve-old", "needs_approval", 20),
      agent("run-old", "running", 7),
      agent("b-starting", "starting", 5),
    ];
    expect(sortAgents(list).map((a) => a.name)).toEqual([
      "approve-old",
      "approve-new",
      "reply-old",
      "run-old",
      "run-new",
      "parked-old",
      "b-starting",
      "idle",
      "exited",
    ]);
  });

  it("returns a new array and leaves the input alone", () => {
    const list = [agent("b", "idle", 1), agent("a", "idle", 1)];
    const sorted = sortAgents(list);
    expect(sorted).not.toBe(list);
    expect(list.map((a) => a.name)).toEqual(["b", "a"]);
    expect(sorted.map((a) => a.name)).toEqual(["a", "b"]);
  });
});

describe("waitingFor", () => {
  it("says what a waiting agent wants; records without it fall back to the reply's last line", () => {
    expect(waitingFor({ ...agent("a", "needs_approval", 1), waiting_for: "Bash：npm publish" })).toBe("Bash：npm publish");
    expect(waitingFor({ ...agent("a", "needs_reply", 1, "new", null, "The previous reply"), waiting_for: "Which database?" })).toBe("Which database?");
    expect(waitingFor(agent("a", "needs_reply", 1, "new", null, "改好了。\n\n  要合并吗？ \n"))).toBe("要合并吗？");
    expect(waitingFor(agent("a", "needs_reply", 1, "new", null, "清单：\n- 当前 **4/5 位**，`main` 未动"))).toBe("当前 4/5 位，main 未动");
    // Cut off at the saved length: its last line is wherever the cut fell, not what the agent closed on.
    expect(waitingFor(agent("a", "needs_reply", 1, "new", null, `${"字".repeat(290)}\n- 棱织收纳包 $2`))).toBe("");
    expect(waitingFor(agent("a", "needs_approval", 1))).toBe("");
    // A record whose line is a citation, a lone link or a path: the sentence before it, when the saved reply has one.
    const cited = ':codex-file-citation{path="/Users/example/out/进度.xlsx" artifact_kind="workbook"}';
    expect(waitingFor({ ...agent("a", "needs_reply", 1, "new", null, `表格已更新。\n\n:${cited}`), waiting_for: cited })).toBe("表格已更新。");
    expect(waitingFor({ ...agent("a", "needs_reply", 1, "new", null, "字".repeat(300)), waiting_for: "[月活（某站）](https://example.com/a)" })).toBe("");
    expect(waitingFor(agent("a", "needs_reply", 1, "new", null, "对照写好了。\n\n文件在这里：\n/Users/example/项目/对照.md"))).toBe("对照写好了。");
    expect(waitingFor(agent("a", "needs_reply", 1))).toBe("");
    expect(waitingFor({ ...agent("a", "running", 1), waiting_for: "stale" })).toBe("");
  });

  it("a reply is a question when its closing line asks, however long the reply or however it was asked", () => {
    const long = { ...agent("a", "needs_reply", 1, "new", null, "字".repeat(300)), waiting_for: "要我现在合并吗？" };
    expect(viewKey(long)).toBe("asked");
    expect(displayKey({ ...long, mark: "parked" as const }, 5)).toBe("asked");
    const tool = { ...agent("a", "needs_reply", 1, "new", null, "上一轮做完了。"), waiting_for: "共 2 问：用哪个数据库？" };
    expect(viewKey(tool)).toBe("asked");
    expect(viewKey({ ...agent("a", "needs_reply", 1, "new", null, "要不要推？"), waiting_for: "改动都在 HANDOFF 里。" })).toBe("new");
  });
});

describe("agentLabel / needsYou", () => {
  it("shows the topic, else the session name", () => {
    expect(agentLabel(agent("claude-W-3", "idle", 1, undefined, "Cultivation simulator"))).toBe("Cultivation simulator");
    expect(agentLabel(agent("claude-W-3", "idle", 1))).toBe("claude-W-3");
  });
  it("a name the user gave the tab wins over the topic", () => {
    expect(agentLabel({ ...agent("claude-W-3", "idle", 1, undefined, "Cultivation simulator"), label: "Frontend" })).toBe("Frontend");
  });

  it("needs the user: approval or a new reply, not a parked one", () => {
    expect(needsYou(agent("a", "needs_approval", 1))).toBe(true);
    expect(needsYou(agent("a", "needs_reply", 1, "new"))).toBe(true);
    expect(needsYou(agent("a", "needs_reply", 1, "parked"))).toBe(false);
    expect(needsYou(agent("a", "running", 1))).toBe(false);
  });
});

describe("shortPath", () => {
  it("keeps the last three folders and marks what was cut", () => {
    expect(shortPath("/Users/example/Desktop/Workspace/01_projects/bca")).toBe("…/Workspace/01_projects/bca");
  });

  it("leaves a short path alone", () => {
    expect(shortPath("/tmp/proj")).toBe("/tmp/proj");
    expect(shortPath("/a/b/c")).toBe("/a/b/c");
  });

  it("ignores a trailing slash", () => {
    expect(shortPath("/a/b/c/d/")).toBe("…/b/c/d");
  });
});
