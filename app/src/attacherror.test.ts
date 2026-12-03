import { describe, expect, it } from "vitest";
import { attachErrorText, MAX_NOTICES, shellWord, withNotice, workbenchOnlyText } from "./attacherror";

describe("attachErrorText", () => {
  it("says which conversation lost its session instead of tmux's text", () => {
    const raw = "\"/opt/homebrew/bin/tmux\" failed: can't find session: antigravity-2026-11";
    expect(attachErrorText("antigravity-2026-11", raw)).toBe(
      "antigravity-2026-11: its terminal session is gone. If it has ended, resume it from the sidebar.",
    );
    expect(attachErrorText("a", "The session is not reattached yet")).toContain("session is gone");
    expect(attachErrorText("a", "The session's pane has changed; reconnect")).toBe("a: its terminal moved to another pane; reconnecting.");
    expect(attachErrorText("a", "boom")).toBe("Couldn't open a's terminal: boom");
    const unmapped = "\"/opt/homebrew/bin/tmux\" failed: server exited unexpectedly";
    expect(attachErrorText("a", unmapped)).toBe(`Couldn't open a's terminal: ${unmapped}`);
  });
});

describe("workbenchOnlyText", () => {
  const raw = (o: object) => `workbench-only:${JSON.stringify(o)}`;
  it("says how to reach the workbench with its own tmux, and to end the shell from inside it", () => {
    expect(workbenchOnlyText("boom")).toBeNull();
    const bundled = "/Users/me/Applications/BC Agents.app/Contents/Resources/bin/tmux";
    const text = workbenchOnlyText(raw({ name: "sh-proj", socket: "bca-app", tmux: bundled }))!;
    expect(text).toContain(`'${bundled}' -L bca-app attach -t '=bca'`);
    expect(text).not.toContain("act close");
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
