/** File tabs: editable Markdown and previews for text, images, PDFs, web pages, video and audio. */
import { convertFileSrc } from "@tauri-apps/api/core";
import type { GroupPanelPartInitParameters, IContentRenderer, PanelUpdateEvent, Parameters } from "dockview";
import MarkdownIt from "markdown-it";
import { docxPreview, fileRead, fileSave, pathOpen, pathReveal, previewAllow, previewRelease } from "./api";
import { CANNOT_SHOW, cannotShow, wordFormat } from "./filekind";
import { reportError } from "./store";
import { tr } from "./i18n";
import { PAGE_SANDBOX, TabGrants, markdownImageAllowed, previewUrl, type PreviewKind } from "./untrusted";

const IMAGE: Record<string, string> = {
  png: "image/png",
  jpg: "image/jpeg",
  jpeg: "image/jpeg",
  gif: "image/gif",
  webp: "image/webp",
  svg: "image/svg+xml",
};
/** Keep the DOM small; anything longer opens in the default app instead. */
const MAX_TEXT = 2 * 1024 * 1024;
const HTML = new Set(["html", "htm"]);
const MARKDOWN = new Set(["md", "markdown", "mdown"]);
// File contents run in the app's own document: raw HTML must stay escaped.
const markdown = new MarkdownIt({ html: false, linkify: true });
/**
 * Played straight from disk over the `preview:` protocol (preview.rs), which answers range requests: a 100 MB video starts at once,
 * seeks, and never goes through `file_read` (that copies the whole file over IPC and refuses anything past 30 MB).
 */
const MEDIA: Record<string, "video" | "audio"> = {
  mp4: "video",
  m4v: "video",
  mov: "video",
  webm: "video",
  mp3: "audio",
  m4a: "audio",
  aac: "audio",
  wav: "audio",
  ogg: "audio",
};
const LINE_HEIGHT = 20;

export const FILE_PREFIX = "file:";
export const isFilePanel = (id: string) => id.startsWith(FILE_PREFIX);

/** Set by the workspace: open `path` as a tab beside `fromGroup` (the terminal it was clicked in). */
let opener: ((path: string, line: number | undefined, fromGroup: unknown) => void) | null = null;
export function setFileOpener(fn: typeof opener): void {
  opener = fn;
}
export function openFile(path: string, line: number | undefined, fromGroup: unknown): void {
  opener?.(path, line, fromGroup);
}

export class FilePanel implements IContentRenderer {
  readonly element = document.createElement("div");
  private readonly body = document.createElement("div");
  private readonly urls: string[] = [];
  /** What this tab opened on the `preview:` protocol; given back when it closes. */
  private readonly grants = new TabGrants(previewAllow, previewRelease);
  private loaded = false;
  private markdownToggle: HTMLButtonElement | null = null;
  private markdownSource = false;
  private line?: number;
  private path = "";
  private editor: HTMLTextAreaElement | null = null;
  private saveButton: HTMLButtonElement | null = null;
  private reloadButton: HTMLButtonElement | null = null;
  private readonly editStatus = document.createElement("span");
  private readonly editError = document.createElement("div");
  private original = "";
  private saving = false;

  constructor() {
    this.element.className = "file-panel";
    this.body.className = "file-body";
  }

