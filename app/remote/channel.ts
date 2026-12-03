import init, { Channel } from "../../remote/crypto/pkg/bca_channel.js";

export interface TerminalSocket {
  readyState: number; binaryType: BinaryType;
  onmessage: ((event: MessageEvent) => void) | null;
  onclose: ((event: CloseEvent) => void) | null;
  send(data: string): void; close(): void;
}
export interface Credential { id: string; key: string; name?: string; expires?: number }
let wasm: ReturnType<typeof init> | undefined;
const hex = (bytes: Uint8Array) => Array.from(bytes, b => b.toString(16).padStart(2, "0")).join("");
const random = (size: number) => hex(crypto.getRandomValues(new Uint8Array(size)));
function decode(key: string) { return new Uint8Array(key.match(/../g)!.map(b => parseInt(b, 16))); }
export function parseCredential(value: unknown): Credential {
  const v = value as Credential;
  // Strings first: the hex tests coerce, and an array of the right digits would pass them.
  if (!v || typeof v !== "object" || typeof v.id !== "string" || typeof v.key !== "string"
    || !/^[a-f0-9]{32}$/i.test(v.id) || !/^[a-f0-9]{64}$/i.test(v.key)) throw new Error("Invalid pairing link");
  return v;
}
/** A credential saved by an earlier visit, or null when there is none or it does not parse as one. */
export function savedCredential(raw: string | null): Credential | null {
  if (raw === null) return null;
  try { return parseCredential(JSON.parse(raw)); } catch { return null; }
}
/** How long a request to the remote Mac may take, connecting included, before it fails. */
export const REQUEST_TIMEOUT_MS = 15000;
export interface RelayTarget { relay: string; host: string }

/**
 * Where a pairing address has to be opened. Each remote Mac's page (relay origin and `/h/<host>`) keeps its own
 * saved device and reopens it on reload, so an address for another Mac or relay is opened on its own page and
 * paired there; so is one whose Mac ID differs from this page's only in case. Null: it is for this page.
 */
export function pairingPage(link: string, target: RelayTarget, here: {origin: string; host: string | null}): string | null {
  // Exact Mac ID, case included: it names the page, the relay connection and the saved device's key alike.
  if (target.relay === here.origin && target.host === here.host) return null;
  return `${target.relay}/h/${target.host}${new URL(link).hash}`;
}
export interface SessionCatalog {
  projects: {path: string; name: string}[];
  agents: {kind: "claude" | "codex"; name: string; installed: boolean}[];
}
/** What the login form shows for a refused sign-in. A 401 carries the gateway's own message; an empty (or oddly long) body falls back to the page's default. */
export function loginFailure(status: number, body: string): string {
  const text = body.trim();
  if (status === 401) return text && text.length <= 200 ? text : "Incorrect access code";
  return "Could not connect. Try again later.";
}

export function parseSessionCatalog(value: unknown): SessionCatalog {
  const v = value as SessionCatalog;
  if (!v || !Array.isArray(v.projects) || !Array.isArray(v.agents)
    || v.projects.some(p => !p || typeof p.path !== "string" || typeof p.name !== "string")
    || v.agents.some(a => !a || !["claude", "codex"].includes(a.kind) || typeof a.name !== "string" || typeof a.installed !== "boolean")) throw new Error("The remote returned invalid options for a new conversation");
  return v;
}
export class CreationUnconfirmed extends Error {
  constructor() { super("Creation was not confirmed. Refresh the remote conversation list before creating it again."); }
}
class RequestRejected extends Error {}
export interface CredentialStore { save(credential: Credential): Promise<void>; remove(): Promise<void> }
export interface AgentParts { agents: unknown[]; next: number; done: boolean }

/**
 * Adds one `agents` reply to the parts of its list received so far. The remote Mac splits a long session history
 * into parts that each fit one encrypted frame; every part but the last has `more: true`. A remote that predates
 * parts sends one reply without `more`: the whole list. Null when a part is missing or malformed.
 */
