import { beforeAll, expect, it, vi } from "vitest";
import { EARLY_LIMIT, beginPtyAttach, register, startPtyBus, unregister } from "./ptybus";
import { PAGE_OWNER, termAttach } from "./api";

type Payload = { id: number; data?: string; seq?: number; code?: number | null };
const listeners = vi.hoisted(() => new Map<string, (e: { payload: Payload }) => void>());
const invoked = vi.hoisted(() => [] as [string, unknown][]);
const failing = vi.hoisted(() => ({ acks: 0, attempts: [] as unknown[] }));
vi.mock("@tauri-apps/api/event", () => ({
  listen: async (name: string, fn: (e: { payload: Payload }) => void) => listeners.set(name, fn),
}));
vi.mock("@tauri-apps/api/core", () => ({
  invoke: async (cmd: string, args: unknown) => {
    if (cmd === "pty_ack" && failing.acks > 0) {
      failing.acks--;
      failing.attempts.push(args);
      throw new Error("ipc dropped");
    }
    invoked.push([cmd, args]);
  },
}));
beforeAll(startPtyBus);
const sent = new Map<number, number>();
const data = (id: number, text: string) => {
  const seq = (sent.get(id) ?? 0) + text.length;
  sent.set(id, seq);
  listeners.get("pty-data")!({ payload: { id, data: text, seq } });
};
const exit = (id: number, code: number | null = 0) => listeners.get("pty-exit")!({ payload: { id, code } });
const recorder = () => {
  const events: (string | number | null)[] = [];
  return { events, data: (s: string) => events.push(s), exit: (code: number | null) => events.push(code) };
};

it("delivers early output and exit in order when simultaneous attach replies come back out of order", () => {
  const first = beginPtyAttach();
  const second = beginPtyAttach();
  const a = recorder(), b = recorder();
  data(1, "early");
  data(2, "hello");
  register(2, b);
  second();
  data(1, "late");
  exit(1, 7);
  register(1, a);
  first();
  data(2, " again");
  exit(2, null);
  expect(a.events).toEqual(["early", "late", 7]);
  expect(b.events).toEqual(["hello", " again", null]);
});

it("discards detached output while another attach still needs early events", () => {
  const a = recorder(), b = recorder();
  register(3, a);
  data(3, "live");
  unregister(3);
  const finish = beginPtyAttach();
  data(3, "flushing");
  exit(3);
  data(4, "early");
  register(4, b);
  finish();
  // Probing the old id detects any orphan queue still held by the bus.
  const probe = recorder();
  register(3, probe);
  expect(probe.events).toEqual([]);
  expect(a.events).toEqual(["live"]);
  expect(b.events).toEqual(["early"]);
  exit(3);
  exit(4);
});

it("releases events for a failed attach and ignores output arriving while no id is expected", () => {
  const failed = beginPtyAttach();
  data(5, "no owner");
  failed();
  data(6, "between attachments");
  const finish = beginPtyAttach();
  const a = recorder(), b = recorder();
  register(5, a);
  register(6, b);
  finish();
  expect(a.events).toEqual([]);
  expect(b.events).toEqual([]);
  exit(5);
  exit(6);
});

it("disposes clients that ended before their panel received the attach reply", () => {
  const finish = beginPtyAttach();
  data(7, "before teardown");
  exit(7);
  unregister(7);
  data(8, "pending");
  unregister(8);
  data(8, "flushing");
  exit(8);
  const a = recorder(), b = recorder();
  register(7, a);
  register(8, b);
  finish();
  expect(a.events).toEqual([]);
  expect(b.events).toEqual([]);
  exit(7);
  exit(8);
});

