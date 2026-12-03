import { Terminal } from "@xterm/xterm";
import { FitAddon } from "@xterm/addon-fit";
import { RemoteChannel, parsePairLink, type Credential, type RelayTarget, type TerminalSocket } from "../remote/channel";
import { remoteMacsLoad, remoteMacsSave, remoteMacsForget, type RemoteMac } from "./api";
import { pairingName } from "./remotenames";
import { present, closeNewPopover } from "./newpopover";
import { specOf } from "./models";
import { markFor, vendorIcon } from "./vendoricons";
import { remoteAgents, remoteTaskGroups, remoteStatus, type RemoteAgent as Agent } from "./remoteagents";

const button = (text: string) => Object.assign(document.createElement("button"), {type: "button", className: "btn", textContent: text});
let active: RemoteView | null = null;

class RemoteView {
  private root = document.createElement("section");
  private connection = document.createElement("span");
  private rows = document.createElement("div");
  private search = document.createElement("input");
  private count = document.createElement("span");
  private agents: Agent[] = [];
  private collapsedTasks = new Set<string>();
  private searchCollapsedTasks = new Set<string>();
  private renderedQuery = "";
  private title = document.createElement("strong");
  private location = document.createElement("span");
  private empty = document.createElement("div");
  private emptyTitle = document.createElement("strong");
  private emptyText = document.createElement("p");
  private screen = document.createElement("div");
  private notice = document.createElement("p");
  private reply = document.createElement("textarea");
  private send = button("Send");
  private keys: HTMLButtonElement[] = [];
  private term = new Terminal({cols: 100, rows: 24, fontFamily: '"Maple Mono NF CN", Menlo, "Cascadia Mono", "Cascadia Code", Consolas, monospace', fontSize: 14, lineHeight: 1.1, screenReaderMode: true, scrollback: 5000, theme: {background: "#171d20", foreground: "#e5e8e5"}});
  private fit = new FitAddon();
  private channel: RemoteChannel;
  private socket: TerminalSocket | null = null;
  private selected: Agent | null = null;
  private observer: ResizeObserver;
  private ready = false;
  private disposed = false;
  private stopped = false;
  private ended = false;
  private listBusy = false;
  private next = 0;
  private pending: {id: number; text: string} | null = null;
  private reconnectTimer = 0;
  private ackTimer = 0;
  private listTimer = 0;
  private newSession = button("New Conversation");
  private createForm = document.createElement("form");
  private project = document.createElement("select");
  private kind = document.createElement("select");
  private createButton = button("Create and Open");
  private createNotice = document.createElement("p");
  private versionNotice = document.createElement("p");
  private creating = false;
  private catalogBusy = false;
  private local = Array.from(document.querySelectorAll<HTMLElement>(".app-body, .statusbar, .side-toggle"), element => ({element, inert: element.inert}));

