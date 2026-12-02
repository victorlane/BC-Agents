import { WINDOWS } from "./keys";
import { resourcesGet } from "./api";
import { tr } from "./i18n";
import { type AgentView, agentLabel } from "./format";
import { findAgent, getTasks, reportError } from "./store";

/** What this computer is called in the status bar. */
const MACHINE = WINDOWS ? "PC" : "Mac";

/** One live conversation's process tree (the agent plus what it started). */
export interface AgentMem {
  name: string;
  bytes: number;
  processes: number;
  cpu: number;
}

/** Mirrors `Resources` in app/src-tauri/src/resources.rs. */
export interface Resources {
  agents: AgentMem[];
  bca: { app: number; web: number; tmux: number; cpu: number };
  /** Terminals in BC Agents' tmux that no agent owns. */
  strays: { session: string; bytes: number; cpu: number }[];
  host_total: number;
  host_used_percent: number;
  /** 1 normal, 2 warning, 4 critical: the kernel's own judgement. */
  pressure: number;
  swap_used: number;
  swap_total: number;
  /** Pressure just reached warning: send the one notification (`WarnGate` in src/memory.rs). */
  warn: boolean;
}

const REFRESH_MS = 5000;

/** The low-memory notification's key in the notification path; no conversation can have this name, so a click on
 *  it opens this list instead of a conversation. */
export const MEMORY_NOTICE = "@memory";

/** Binary units, as Activity Monitor counts them: 1.5 GB, 480 MB; four-digit MB read as GB. */
export function formatBytes(bytes: number): string {
  const mb = bytes / 1024 ** 2;
  return mb >= 1000 ? `${(mb / 1024).toFixed(1)} GB` : `${Math.round(mb)} MB`;
}

/** `ps` %CPU, where 100 is one core busy; idle shows nothing so the busy ones stand out. */
export function formatCpu(cpu: number): string {
  return cpu < 1 ? "" : `${Math.round(cpu)}%`;
}

export function summary(r: Resources): string {
  const total = r.agents.reduce((s, a) => s + a.bytes, 0);
  const n = r.agents.length;
  return tr(`${n} 个对话 · ${formatBytes(total)}`, `${n} conversation${n === 1 ? "" : "s"} · ${formatBytes(total)}`);
}

/** The latest figures, for the sidebar's hover text. */
let latest: Resources | null = null;

/** "512 MB" for a live conversation, `null` when it is not measured (exited, or before the first refresh). */
export function agentMemory(name: string): string | null {
  const a = latest?.agents.find((x) => x.name === name);
  return a ? formatBytes(a.bytes) : null;
}

/** Shown next to the Mac's share at warning and critical; nothing while memory is normal. */
export function pressureWord(pressure: number): string {
  if (pressure >= 4) return tr("内存告急", "Memory critical");
  if (pressure >= 2) return tr("内存紧张", "Memory tight");
  return "";
}

export function hostHint(r: Resources): string {
  const base = tr(`本机 ${formatBytes(r.host_total)} 内存用了 ${r.host_used_percent}%`, `${r.host_used_percent}% of this Mac's ${formatBytes(r.host_total)} memory in use`);
  const swap = r.swap_total > 0 ? tr(`，交换 ${formatBytes(r.swap_used)} / ${formatBytes(r.swap_total)}`, `, swap ${formatBytes(r.swap_used)} of ${formatBytes(r.swap_total)}`) : "";
  const word = pressureWord(r.pressure);
  return word ? `${word}${tr("：", ": ")}${base}${swap}` : `${base}${swap}`;
}

type Named = (name: string) => Pick<AgentView, "name" | "label" | "title"> | undefined;

const nameOf = (find: Named, name: string): string => {
  const agent = find(name);
  return agent ? agentLabel(agent) : name;
};

/** The one notification when memory gets tight: the three biggest conversations, and where to look further (a click
 *  opens the process monitor). It promises nothing about closing: not every conversation reopens as it was. */
