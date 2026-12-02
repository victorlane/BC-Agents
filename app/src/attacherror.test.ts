import { afterEach, describe, expect, it } from "vitest";
import { attachErrorText, MAX_NOTICES, shellWord, withNotice, workbenchOnlyText } from "./attacherror";
import { setChinese } from "./i18n";

afterEach(() => setChinese(true));

describe("attachErrorText", () => {
  it("says which conversation lost its session, in either language, instead of tmux's text", () => {
    const raw = "\"/opt/homebrew/bin/tmux\" 失败: can't find session: antigravity-2026-11";
    expect(attachErrorText("antigravity-2026-11", raw)).toBe("「antigravity-2026-11」的终端会话不在了。它若已结束，在侧栏里恢复它。");
    setChinese(false);
    const english = attachErrorText("antigravity-2026-11", raw);
    expect(english).toBe("antigravity-2026-11: its terminal session is gone. If it has ended, resume it from the sidebar.");
    expect(english).not.toMatch(/[一-鿿]/);
    expect(attachErrorText("a", "会话还未接回")).toContain("session is gone");
    expect(attachErrorText("a", "会话窗格已经改变，请重新连接")).toBe("a: its terminal moved to another pane; reconnecting.");
    expect(attachErrorText("a", "boom")).toBe("Couldn't open a's terminal: boom");
    const unmapped = attachErrorText("a", "\"/opt/homebrew/bin/tmux\" 失败: server exited unexpectedly");
    expect(unmapped).toBe("Couldn't open a's terminal: \"/opt/homebrew/bin/tmux\" failed: server exited unexpectedly");
    expect(unmapped).not.toMatch(/[一-鿿]/);
  });
});

describe("workbenchOnlyText", () => {
  const raw = (o: object) => `workbench-only:${JSON.stringify(o)}`;
  it("says how to reach the workbench with its own tmux, and to end the shell from inside it, in either language", () => {
    expect(workbenchOnlyText("boom")).toBeNull();
    const bundled = "/Users/me/Applications/BC Agents.app/Contents/Resources/bin/tmux";
    const zh = workbenchOnlyText(raw({ name: "sh-proj", socket: "bca-app", tmux: bundled }))!;
    expect(zh).toContain(`'${bundled}' -L bca-app attach -t '=bca'`);
    expect(zh).not.toContain("act close");
    setChinese(false);
    const spaced = "/Users/me/My Apps/BC Agents.app/Contents/Resources/bin/tmux";
    expect(attachErrorText("sh-proj", raw({ name: "sh-proj", socket: "review desk", tmux: spaced }))).toBe(
      "sh-proj is still in the terminal workbench. It runs the system's own shell, whose identity BC Agents can't read, so BC Agents won't move it here or close it for you. Run '/Users/me/My Apps/BC Agents.app/Contents/Resources/bin/tmux' -L 'review desk' attach -t '=bca' in a terminal to open the workbench and find that shell to keep using it; to end it, type exit in it.",
    );
  });

  it("quotes words for the shell", () => {
    expect(shellWord("bca-app")).toBe("bca-app");
    expect(shellWord("=bca")).toBe("'=bca'");
    expect(shellWord("a=b")).toBe("a=b");
    expect(shellWord("it's here")).toBe(`'it'\\''s here'`);
  });
});

describe("withNotice", () => {
  it("keeps different notices apart, shows a repeat once, and drops the oldest past the limit", () => {
    let list = withNotice([], "a", 1);
    list = withNotice(list, "b", 2);
    expect(list.map((n) => n.text)).toEqual(["a", "b"]);
    list = withNotice(list, "a", 3);
    expect(list).toEqual([{ id: 2, text: "b" }, { id: 3, text: "a" }]);
    for (let i = 0; i < MAX_NOTICES + 2; i++) list = withNotice(list, `n${i}`, 10 + i);
    expect(list.map((n) => n.text)).toEqual(["n2", "n3", "n4", "n5"].slice(-MAX_NOTICES));
  });
});
