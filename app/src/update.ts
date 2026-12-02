/** Updating BC Agents from inside the app: a quiet check soon after launch (at most once a day, `update_check: false`
 *  in settings.json turns it off) and 「检查更新…」 in the BC Agents menu. Text follows the system language (i18n.ts). */
import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import { isChinese, tr } from "./i18n";

export interface UpdateCheck {
  status: "available" | "latest" | "skipped" | "unsupported";
  current: string;
  version: string | null;
  notes: string | null;
  date: string | null;
  message: string | null;
}

type Progress = { phase: "download"; downloaded: number; total: number | null } | { phase: "install" } | { phase: "restart" };

const LAUNCH_DELAY_MS = 20_000;

/** Release notes are written Chinese first, then English after a `---` line; each language gets its half. */
export function notesFor(notes: string | null, zh: boolean): string {
  if (!notes) return "";
  const parts = notes.split(/\r?\n-{3,}\r?\n/);
  const text = parts.length > 1 ? (zh ? parts[0] : parts.slice(1).join("\n")) : notes;
  return text.trim();
}

/** A run of text inside a note line: plain, `code` or **bold**. */
export type Inline = { kind: "text" | "code" | "bold"; text: string };
/** A paragraph or a "- " bullet list: the only structure release notes get. */
export type NoteBlock = { kind: "p"; spans: Inline[] } | { kind: "ul"; items: Inline[][] };

