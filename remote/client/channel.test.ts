import { afterEach, describe, it, expect, vi } from "vitest";
import { joinAgentPart, loginFailure, pairingPage, parsePairLink, parseSessionCatalog, RemoteChannel, REQUEST_TIMEOUT_MS, savedCredential } from "./channel";

const host = "1".repeat(32);
const credential = { id: "2".repeat(32), key: "3".repeat(64), expires: 2000000000 };
const fragment = btoa(JSON.stringify(credential));

describe("remote controller pairing boundary", () => {
  it("accepts typed creation choices and rejects malformed project or agent data", () => {
    const catalog = {projects: [{path: "/work/project", name: "project"}], agents: [{kind: "codex", name: "Codex", installed: true}]};
    expect(parseSessionCatalog(catalog)).toEqual(catalog);
    for (const value of [null, {}, {projects: [null], agents: []}, {projects: [], agents: [{kind: "shell", name: "Shell", installed: true}]}, {projects: [], agents: [{kind: "codex", name: "Codex", installed: "yes"}]}]) expect(() => parseSessionCatalog(value)).toThrow();
  });
  it("reads the remote host and one-time credential from its pairing address", () => {
    const parsed = parsePairLink(`https://relay.example/h/${host}#pair=${fragment}`);
    expect(parsed.target).toEqual({relay: "https://relay.example", host});
    expect(parsed.credential).toEqual(credential);
  });

  it("rejects a bare server address, plaintext public endpoint and invalid credential", () => {
    for (const link of ["not a URL", "https://relay.example/", `http://relay.example/h/${host}#pair=${fragment}`, `https://relay.example/h/${host}?token=secret#pair=${fragment}`, `https://relay.example/h/${host}#pair=${btoa(JSON.stringify({id: "wrong", key: "wrong"}))}`]) {
      expect(() => parsePairLink(link)).toThrow();
    }
  });
});

describe("session list in parts", () => {
  it("joins parts in order and finishes on the last", () => {
    const first = joinAgentPart(undefined, {part: 0, more: true, agents: [{name: "a"}]});
    expect(first).toEqual({agents: [{name: "a"}], next: 1, done: false});
    expect(joinAgentPart(first!, {part: 1, more: false, agents: [{name: "b"}]})).toEqual({agents: [{name: "a"}, {name: "b"}], next: 2, done: true});
  });
  it("reads a remote that sends the whole list in one reply", () => {
    expect(joinAgentPart(undefined, {agents: [{name: "c"}]})).toEqual({agents: [{name: "c"}], next: 1, done: true});
  });
  it("refuses a missing part or a malformed one", () => {
    const first = joinAgentPart(undefined, {part: 0, more: true, agents: []});
    expect(joinAgentPart(first!, {part: 2, more: false, agents: []})).toBeNull();
    expect(joinAgentPart(undefined, {part: 0, more: false, agents: "x"})).toBeNull();
  });
});

describe("RemoteChannel.list", () => {
  class Offline extends RemoteChannel {
    async connect() {}
  }
  const channel = () => new Offline({relay: "https://relay.example", host}, credential, false, {save: async () => {}, remove: async () => {}}, () => {});
  afterEach(() => vi.useRealTimers());

  it("fails after the timeout when the remote never answers, and forgets the request", async () => {
    vi.useFakeTimers();
    const c = channel();
    c.authorized = true;
    c.socket = {readyState: WebSocket.OPEN, send: () => {}} as unknown as WebSocket;
    c.cipher = {ready: () => true, write: (b: Uint8Array) => b} as never;
    const listed = c.list();
    const settled = expect(listed).rejects.toThrow("The remote did not answer in time");
    await vi.advanceTimersByTimeAsync(REQUEST_TIMEOUT_MS);
    await settled;
    expect(c.requests.size).toBe(0);
  });

  it("fails after the timeout while still connecting, and leaves no waiter behind", async () => {
    vi.useFakeTimers();
    const c = channel();
    for (let i = 0; i < 3; i++) {
      const settled = expect(c.list()).rejects.toThrow("The remote did not answer in time");
      await vi.advanceTimersByTimeAsync(REQUEST_TIMEOUT_MS);
      await settled;
    }
    expect(c.waiters).toHaveLength(0);
    expect(c.requests.size).toBe(0);
  });

  it("rejects at once and forgets the request when sending fails", async () => {
    const c = channel();
    c.authorized = true;
    await expect(c.list()).rejects.toThrow("The connection is not ready");
    expect(c.requests.size).toBe(0);
  });
});