  init(params: GroupPanelPartInitParameters): void {
    const path: string = params.params?.path ?? "";
    this.path = path;
    this.line = params.params?.line;
    const head = document.createElement("div");
    head.className = "file-head";
    const where = document.createElement("div");
    where.className = "file-path";
    where.textContent = path;
    where.title = path;
    const button = (label: string, run: () => Promise<void>) => {
      const b = document.createElement("button");
      b.className = "btn";
      b.textContent = label;
      b.addEventListener("click", () => void run().catch(reportError));
      return b;
    };
    head.append(where);
    const ext = path.split(".").pop()?.toLowerCase() ?? "";
    if (MARKDOWN.has(ext)) {
      this.element.classList.add("markdown-panel");
      this.markdownSource = typeof this.line === "number";
      this.markdownToggle = button(this.markdownSource ? tr("看预览", "Preview") : tr("编辑", "Edit"), async () => {
        this.markdownSource = !this.markdownSource;
        if (!this.markdownSource && this.editor) {
          this.body.querySelector(".file-markdown")?.replaceWith(this.renderMarkdown(path, this.editor.value));
        }
        this.updateMarkdownMode();
        if (this.markdownSource) this.editor?.focus();
      });
      this.markdownToggle.disabled = true;
      this.saveButton = button(tr("保存", "Save"), () => this.saveMarkdown());
      this.saveButton.title = tr("保存文件（⌘S / Ctrl+S）", "Save file (⌘S / Ctrl+S)");
      this.saveButton.disabled = true;
      this.reloadButton = button(tr("重新载入", "Reload"), async () => {
        if (this.dirty && !window.confirm(tr("重新载入会放弃未保存的修改，继续吗？", "Reloading discards your unsaved changes. Continue?"))) return;
        localStorage.removeItem(this.draftKey);
        this.editor = null;
        this.editError.textContent = "";
        this.markdownSource = false;
        this.body.replaceChildren();
        await this.load(path);
      });
      this.reloadButton.hidden = true;
      this.editStatus.className = "file-edit-status";
      this.editStatus.setAttribute("role", "status");
      this.editError.className = "file-edit-error";
      this.editError.setAttribute("role", "alert");
      this.editError.hidden = true;
      head.append(this.markdownToggle, this.saveButton, this.reloadButton, this.editStatus);
      this.element.addEventListener("keydown", (event) => {
        if ((event.metaKey || event.ctrlKey) && event.key.toLowerCase() === "s" && !event.isComposing) {
          event.preventDefault();
          event.stopPropagation();
          void this.saveMarkdown();
        }
      });
    }
    // A web page is shown rendered; the button flips to its source, which is where a clicked line number points.
    if (HTML.has(ext)) {
      let showingSource = false;
      const toggle = button(tr("看源码", "View Source"), async () => {
        const showSource = !showingSource;
        showingSource = showSource;
        toggle.textContent = showSource ? tr("看页面", "View Page") : tr("看源码", "View Source");
        this.body.replaceChildren();
        this.loaded = false;
        if (showSource) await this.load(path, params.params?.line);
        else this.showPage(path);
      });
      head.append(toggle);
    }
    head.append(button(tr("用默认程序打开", "Open with Default App"), () => pathOpen(path)), button(tr("在 Finder 中显示", "Show in Finder"), () => pathReveal(path)));
    this.element.append(head, this.editError, this.body);
    if (HTML.has(ext)) this.showPage(path);
    else if (MEDIA[ext]) this.showMedia(path, MEDIA[ext]);
    else void this.load(path, params.params?.line);
  }

  /** Clicking the same path again, maybe with another line number. */
  update(event: PanelUpdateEvent<Parameters>): void {
    const line = event.params.line;
    if (typeof line === "number") {
      this.line = line;
      if (this.markdownToggle) {
        this.markdownSource = true;
        this.updateMarkdownMode();
      } else this.scrollTo(line);
    }
  }

  private updateMarkdownMode(): void {
    const preview = this.body.querySelector<HTMLElement>(".file-markdown");
    const source = this.editor ?? this.body.querySelector<HTMLElement>(".file-text");
    if (preview) preview.hidden = this.markdownSource;
    if (source) source.hidden = !this.markdownSource;
    if (this.markdownToggle) this.markdownToggle.textContent = this.markdownSource ? tr("看预览", "Preview") : tr("编辑", "Edit");
    this.loaded = !!source && this.markdownSource;
    this.body.scrollTop = 0;
    if (this.line) this.scrollTo(this.line);
  }

  private get draftKey(): string { return `bca.markdownDraft:${this.path}`; }
  private get dirty(): boolean {
    return !!this.editor && this.editor.value !== this.original.replace(/\r\n?/g, "\n");
  }

  private updateEditing(): void {
    if (this.saveButton) this.saveButton.disabled = !this.dirty || this.saving;
    if (this.reloadButton) {
      this.reloadButton.hidden = !this.dirty && !this.editError.textContent;
      this.reloadButton.disabled = this.saving;
    }
    this.editStatus.textContent = this.saving ? tr("保存中…", "Saving…") : this.dirty ? tr("未保存", "Unsaved") : this.editor ? tr("已保存", "Saved") : "";
    this.editError.hidden = !this.editError.textContent;
    if (!this.editor) return;
    try {
      if (this.dirty) localStorage.setItem(this.draftKey, JSON.stringify({ original: this.original, text: this.editor.value }));
      else localStorage.removeItem(this.draftKey);
    } catch (error) {
      this.editError.textContent = tr(`草稿未能暂存，请先保存文件：${String(error)}`, `Couldn't keep the draft. Save the file first: ${String(error)}`);
      this.editError.hidden = false;
    }
  }

  private async saveMarkdown(): Promise<void> {
    if (!this.editor || !this.dirty || this.saving) return;
    const text = this.original.includes("\r\n") ? this.editor.value.replace(/\n/g, "\r\n") : this.editor.value;
    this.saving = true;
    this.editError.textContent = "";
    this.updateEditing();
    try {
      await fileSave(this.path, this.original, text);
      this.original = text;
    } catch (error) {
      this.editError.textContent = String(error);
    } finally {
      this.saving = false;
      this.updateEditing();
    }
  }