  constructor(private name: string, target: RelayTarget, credential: Credential, temporary: boolean, private online: (value: boolean) => void, private anchor: HTMLElement) {
    this.root.className = "remote-control-workspace";
    this.root.id = "remote-control-workspace";
    this.local.forEach(({element}) => {element.inert = true;});
    this.anchor.setAttribute("aria-controls", this.root.id); this.anchor.setAttribute("aria-expanded", "true");
    this.root.setAttribute("role", "region"); this.root.setAttribute("aria-label", "Remote Mac");
    const head = document.createElement("header"); head.className = "remote-control-head";
    const actions = document.createElement("div"); actions.className = "remote-control-actions";
    const minimize = button("Collapse, Use This Mac"); minimize.onclick = () => this.minimize();
    const back = button("Disconnect"); back.setAttribute("aria-label", "Disconnect and return to this Mac"); back.classList.add("remote-control-disconnect"); back.onclick = () => this.close();
    actions.append(minimize, back);
    const host = document.createElement("div"); host.className = "remote-control-host-name";
    host.append(Object.assign(document.createElement("strong"), {textContent: `Remote Mac: ${name}`}), this.connection);
    head.append(host, actions);
    this.connection.className = "remote-control-connection"; this.connection.setAttribute("aria-live", "polite");
    const body = document.createElement("div"); body.className = "remote-control-body";
    const side = document.createElement("nav"); side.className = "remote-control-sessions"; side.setAttribute("aria-label", "Remote tasks and conversations");
    const listHead = document.createElement("div"); listHead.className = "remote-control-list-head";
    this.count.className = "remote-control-count"; this.count.textContent = "…";
    const refresh = button("Refresh"); refresh.setAttribute("aria-label", "Refresh conversations"); refresh.onclick = () => void this.refresh();
    listHead.append(Object.assign(document.createElement("strong"), {textContent: "Remote Tasks"}), this.count, refresh);
    this.search.type = "search"; this.search.className = "remote-control-search"; this.search.placeholder = "Search tasks or conversations";
    this.search.setAttribute("aria-label", "Search remote tasks or conversations"); this.search.oninput = () => this.renderRows();
    this.rows.className = "remote-control-rows";
    this.newSession.onclick = () => void this.showCreate();
    this.createForm.className = "remote-control-create remote-form"; this.createForm.hidden = true;
    this.project.setAttribute("aria-label", "Remote project"); this.kind.setAttribute("aria-label", "Remote agent");
    const field = (label: string, select: HTMLSelectElement) => {
      const row = document.createElement("label"); row.append(Object.assign(document.createElement("span"), {textContent: label}));
      const wrap = document.createElement("span"); wrap.className = "select-wrap"; select.className = "pick-select"; wrap.append(select); row.append(wrap); return row;
    };
    this.createButton.type = "submit";
    const cancel = button("Cancel"); cancel.onclick = () => {this.createForm.hidden = true;};
    this.createNotice.className = "remote-error"; this.createNotice.hidden = true; this.createNotice.setAttribute("role", "alert");
    this.versionNotice.className = "remote-note"; this.versionNotice.hidden = true; this.versionNotice.textContent = "The remote BC Agents is out of date. Update it to create conversations.";
    this.createForm.append(field("Project", this.project), field("Agent", this.kind), this.createButton, cancel, this.createNotice);
    this.createForm.onsubmit = event => {event.preventDefault(); void this.createSession();};
    this.project.onchange = () => {this.project.title = this.project.value; this.controls();};
    this.kind.onchange = () => this.controls();
    side.append(this.newSession, this.createForm, this.versionNotice, listHead, this.search, this.rows);
    const pane = document.createElement("div"); pane.className = "remote-control-pane";
    this.title.className = "remote-control-title"; this.title.textContent = "Choose a Remote Conversation";
    const paneHead = document.createElement("div"); paneHead.className = "remote-control-pane-head";
    this.location.className = "remote-control-location"; this.location.hidden = true; paneHead.append(this.title, this.location);
    const viewport = document.createElement("div"); viewport.className = "remote-control-viewport";
    this.screen.className = "remote-control-terminal";
    this.empty.className = "remote-control-empty"; this.emptyTitle.textContent = "Choose a remote conversation";
    this.emptyText.textContent = "Open a conversation on the left, or search by name.";
    this.empty.append(this.emptyTitle, this.emptyText);
    viewport.append(this.screen, this.empty);
    this.notice.className = "remote-error"; this.notice.hidden = true; this.notice.setAttribute("role", "alert");
    const keys = document.createElement("div"); keys.className = "remote-control-keys";
    for (const [label, data] of [["Esc", "\x1b"], ["Tab", "\t"], ["↑", "\x1b[A"], ["↓", "\x1b[B"], ["Enter", "\r"], ["Ctrl+C", "\x03"]]) {
      const key = button(label); key.onclick = () => this.write(data); keys.append(key); this.keys.push(key);
    }
    const form = document.createElement("form"); form.className = "remote-control-reply";
    const tools = document.createElement("div"); tools.className = "remote-control-tools";
    tools.append(keys, Object.assign(document.createElement("span"), {className: "remote-control-send-hint", textContent: "⌘ Enter to send"}));
    this.reply.setAttribute("aria-label", "Reply to remote conversation"); this.reply.placeholder = "Reply to remote conversation"; this.reply.oninput = () => this.controls(); this.send.type = "submit";
    this.send.classList.add("primary"); form.append(tools, this.reply, this.send); form.onsubmit = e => {e.preventDefault(); this.submit();};
    this.reply.onkeydown = e => { if (e.key === "Enter" && (e.metaKey || e.ctrlKey) && !e.isComposing) {e.preventDefault(); this.submit();} };
    pane.append(paneHead, viewport, this.notice, form); body.append(side, pane); this.root.append(head, body);
    document.getElementById("app")!.append(this.root);
    this.term.loadAddon(this.fit); this.term.open(this.screen); this.term.onData(data => this.write(data));
    this.observer = new ResizeObserver(() => this.resize()); this.observer.observe(this.screen);
    this.channel = new RemoteChannel(target, credential, temporary, {
      save: value => remoteMacsSave({name, ...target, credential: {id: value.id, key: value.key}}),
      remove: () => remoteMacsForget(target.relay, target.host),
    }, (text, reset) => {
      if (this.disposed) return;
      this.connection.textContent = text || "Connected to remote Mac";
      this.root.dataset.connected = String(!text);
      this.online(!text);
      this.versionNotice.hidden = !!text || this.channel.supportsSessionCreate;
      this.controls();
      if (reset) {this.stopped = true; this.ready = false; this.cancelPending(); this.noticeText(text); this.controls();}
    }, "BC Agents Controller");
    this.controls(); void this.refresh(); this.listTimer = window.setInterval(() => void this.refresh(), 5000);
  }

