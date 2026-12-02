import { afterEach, describe, expect, it } from "vitest";
import { setChinese } from "./i18n";
import { notesFor, parseInline, parseNotes, progressText, renderNotes } from "./update";

afterEach(() => setChinese(true));

describe("notesFor", () => {
  const body = "下载包包含：\n- 应用内更新\n\n---\n\nThe download includes:\n- In-app updates";
  it("gives each language its half of bilingual release notes", () => {
    expect(notesFor(body, true)).toBe("下载包包含：\n- 应用内更新");
    expect(notesFor(body, false)).toBe("The download includes:\n- In-app updates");
  });
  it("shows notes without a divider as they are", () => {
    expect(notesFor("Only one language", true)).toBe("Only one language");
    expect(notesFor(null, false)).toBe("");
  });
});

describe("progressText", () => {
  it("shows a percentage when the size is known, in the system language", () => {
    setChinese(true);
    expect(progressText({ phase: "download", downloaded: 5242880, total: 20971520 })).toBe("正在下载 25%（5.0 / 20.0 MB）");
    setChinese(false);
    expect(progressText({ phase: "download", downloaded: 1048576, total: null })).toBe("Downloading 1.0 MB");
    expect(progressText({ phase: "restart" })).toBe("Restarting…");
  });
});

describe("release notes", () => {
  const notes = "BC Agents now **updates itself**.\nRestart when asked.\n\n- Run `bca doctor`\n  to check\n- <b>not html</b>\n\n## Fixes\nDone.";
  it("keeps paragraphs, bullets, code and bold apart", () => {
    expect(parseNotes(notes)).toEqual([
      { kind: "p", spans: [{ kind: "text", text: "BC Agents now " }, { kind: "bold", text: "updates itself" }, { kind: "text", text: ". Restart when asked." }] },
      { kind: "ul", items: [
        [{ kind: "text", text: "Run " }, { kind: "code", text: "bca doctor" }, { kind: "text", text: " to check" }],
        [{ kind: "text", text: "<b>not html</b>" }],
      ] },
      { kind: "p", spans: [{ kind: "bold", text: "Fixes" }] },
      { kind: "p", spans: [{ kind: "text", text: "Done." }] },
    ]);
    expect(parseNotes("应用内\n更新")).toEqual([{ kind: "p", spans: [{ kind: "text", text: "应用内更新" }] }]);
    expect(parseInline("a ` b ** c")).toEqual([{ kind: "text", text: "a ` b ** c" }]);
  });

  it("builds elements with textContent, so markup in the notes stays text", () => {
    type Node = { tag: string; className: string; textContent: string; children: Node[]; append(n: Node): void };
    const make = (tag: string): Node => ({ tag, className: "", textContent: "", children: [], append(n) { this.children.push(n); } });
    const box = renderNotes(notes, { createElement: make } as unknown as Document) as unknown as Node;
    const shape = (n: Node): unknown => (n.children.length ? [n.tag, ...n.children.map(shape)] : [n.tag, n.textContent]);
    expect(box.className).toBe("update-notes");
    expect(box.children.map((n) => n.tag)).toEqual(["p", "ul", "p", "p"]);
    expect(shape(box.children[0])).toEqual(["p", ["span", "BC Agents now "], ["strong", "updates itself"], ["span", ". Restart when asked."]]);
    expect(shape(box.children[1])).toEqual(["ul", ["li", ["span", "Run "], ["code", "bca doctor"], ["span", " to check"]], ["li", ["span", "<b>not html</b>"]]]);
  });
});