  private renderMarkdown(path: string, text: string): HTMLElement {
    const article = document.createElement("article");
    article.className = "file-markdown";
    article.innerHTML = markdown.render(text);
    const base = new URL(`file://${path.split("/").map(encodeURIComponent).join("/")}`);
    article.querySelectorAll("img").forEach((img) => {
      const target = markdownUrl(img.getAttribute("src") ?? "", base);
      img.removeAttribute("src");
      if (!target) return;
      if (target.protocol !== "file:") img.src = target.href;
      else {
        const file = decodeURIComponent(target.pathname);
        if (markdownImageAllowed(file)) void this.showFile(file, "image", (url) => { img.src = url; }).catch(() => {});
      }
    });
    article.addEventListener("click", (event) => {
      const link = (event.target as Element).closest<HTMLAnchorElement>("a[href]");
      if (!link) return;
      event.preventDefault();
      const target = markdownUrl(link.getAttribute("href")!, base);
      if (target?.protocol === "file:") openFile(decodeURIComponent(target.pathname), undefined, undefined);
      else if (target?.protocol === "http:" || target?.protocol === "https:") void pathOpen(target.href).catch(reportError);
    });
    return article;
  }

  /**
   * Loaded from the file's own location (`preview:` protocol), so its relative CSS, scripts and modules come along.
   * Sandboxed without top navigation or an origin of its own (see PAGE_SANDBOX): its scripts run, but cannot read
   * other files, move the BC Agents window away, or reach the app.
   */
  private showPage(path: string): void {
    const frame = document.createElement("iframe");
    frame.className = "file-page";
    frame.sandbox.add(...PAGE_SANDBOX);
    this.body.append(frame);
    void this.showFile(path, "page", (url) => { frame.src = url; }).catch((error) => frame.replaceWith(note(String(error))));
  }

  private showMedia(path: string, kind: "video" | "audio"): void {
    const media = document.createElement(kind);
    media.className = `file-${kind}`;
    media.controls = true;
    media.preload = "metadata";
    media.addEventListener(
      "error",
      () => this.body.replaceChildren(note(tr("这个文件 BC Agents 里放不了，请用默认程序打开。", "BC Agents can't play this file. Open it with the default app."))),
      { once: true },
    );
    this.body.append(media);
    void this.showFile(path, "media", (url) => { media.src = url; }).catch((error) => media.replaceWith(note(String(error))));
  }

  private async load(path: string, line?: number): Promise<void> {
    const ext = path.split(".").pop()?.toLowerCase() ?? "";
    if (cannotShow(path)) {
      this.body.append(note(CANNOT_SHOW()));
      return;
    }
    if (wordFormat(path)) {
      const loading = note(tr("正在载入文档…", "Loading document…"));
      loading.setAttribute("role", "status");
      this.body.append(loading);
      try {
        const article = this.renderDocx(await docxPreview(path));
        if (article.textContent?.replace(/[\s\u200b-\u200f\u202a-\u202e\u2060-\u206f\ufeff\ufffc]/g, "")) {
          this.body.replaceChildren(article);
        } else {
          this.body.replaceChildren(note(tr("没有可预览的正文；图片或其他内容请用默认程序打开。", "No text to preview. Open it with the default app for images and other content.")));
        }
      } catch (error) {
        this.body.replaceChildren(note(String(error)));
      }
      return;
    }
    let bytes: Uint8Array;
    try {
      bytes = new Uint8Array(await fileRead(path));
    } catch (e) {
      this.body.append(note(String(e)));
      return;
    }
    const blobUrl = (type: string) => {
      const url = URL.createObjectURL(new Blob([bytes as BlobPart], { type }));
      this.urls.push(url);
      return url;
    };
    if (IMAGE[ext]) {
      const img = document.createElement("img");
      img.className = "file-image";
      img.src = blobUrl(IMAGE[ext]);
      this.body.append(img);
    } else if (ext === "pdf") {
      const frame = document.createElement("iframe");
      frame.className = "file-pdf";
      frame.src = blobUrl("application/pdf");
      this.body.append(frame);
    } else if (bytes.subarray(0, 8000).includes(0)) {
      this.body.append(note(CANNOT_SHOW()));
    } else {
      const text = new TextDecoder("utf-8", { ignoreBOM: true }).decode(bytes.subarray(0, MAX_TEXT));
      const pre = document.createElement("pre");
      pre.className = "file-text";
      pre.style.lineHeight = `${LINE_HEIGHT}px`;
      pre.textContent = bytes.length > MAX_TEXT ? text + tr("\n…（太长，后面没显示）", "\n… (too long, the rest is not shown)") : text;
      if (MARKDOWN.has(ext)) {
        let editable = bytes.length <= MAX_TEXT;
        if (editable) {
          try { new TextDecoder("utf-8", { fatal: true }).decode(bytes); } catch { editable = false; }
        }
        if (editable) {
          this.original = text;
          this.editor = document.createElement("textarea");
          this.editor.className = "file-text file-editor";
          this.editor.setAttribute("aria-label", tr("Markdown 源码", "Markdown source"));
          this.editor.spellcheck = false;
          this.editor.wrap = "off";
          this.editor.style.lineHeight = `${LINE_HEIGHT}px`;
          this.editor.value = text;
          try {
            const raw = localStorage.getItem(this.draftKey);
            const draft: unknown = raw ? JSON.parse(raw) : null;
            if (draft && typeof draft === "object" && "original" in draft && typeof draft.original === "string" && "text" in draft && typeof draft.text === "string") {
              this.original = draft.original;
              this.editor.value = draft.text;
              this.markdownSource = true;
            }
          } catch (error) { this.editError.textContent = tr(`草稿读取失败：${String(error)}`, `Couldn't read the draft: ${String(error)}`); }
          this.editor.addEventListener("input", () => this.updateEditing());
          this.markdownToggle!.disabled = false;
          this.body.append(this.renderMarkdown(path, this.editor.value), this.editor);
          this.updateEditing();
        } else {
          this.markdownToggle!.title = tr("内容未完整显示或不是 UTF-8，不能在此编辑", "Can't edit here: the content is cut short or not UTF-8");
          this.body.append(this.renderMarkdown(path, pre.textContent), pre);
        }
      } else this.body.append(pre);
      if (this.markdownToggle) this.updateMarkdownMode();
      else {
        this.loaded = true;
        if (line) this.scrollTo(line);
      }
    }
  }

