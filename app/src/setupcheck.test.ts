import { describe, expect, it } from "vitest";
import type { CliFound, CliReport } from "./api";
import { actionText, installItems, installStalled, nodeItem, pageOnly, removeWarning, setupChecks, setupReady, signInItems, startSetupRun, tabLabel } from "./setupcheck";

const agent = (kind: string, found: boolean, extra: Partial<CliFound> = {}): CliFound => ({
  kind,
  name: kind,
  path: found ? `/bin/${kind}` : null,
  install_url: `https://example.com/${kind}`,
  install_command: `npm i -g ${kind}`,
  login_command: null,
  signed_in: null,
  ...extra,
});
const report = (tmux: boolean, agents: CliFound[], more: Partial<CliReport> = {}): CliReport => ({
  agents,
  tmux: tmux ? "/bin/tmux" : null,
  npm: "/bin/npm",
  shell_read: true,
  ...more,
});
const head = (r: CliReport) => setupChecks(r).slice(0, -3);

describe("setup checklist", () => {
  it("is ready with tmux and one agent; sign-in does not hold it back", () => {
    expect(setupReady(null)).toBe(true);
    expect(setupReady(report(true, [agent("claude", true, { signed_in: false })]))).toBe(true);
    expect(setupReady(report(false, [agent("claude", true)]))).toBe(false);
    expect(setupReady(report(true, [agent("claude", false)]))).toBe(false);
  });

  it("ticks the tmux BC Agents carries; only a build without it asks for brew", () => {
    expect(setupChecks(report(true, [], { tmux_bundled: true }))[0]).toMatchObject({ label: "tmux", state: "ok", detail: "Built in" });
    expect(setupChecks(report(true, []))[0]).toMatchObject({ label: "tmux", state: "ok", detail: "Installed" });
    const [tmux] = setupChecks(report(false, [agent("claude", true)]));
    expect(tmux).toMatchObject({ label: "tmux", state: "missing", command: "brew install tmux" });
    expect(tmux.url).toMatch(/^https:/);
  });

  it("offers one-click Install where the installer can run; without Node, one Node.js row instead of the npm ones", () => {
    const claude = agent("claude", false, { install_command: "curl -fsSL https://claude.ai/install.sh | bash" });
    const kimi = agent("kimi", false, { install_command: null });
    const r = report(true, [agent("codex", false), claude, agent("gemini", false), kimi], { npm: null });
    expect(head(r).map((i) => [i.label, i.detail, i.action?.do])).toEqual([
      ["tmux", "Installed", undefined],
      ["Agent", "None found. Install one:", undefined],
      ["claude", "Not installed", "install"],
      ["Node.js", "Needed by codex and 1 more", undefined],
    ]);
    expect(head(r)[3].url).toContain("nodejs.org");
    expect(pageOnly(r).map((a) => a.kind)).toEqual(["kimi"]);
    const withNode = head(report(true, [agent("codex", false), claude, kimi]));
    expect(withNode.slice(2).map((i) => [i.label, i.action?.do])).toEqual([["codex", "install"], ["claude", "install"]]);
    expect(installItems(report(true, [agent("codex", false)], { npm: null }))[0].detail).toBe("codex needs it");
  });

  it("with no agent installed, extra agents are not suggested; once found they count", () => {
    expect(installItems(report(true, [agent("claude", false), agent("aider", false, { extra: true })])).map((i) => i.label)).toEqual(["claude"]);
    const found = head(report(true, [agent("claude", false), agent("mybot", true, { extra: true })]));
    expect(found.map((i) => [i.label, i.state])).toEqual([["tmux", "ok"], ["mybot", "ok"]]);
  });

  it("lists the installed agents once one is there, with Sign In where sign-in is missing", () => {
    const r = report(true, [
      agent("claude", true, { signed_in: true }),
      agent("codex", true, { signed_in: false, login_command: "codex login" }),
      agent("gemini", true, { signed_in: false }),
      agent("kimi", true),
      agent("qwen", false),
      agent("terminal", true),
    ]);
    const items = head(r);
    expect(items.map((i) => [i.label, i.state, i.action?.do])).toEqual([
      ["tmux", "ok", undefined],
      ["claude", "ok", undefined],
      ["codex", "note", "login"],
      ["gemini", "note", "login"],
      ["kimi", "ok", undefined],
    ]);
    expect(items[1].detail).toContain("signed in");
    expect(items[4].detail).not.toContain("signed in");
    expect(signInItems(r).map((i) => i.label)).toEqual(["codex", "gemini"]);
  });

  it("ends with browser use, Computer Use and notifications, one action each", () => {
    const r = report(true, [agent("claude", true)]);
    expect(setupChecks(r).slice(-3).map((i) => [i.state, i.action?.do])).toEqual([["info", undefined], ["info", undefined], ["info", "notifications"]]);
    const set = setupChecks(r, { browser: false, computer: "install" }).slice(-3);
    expect(set.map((i) => [i.state, i.action?.do])).toEqual([["note", "browser"], ["note", "computer"], ["info", "notifications"]]);
    const allow = setupChecks(r, { browser: true, computer: "permissions" }).slice(-3);
    expect(allow.map((i) => [i.state, i.action?.do])).toEqual([["ok", undefined], ["note", "allow"], ["info", "notifications"]]);
    expect(setupChecks(r, { browser: true, computer: "ready" }).slice(-3).map((i) => i.state)).toEqual(["ok", "ok", "info"]);
    // No Node: browser use says so; a build without the helper has no Computer Use row.
    const bare = setupChecks({ ...r, npm: null }, { browser: false, computer: "missing" }).slice(-2);
    expect(bare.map((i) => [i.detail, i.action?.do])).toEqual([["Needs Node.js", undefined], ["When in background", "notifications"]]);
  });

  it("names buttons and tabs in a few words", () => {
    const claude = { do: "install" as const, kind: "claude", name: "Claude Code" };
    expect(actionText(claude)).toBe("Install");
    expect(actionText({ ...claude, do: "login" })).toBe("Sign In");
    expect(actionText({ ...claude, do: "allow" })).toBe("Allow");
    expect(tabLabel(claude)).toBe("Install Claude Code");
    expect(tabLabel({ ...claude, do: "login" })).toBe("Sign in to Claude Code");
  });
});

