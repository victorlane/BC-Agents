import { describe, expect, it } from "vitest";
import { type Resources, ResourceFeed, hostHint, pressureWord, summary, warningNotice, formatBytes, formatCpu } from "./memory";
import { setChinese } from "./i18n";
import type { Status } from "./format";

const GB = 1024 ** 3;
const mem = (name: string, bytes: number) => ({ name, bytes, processes: 2, cpu: 0 });
const res = (over: Partial<Resources> = {}): Resources => ({
  agents: [],
  bca: { app: 1, web: 1, tmux: 1, cpu: 0 },
  strays: [],
  host_total: 24 * GB,
  host_used_percent: 70,
  pressure: 1,
  swap_used: 5.7 * GB,
  swap_total: 7 * GB,
  warn: false,
  ...over,
});
type Seen = { name: string; label: string | null; title: string | null; status: Status };
const lookup = (agents: Seen[]) => (name: string) => agents.find((a) => a.name === name);
const seen = (name: string, status: Status, label: string | null = null): Seen => ({ name, label, title: null, status });

describe("memory line", () => {
  it("shows GB from one binary gigabyte up, MB below", () => {
    expect(formatBytes(1.5 * 1024 ** 3)).toBe("1.5 GB");
    expect(formatBytes(480 * 1024 ** 2)).toBe("480 MB");
    expect(formatBytes(0)).toBe("0 MB");
    expect(formatBytes(1001 * 1024 ** 2)).toBe("1.0 GB");
  });

  it("counts the open agents and adds up their memory", () => {
    const r = {
      agents: [mem("a", 1024 ** 3), mem("b", 1024 ** 3 / 2)],
      bca: { app: 1, web: 1, tmux: 1, cpu: 0 },
      strays: [],
      host_total: 1,
      host_used_percent: 25,
      pressure: 1,
      swap_used: 0,
      swap_total: 0,
      warn: false,
    };
    expect(summary(r)).toBe("2 个对话 · 1.5 GB");
  });

  it("leaves idle CPU blank and rounds the busy ones", () => {
    expect(formatCpu(0.4)).toBe("");
    expect(formatCpu(12.6)).toBe("13%");
    expect(formatCpu(180)).toBe("180%");
  });

  it("names the Mac's pressure only when it is not normal, with swap in the hint", () => {
    expect(pressureWord(1)).toBe("");
    expect(pressureWord(2)).toBe("内存紧张");
    expect(pressureWord(4)).toBe("内存告急");
    expect(hostHint(res())).toBe("本机 24.0 GB 内存用了 70%，交换 5.7 GB / 7.0 GB");
    expect(hostHint(res({ pressure: 2, swap_total: 0 }))).toBe("内存紧张：本机 24.0 GB 内存用了 70%");
    setChinese(false);
    try {
      expect(pressureWord(4)).toBe("Memory critical");
      expect(hostHint(res({ pressure: 2 }))).toBe("Memory tight: 70% of this Mac's 24.0 GB memory in use, swap 5.7 GB of 7.0 GB");
    } finally {
      setChinese(true);
    }
  });

  it("warns with the three biggest conversations and what can be done", () => {
    const r = res({ pressure: 2, agents: [mem("c-1", 2 * GB), mem("c-2", GB), mem("c-3", 512 * 1024 ** 2), mem("c-4", 1)] });
    const n = warningNotice(r, lookup([seen("c-1", "running", "大重构")]));
    expect(n.title).toBe("Mac 内存紧张");
    expect(n.body).toBe("最占内存：大重构 2.0 GB、c-2 1.0 GB、c-3 512 MB。点这条通知打开进程监控，看每个对话占多少。");
    setChinese(false);
    try {
      const en = warningNotice({ ...r, pressure: 4 }, lookup([]));
      expect(en.title).toBe("Mac memory is critical");
      expect(en.body).toBe("Biggest: c-1 2.0 GB, c-2 1.0 GB, c-3 512 MB. Click to open Process Monitor and see what each conversation uses.");
    } finally {
      setChinese(true);
    }
  });

  it("hands the warning to the notification whichever refresh sees it", async () => {
    const answers = [res({ pressure: 1 }), res({ pressure: 2, warn: true, agents: [mem("a", GB)] })];
    const warned: string[] = [];
    const seenFigures: number[] = [];
    const feed = new ResourceFeed(
      async () => answers.shift() ?? res(),
      (r) => seenFigures.push(r.pressure),
      (title) => warned.push(title),
      lookup([]),
    );
    await feed.refresh();
    expect(warned).toEqual([]);
    await feed.refresh();
    expect(warned).toEqual(["Mac 内存紧张"]);
    expect(seenFigures).toEqual([1, 2]);
    expect(feed.latest?.pressure).toBe(2);
  });
});
