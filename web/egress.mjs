// Where task pages may connect. Every task context goes through a small HTTP proxy on loopback that resolves
// each host itself, refuses internal addresses (loopback, private and link-local ranges, cloud metadata,
// unique-local and IPv4-mapped/embedded IPv6 forms) and then connects to the exact address it checked, so a
// redirect, a link, a frame, a later DNS answer or a script cannot reach them either. Local pages are an
// explicit opt-in: BCA_WEB_ALLOW_LOCAL (or serve --allow-local) names host:port pairs, or * for all.
import http from 'node:http';
import net from 'node:net';
import { lookup as dnsLookup } from 'node:dns/promises';
import { randomBytes, randomUUID, timingSafeEqual } from 'node:crypto';
import { BrowserError } from './playwright.mjs';
import { tr } from './lang.mjs';

const BLOCKED_HEADER = 'x-bca-egress';
// Dropped from upstream responses: hop-by-hop headers, and the proxy's own refusal marker.
const HOP_BY_HOP = new RegExp(`^(connection|keep-alive|transfer-encoding|upgrade|proxy-.*|${BLOCKED_HEADER})$`, 'i');

function ipv4Parts(ip) {
  const parts = ip.split('.').map(Number);
  return parts.length === 4 && parts.every(part => Number.isInteger(part) && part >= 0 && part <= 255) ? parts : null;
}

function internalIPv4(ip) {
  const [a, b, c] = ipv4Parts(ip) ?? [0, 0, 0];
  return a === 0 // "this network"; 0.0.0.0 reaches the local machine
    || a === 10 || a === 127 || a >= 224 // private, loopback, multicast, reserved and broadcast
    || (a === 100 && b >= 64 && b <= 127) // carrier-grade NAT
    || (a === 169 && b === 254) // link-local, including the cloud metadata service 169.254.169.254
    || (a === 172 && b >= 16 && b <= 31) || (a === 192 && b === 168)
    || (a === 192 && b === 0 && (c === 0 || c === 2)) // IETF protocol assignments, documentation
    || (a === 192 && b === 88 && c === 99) || (a === 198 && (b === 18 || b === 19)) // 6to4 relay, benchmarking
    || (a === 198 && b === 51 && c === 100) || (a === 203 && b === 0 && c === 113); // documentation
}

// Eight 16-bit groups of an IPv6 address (zone dropped, embedded dotted quad allowed), or null.
function ipv6Groups(ip) {
  let text = ip.replace(/^\[|\]$/g, '').split('%')[0];
  const dotted = text.match(/^(.*:)(\d+\.\d+\.\d+\.\d+)$/);
  if (dotted) {
    const parts = ipv4Parts(dotted[2]);
    if (!parts) return null;
    text = dotted[1] + ((parts[0] << 8) | parts[1]).toString(16) + ':' + ((parts[2] << 8) | parts[3]).toString(16);
  }
  const halves = text.split('::');
  if (halves.length > 2) return null;
  const head = halves[0] ? halves[0].split(':') : [];
  const tail = halves.length === 2 && halves[1] ? halves[1].split(':') : [];
  const missing = 8 - head.length - tail.length;
  if (halves.length === 2 ? missing < 1 : missing !== 0) return null;
  const groups = [...head, ...Array(halves.length === 2 ? missing : 0).fill('0'), ...tail].map(group => /^[0-9a-f]{1,4}$/i.test(group) ? parseInt(group, 16) : NaN);
  return groups.some(Number.isNaN) ? null : groups;
}

const embedded = (high, low) => `${high >> 8}.${high & 255}.${low >> 8}.${low & 255}`;