export function joinAgentPart(sofar: AgentParts | undefined, reply: {part?: unknown; more?: unknown; agents?: unknown}): AgentParts | null {
  const expected = sofar?.next ?? 0;
  const part = reply.part === undefined ? 0 : reply.part;
  if (part !== expected || !Array.isArray(reply.agents)) return null;
  return {agents: [...(sofar?.agents ?? []), ...reply.agents], next: expected + 1, done: reply.more !== true};
}

export function parsePairLink(link: string): {target: RelayTarget; credential: Credential} {
  let url: URL;
  try { url = new URL(link); } catch { throw new Error("Paste the full pairing link created by BC Agents on the remote Mac"); }
  const host = url.pathname.match(/^\/h\/([a-f0-9]{32})\/?$/i)?.[1];
  const local = ["127.0.0.1", "localhost", "[::1]"].includes(url.hostname);
  if (!host || url.username || url.password || url.search || !(url.protocol === "https:" || (local && url.protocol === "http:")) || !url.hash.startsWith("#pair=")) throw new Error("Paste the full pairing link created by BC Agents on the remote Mac");
  try {
    const value = url.hash.slice(6).replace(/-/g, "+").replace(/_/g, "/");
    return {target: {relay: url.origin, host}, credential: parseCredential(JSON.parse(atob(value)))};
  } catch { throw new Error("Invalid pairing link. Create a new one on the remote Mac."); }
}