export function warningNotice(r: Resources, find: Named): { title: string; body: string } {
  const top = r.agents.slice(0, 3).map((a) => `${nameOf(find, a.name)} ${formatBytes(a.bytes)}`).join(tr("、", ", "));
  const title = r.pressure >= 4 ? tr(`${MACHINE} 内存告急`, `${MACHINE} memory is critical`) : tr(`${MACHINE} 内存紧张`, `${MACHINE} memory is getting tight`);
  const body = top
    ? tr(`最占内存：${top}。点这条通知打开进程监控，看每个对话占多少。`, `Biggest: ${top}. Click to open Process Monitor and see what each conversation uses.`)
    : tr("点这条通知打开进程监控，看每个对话占多少。", "Click to open Process Monitor and see what each conversation uses.");
  return { title, body };
}

/** Every fetch of the figures goes through here, so the one low-memory warning the backend hands out (`warn`) is
 *  always delivered, whichever fetch sees it first. */
export class ResourceFeed {
  latest: Resources | null = null;

  constructor(
    private readonly fetch: () => Promise<Resources>,
    private readonly update: (r: Resources) => void,
    private readonly notify: (title: string, body: string) => void,
    private readonly find: Named,
  ) {}

  async refresh(): Promise<void> {
    const r = await this.fetch();
    this.latest = r;
    if (r.warn) {
      const n = warningNotice(r, this.find);
      this.notify(n.title, n.body);
    }
    this.update(r);
  }
}

export interface MemoryActions {
  focusAgent(taskId: string, name: string): void;
  openAgent(name: string): void;
  /** Sends the low-memory notification. */
  notify(title: string, body: string): void;
}

/** At the window's lower right: how many agents are open and the memory they take; the machine's share on the right,
 *  amber or red when the kernel says memory is tight. A click lists each agent, biggest first, with its CPU; a
 *  click on an agent opens it. BC Agents' own share is split like Orca's (app, page, tmux), and terminals no agent
 *  owns are listed in amber so their memory is not hidden . */
export class MemoryBar {
  readonly element = document.createElement("div");
  private readonly line = document.createElement("button");
  private readonly list = document.createElement("div");
  private last: Resources | null = null;
  private unfolded = false;
  private readonly feed: ResourceFeed;

  constructor(private readonly actions: MemoryActions) {
    this.element.className = "membar";
    this.line.className = "membar-line";
    this.list.className = "membar-list";
    this.list.id = "process-monitor";
    this.line.setAttribute("aria-controls", this.list.id);
    this.element.append(this.list, this.line);
    this.element.hidden = true;
    this.line.title = tr("每个对话占的内存（和活动监视器的「内存」一列同一个数），点一下看明细", "Memory per conversation (the same number as Activity Monitor's Memory column). Click for details");
    this.line.addEventListener("click", () => {
      this.unfolded = !this.unfolded;
      this.render();
    });
    window.addEventListener("pointerdown", (e) => {
      if (this.unfolded && !this.element.contains(e.target as Node)) {
        this.unfolded = false;
        this.render();
      }
    });
    window.addEventListener("keydown", (e) => {
      if (e.key === "Escape" && this.unfolded) {
        this.unfolded = false;
        this.render();
        this.line.focus();
      }
    });
    this.feed = new ResourceFeed(resourcesGet, (r) => {
      this.last = r;
      latest = r;
      this.render();
    }, (title, body) => this.actions.notify(title, body), findAgent);
    const refresh = () => void this.feed.refresh().catch(reportError);
    refresh();
    window.setInterval(refresh, REFRESH_MS);
  }

  /** Opens the list, as a click on the low-memory notification does. */
  unfold(): void {
    this.unfolded = true;
    this.render();
  }

  private open(name: string): void {
    this.unfolded = false;
    this.render();
    const task = getTasks().find((t) => t.agents.includes(name));
    if (task) this.actions.focusAgent(task.id, name);
    else this.actions.openAgent(name);
  }