export function parseInline(line: string): Inline[] {
  const spans: Inline[] = [];
  for (const part of line.split(/(`[^`\n]+`|\*\*[^*\n]+\*\*)/)) {
    if (!part) continue;
    if (part.length > 2 && part.startsWith("`") && part.endsWith("`")) spans.push({ kind: "code", text: part.slice(1, -1) });
    else if (part.length > 4 && part.startsWith("**") && part.endsWith("**")) spans.push({ kind: "bold", text: part.slice(2, -2) });
    else spans.push({ kind: "text", text: part });
  }
  return spans;
}

/** Wrapped lines join with a space, except between two Chinese characters. */
const joinLine = (a: string, b: string): string => (/[\u3000-\u9fff\uff00-\uffef]$/.test(a) && /^[\u3000-\u9fff\uff00-\uffef]/.test(b) ? a + b : `${a} ${b}`);

/** Blank lines separate paragraphs; "- " (or "* ") lines make a list, an indented line continues the item above.
 *  A "#" heading becomes a bold paragraph. */
export function parseNotes(text: string): NoteBlock[] {
  const blocks: NoteBlock[] = [];
  let para: string[] = [];
  let items: string[] | null = null;
  const flush = () => {
    if (para.length) blocks.push({ kind: "p", spans: parseInline(para.reduce(joinLine)) });
    if (items) blocks.push({ kind: "ul", items: items.map(parseInline) });
    para = [];
    items = null;
  };
  for (const raw of text.split(/\r?\n/)) {
    const line = raw.trim();
    const bullet = /^[-*]\s+(.*)$/.exec(line);
    if (!line) flush();
    else if (bullet) {
      if (para.length) flush();
      (items ??= []).push(bullet[1]);
    } else if (/^#{1,6}\s/.test(line)) {
      flush();
      blocks.push({ kind: "p", spans: [{ kind: "bold", text: line.replace(/^#+\s+/, "") }] });
    } else if (items && /^\s/.test(raw)) items[items.length - 1] = joinLine(items[items.length - 1], line);
    else {
      if (items) flush();
      para.push(line);
    }
  }
  flush();
  return blocks;
}

/** Release notes come from the release feed: built as elements with textContent, never as HTML. */
export function renderNotes(text: string, doc: Pick<Document, "createElement"> = document): HTMLElement {
  const box = doc.createElement("div");
  box.className = "update-notes";
  const fill = (parent: HTMLElement, spans: Inline[]) => {
    for (const s of spans) {
      const node = doc.createElement(s.kind === "code" ? "code" : s.kind === "bold" ? "strong" : "span");
      node.textContent = s.text;
      parent.append(node);
    }
  };
  for (const block of parseNotes(text)) {
    if (block.kind === "p") {
      const p = doc.createElement("p");
      fill(p, block.spans);
      box.append(p);
    } else {
      const ul = doc.createElement("ul");
      for (const item of block.items) {
        const li = doc.createElement("li");
        fill(li, item);
        ul.append(li);
      }
      box.append(ul);
    }
  }
  return box;
}

export function progressText(p: Progress): string {

  if (p.phase === "install") return tr("正在安装…", "Installing…");
  if (p.phase === "restart") return tr("正在重启…", "Restarting…");
  const mb = (n: number) => (n / 1048576).toFixed(1);
  if (p.total) return tr(`正在下载 ${Math.floor((p.downloaded / p.total) * 100)}%（${mb(p.downloaded)} / ${mb(p.total)} MB）`,
    `Downloading ${Math.floor((p.downloaded / p.total) * 100)}% (${mb(p.downloaded)} / ${mb(p.total)} MB)`);
  return tr(`正在下载 ${mb(p.downloaded)} MB`, `Downloading ${mb(p.downloaded)} MB`);
}

let card: HTMLElement | null = null;
let installing = false;
let availableVersion: string | null = null;
let entry: HTMLButtonElement | null = null;

/** Keep the same card and its live progress listener when it is tucked into the toolbar. */
function setCardOpen(open: boolean, moveFocus = true): void {
  if (!card) return;
  card.hidden = !open;
  paintEntry();
  if (moveFocus) {
    const target = open ? card.querySelector<HTMLButtonElement>(".update-collapse") : entry;
    target?.focus({ preventScroll: true });
  }
}

function button(label: string, primary: boolean, run: () => void): HTMLButtonElement {
  const b = document.createElement("button");
  b.className = primary ? "btn primary" : "btn";
  b.textContent = label;
  b.addEventListener("click", run);
  return b;
}

function showCard(heading: string, fill: (body: HTMLElement) => void): void {
  card?.remove();
  card = document.createElement("div");
  card.className = "update-card";
  card.id = "update-card";
  card.setAttribute("role", "dialog");
  card.setAttribute("aria-labelledby", "update-card-title");
  card.setAttribute("aria-live", "polite");
  const head = document.createElement("div");
  head.className = "update-head";
  const title = document.createElement("strong");
  title.className = "update-title";
  title.id = "update-card-title";
  title.textContent = heading;
  const collapse = button(tr("收起", "Minimize"), false, () => setCardOpen(false));
  collapse.classList.add("update-collapse");
  collapse.title = tr("收起到左侧工具栏", "Minimize to the left toolbar");
  head.append(title, collapse);
  card.append(head);
  card.addEventListener("keydown", (event) => {
    if (event.key === "Escape") {
      event.stopPropagation();
      setCardOpen(false);
    }
  });
  fill(card);
  document.body.append(card);
  paintEntry();
}

function showMessage(text: string): void {
  availableVersion = null;
  showCard(tr("BC Agents 更新", "BC Agents Updates"), (body) => {
    const p = document.createElement("p");
    p.className = "update-message";
    p.textContent = text;
    const row = document.createElement("div");
    row.className = "update-actions";
    row.append(button(tr("好", "OK"), true, () => {
      body.remove();
      card = null;
      paintEntry();
      entry?.focus({ preventScroll: true });
    }));
    body.append(p, row);
  });
}

function showAvailable(check: UpdateCheck): void {
  availableVersion = check.version;
  showCard(tr(`BC Agents ${check.version} 可以更新了`, `BC Agents ${check.version} is available`), (body) => {
    const sub = document.createElement("div");
    sub.className = "update-sub";
    sub.textContent = tr(`现在是 ${check.current}`, `You have ${check.current}`) + (check.date ? ` · ${check.date}` : "");
    body.append(sub);
    const notes = notesFor(check.notes, isChinese());
    if (notes) body.append(renderNotes(notes));
    const safe = document.createElement("p");
    safe.className = "update-hint";
    safe.textContent = tr("更新时 BC Agents 会重启。Agent 对话在 tmux 里继续运行，重启后照常接上，不会中断。",
      "BC Agents restarts to update. Agent conversations keep running in tmux and reconnect after the restart.");
    const status = document.createElement("p");
    status.className = "update-status";
    status.hidden = true;
    const bar = document.createElement("progress");
    bar.className = "update-progress";
    bar.hidden = true;
    const row = document.createElement("div");
    row.className = "update-actions";
    const go = button(tr("更新并重启", "Update and Restart"), true, () => void install());
    row.append(go);
    body.append(safe, bar, status, row);

    const install = async () => {
      installing = true;
      paintEntry();
      row.hidden = true;
      status.hidden = bar.hidden = false;
      status.classList.remove("error");
      status.textContent = tr("正在连接…", "Connecting…");
      let stop: UnlistenFn | undefined;
      try {
        stop = await listen<Progress>("update-progress", ({ payload }) => {
          status.textContent = progressText(payload);
          if (payload.phase === "download" && payload.total) bar.value = payload.downloaded / payload.total;
          else bar.removeAttribute("value");
        });
        await invoke("update_install");
      } catch (error) {
        installing = false;
        setCardOpen(true, false);
        row.hidden = false;
        bar.hidden = true;
        status.classList.add("error");
        status.textContent = tr(`更新没有完成：${String(error)}。BC Agents 还是原来的版本，可以再试一次。`,
          `The update did not finish: ${String(error)}. BC Agents is unchanged; you can try again.`);
        go.textContent = tr("再试一次", "Try Again");
      } finally {
        stop?.();
      }
    };
  });
}

async function check(manual: boolean): Promise<void> {
  if (installing || (!manual && card)) {
    if (manual) setCardOpen(true);
    return;
  }
  const previous = card;
  const wasOpen = previous && !previous.hidden;
  // A late check must not replace a card the user has already opened, minimized or started downloading.
  const superseded = () => card !== previous || installing || (wasOpen && previous.hidden);
  let result: UpdateCheck | null;
  try {
    result = await invoke<UpdateCheck | null>("update_check", { manual });
  } catch (error) {
    if (!manual) console.warn("update check:", error);
    else if (!superseded()) showMessage(String(error));
    return;
  }
  if (!result || superseded()) return;
  if (result.status === "available") showAvailable(result);
  else if (manual && result.status === "latest")
    showMessage(tr(`BC Agents ${result.current} 已是最新版本。`, `BC Agents ${result.current} is up to date.`));
  else if (manual && result.message) showMessage(result.message);
  if (manual && card !== previous) setCardOpen(true);
}

function paintEntry(): void {
  if (!entry) return;
  const open = !!card && !card.hidden;
  entry.classList.toggle("available", availableVersion !== null || installing);
  entry.setAttribute("aria-expanded", String(open));
  if (card) entry.setAttribute("aria-controls", card.id);
  else entry.removeAttribute("aria-controls");
  if (open) entry.title = tr("收起更新卡", "Minimize update card");
  else if (installing) entry.title = tr("查看更新进度", "Show update progress");
  else if (availableVersion) entry.title = tr(`BC Agents ${availableVersion} 可以更新了`, `BC Agents ${availableVersion} is available`);
  else if (card) entry.title = tr("显示更新信息", "Show update information");
  else entry.title = tr("检查更新…", "Check for Updates…");
  entry.setAttribute("aria-label", entry.title);
}

/** The toolbar entry toggles the same card, or starts a check when there is no card yet. */
export function updateButton(): HTMLButtonElement {
  entry = document.createElement("button");
  entry.className = "icon-btn update-button";
  entry.setAttribute("aria-haspopup", "dialog");
  entry.innerHTML = '<svg width="18" height="18" viewBox="0 0 18 18" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M9 2.5v8.5M5.5 7.5 9 11l3.5-3.5M3 12.5v1a2 2 0 0 0 2 2h8a2 2 0 0 0 2-2v-1"/></svg>';
  paintEntry();
  entry.addEventListener("click", () => {
    if (card) setCardOpen(card.hidden);
    else checkForUpdates();
  });
  return entry;
}

/** The menu item: always asks, and says so when there is nothing new or the check failed. */
export function checkForUpdates(): void {
  void check(true);
}

/** Once after launch; failures stay quiet (the menu item reports them). The Computer Use helper inside this app
 *  replaces an installed older one; `notice` gets a message when that should have happened and could not, and once
 *  when the helper moved to the Developer ID signature (macOS then asks for its permissions again). */
export function startUpdateChecks(notice: (text: string) => void): void {
  void invoke<string | null>("computer_helper_sync").then((why) => why && notice(why)).catch(() => {});
  window.setTimeout(() => void check(false), LAUNCH_DELAY_MS);
}
