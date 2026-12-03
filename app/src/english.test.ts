// The page is English only: no string literal in app/src carries Chinese text unless it is data the code matches.
// Checked on the source with the TypeScript parser, so a new Chinese string fails here.
import ts from "typescript";
import { describe, expect, it } from "vitest";

/** Han characters, CJK punctuation (「」、。) and full-width forms (（），：). */
const CJK = /[　-〿一-鿿＀-￯]/;

/** Chinese that is data, not text the page shows. An empty `texts` allows the whole file's. */
const DATA: { file: string; texts: string[]; why: string }[] = [
  { file: "attacherror.ts", texts: ["会话还未接回", "会话窗格已经改变", " 失败: "], why: "backend error wording, matched" },
  { file: "links.ts", texts: [], why: "patterns that find paths in agent output (full-width punctuation ends a path)" },
];

type Hit = { file: string; line: number; text: string };

function literalText(node: ts.Node): string | null {
  if (ts.isStringLiteral(node) || ts.isNoSubstitutionTemplateLiteral(node)) return node.text;
  if (ts.isTemplateExpression(node)) return [node.head.text, ...node.templateSpans.map((s) => s.literal.text)].join("${}");
  return null;
}

function scan(file: string, source: string): Hit[] {
  const sf = ts.createSourceFile(file, source, ts.ScriptTarget.Latest, true);
  const hits: Hit[] = [];
  const data = DATA.find((d) => d.file === file);
  const visit = (node: ts.Node): void => {
    if (ts.isRegularExpressionLiteral(node)) return; // a pattern matched against data
    const text = literalText(node);
    if (text !== null && CJK.test(text) && !(data && (data.texts.length === 0 || data.texts.includes(text)))) {
      hits.push({ file, line: sf.getLineAndCharacterOfPosition(node.getStart()).line + 1, text });
    }
    ts.forEachChild(node, visit);
  };
  visit(sf);
  return hits;
}

const sources = Object.entries(import.meta.glob<string>(["./*.ts", "!./*.test.ts", "!./*.d.ts"], { query: "?raw", import: "default", eager: true }))
  .map(([path, text]) => ({ file: path.slice(2), text }));
const report = (hits: Hit[]) => hits.map((h) => `${h.file}:${h.line} ${JSON.stringify(h.text)}`);

describe("English UI", () => {
  it("reads the page's sources", () => {
    expect(sources.map((s) => s.file)).toEqual(expect.arrayContaining(["sidebar.ts", "main.ts", "terminal.ts"]));
  });

  it("has no Chinese string in app/src outside the matched data", () => {
    expect(report(sources.flatMap((s) => scan(s.file, s.text)))).toEqual([]);
  });

  it("catches a Chinese label, also inside a template, but not comments or patterns", () => {
    const source = 'el.title = "重命名"; el.textContent = `${n}`; `x${"好"}`; /^要运行/.test(s);\n// 注释\n';
    expect(scan("x.ts", source).map((h) => h.text)).toEqual(["重命名", "好"]);
  });
});