  private noticeText(text: string) { this.notice.textContent = text; this.notice.hidden = !text; }
  private controls() {
    this.send.disabled = !this.ready || !!this.pending || !this.reply.value.trim();
    this.keys.forEach(key => {key.disabled = !this.ready || !!this.pending;});
    const canCreate = this.channel?.authorized && this.channel.supportsSessionCreate && !this.stopped;
    this.newSession.disabled = !canCreate || this.creating || this.catalogBusy;
    this.createButton.disabled = !canCreate || this.creating || this.catalogBusy || !!this.pending || !this.project.value || !this.kind.value;
    this.project.disabled = this.kind.disabled = this.creating || this.catalogBusy;
  }
  private creationText(text: string) {this.createNotice.textContent = text; this.createNotice.hidden = !text;}
  private async showCreate() {
    this.createForm.hidden = false; this.creationText(""); this.catalogBusy = true; this.controls();
    this.project.replaceChildren(); this.kind.replaceChildren();
    try {
      const catalog = await this.channel.catalog();
      if (this.disposed) return;
      this.project.replaceChildren(...catalog.projects.map(p => new Option(`${p.name} — ${p.path}`, p.path)));
      this.project.title = this.project.value;
      this.kind.replaceChildren(...catalog.agents.filter(a => a.installed).map(a => new Option(a.name, a.kind)));
      if (!catalog.projects.length) this.creationText("The remote has no projects yet. Open a project in the remote BC Agents first.");
      else if (!this.kind.options.length) this.creationText("Claude or Codex isn't installed on the remote. Install one first.");
    } catch (error) {if (!this.disposed) this.creationText(error instanceof Error ? error.message : String(error));}
    finally {this.catalogBusy = false; this.controls();}
  }
  private async createSession() {
    if (this.createButton.disabled) return;
    if (this.reply.value && !confirm("Creating and opening a remote conversation clears your unsent reply. Continue?")) return;
    this.creating = true; this.creationText(""); this.controls();
    let created = false;
    try {
      const name = await this.channel.create(this.project.value, this.kind.value);
      created = true;
      if (this.disposed) return;
      const values = remoteAgents(await this.channel.list());
      if (this.disposed) return;
      this.renderRows(values);
      const agent = values.find(a => a.name === name);
      if (!agent) {this.creationText("Conversation created. Refresh the list to open it."); return;}
      this.open(agent, true); this.createForm.hidden = true;
    } catch (error) {if (!this.disposed) this.creationText(created ? "Conversation created. Once the connection is back, refresh the list to open it." : error instanceof Error ? error.message : String(error));}
    finally {this.creating = false; this.controls();}
  }
  private cancelPending() {
    if (this.pending) this.noticeText("Delivery not confirmed. Check the remote terminal before sending again.");
    this.pending = null; clearTimeout(this.ackTimer); this.controls();
  }
  private resize() {
    if (!this.root.isConnected || this.screen.clientHeight < 50) return;
    this.fit.fit();
    this.term.refresh(0, this.term.rows - 1);
    if (this.ready) this.socket?.send(JSON.stringify({type: "resize", cols: this.term.cols, rows: this.term.rows}));
  }
  private write(data: string) {
    if (this.ready && !this.pending) this.socket?.send(JSON.stringify({type: "input", data}));
  }
  private submit() {
    if (!this.ready || this.pending || !this.reply.value.trim()) return;
    if (new TextEncoder().encode(this.reply.value).length > 16 * 1024) {this.noticeText("Keep each reply under 16 KB."); return;}
    this.pending = {id: ++this.next, text: this.reply.value}; this.controls();
    this.socket!.send(JSON.stringify({type: "paste", ...this.pending}));
    this.ackTimer = window.setTimeout(() => this.cancelPending(), 5000);
  }
  private connectTerminal() {
    if (!this.selected || this.stopped || this.disposed || this.ended) return;
    const ws = this.channel.open(this.selected.name); this.socket = ws; this.ready = false; this.controls();
    ws.onmessage = event => {
      if (this.socket !== ws) return;
      if (event.data instanceof ArrayBuffer) {this.term.write(new Uint8Array(event.data)); return;}
      let message;
      try {message = JSON.parse(event.data);} catch {return;}
      if (!message || typeof message !== "object") return;
      if (message.type === "ready") {
        this.empty.hidden = true;
        this.term.reset(); this.term.resize(message.cols, message.rows); this.ready = true; this.resize(); this.controls();
      }
      else if (message.type === "sent" && this.pending && this.pending.id === message.id) {
        if (this.reply.value === this.pending.text) this.reply.value = "";
        this.pending = null; clearTimeout(this.ackTimer); this.noticeText(""); this.controls();
      } else if (message.type === "error" || message.type === "ended") {
        this.ended = true; this.ready = false; this.noticeText(message.message || "The remote conversation ended"); this.controls();
      }
    };
    ws.onclose = () => {
      if (this.socket !== ws) return;
      this.socket = null; this.ready = false; this.cancelPending();
      if (!this.disposed && !this.stopped && !this.ended) this.reconnectTimer = window.setTimeout(() => this.connectTerminal(), 800);
    };
  }
  private open(agent: Agent, discardDraft = false) {
    if (this.selected?.name === agent.name && this.socket) return;
    if (this.reply.value && !discardDraft && !confirm("Switching remote conversations clears your unsent reply. Continue?")) return;
    clearTimeout(this.reconnectTimer); const previous = this.socket; this.socket = null; previous?.close();
    this.cancelPending(); this.reply.value = ""; this.selected = agent; this.ended = false; this.title.textContent = agent.title; this.noticeText("");
    this.location.textContent = agent.cwd.split(/[\\/]/).filter(Boolean).at(-1) || agent.cwd; this.location.title = agent.cwd; this.location.hidden = !agent.cwd;
    this.emptyTitle.textContent = "Opening conversation"; this.emptyText.textContent = agent.title;
    this.empty.hidden = false;
    this.rows.querySelectorAll<HTMLButtonElement>("button[data-name]").forEach(row => row.setAttribute("aria-current", String(row.dataset.name === agent.name)));
    this.connectTerminal(); this.reply.focus();
  }
  private async refresh() {
    if (this.listBusy || this.disposed || this.stopped) return;
    this.listBusy = true;
    try {
      const values = remoteAgents(await this.channel.list());
      if (this.disposed) return;
      const selected = values.find(agent => agent.name === this.selected?.name);
      if (selected) {this.selected = selected; this.title.textContent = selected.title;}
      this.renderRows(values);
      // The connection header reports disconnects; preserve unconfirmed-send notices.
    } catch (e) {if (!this.disposed && !this.stopped && this.channel.authorized) this.noticeText(String(e));}
    finally {this.listBusy = false;}
  }
  private renderRows(agents = this.agents) {
    this.agents = agents;
    const query = this.search.value.trim().toLocaleLowerCase();
    const activeElement = document.activeElement;
    const focused = activeElement instanceof HTMLElement && this.rows.contains(activeElement) ? activeElement : null;
    const focusedAgent = focused?.dataset.name;
    const focusedTask = focused?.closest<HTMLDetailsElement>("details[data-task-id]")?.dataset.taskId;
    const previousCollapsed = this.renderedQuery ? this.searchCollapsedTasks : this.collapsedTasks;
    // Read the actual open state before replacing nodes; the native toggle event can still be queued.
    for (const group of Array.from(this.rows.querySelectorAll<HTMLDetailsElement>("details[data-task-id]"))) {
      const id = group.dataset.taskId!;
      if (group.open) previousCollapsed.delete(id); else previousCollapsed.add(id);
    }
    if (query !== this.renderedQuery) this.searchCollapsedTasks.clear();
    this.renderedQuery = query;
    const {tasks, ungrouped} = remoteTaskGroups(agents, query);
    const visibleCount = tasks.reduce((count, task) => count + task.agents.length, ungrouped.length);
    const taskCount = `${tasks.length} ${tasks.length === 1 ? "task" : "tasks"}`;
    this.count.textContent = query
      ? `${visibleCount} / ${agents.length} ${agents.length === 1 ? "conversation" : "conversations"}`
      : tasks.length ? taskCount : `${visibleCount} ${visibleCount === 1 ? "conversation" : "conversations"}`;
    this.count.title = `${taskCount}, ${visibleCount} ${visibleCount === 1 ? "conversation" : "conversations"}`;
    this.rows.replaceChildren();
    if (!visibleCount) this.rows.append(Object.assign(document.createElement("p"), {className: "remote-note", textContent: query ? "No matching tasks or conversations" : "No conversations on the remote yet"}));
    const appendAgent = (agent: Agent, parent: HTMLElement, taskTitle?: string) => {
      const row = button(""); row.className = "remote-control-session"; row.dataset.name = agent.name; row.dataset.status = agent.status;
      row.setAttribute("aria-current", String(this.selected?.name === agent.name)); row.title = `${agent.title}\n${agent.name}\n${agent.cwd}`;
      const spec = specOf(agent.kind);
      if (spec) row.append(vendorIcon(markFor(spec.kind), "remote-control-agent-icon"));
      const content = document.createElement("span"); content.className = "remote-control-session-content";
      const labelText = agent.title === taskTitle ? spec?.name || agent.kind : agent.title;
      const label = Object.assign(document.createElement("span"), {className: "remote-control-session-name", textContent: labelText});
      const meta = document.createElement("small"); meta.className = "remote-control-session-meta";
      if (labelText !== (spec?.name || agent.kind)) meta.append(Object.assign(document.createElement("span"), {textContent: spec?.name || agent.kind}));
      const status = Object.assign(document.createElement("span"), {className: "remote-control-session-status", textContent: remoteStatus(agent.status) || "Status not updated"});
      if (agent.status === "needs_reply") status.title = "The conversation stopped and is waiting for input; it doesn't mean a question is unanswered.";
      meta.append(status);
      content.append(label, meta); row.append(content);
      row.disabled = agent.status === "exited";
      row.onclick = () => this.open(agent); parent.append(row);
    };
    for (const task of tasks) {
      const group = document.createElement("details"); group.className = "remote-control-task"; group.dataset.taskId = task.id;
      group.open = !(query ? this.searchCollapsedTasks : this.collapsedTasks).has(task.id);
      const summary = document.createElement("summary"); summary.className = "remote-control-task-head";
      const arrow = document.createElement("span"); arrow.className = "remote-control-task-arrow"; arrow.setAttribute("aria-hidden", "true");
      arrow.innerHTML = '<svg width="12" height="12" viewBox="0 0 12 12" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round"><path d="m4.5 2.5 3.5 3.5-3.5 3.5"/></svg>';
      const title = Object.assign(document.createElement("span"), {textContent: task.title}); title.title = task.title;
      const count = Object.assign(document.createElement("span"), {className: "remote-control-task-count", textContent: String(task.agents.length)});
      count.setAttribute("aria-label", `${task.agents.length} ${task.agents.length === 1 ? "conversation" : "conversations"}`);
      summary.append(arrow, title, count); group.append(summary);
      const children = document.createElement("div"); children.className = "remote-control-task-agents";
      task.agents.forEach(agent => appendAgent(agent, children, task.title)); group.append(children); this.rows.append(group);
    }
    if (ungrouped.length) {
      this.rows.append(Object.assign(document.createElement("p"), {className: "remote-control-ungrouped", textContent: "Ungrouped Conversations"}));
      ungrouped.forEach(agent => appendAgent(agent, this.rows));
      if (!agents.some(agent => agent.task_id)) this.rows.append(Object.assign(document.createElement("p"), {className: "remote-note", textContent: "No task groups received yet; you can still open conversations."}));
    }
    const focusTarget = focusedAgent !== undefined
      ? Array.from(this.rows.querySelectorAll<HTMLButtonElement>("button[data-name]")).find(row => row.dataset.name === focusedAgent)
      : Array.from(this.rows.querySelectorAll<HTMLDetailsElement>("details[data-task-id]")).find(group => group.dataset.taskId === focusedTask)?.querySelector<HTMLElement>("summary");
    focusTarget?.focus({preventScroll: true});
  }
  get visible(): boolean { return !this.root.hidden; }
  minimize(): void {
    if (this.disposed || !this.visible) return;
    this.root.hidden = true;
    this.local.forEach(({element, inert}) => {element.inert = inert;});
    this.anchor.dataset.minimized = "true";
    this.anchor.title = `Show Remote Mac: ${this.name}`;
    this.anchor.setAttribute("aria-label", this.anchor.title); this.anchor.setAttribute("aria-expanded", "false");
    this.anchor.focus();
  }
  restore(): void {
    if (this.disposed || this.visible) return;
    closeNewPopover();
    this.local.forEach(state => {state.inert = state.element.inert; state.element.inert = true;});
    this.root.hidden = false;
    delete this.anchor.dataset.minimized;
    this.anchor.title = "Remote Connection";
    this.anchor.setAttribute("aria-label", this.anchor.title); this.anchor.setAttribute("aria-expanded", "true");
    this.resize(); this.reply.focus();
  }
  close(): boolean {
    if (this.creating && !confirm("The remote is creating a conversation; if you disconnect, the result may stay unconfirmed. Continue?")) return false;
    if (!this.creating && this.reply.value && !confirm(`Disconnecting "${this.name}" clears your unsent reply. Continue?`)) return false;
    this.disposed = true; clearTimeout(this.reconnectTimer); clearTimeout(this.ackTimer); clearInterval(this.listTimer);
    this.socket?.close(); this.channel.fail("Disconnected", true); this.observer.disconnect(); this.term.dispose(); this.root.remove(); this.online(false);
    if (this.visible) this.local.forEach(({element, inert}) => {element.inert = inert;});
    delete this.anchor.dataset.minimized;
    this.anchor.title = "Remote Connection"; this.anchor.setAttribute("aria-label", this.anchor.title);
    this.anchor.removeAttribute("aria-expanded"); this.anchor.removeAttribute("aria-controls");
    if (active === this) active = null;
    return true;
  }
  matches(target: RelayTarget): boolean { return this.channel.target.relay === target.relay && this.channel.target.host === target.host; }
}