it("acknowledges output once the terminal has written it, batched to the highest seq per PTY", async () => {
  // Let acknowledgements left by earlier tests go out on the real clock first.
  await new Promise((r) => setTimeout(r, 20));
  vi.useFakeTimers();
  try {
    invoked.length = 0;
    const done: (() => void)[] = [];
    register(20, { data: (_d, ok) => done.push(ok), exit: () => undefined });
    data(20, "aaaa");
    data(20, "bb");
    await vi.advanceTimersByTimeAsync(50);
    // Not written yet: only the registration's opt-in, so the native side may hold the PTY back.
    expect(invoked).toEqual([["pty_ack", { id: 20, seq: 0 }]]);
    invoked.length = 0;
    done.forEach((ok) => ok());
    await vi.advanceTimersByTimeAsync(50);
    expect(invoked).toEqual([["pty_ack", { id: 20, seq: 6 }]]);
    exit(20);
  } finally {
    vi.runOnlyPendingTimers();
    vi.useRealTimers();
  }
});

it("acknowledges at once output that no terminal will write, so it never holds a PTY back", async () => {
  // Let acknowledgements left by earlier tests go out on the real clock first.
  await new Promise((r) => setTimeout(r, 20));
  vi.useFakeTimers();
  try {
    invoked.length = 0;
    register(21, recorder());
    unregister(21);
    data(21, "after the panel closed");
    data(22, "nobody attaching");
    await vi.advanceTimersByTimeAsync(50);
    expect(invoked).toContainEqual(["pty_ack", { id: 21, seq: sent.get(21) }]);
    expect(invoked).toContainEqual(["pty_ack", { id: 22, seq: sent.get(22) }]);
    exit(21);
  } finally {
    vi.runOnlyPendingTimers();
    vi.useRealTimers();
  }
});

it("holds output for a pending attach unacknowledged until xterm writes it, within a bound", async () => {
  await new Promise((r) => setTimeout(r, 20));
  vi.useFakeTimers();
  try {
    invoked.length = 0;
    const acked = (id: number) => invoked.filter(([, a]) => (a as { id: number }).id === id).map(([, a]) => (a as { seq: number }).seq);
    const finish = beginPtyAttach();
    data(30, "0123456789");
    await vi.advanceTimersByTimeAsync(50);
    // Only the opt-in (seq 0): the held text is not acknowledged, so the native pump waits for the terminal.
    expect(acked(30)).toEqual([0]);

    // A slow attach: the queue never grows past its bound; what it drops is acknowledged.
    const chunk = "x".repeat(EARLY_LIMIT / 4);
    for (let i = 0; i < 8; i++) data(31, chunk);
    await vi.advanceTimersByTimeAsync(50);
    expect(Math.max(...acked(31))).toBeGreaterThan(0);

    const written: string[] = [];
    const done: (() => void)[] = [];
    const writer = { data: (d: string, ok: () => void) => { written.push(d); done.push(ok); }, exit: () => undefined };
    register(30, writer);
    expect(written).toEqual(["0123456789"]);
    await vi.advanceTimersByTimeAsync(50);
    expect(acked(30)).not.toContain(10);
    done.forEach((ok) => ok());
    await vi.advanceTimersByTimeAsync(50);
    expect(acked(30)).toContain(10);

    written.length = 0;
    register(31, writer);
    expect(written.join("").length).toBeLessThanOrEqual(EARLY_LIMIT);
    finish();
    exit(30);
    exit(31);
  } finally {
    vi.runOnlyPendingTimers();
    vi.useRealTimers();
  }
});

it("acknowledges held output that no attach claims once the attaches settle", async () => {
  await new Promise((r) => setTimeout(r, 20));
  vi.useFakeTimers();
  try {
    invoked.length = 0;
    const finish = beginPtyAttach();
    data(32, "unclaimed");
    finish();
    await vi.advanceTimersByTimeAsync(50);
    expect(invoked).toContainEqual(["pty_ack", { id: 32, seq: sent.get(32) }]);
  } finally {
    vi.runOnlyPendingTimers();
    vi.useRealTimers();
  }
});

it("turns flow control on when a quiet PTY is registered, before any output or write", async () => {
  await new Promise((r) => setTimeout(r, 20));
  vi.useFakeTimers();
  try {
    invoked.length = 0;
    const finish = beginPtyAttach();
    register(40, { data: () => undefined, exit: () => undefined });
    finish();
    await vi.advanceTimersByTimeAsync(50);
    expect(invoked).toEqual([["pty_ack", { id: 40, seq: 0 }]]);
    // Streaming then starts: nothing more is acknowledged until the terminal writes it.
    data(40, "a".repeat(4096));
    await vi.advanceTimersByTimeAsync(50);
    expect(invoked).toEqual([["pty_ack", { id: 40, seq: 0 }]]);
    exit(40);
  } finally {
    vi.runOnlyPendingTimers();
    vi.useRealTimers();
  }
});