function internalIPv6(ip) {
  const g = ipv6Groups(ip);
  if (!g) return true; // Unparseable: never treat as public.
  if (g.slice(0, 4).every(x => x === 0) && (g[4] === 0 && (g[5] === 0 || g[5] === 0xffff) || g[4] === 0xffff && g[5] === 0)) {
    // ::, ::1, IPv4-compatible ::a.b.c.d, IPv4-mapped ::ffff:a.b.c.d and IPv4-translated ::ffff:0:a.b.c.d
    // (RFC 2765): judged by the IPv4 address they carry.
    return g[4] === 0 && g[5] === 0 && g[6] === 0 ? true : internalIPv4(embedded(g[6], g[7]));
  }
  if (g[0] === 0x64 && g[1] === 0xff9b) return g[2] !== 0 || internalIPv4(embedded(g[6], g[7])); // NAT64 (local-use always)
  if (g[0] === 0x2002) return internalIPv4(embedded(g[1], g[2])); // 6to4
  return (g[0] & 0xfe00) === 0xfc00 // unique local (fc00::/7), including fd00:ec2::254 metadata
    || (g[0] & 0xffc0) === 0xfe80 || (g[0] & 0xffc0) === 0xfec0 // link-local, old site-local
    || (g[0] & 0xff00) === 0xff00 // multicast
    || (g[0] === 0x2001 && (g[1] === 0x0db8 || g[1] < 0x0200)) // documentation, Teredo and IETF assignments
    || (g[0] === 0x0100 && g.slice(1, 4).every(x => x === 0)); // discard-only
}

/** Whether an IP address is internal to this machine or its networks (or not a valid public address). */
export function internalAddress(ip) {
  const bare = String(ip).replace(/^\[|\]$/g, '');
  const family = net.isIP(bare.split('%')[0]);
  if (family === 4) return internalIPv4(bare);
  if (family === 6) return internalIPv6(bare);
  return true;
}

const hostOf = hostname => hostname.replace(/^\[|\]$/g, '').replace(/\.$/, '').toLowerCase();
const sameAddress = (a, b) => {
  if (a === b) return true;
  const x = net.isIPv6(a) && ipv6Groups(a);
  const y = net.isIPv6(b) && ipv6Groups(b);
  return Boolean(x && y && x.every((group, i) => group === y[i]));
};

/** Parses the opt-in: "" or unset (none), "*" (every internal address), or comma-separated host[:port]. */
export function parseAllowLocal(value) {
  const text = String(value ?? '').trim();
  if (!text) return [];
  if (text === '*') return '*';
  return text.split(',').map(entry => entry.trim()).filter(Boolean).map(entry => {
    const match = entry.match(/^(\[[^\]]+\]|[^:[\]]+)(?::(\d{1,5}))?$/);
    if (!match || (match[2] && (Number(match[2]) < 1 || Number(match[2]) > 65535))) {
      throw new Error(tr(`BCA_WEB_ALLOW_LOCAL里的“${entry}”不是主机或主机:端口；多项用逗号分隔，*表示全部本机与内网地址。`,
        `"${entry}" in BCA_WEB_ALLOW_LOCAL is not a host or host:port; separate entries with commas, or use * for every local and internal address.`));
    }
    return { host: hostOf(match[1]), port: match[2] ? Number(match[2]) : null };
  });
}

const blockedError = host => new BrowserError('ADDRESS_BLOCKED', tr(
  `${host}是本机或内网地址，任务页不能访问；确需打开本机页面时由本人设置BCA_WEB_ALLOW_LOCAL（见docs/WEB-POOL.md）。`,
  `${host} is a local or internal address, which task pages cannot reach. If you need a local page, set BCA_WEB_ALLOW_LOCAL yourself (see docs/WEB-POOL.md).`), 'not_dispatched');

export class Egress {
  constructor({ allowLocal = [], lookup = (host) => dnsLookup(host, { all: true, verbatim: true }) } = {}) {
    this.allow = typeof allowLocal === 'string' ? parseAllowLocal(allowLocal) : allowLocal;
    this.lookup = lookup;
    this.secret = randomBytes(24).toString('hex');
    this.marker = randomBytes(16).toString('hex'); // Only this proxy's refusals carry it; pages cannot forge it.
    this.leases = new Map(); // proxy username -> { blocked: [host...], count }
    this.server = null;
    this.port = 0;
  }

  // Whether one internal address is opted in for this host and port: by that address itself, or because the
  // person named this host (a name they trust, such as localhost or a dev box). An allowed address does not
  // let any other name's other addresses through.
  allowed(host, port, address) {
    if (this.allow === '*') return true;
    return this.allow.some(entry => (entry.port === null || entry.port === port)
      && (entry.host === host || sameAddress(address, entry.host)));
  }

