import { describe, expect, it } from "vitest";
import { keys } from "./keys";

describe("keys", () => {
  it("keeps macOS labels on macOS", () => {
    expect(keys("Search  ⌘K", false)).toBe("Search  ⌘K");
  });

  it("names the Windows shortcuts the menu registers", () => {
    expect(keys("Search  ⌘K", true)).toBe("Search  Ctrl+Shift+K");
    expect(keys("Reopen (⇧⌘T)", true)).toBe("Reopen (Ctrl+Alt+Shift+T)");
    expect(keys("terminal ⌘= ⌘- ⌘0, sidebar ⌥⌘=", true)).toBe("terminal Ctrl+Shift+= Ctrl+Shift+- Ctrl+Shift+0, sidebar Ctrl+Alt+Shift+=");
  });
});