  private render(): void {
    const r = this.last;
    if (!r) return;
    this.element.hidden = false;
    const host = document.createElement("span");
    host.className = `membar-host${r.pressure >= 4 ? " critical" : r.pressure >= 2 ? " tight" : ""}`;
    const word = pressureWord(r.pressure);
    host.textContent = word ? `${word} ${r.host_used_percent}%` : tr(`本机 ${r.host_used_percent}%`, `${MACHINE} ${r.host_used_percent}%`);
    host.title = hostHint(r);
    const text = document.createElement("span");
    text.className = "membar-text";
    text.textContent = summary(r);
    if (r.strays.length) {
      const stray = document.createElement("span");
      stray.className = "membar-stray-count";
      stray.textContent = tr(` · 无主 ${r.strays.length}`, ` · ${r.strays.length} orphaned`);
      text.append(stray);
    }
    const icon = document.createElement("span");
    icon.innerHTML = '<svg width="15" height="15" viewBox="0 0 15 15" fill="none" stroke="currentColor" stroke-width="1.3" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M1 8h3l2-5 3 9 2-4h3"/></svg>';
    this.line.replaceChildren(icon, text, host);
    this.line.setAttribute("aria-label", tr(`进程监控，${summary(r)}，本机内存 ${r.host_used_percent}%`, `Process Monitor, ${summary(r)}, Mac memory ${r.host_used_percent}%`));
    this.line.setAttribute("aria-expanded", String(this.unfolded));
    this.list.hidden = !this.unfolded;
    if (!this.unfolded) return;
    const row = (name: string, bytes: number, cpu: number, hint: string, cls = "") => {
      const e = document.createElement("div");
      e.className = `membar-row ${cls}`.trim();
      const n = document.createElement("span");
      n.className = "membar-name";
      n.textContent = name;
      const c = document.createElement("span");
      c.className = "membar-cpu";
      c.textContent = formatCpu(cpu);
      const b = document.createElement("span");
      b.className = "membar-bytes";
      b.textContent = formatBytes(bytes);
      e.append(n, c, b);
      e.title = hint;
      return e;
    };
    const head = row("", 0, 0, tr("CPU：100% 是一个核满负荷；内存：和活动监视器同一个数", "CPU: 100% is one core fully busy. Memory: the same number as Activity Monitor"), "membar-head");
    head.children[1].textContent = "CPU";
    head.children[2].textContent = tr("内存", "Memory");
    const agents = r.agents.map((a) => {
      const agent = findAgent(a.name);
      const e = row(agent ? agentLabel(agent) : a.name, a.bytes, a.cpu, tr(`${a.name}，${a.processes} 个进程（它自己和它开的工具、子进程）。点一下打开`, `${a.name}, ${a.processes} process${a.processes === 1 ? "" : "es"} (itself plus the tools and subprocesses it started). Click to open`), "membar-agent");
      e.addEventListener("click", () => this.open(a.name));
      e.tabIndex = 0;
      e.setAttribute("role", "button");
      e.addEventListener("keydown", (event) => {
        if (event.key === "Enter" || event.key === " ") {
          event.preventDefault();
          this.open(a.name);
        }
      });
      return e;
    });
    const strays = r.strays.map((s) =>
      row(tr(`无主终端 ${s.session}`, `Orphaned terminal ${s.session}`), s.bytes, s.cpu, tr("BC Agents 的 tmux 里有这个终端，但没有哪个对话认领它。确认没用的话可以在终端里关掉", "This terminal is in BC Agents' tmux, but no conversation claims it. If it's unused, you can close it in a terminal"), "membar-stray"),
    );
    const s = r.bca;
    const bca = [
      row(tr("BC Agents 自己", "BC Agents itself"), s.app + s.web + s.tmux, s.cpu, tr("应用、它的网页进程和托管对话的 tmux 加起来", "The app, its web processes and the tmux that hosts conversations, combined")),
      row(tr("程序", "App"), s.app, 0, tr("BC Agents 主进程", "BC Agents main process"), "membar-sub"),
      row(tr("页面", "Pages"), s.web, 0, tr("WebKit 替 BC Agents 跑页面、图形和网络的几个进程", "WebKit processes running BC Agents' pages, graphics and networking"), "membar-sub"),
      row("tmux", s.tmux, 0, tr("托管所有对话终端的 tmux 服务", "The tmux server hosting all conversation terminals"), "membar-sub"),
    ];
    this.list.replaceChildren(head, ...agents, ...strays, ...bca);
  }
}