  // Resolves host and decides. Returns { address, blocked }; DNS failures are thrown.
  async resolve(hostname, port) {
    const host = hostOf(hostname);
    let addresses;
    if (net.isIP(host.split('%')[0])) addresses = [host];
    else if (host === 'localhost' || host.endsWith('.localhost')) addresses = ['127.0.0.1', '::1'];
    else addresses = (await this.lookup(host)).map(entry => typeof entry === 'string' ? entry : entry.address);
    if (!addresses.length) throw Object.assign(new Error('no address'), { code: 'ENOTFOUND' });
    // Every internal address in the answer must be opted in on its own; otherwise the whole name is refused,
    // so a mixed answer cannot steer the connection to one that was not.
    const blocked = addresses.some(address => internalAddress(address) && !this.allowed(host, port, address));
    // Not blocked means every address passed (public or opted in), so the first is one that passed.
    return { address: addresses[0], blocked };
  }

  /** Checks a URL before navigating to it; throws ADDRESS_BLOCKED for an internal one. A name that does not
   *  resolve here is left to the proxy, which refuses it in the same way. */
  async check(url) {
    const parsed = new URL(url);
    const port = Number(parsed.port) || (parsed.protocol === 'https:' ? 443 : 80);
    let verdict;
    try { verdict = await this.resolve(parsed.hostname, port); } catch { return; }
    if (verdict.blocked) throw blockedError(hostOf(parsed.hostname));
  }

  /** Whether a page response is this proxy's own refusal (a redirect or link to an internal address). */
  refused(response) { return response?.status?.() === 403 && response.headers()[BLOCKED_HEADER] === this.marker; }

  /** Proxy settings for one browser context, and what the proxy refused for it. */
  lease() {
    const username = randomUUID();
    const record = { blocked: [], count: 0 };
    this.leases.set(username, record);
    return {
      proxy: { server: `http://127.0.0.1:${this.port}`, username, password: this.secret, bypass: '<-loopback>' },
      mark: () => record.count,
      blockedError,
      blockedSince: mark => (record.count > mark ? record.blocked.at(-1) : null),
      release: () => { this.leases.delete(username); },
    };
  }

  authorized(header) {
    const match = /^basic\s+(\S+)$/i.exec(header ?? '');
    if (!match) return null;
    const decoded = Buffer.from(match[1], 'base64').toString();
    const colon = decoded.indexOf(':');
    const record = this.leases.get(decoded.slice(0, colon));
    const given = Buffer.from(decoded.slice(colon + 1));
    const secret = Buffer.from(this.secret);
    return record && colon > 0 && given.length === secret.length && timingSafeEqual(given, secret) ? record : null;
  }

  refuse(record, host) {
    record.count++;
    record.blocked.push(host);
    if (record.blocked.length > 16) record.blocked.shift();
  }

  async start() {
    const server = http.createServer((request, response) => void this.forward(request, response));
    server.on('connect', (request, socket, head) => void this.tunnel(request, socket, head));
    server.on('upgrade', (_request, socket) => socket.destroy()); // Chromium tunnels WebSockets with CONNECT.
    server.on('clientError', (_error, socket) => socket.destroy());
    await new Promise((resolve, reject) => { server.once('error', reject); server.listen(0, '127.0.0.1', resolve); });
    this.server = server;
    this.port = server.address().port;
    this.sockets = new Set();
    server.on('connection', socket => { this.sockets.add(socket); socket.on('close', () => this.sockets.delete(socket)); });
  }

  close() {
    if (!this.server) return Promise.resolve();
    const server = this.server;
    this.server = null;
    for (const socket of this.sockets) socket.destroy();
    return new Promise(resolve => server.close(() => resolve()));
  }

