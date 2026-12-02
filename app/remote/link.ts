import { RemoteChannel, pairingPage, parsePairLink, savedCredential, type CredentialStore } from "./channel";
export type { TerminalSocket } from "./channel";

export const cloudHost = location.pathname.match(/^\/h\/([a-f0-9]{32})\/?$/i)?.[1] || null;
let report = (_text: string, _reset?: boolean) => {};
let current: RemoteChannel | null = null;
/** Why the last pairing address was refused; shown in place of the invitation to pair until a new one is given. */
let pairError: Error | null = null;
/** Saved credentials are kept per remote Mac: the host the pairing address names, not the page's path. */
const storageKey = (host: string | null) => `bca-device:${host}`;
const storeFor = (host: string): CredentialStore => ({
  async save(credential) { localStorage.setItem(storageKey(host), JSON.stringify(credential)); },
  async remove() { localStorage.removeItem(storageKey(host)); },
});
export function cloudStatus(callback: (text: string, reset?: boolean) => void) { report = callback; }
export function pairFromLink(link: string) {
  let parsed: ReturnType<typeof parsePairLink>;
  try { parsed = parsePairLink(link); } catch (e) { pairError = e instanceof Error ? e : new Error(String(e)); throw pairError; }
  pairError = null;
  const {target, credential} = parsed;
  // Another Mac's address: pair on that Mac's own page, which a reload then reopens.
  const page = pairingPage(link, target, {origin: location.origin, host: cloudHost});
  if (page) { location.assign(page); return; }
  current?.fail("正在重新配对", true);
  current = new RemoteChannel(target, credential, true, storeFor(target.host), (...args) => report(...args));
}
export function startCloud() {
  if (!cloudHost) return;
  const pair = location.hash;
  if (pair) {
    history.replaceState(null, "", location.pathname);
    // A malformed address shows why on the pairing screen instead of stopping the page.
    try { pairFromLink(`${location.origin}${location.pathname}${pair}`); } catch (e) { report(e instanceof Error ? e.message : String(e)); }
  } else {
    let saved: string | null = null;
    try { saved = localStorage.getItem(storageKey(cloudHost)); } catch { /* storage blocked: pair again */ }
    const credential = savedCredential(saved);
    // A corrupt saved credential is dropped; the page asks to pair again.
    if (!credential) { if (saved !== null) localStorage.removeItem(storageKey(cloudHost)); return; }
    current = new RemoteChannel({relay: location.origin, host: cloudHost}, credential, false, storeFor(cloudHost), (...args) => report(...args));
  }
}
export function cloudAgents() { if (!current) return Promise.reject(pairError ?? new Error("请从远端 Mac 获取配对地址，或扫描配对二维码。")); return current.list(); }
export function terminalSocket(name: string) {
  if (cloudHost) { if (!current) throw new Error("尚未配对"); return current.open(name); }
  return new WebSocket(`${location.protocol === "https:" ? "wss:" : "ws:"}//${location.host}/api/terminal/${encodeURIComponent(name)}`);
}
export function forgetCloud() {
  const host = current?.target.host ?? cloudHost;
  current?.fail("已忘记此设备", true); current = null; localStorage.removeItem(storageKey(host));
}