export class RemoteChannel {
  socket: WebSocket | null = null;
  cipher: Channel | null = null;
  authorized = false; stopped = false; retry = 800; timer = 0;
  supportsSessionCreate = false;
  stoppedReason = "Pair this device again";
  terminal: CloudTerminal | null = null;
  waiters: Array<{ resolve: () => void; reject: (e: Error) => void }> = [];
  requests = new Map<number, { resolve: (value: any) => void; reject: (e: Error) => void }>();
  /** Parts of a session list received so far, by request id (see `joinAgentPart`). */
  private listParts = new Map<number, AgentParts>();
  sequence = 0;
  proposed: Credential = { id: random(16), key: random(32), name: "My Browser" };
  constructor(public target: RelayTarget, public credential: Credential, public temporary: boolean, private store: CredentialStore, private report: (text: string, reset?: boolean) => void, deviceName = "My Browser") { this.proposed.name = deviceName; void this.connect(); }
  async connect() {
    try { await (wasm ??= init()); } catch { wasm = undefined; this.fail("Could not load the encryption component. Reopen the remote connection.", true); return; }
    if (this.stopped) return;
    if (this.temporary && (this.credential.expires || 0) <= Date.now() / 1000) { this.fail("The pairing code expired. Create a new one on the remote Mac.", true); return; }
    this.report(this.temporary ? "Requesting pairing" : "Connecting to the remote Mac");
    const ws = new WebSocket(`${this.target.relay.replace(/^https:/, "wss:").replace(/^http:/, "ws:")}/relay/view/${this.target.host}`);
    ws.binaryType = "arraybuffer"; this.socket = ws;
    const cipher = new Channel(true, decode(this.credential.key), `bca-relay-v1/${this.target.host}/${this.credential.id}`); this.cipher = cipher;
    ws.onopen = () => {
      ws.send(JSON.stringify({ credential: this.credential.id }));
      ws.send(cipher.write(new Uint8Array()));
    };
    ws.onmessage = async event => {
      if (this.socket !== ws) return;
      try {
        if (typeof event.data === "string") { this.report("Can't reach the remote Mac right now. Make sure it is online and BC Agents is running."); return; }
        const wasReady = cipher.ready();
        const clear = cipher.read(new Uint8Array(event.data));
        if (!wasReady) {
          if (this.temporary) this.send({ op: "pair", device: this.proposed.id, key: this.proposed.key, name: this.proposed.name });
          return;
        }
        const value = JSON.parse(new TextDecoder().decode(clear));
        if (value.type === "pair_pending") this.report("Waiting for the remote Mac to approve this device");
        else if (value.type === "paired") {
          this.credential = this.proposed; this.temporary = false;
          this.socket = null; ws.close();
          try { await this.store.save(this.credential); } catch { this.fail("Could not save the pairing. Connect again.", true); return; }
          if (!this.stopped) void this.connect();
        } else if (value.type === "authenticated") {
          this.supportsSessionCreate = Array.isArray(value.capabilities) && value.capabilities.includes("session_create");
          this.authorized = true; this.retry = 800; this.report(""); this.waiters.splice(0).forEach(w => w.resolve());
        } else if (value.type === "agents") {
          const request = this.requests.get(value.id);
          if (request) {
            const joined = joinAgentPart(this.listParts.get(value.id), value);
            if (!joined) { this.listParts.delete(value.id); this.requests.delete(value.id); request.reject(new Error("The remote conversation list was incomplete. Try again.")); }
            else if (joined.done) { this.listParts.delete(value.id); this.requests.delete(value.id); request.resolve(joined.agents); }
            else this.listParts.set(value.id, joined);
          }
        } else if (value.type === "catalog" || value.type === "created") {
          if (value.type === "created" && typeof value.name !== "string") throw new Error("Invalid new conversation");
          this.requests.get(value.id)?.resolve(value.type === "catalog" ? value.catalog : value.name); this.requests.delete(value.id);
        } else if (value.type === "request_error") {
          this.requests.get(value.id)?.reject(new RequestRejected(String(value.message || "The remote request failed"))); this.requests.delete(value.id); this.listParts.delete(value.id);
        } else if (value.type === "terminal") {
          const data = value.binary ? Uint8Array.from(atob(value.binary), b => b.charCodeAt(0)).buffer : value.text;
          this.terminal?.onmessage?.(new MessageEvent("message", { data }));
        } else if (value.type === "terminal_close") this.terminal?.disconnected();
        else if (value.type === "revoked") {
          try { await this.store.remove(); } catch { this.fail("This device was revoked. Forget this Mac, then pair again.", true); return; }
          this.fail("This device was revoked. Pair again.", true);
        }
      } catch { this.fail("The encrypted connection failed verification. Connect or pair again.", true); }
    };
    ws.onclose = () => {
      cipher.free(); if (this.socket !== ws) return;
      this.socket = null; this.cipher = null; this.authorized = false; this.supportsSessionCreate = false; this.terminal?.disconnected();
      this.requests.forEach(r => r.reject(new Error("The connection was lost"))); this.requests.clear(); this.listParts.clear();
      if (!this.stopped) { this.report("Reconnecting to the remote Mac"); this.timer = window.setTimeout(() => void this.connect(), this.retry); this.retry = Math.min(10000, this.retry * 2); }
    };
  }
  fail(text: string, stop: boolean) {
    this.stopped = stop; this.stoppedReason = text; this.authorized = false; this.report(text, stop);
    this.waiters.splice(0).forEach(w => w.reject(new Error(text)));
    this.requests.forEach(r => r.reject(new Error(text))); this.requests.clear(); this.listParts.clear();
    this.socket?.close(); clearTimeout(this.timer);
  }
  async ready() {
    return this.readyOrCancel().ready;
  }
  /** `ready()` with a way out: `cancel` takes the wait off `waiters`, for a caller that gave up (see `list`). */
  readyOrCancel(): { ready: Promise<void>; cancel: () => void } {
    if (this.stopped) return { ready: Promise.reject(new Error(this.stoppedReason)), cancel: () => {} };
    if (this.authorized) return { ready: Promise.resolve(), cancel: () => {} };
    let waiter!: { resolve: () => void; reject: (e: Error) => void };
    const ready = new Promise<void>((resolve, reject) => { waiter = { resolve, reject }; this.waiters.push(waiter); });
    return { ready, cancel: () => { const i = this.waiters.indexOf(waiter); if (i >= 0) this.waiters.splice(i, 1); } };
  }
  send(value: unknown) {
    if (!this.socket || this.socket.readyState !== WebSocket.OPEN || !this.cipher?.ready()) throw new Error("The connection is not ready");
    this.socket.send(this.cipher.write(new TextEncoder().encode(JSON.stringify(value))));
  }
  open(name: string): TerminalSocket { return new CloudTerminal(this, name); }
  /** The remote Mac's sessions. Fails after `REQUEST_TIMEOUT_MS` rather than waiting on a remote that never answers. */
  list(): Promise<any[]> {
    const id = ++this.sequence;
    return new Promise<any[]>((resolve, reject) => {
      const wait = this.readyOrCancel();
      let settled = false;
      const settle = (error: Error | null, value?: any[]) => {
        if (settled) return;
        settled = true; clearTimeout(timer); wait.cancel(); this.requests.delete(id); this.listParts.delete(id);
        if (error) reject(error); else resolve(value!);
      };
      const timer = setTimeout(() => settle(new Error("The remote did not answer in time")), REQUEST_TIMEOUT_MS);
      wait.ready.then(() => {
        if (settled) return;
        this.requests.set(id, {resolve: value => settle(null, value), reject: error => settle(error)});
        this.send({ op: "list", id, parts: true });
      }).catch(error => settle(error instanceof Error ? error : new Error(String(error))));
    });
  }
  private async sessionRequest(op: "catalog" | "create", fields: Record<string, string>) {
    await this.ready();
    if (!this.supportsSessionCreate) throw new Error("Update BC Agents on the remote Mac to create conversations remotely");
    const id = ++this.sequence;
    return new Promise<any>((resolve, reject) => {
      let sent = false;
      const timer = window.setTimeout(() => {this.requests.delete(id); fail(new Error("The remote did not answer in time"));}, 15000);
      const fail = (error: Error) => {
        clearTimeout(timer);
        reject(op === "create" && sent && !(error instanceof RequestRejected) ? new CreationUnconfirmed() : error);
      };
      this.requests.set(id, {resolve: value => {clearTimeout(timer); resolve(value);}, reject: fail});
      try {this.send({op, id, ...fields}); sent = true;}
      catch (error) {this.requests.delete(id); fail(error as Error);}
    });
  }
  async catalog(): Promise<SessionCatalog> { return parseSessionCatalog(await this.sessionRequest("catalog", {})); }
  async create(project: string, kind: string): Promise<string> { return this.sessionRequest("create", {project, kind}); }
}

class CloudTerminal implements TerminalSocket {
  readyState: number = WebSocket.CONNECTING; binaryType: BinaryType = "arraybuffer";
  onmessage: ((event: MessageEvent) => void) | null = null;
  onclose: ((event: CloseEvent) => void) | null = null;
  constructor(public owner: RemoteChannel, name: string) {
    void owner.ready().then(() => { if (this.readyState === WebSocket.CLOSED) return; owner.terminal = this; this.readyState = WebSocket.OPEN; owner.send({ op: "open", name }); }).catch(() => this.disconnected());
  }
  send(data: string) {
    // A terminal can still be marked open until the transport's asynchronous close event.
    if (this.readyState === WebSocket.OPEN && this.owner.socket?.readyState === WebSocket.OPEN) this.owner.send({ op: "input", data });
  }
  close() { if (this.owner.terminal === this) { this.owner.terminal = null; if (this.owner.authorized) this.owner.send({ op: "close" }); } this.disconnected(); }
  disconnected() { if (this.readyState === WebSocket.CLOSED) return; this.readyState = WebSocket.CLOSED; this.onclose?.(new CloseEvent("close")); }
}