describe("pairing another Mac", () => {
  const other = "a".repeat(32);
  it("opens another Mac's or relay's address on its own page, this page's here", () => {
    const link = `https://relay.example/h/${other}#pair=${fragment}`;
    const {target} = parsePairLink(link);
    expect(pairingPage(link, target, {origin: "https://relay.example", host})).toBe(link);
    expect(pairingPage(link, target, {origin: "https://other.example", host: other})).toBe(link);
    expect(pairingPage(link, target, {origin: "https://relay.example", host: other})).toBeNull();
  });

  it("opens the address's exact Mac ID when this page's differs only in case", () => {
    const link = `https://relay.example/h/${other}#pair=${fragment}`;
    const {target} = parsePairLink(link);
    expect(pairingPage(link, target, {origin: "https://relay.example", host: other.toUpperCase()})).toBe(link);
  });
});

describe("remote page pairing (link.ts)", () => {
  const assign = vi.fn();
  async function page(hash: string) {
    vi.resetModules();
    assign.mockReset();
    const storage = new Map<string, string>();
    vi.stubGlobal("location", {pathname: `/h/${host}`, hash, origin: "https://relay.example", assign});
    vi.stubGlobal("history", {replaceState: () => {}});
    vi.stubGlobal("localStorage", {getItem: (k: string) => storage.get(k) ?? null, setItem: (k: string, v: string) => storage.set(k, v), removeItem: (k: string) => storage.delete(k)});
    return import("./link");
  }
  afterEach(() => { vi.unstubAllGlobals(); vi.resetModules(); });

  it("keeps a malformed address's reason instead of the invitation to pair", async () => {
    const link = await page("#pair=garbage");
    const shown: string[] = [];
    link.cloudStatus((text) => shown.push(text));
    link.startCloud();
    expect(shown).toEqual(["Invalid pairing link. Create a new one on the remote Mac."]);
    await expect(link.cloudAgents()).rejects.toThrow("Invalid pairing link. Create a new one on the remote Mac.");
    await expect(link.cloudAgents()).rejects.toThrow("Invalid pairing link. Create a new one on the remote Mac.");
  });

  it("sends another Mac's address to that Mac's page", async () => {
    const link = await page("");
    const address = `https://relay.example/h/${"b".repeat(32)}#pair=${fragment}`;
    link.pairFromLink(address);
    expect(assign).toHaveBeenCalledWith(address);
    await expect(link.cloudAgents()).rejects.toThrow("Get a pairing link from the remote Mac");
  });
});

describe("management page sign-in", () => {
  it("shows the gateway's own message for a wrong access code, else the page's defaults", () => {
    expect(loginFailure(401, "The access code is not correct\n")).toBe("The access code is not correct");
        expect(loginFailure(401, "")).toBe("Incorrect access code");
    expect(loginFailure(401, "x".repeat(500))).toBe("Incorrect access code");
    expect(loginFailure(500, "boom")).toBe("Could not connect. Try again later.");
  });
});

describe("saved device credential (bca-device:<host>)", () => {
  it("reads a corrupt one as none", () => {
    const saved = { id: "2".repeat(32), key: "3".repeat(64) };
    expect(savedCredential(JSON.stringify(saved))).toEqual(saved);
    for (const raw of [null, "{", "not json", "null", "42", '"text"', "[1,2]", '{"a":1}', "true", '{"id":"x","key":"y"}']) {
      expect(savedCredential(raw)).toBeNull();
    }
    // The hex tests coerce: an array holding the right digits used to pass them and break later.
    expect(savedCredential(JSON.stringify({ id: ["2".repeat(32)], key: "3".repeat(64) }))).toBeNull();
    expect(savedCredential(JSON.stringify({ id: "2".repeat(32), key: ["3".repeat(64)] }))).toBeNull();
  });
});
