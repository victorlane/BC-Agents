import { describe, expect, it } from "vitest";
import { decodeOsc52, OSC52_MAX_PAYLOAD, OSC52_USER_MS, osc52Allowed } from "./clipboard";

// What tmux sends after a mouse selection: `ESC ] 52 ; c ; <base64 of UTF-8> BEL`; xterm.js hands us the part after `52;`.
describe("decodeOsc52", () => {
  it("decodes ASCII", () => {
    expect(decodeOsc52("c;aGVsbG8gYmNh")).toBe("hello bca");
  });

  it("decodes Chinese as UTF-8, not Latin-1", () => {
    expect(decodeOsc52("c;5L2g5aW9IGJjYQ==")).toBe("你好 bca");
  });

  it("accepts an empty or multi-letter selection field", () => {
    expect(decodeOsc52(";aGk=")).toBe("hi");
    expect(decodeOsc52("pc;aGk=")).toBe("hi");
  });

  it("ignores clipboard queries and garbage", () => {
    expect(decodeOsc52("c;?")).toBeNull();
    expect(decodeOsc52("c;")).toBeNull();
    expect(decodeOsc52("c;not base64!")).toBeNull();
  });
});

describe("decodeOsc52 bounds", () => {
  it("ignores a payload with no selection field", () => {
    expect(decodeOsc52("aGVsbG8=")).toBeNull();
  });

  it("ignores a payload over the size cap instead of decoding it", () => {
    const big = btoa("a".repeat(OSC52_MAX_PAYLOAD));
    expect(big.length).toBeGreaterThan(OSC52_MAX_PAYLOAD);
    expect(decodeOsc52(`c;${big}`)).toBeNull();
    expect(decodeOsc52(`c;${btoa("a".repeat(1000))}`)).toBe("a".repeat(1000));
  });

  it("ignores base64 with stray characters or bytes that are not UTF-8", () => {
    expect(decodeOsc52("c;aGk= ")).toBeNull();
    expect(decodeOsc52("c;aG\nk=")).toBeNull();
    expect(decodeOsc52(`c;${btoa("\xff\xfe")}`)).toBeNull();
  });
});

describe("osc52Allowed", () => {
  const textarea = {} as Element;
  const doc = (over: Partial<{ hasFocus: boolean; visibilityState: string; activeElement: Element | null }> = {}) => ({
    hasFocus: () => over.hasFocus ?? true,
    visibilityState: over.visibilityState ?? "visible",
    activeElement: over.activeElement === undefined ? textarea : over.activeElement,
  });
  const panel = (over: Partial<{ isConnected: boolean; clientWidth: number; clientHeight: number }> = {}) => ({
    isConnected: true, clientWidth: 800, clientHeight: 600, ...over,
    contains: (n: Node | null) => n === textarea,
  });

  it("lets the terminal the user is in write the clipboard", () => {
    expect(osc52Allowed(doc(), panel(), "visible", Infinity)).toBe(true);
    expect(osc52Allowed(doc({ activeElement: null }), panel(), "visible", 100)).toBe(true);
  });

  it("keeps a terminal the user is not in from overwriting it", () => {
    expect(osc52Allowed(doc({ activeElement: null }), panel(), "visible", OSC52_USER_MS + 1)).toBe(false);
  });

  it("refuses a background window whose textarea is still the active element", () => {
    // WKWebView: another window took the keyboard; this one's xterm textarea stays connected and active.
    expect(osc52Allowed(doc({ hasFocus: false }), panel(), "visible", Infinity)).toBe(false);
    expect(osc52Allowed(doc({ hasFocus: false }), panel(), "visible", 0)).toBe(false);
    expect(osc52Allowed(doc({ visibilityState: "hidden" }), panel(), "visible", 0)).toBe(false);
  });

  it("refuses an inactive tab: connected and sized but visibility hidden, even with recent input", () => {
    // Dockview's `always` renderer keeps an inactive tab in the DOM at full size (755 × 505 in the app).
    expect(osc52Allowed(doc({ activeElement: null }), panel({ clientWidth: 755, clientHeight: 505 }), "hidden", 0)).toBe(false);
    expect(osc52Allowed(doc(), panel(), "collapse", Infinity)).toBe(false);
  });

  it("refuses a parked or hidden panel, even with recent input", () => {
    expect(osc52Allowed(doc(), panel({ isConnected: false }), "visible", 0)).toBe(false);
    expect(osc52Allowed(doc(), panel({ clientWidth: 0, clientHeight: 0 }), "visible", 0)).toBe(false);
  });
});