it("claims this page's terminals at startup and attaches under the same owner", async () => {
  // startPtyBus ran in beforeAll: its claim was the first call.
  invoked.length = 0;
  await termAttach("claude-a", 80, 24);
  expect(invoked).toEqual([["term_attach", { name: "claude-a", cols: 80, rows: 24, owner: PAGE_OWNER }]]);
  expect(PAGE_OWNER).toMatch(/\S{8,}/);
});

it("keeps a failed acknowledgement and retries it until the native side has the latest seq", async () => {
  await new Promise((r) => setTimeout(r, 20));
  vi.useFakeTimers();
  try {
    invoked.length = 0;
    failing.attempts.length = 0;
    const done: (() => void)[] = [];
    register(60, { data: (_d, ok) => done.push(ok), exit: () => undefined });
    await vi.advanceTimersByTimeAsync(50);
    invoked.length = 0;
    data(60, "abc");
    done.splice(0).forEach((ok) => ok());
    failing.acks = 1;
    await vi.advanceTimersByTimeAsync(10);
    expect(failing.attempts).toEqual([{ id: 60, seq: 3 }]);
    expect(invoked).toEqual([]);
    // That was the last output: without a retry the native side would wait for it for good.
    await vi.advanceTimersByTimeAsync(100);
    expect(invoked).toEqual([["pty_ack", { id: 60, seq: 3 }]]);
    // Output resumes; a failure while more is written is retried with the latest seq.
    failing.acks = 1;
    data(60, "defg");
    done.splice(0).forEach((ok) => ok());
    await vi.advanceTimersByTimeAsync(10);
    data(60, "h");
    done.splice(0).forEach((ok) => ok());
    await vi.advanceTimersByTimeAsync(100);
    expect(invoked.at(-1)).toEqual(["pty_ack", { id: 60, seq: 8 }]);
    // Confirmed: nothing more is sent.
    const sent = invoked.length;
    await vi.advanceTimersByTimeAsync(3000);
    expect(invoked).toHaveLength(sent);
    exit(60);
  } finally {
    vi.runOnlyPendingTimers();
    vi.useRealTimers();
  }
});

it("stops retrying acknowledgements for a PTY no longer attached here", async () => {
  await new Promise((r) => setTimeout(r, 20));
  vi.useFakeTimers();
  try {
    invoked.length = 0;
    failing.attempts.length = 0;
    failing.acks = 100;
    data(61, "nobody");
    await vi.advanceTimersByTimeAsync(5000);
    expect(failing.attempts).toHaveLength(1);
    failing.acks = 0;
  } finally {
    vi.runOnlyPendingTimers();
    vi.useRealTimers();
  }
});

it("stops retrying a rejected acknowledgement once its panel is disposed", async () => {
  await new Promise((r) => setTimeout(r, 20));
  vi.useFakeTimers();
  try {
    invoked.length = 0;
    failing.attempts.length = 0;
    const done: (() => void)[] = [];
    register(70, { data: (_d, ok) => done.push(ok), exit: () => undefined });
    data(70, "last words");
    done.splice(0).forEach((ok) => ok());
    failing.acks = 1000;
    await vi.advanceTimersByTimeAsync(100);
    const whileLive = failing.attempts.length;
    expect(whileLive).toBeGreaterThan(1);
    unregister(70);
    await vi.advanceTimersByTimeAsync(5000);
    // At most the call already on its way when the panel went; then nothing.
    expect(failing.attempts.length).toBeLessThanOrEqual(whileLive + 1);
    exit(70);
    const atExit = failing.attempts.length;
    await vi.advanceTimersByTimeAsync(5000);
    expect(failing.attempts.length).toBe(atExit);
    failing.acks = 0;
  } finally {
    vi.runOnlyPendingTimers();
    vi.useRealTimers();
  }
});