  async forward(request, response) {
    const record = this.authorized(request.headers['proxy-authorization']);
    if (!record) { response.writeHead(407, { 'proxy-authenticate': 'Basic realm="bca-web"', connection: 'close' }).end(); return; }
    let target;
    try { target = new URL(request.url); } catch { target = null; }
    if (!target || target.protocol !== 'http:') { response.writeHead(400, { connection: 'close' }).end(); return; }
    const port = Number(target.port) || 80;
    let verdict;
    try { verdict = await this.resolve(target.hostname, port); } catch {
      response.writeHead(502, { 'content-type': 'text/plain; charset=utf-8' }).end('BC Agents web: the host could not be resolved.\n');
      return;
    }
    if (verdict.blocked) {
      this.refuse(record, hostOf(target.hostname));
      response.writeHead(403, { 'content-type': 'text/plain; charset=utf-8', [BLOCKED_HEADER]: this.marker })
        .end('BC Agents web: local and internal addresses are blocked for task pages (BCA_WEB_ALLOW_LOCAL).\n');
      return;
    }
    if (response.destroyed || request.destroyed) return; // The browser went away during the lookup.
    const headers = { ...request.headers };
    delete headers['proxy-authorization'];
    delete headers['proxy-connection'];
    const upstream = http.request({ host: verdict.address, port, method: request.method, path: target.pathname + target.search,
      headers, setHost: false, agent: false });
    upstream.on('response', reply => {
      const raw = [];
      for (let i = 0; i < reply.rawHeaders.length; i += 2) {
        if (!HOP_BY_HOP.test(reply.rawHeaders[i])) raw.push(reply.rawHeaders[i], reply.rawHeaders[i + 1]);
      }
      response.writeHead(reply.statusCode, reply.statusMessage, raw);
      reply.pipe(response);
      reply.on('error', () => response.destroy());
    });
    upstream.on('error', () => { if (!response.headersSent) response.writeHead(502).end(); else response.destroy(); });
    response.on('close', () => upstream.destroy());
    request.pipe(upstream);
  }

  async tunnel(request, socket, head) {
    socket.on('error', () => {});
    // Read (and keep) whatever arrives while the host is looked up, so a browser that hangs up is noticed.
    let gone = false;
    const early = head?.length ? [head] : [];
    const keep = chunk => early.push(chunk);
    socket.on('data', keep);
    socket.once('end', () => { gone = true; });
    socket.once('close', () => { gone = true; });
    const record = this.authorized(request.headers['proxy-authorization']);
    if (!record) { socket.end('HTTP/1.1 407 Proxy Authentication Required\r\nProxy-Authenticate: Basic realm="bca-web"\r\nConnection: close\r\nContent-Length: 0\r\n\r\n'); return; }
    // host:port; the host is normalized as a browser would (new URL drops a default port, so it is read here).
    const authority = /^(\[[^\]]+\]|[^:/[\]]+):(\d{1,5})$/.exec(request.url ?? '');
    let target;
    try { target = authority && new URL(`http://${authority[1]}/`); } catch { target = null; }
    const port = Number(authority?.[2]);
    if (!target || !port || port > 65535) { socket.end('HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\n\r\n'); return; }
    let verdict;
    try { verdict = await this.resolve(target.hostname, port); } catch {
      socket.end('HTTP/1.1 502 Bad Gateway\r\nContent-Length: 0\r\n\r\n');
      return;
    }
    if (verdict.blocked) {
      this.refuse(record, hostOf(target.hostname));
      socket.end(`HTTP/1.1 403 Forbidden\r\n${BLOCKED_HEADER}: ${this.marker}\r\nContent-Length: 0\r\n\r\n`);
      return;
    }
    if (gone || socket.destroyed) { socket.destroy(); return; } // The browser went away during the lookup.
    socket.off('data', keep);
    socket.pause();
    const upstream = net.connect({ host: verdict.address, port });
    let connected = false;
    upstream.on('error', () => { if (!connected && socket.writable) socket.end('HTTP/1.1 502 Bad Gateway\r\nContent-Length: 0\r\n\r\n'); else socket.destroy(); });
    upstream.on('connect', () => {
      connected = true;
      socket.write('HTTP/1.1 200 Connection Established\r\n\r\n');
      for (const chunk of early) upstream.write(chunk);
      upstream.pipe(socket);
      socket.pipe(upstream);
    });
    socket.on('close', () => upstream.destroy());
    upstream.on('close', () => socket.destroy());
  }
}