export function handleRemoteControlMenu(action: string): boolean {
  if (!active?.visible) return false;
  // Native menu accelerators must not modify the hidden local workspace.
  if (action === "close") active.minimize();
  return true;
}
export function leaveRemoteController(): boolean { active?.minimize(); return true; }

export function showRemoteController(anchor: HTMLElement, hostSettings: () => void, online: (value: boolean) => void): void {
  if (active) {active.restore(); return;}
  const pop = document.createElement("section"); pop.className = "popup remote-pop remote-control-pop";
  pop.setAttribute("role", "dialog"); pop.setAttribute("aria-label", "Connect to Remote Mac");
  pop.append(Object.assign(document.createElement("strong"), {textContent: "Remote Mac"}));
  const saved = document.createElement("div"); saved.className = "remote-control-saved";
  const error = Object.assign(document.createElement("p"), {className: "remote-error", hidden: true}); error.setAttribute("role", "alert");
  const form = document.createElement("form"); form.className = "remote-form";
  const name = Object.assign(document.createElement("input"), {placeholder: "e.g. California Mac", maxLength: 80}); name.setAttribute("aria-label", "Remote Mac name");
  const address = Object.assign(document.createElement("input"), {type: "password", placeholder: "Paste the pairing address from the remote BC Agents", required: true, autocomplete: "off"}); address.setAttribute("aria-label", "Remote pairing address");
  const field = (title: string, input: HTMLInputElement) => {const label = document.createElement("label"); label.append(Object.assign(document.createElement("span"), {textContent: title}), input); return label;};
  const connect = button("Connect to Remote Mac"); connect.type = "submit";
  form.append(field("Name", name), field("Remote pairing address", address), connect);
  const note = Object.assign(document.createElement("p"), {className: "remote-note", textContent: "Generate a pairing address in BC Agents on the remote Mac. The remote still has to approve the connection."});
  const host = button("Allow Other Devices to Access This Mac…"); host.classList.add("remote-control-host"); host.onclick = hostSettings;
  pop.append(saved, error, form, note, host);
  if (!present(anchor, "remote-control", pop, {suspended: true})) return;
  const position = () => {pop.style.top = "auto"; const rect = anchor.getBoundingClientRect(); pop.style.bottom = `${window.innerHeight - rect.top + 4}px`; pop.style.left = `${Math.max(4, Math.min(rect.left, innerWidth - pop.offsetWidth - 4))}px`;};
  const showError = (e: unknown) => {error.textContent = String(e); error.hidden = false; position();};
  const open = (label: string, target: RelayTarget, credential: Credential, temporary: boolean) => {
    if (active && !active.close()) return;
    address.value = ""; closeNewPopover(); active = new RemoteView(label, target, credential, temporary, online, anchor);
  };
  let known: RemoteMac[] = [];
  const load = async () => {
    const macs = await remoteMacsLoad(); known = macs; saved.replaceChildren();
    for (const mac of macs) {
      const row = document.createElement("div"); row.className = "remote-device";
      const enter = button(mac.name); enter.classList.add("remote-control-enter"); enter.onclick = () => open(mac.name, mac, mac.credential, false);
      const forget = button("Forget"); forget.onclick = () => {
        if (!confirm(`After forgetting "${mac.name}" you'll need to pair again. Continue?`)) return;
        if (active?.matches(mac) && !active.close()) return;
        void remoteMacsForget(mac.relay, mac.host).then(load).catch(showError);
      };
      row.append(enter, forget); saved.append(row);
    }
    position();
  };
  form.onsubmit = e => {
    e.preventDefault();
    try {const {target, credential} = parsePairLink(address.value.trim()); open(pairingName(name.value, "Remote Mac", known, target), target, credential, true);}
    catch (e) {showError(e);}
  };
  position(); void load().catch(showError);
}