  /** Only passive document structure and numeric table spans leave the inert template. */
  private renderDocx(html: string): HTMLElement {
    const source = document.createElement("template");
    source.innerHTML = html;
    const article = document.createElement("article");
    article.className = "file-markdown file-docx";
    const allowed = new Set(["p", "div", "span", "br", "hr", "h1", "h2", "h3", "h4", "h5", "h6", "b", "strong", "i", "em", "u", "s", "sub", "sup", "ul", "ol", "li", "blockquote", "pre", "code", "table", "thead", "tbody", "tfoot", "tr", "th", "td"]);
    const omitted = new Set(["head", "title", "script", "style", "link", "meta", "base", "iframe", "object", "embed", "form", "input", "button", "select", "textarea", "svg", "math", "template", "noscript", "img", "audio", "video"]);
    const copy = (from: Node, into: Node) => {
      for (const child of Array.from(from.childNodes)) {
        if (child.nodeType === Node.TEXT_NODE) {
          into.appendChild(document.createTextNode(child.textContent ?? ""));
          continue;
        }
        if (!(child instanceof Element)) continue;
        const tag = child.tagName.toLowerCase();
        if (omitted.has(tag)) continue;
        if (!allowed.has(tag)) {
          copy(child, into);
          continue;
        }
        const clean = document.createElement(tag);
        if (tag === "td" || tag === "th") {
          for (const name of ["rowspan", "colspan"]) {
            const value = child.getAttribute(name) ?? "";
            if (/^[1-9]\d{0,2}$/.test(value)) clean.setAttribute(name, value);
          }
        }
        copy(child, clean);
        into.appendChild(clean);
      }
    };
    copy(source.content, article);
    for (const table of Array.from(article.querySelectorAll("table"))) {
      const scroll = document.createElement("div");
      scroll.className = "file-docx-table";
      table.replaceWith(scroll);
      scroll.append(table);
    }
    return article;
  }

  private scrollTo(line: number): void {
    if (this.loaded) (this.editor ?? this.body).scrollTop = Math.max(0, (line - 4) * LINE_HEIGHT);
  }

  /** The `preview:` protocol only serves what a tab has opened, so open it first, then point the element at it. */
  private async showFile(path: string, kind: PreviewKind, show: (url: string) => void): Promise<void> {
    show(previewUrl(convertFileSrc("", "preview"), await this.grants.open(path, kind)));
  }

  dispose(): void {
    this.urls.forEach((u) => URL.revokeObjectURL(u));
    this.grants.close();
  }
}

function markdownUrl(value: string, base: URL): URL | null {
  try {
    return new URL(value, base);
  } catch {
    return null;
  }
}


function note(text: string): HTMLElement {
  const p = document.createElement("p");
  p.className = "file-note";
  p.textContent = text;
  return p;
}