describe("installStalled", () => {
  it("is an install whose shell is back at the prompt, after it ran or after the start grace", () => {
    expect(installStalled(true, true, 3000)).toBe(true);
    expect(installStalled(true, false, 3000)).toBe(false); // the shell may still be starting
    expect(installStalled(true, false, 12_000)).toBe(true); // failed at once (offline)
    expect(installStalled(false, true, 60_000)).toBe(false); // still running
    expect(installStalled(null, true, 60_000)).toBe(false); // tab gone, or not an install
  });
});

describe("startSetupRun", () => {
  it("ignores a poll that finishes after Back and a newer action started", () => {
    const ends: string[] = [];
    const first = startSetupRun((latest) => ends.push(`first ${latest}`));
    first.finish(); // Back
    const second = startSetupRun((latest) => ends.push(`second ${latest}`));
    expect(first.live()).toBe(false);
    first.finish(); // the first action's poll lands late
    expect(ends).toEqual(["first true"]);
    expect(second.live()).toBe(true);
  });

  it("lets an older run end without touching the newer one's state", () => {
    const ends: boolean[] = [];
    const first = startSetupRun((latest) => ends.push(latest));
    const second = startSetupRun((latest) => ends.push(latest));
    expect(first.live()).toBe(false);
    first.finish(); // its 20-minute timeout
    second.finish();
    second.finish();
    expect(ends).toEqual([false, true]);
  });
});

describe("BC Agents' own Node.js", () => {
  const dir = "/Users/e/.bca/runtime";
  const node = (version: string | null, agents: string[] = [], supported = true) => ({ supported, version, dir, agents });

  it("lets npm agents install on a Mac with no Node: no Node.js row waits, and one row offers BC Agents' own", () => {
    const claude = agent("claude", false, { install_command: "curl -fsSL https://claude.ai/install.sh | bash" });
    const r = report(true, [agent("codex", false), claude], { npm: null, node: node(null) });
    expect(head(r).map((i) => [i.label, i.state, i.action?.do])).toEqual([
      ["tmux", "ok", undefined],
      ["Agent", "missing", undefined],
      ["codex", "missing", "install"],
      ["claude", "missing", "install"],
      ["Node.js", "info", "node"],
    ]);
    // nodejs.org stays the way to do it by hand.
    expect(nodeItem(r)?.url).toContain("nodejs.org");
    expect(installItems(r).map((i) => i.label)).toEqual(["codex", "claude"]);
    // Browser use can be set up too: BC Agents' Node comes first.
    expect(setupChecks(r, { browser: false, computer: "ready" }).slice(-3)[0].action?.do).toBe("browser");
  });

  it("shows the installed version with Update and Remove", () => {
    const r = report(true, [agent("codex", true)], { npm: `${dir}/node/bin/npm`, node: node("v24.11.0", ["codex"]) });
    const item = nodeItem(r);
    expect(item).toMatchObject({ label: "Node.js", state: "ok", detail: "v24.11.0, BC Agents' own" });
    expect([item?.action?.do, item?.also?.do]).toEqual(["node-update", "node-remove"]);
    expect(head(r).map((i) => i.label)).toEqual(["tmux", "codex", "Node.js"]);
    // With the person's own Node too, theirs is the one used: the row says so.
    const both = report(true, [agent("codex", true)], { npm: "/opt/homebrew/bin/npm", node: node("v24.11.0") });
    expect(nodeItem(both)?.detail).toBe("v24.11.0, BC Agents' own; your own Node comes first");
    expect(removeWarning(["codex", "gemini"])).toBe("Remove it along with codex, gemini, installed with it?");
    expect(removeWarning([])).toBe("Remove BC Agents' own Node.js?");
  });

  it("stays out of the way with the person's own Node, and off a Mac falls back to the nodejs.org link", () => {
    expect(nodeItem(report(true, [agent("codex", true)], { node: node(null) }))).toBeNull();
    const old = report(true, [agent("codex", false)], { npm: null, node: node(null, [], false) });
    expect(nodeItem(old)).toBeNull();
    expect(head(old).slice(2).map((i) => [i.label, i.action?.do])).toEqual([["Node.js", undefined]]);
    expect(head(old)[2].url).toContain("nodejs.org");
    // An older backend that does not report it: as before.
    expect(nodeItem(report(true, [], { npm: null }))).toBeNull();
  });

  it("names its buttons and tabs", () => {
    const a = (d: "node" | "node-update" | "node-remove") => ({ do: d, kind: "", name: "Node.js" });
    expect([actionText(a("node")), actionText(a("node-update")), actionText(a("node-remove"))]).toEqual(["Install", "Update", "Remove…"]);
    expect([tabLabel(a("node")), tabLabel(a("node-update"))]).toEqual(["Install Node.js", "Update Node.js"]);
  });
});
