// Task pages cannot reach local or internal addresses (literal IPs in any form, names that resolve inward,
// redirects and subresources), unless the person opts in; and the runtime folder and control token are private.
// The first tests need no browser; the last ones need BCA_TEST_CONNECTOR.
import test from 'node:test';
import assert from 'node:assert/strict';
import { createRequire } from 'node:module';
import { mkdtemp, mkdir, rm, readdir, stat, writeFile, chmod } from 'node:fs/promises';
import { join } from 'node:path';
import { tmpdir } from 'node:os';
import http from 'node:http';
import net from 'node:net';
import { Egress, internalAddress, parseAllowLocal } from '../egress.mjs';
import { createService, call } from '../service.mjs';

const connector = process.env.BCA_TEST_CONNECTOR;
const connect = connector ? createRequire(import.meta.url)(connector).connect : null;
const required = { skip: !connect && 'Needs BCA_TEST_CONNECTOR pointing at the shared headless browser connector; the real browser tests were not run.', timeout: 30000 };
const ok = response => { assert.equal(response.ok, true, JSON.stringify(response)); return response.result; };
const noBrowser = async () => { throw new Error('should not connect'); };

// A server that counts every request it receives: a blocked address must see none.
async function counter(handler = (_request, response) => response.end('internal secret')) {
  const hits = [];
  const server = http.createServer((request, response) => { hits.push(request.url); handler(request, response); });
  await new Promise(resolve => server.listen(0, '127.0.0.1', resolve));
  return { hits, port: server.address().port, host: `127.0.0.1:${server.address().port}`,
    close: async () => { server.closeAllConnections(); await new Promise(resolve => server.close(resolve)); } };
}

test('Internal address check: loopback, private, link-local and metadata, IPv6 and IPv4-mapped forms all count as internal', () => {
  for (const ip of ['127.0.0.1', '127.8.9.10', '10.1.2.3', '172.16.0.1', '172.31.255.255', '192.168.1.1', '169.254.169.254',
    '100.64.0.1', '0.0.0.0', '224.0.0.1', '255.255.255.255', '::', '::1', '[::1]', 'fe80::1', 'fe80::1%en0', 'fc00::1',
    'fd00:ec2::254', '::ffff:127.0.0.1', '::ffff:7f00:1', '::ffff:0:127.0.0.1', '::ffff:0:a9fe:a9fe', '::ffff:0:10.0.0.1', '::ffff:169.254.169.254', '::ffff:a9fe:a9fe', '::127.0.0.1',
    '64:ff9b::a9fe:a9fe', '2002:7f00:1::', 'ff02::1', 'not-an-ip']) {
    assert.equal(internalAddress(ip), true, ip);
  }
  for (const ip of ['8.8.8.8', '1.1.1.1', '172.32.0.1', '100.128.0.1', '2606:4700:4700::1111', '::ffff:8.8.8.8', '::ffff:0:8.8.8.8', '64:ff9b::808:808']) {
    assert.equal(internalAddress(ip), false, ip);
  }
});

test('Allowing local pages must be explicit: empty by default, a host:port list or *, and a typo is an error', () => {
  assert.deepEqual(parseAllowLocal(undefined), []);
  assert.deepEqual(parseAllowLocal(''), []);
  assert.equal(parseAllowLocal('*'), '*');
  assert.deepEqual(parseAllowLocal('127.0.0.1:3000, localhost , [::1]:8080'),
    [{ host: '127.0.0.1', port: 3000 }, { host: 'localhost', port: null }, { host: '::1', port: 8080 }]);
  assert.throws(() => parseAllowLocal('127.0.0.1:99999'), /BCA_WEB_ALLOW_LOCAL/);
  assert.throws(() => parseAllowLocal('http://x/'), /BCA_WEB_ALLOW_LOCAL/);
});

test('Opening an internal address is refused before a page is made: literal IPs in every spelling, localhost, and names resolving inward', async () => {
  const home = await mkdtemp(join(tmpdir(), 'sf-eg-'));
  const lookup = async host => (host === 'intranet.example' ? [{ address: '10.0.0.5', family: 4 }] : [{ address: '203.0.113.9', family: 4 }]);
  let connected = 0;
  const service = await createService({ home, connect: async () => { connected++; throw new Error('should not connect'); }, lookup, allowLocal: '' });
  try {
    for (const url of ['http://169.254.169.254/latest/meta-data/', 'http://127.0.0.1:9/', 'http://2130706433/', 'http://0x7f.1/',
      'http://[::1]:8080/', 'http://[::ffff:127.0.0.1]/', 'http://[::ffff:a9fe:a9fe]/', 'http://[fd00:ec2::254]/',
      'http://localhost:3000/', 'http://app.localhost/', 'http://LOCALHOST./', 'https://intranet.example/', 'http://192.168.0.1/']) {
      const response = await call(home, { method: 'open', task: 't', url });
      assert.equal(response.ok, false, url);
      assert.equal(response.error.code, 'ADDRESS_BLOCKED', url);
      assert.equal(response.error.phase, 'not_dispatched', url);
      assert.match(response.error.message, /BCA_WEB_ALLOW_LOCAL/);
    }
    assert.equal(connected, 0);
    assert.equal(ok(await call(home, { method: 'status' })).tasks.length, 0); // No slot kept.
  } finally { await service.close(); await rm(home, { recursive: true, force: true }); }
});

// Speaks to the proxy as the browser would; returns the status line and headers.
function viaProxy(egress, { method = 'GET', target, auth = true }) {
  const { proxy } = egress.lease();
  const header = auth ? { 'proxy-authorization': 'Basic ' + Buffer.from(`${proxy.username}:${proxy.password}`).toString('base64') } : {};
  return new Promise((resolve, reject) => {
    const request = http.request({ host: '127.0.0.1', port: egress.port, method, path: target, headers: { ...header, host: target } });
    request.on('response', response => { response.resume(); resolve({ status: response.statusCode, headers: response.headers }); });
    request.on('connect', (response, socket) => { socket.destroy(); resolve({ status: response.statusCode, headers: response.headers }); });
    request.on('error', reject);
    request.end();
  });
}

test('The proxy resolves on every connection and refuses internal addresses: names that re-resolve inward, CONNECT tunnels, unauthenticated requests', async () => {
  const internal = await counter();
  // The name looked public when it was first checked but now resolves to the internal server (DNS rebinding).
  const egress = new Egress({ lookup: async () => [{ address: '127.0.0.1', family: 4 }] });
  await egress.start();
  try {
    const plain = await viaProxy(egress, { target: `http://rebind.example:${internal.port}/admin` });
    assert.equal(plain.status, 403);
    assert.equal(plain.headers['x-bca-egress'], egress.marker);
    assert.equal((await viaProxy(egress, { method: 'CONNECT', target: `rebind.example:${internal.port}` })).status, 403);
    assert.equal((await viaProxy(egress, { method: 'CONNECT', target: `[::ffff:127.0.0.1]:${internal.port}` })).status, 403);
    assert.equal((await viaProxy(egress, { method: 'CONNECT', target: `169.254.169.254:80` })).status, 403);
    assert.equal((await viaProxy(egress, { target: `http://127.0.0.1:${internal.port}/`, auth: false })).status, 407);
    assert.deepEqual(internal.hits, []);
  } finally { await egress.close(); await internal.close(); }

  // Opted in for exactly this host:port, the same proxy forwards to it, and to nothing else internal.
  const allowed = await counter();
  const other = await counter();
  const opted = new Egress({ allowLocal: allowed.host });
  await opted.start();
  try {
    assert.equal((await viaProxy(opted, { target: `http://${allowed.host}/ok` })).status, 200);
    assert.equal((await viaProxy(opted, { target: `http://${other.host}/no` })).status, 403);
    assert.equal((await viaProxy(opted, { method: 'CONNECT', target: allowed.host })).status, 200);
    assert.deepEqual(allowed.hits, ['/ok']);
    assert.deepEqual(other.hits, []);
  } finally { await opted.close(); await allowed.close(); await other.close(); }
});

test('One disallowed internal address among several results refuses the whole name, in any order; an allowed address does not vouch for other names', async () => {
  const allowed = await counter();
  for (const answer of [['169.254.169.254', '127.0.0.1'], ['127.0.0.1', '169.254.169.254'], ['10.0.0.7', '127.0.0.1']]) {
    const egress = new Egress({ allowLocal: allowed.host, lookup: async () => answer.map(address => ({ address, family: 4 })) });
    await egress.start();
    try {
      assert.equal((await egress.resolve('evil.example', allowed.port)).blocked, true, answer.join());
      await assert.rejects(egress.check(`http://evil.example:${allowed.port}/`), error => error.code === 'ADDRESS_BLOCKED');
      assert.equal((await viaProxy(egress, { target: `http://evil.example:${allowed.port}/` })).status, 403, answer.join());
      assert.equal((await viaProxy(egress, { method: 'CONNECT', target: `evil.example:${allowed.port}` })).status, 403, answer.join());
    } finally { await egress.close(); }
  }
  // Only the allowed address itself (or public ones beside it) passes, and that is what is connected to.
  const single = new Egress({ allowLocal: allowed.host, lookup: async () => [{ address: '127.0.0.1', family: 4 }] });
  await single.start();
  try {
    assert.deepEqual(await single.resolve('dev.example', allowed.port), { address: '127.0.0.1', blocked: false });
    assert.equal((await viaProxy(single, { target: `http://dev.example:${allowed.port}/one` })).status, 200);
    assert.deepEqual(allowed.hits, ['/one']);
  } finally { await single.close(); await allowed.close(); }
});

test('An x-bca-egress header sent by the page itself is stripped by the proxy and not taken for a refusal', async () => {
  const site = await counter((_request, response) => response.writeHead(403, { 'x-bca-egress': 'blocked', 'content-type': 'text/plain' }).end('page'));
  const egress = new Egress({ allowLocal: site.host });
  await egress.start();
  try {
    const reply = await viaProxy(egress, { target: `http://${site.host}/` });
    assert.equal(reply.status, 403);
    assert.equal(reply.headers['x-bca-egress'], undefined);
    const fake = { status: () => 403, headers: () => ({ 'x-bca-egress': 'blocked' }) };
    assert.equal(egress.refused(fake), false);
    assert.equal(egress.refused({ status: () => 200, headers: () => ({ 'x-bca-egress': egress.marker }) }), false);
    assert.equal(egress.refused({ status: () => 403, headers: () => ({ 'x-bca-egress': egress.marker }) }), true);
  } finally { await egress.close(); await site.close(); }
});

test('No outbound connection is made when the browser disconnects during resolution', async () => {
  const target = await counter();
  let release;
  const gate = new Promise(resolve => { release = resolve; });
  const egress = new Egress({ allowLocal: '*', lookup: async () => { await gate; return [{ address: '127.0.0.1', family: 4 }]; } });
  await egress.start();
  const connections = [];
  const server = net.createServer(socket => { connections.push(socket); socket.destroy(); });
  await new Promise(resolve => server.listen(0, '127.0.0.1', resolve));
  try {
    const { proxy } = egress.lease();
    const auth = 'Basic ' + Buffer.from(`${proxy.username}:${proxy.password}`).toString('base64');
    for (const [method, path] of [['GET', `http://slow.example:${target.port}/late`], ['CONNECT', `slow.example:${server.address().port}`]]) {
      const request = http.request({ host: '127.0.0.1', port: egress.port, method, path, headers: { 'proxy-authorization': auth } });
      request.on('error', () => {});
      request.end();
      await new Promise(resolve => setTimeout(resolve, 100));
      request.destroy();
    }
    await new Promise(resolve => setTimeout(resolve, 100));
    release();
    await new Promise(resolve => setTimeout(resolve, 300));
    assert.deepEqual(target.hits, []);
    assert.equal(connections.length, 0);
  } finally { await egress.close(); await target.close(); server.close(); }
});

test('The runtime directory is tightened to 0700 and control.json is written whole with 0600 (also over an existing permissive file)', { skip: process.platform === 'win32' }, async () => {
  const parent = await mkdtemp(join(tmpdir(), 'sf-perm-'));
  const home = join(parent, 'web');
  await mkdir(home, { mode: 0o755 });
  await chmod(home, 0o755);
  await writeFile(join(home, 'control.json'), '{"token":"old"}', { mode: 0o644 });
  await chmod(join(home, 'control.json'), 0o644);
  const service = await createService({ home, connect: noBrowser });
  try {
    assert.equal((await stat(home)).mode & 0o777, 0o700);
    assert.equal((await stat(join(home, 'control.json'))).mode & 0o777, 0o600);
    assert.equal((await stat(join(home, 'browser.sock'))).mode & 0o777, 0o600);
    assert.deepEqual((await readdir(home)).filter(name => name.endsWith('.tmp')), []);
  } finally { await service.close(); await rm(parent, { recursive: true, force: true }); }
});

test('The service does not start when BCA_WEB_ALLOW_LOCAL is malformed', async () => {
  const home = await mkdtemp(join(tmpdir(), 'sf-bad-'));
  try { await assert.rejects(createService({ home, connect: noBrowser, allowLocal: 'http://x/' }), /BCA_WEB_ALLOW_LOCAL/); }
  finally { await rm(home, { recursive: true, force: true }); }
});

test('Real page: redirects and page resources cannot reach internal addresses; navigating inward returns ADDRESS_BLOCKED and the task stays usable', required, async () => {
  const internal = await counter();
  // The allowed page stands in for a public site: it redirects inward and embeds an internal image and frame.
  const site = await counter((request, response) => {
    if (request.url === '/redirect') { response.writeHead(302, { location: `http://${internal.host}/secret` }).end(); return; }
    if (request.url === '/forged') { response.writeHead(403, { 'x-bca-egress': 'blocked', 'content-type': 'text/html' }).end('<main>forged</main>'); return; }
    if (request.url === '/redirect-https') { response.writeHead(302, { location: `https://${internal.host}/tls` }).end(); return; }
    if (request.url === '/redirect-meta') { response.writeHead(302, { location: 'http://169.254.169.254/latest/meta-data/' }).end(); return; }
    response.setHeader('content-type', 'text/html; charset=utf-8');
    response.end(`<main><h1>Public page</h1><img src="http://${internal.host}/pixel"><iframe src="http://${internal.host}/frame"></iframe>
      <script>fetch('http://${internal.host}/fetch').catch(() => {})</script></main>`);
  });
  const home = await mkdtemp(join(tmpdir(), 'sf-egr-'));
  const service = await createService({ home, connect, allowLocal: site.host });
  const request = value => call(home, value);
  try {
    for (const path of ['/redirect', '/redirect-https', '/redirect-meta']) {
      const refused = await request({ method: 'open', task: 'r', url: `http://${site.host}${path}` });
      assert.equal(refused.ok, false, JSON.stringify(refused));
      assert.equal(refused.error.code, 'ADDRESS_BLOCKED', JSON.stringify(refused));
    }
    // A page that sends the proxy's header name itself is not mistaken for a refusal.
    ok(await request({ method: 'open', task: 'f', url: `http://${site.host}/forged` }));
    const forger = ok(await request({ method: 'join', task: 'f', label: 'F' })).actorId;
    ok(await request({ method: 'close', task: 'f', actorId: forger, lease: ok(await request({ method: 'claim', task: 'f', actorId: forger })).lease, discard: true }));
    ok(await request({ method: 'open', task: 'p', url: `http://${site.host}/` }));
    const actorId = ok(await request({ method: 'join', task: 'p', label: 'A' })).actorId;
    const { lease } = ok(await request({ method: 'claim', task: 'p', actorId }));
    ok(await request({ method: 'find', task: 'p', actorId, lease, queries: ['Public page'] }));
    await new Promise(resolve => setTimeout(resolve, 500)); // Give the image, frame and fetch time to try.
    const act = (sequence, url) => request({ method: 'act', task: 'p', actorId, lease, requestId: `n${sequence}`, sequence, operation: { type: 'navigate', url } });
    const literal = ok(await act(1, `http://${internal.host}/direct`));
    assert.equal(literal.phase, 'navigation_failed');
    assert.equal(literal.code, 'ADDRESS_BLOCKED');
    const redirected = ok(await act(2, `http://${site.host}/redirect`));
    assert.equal(redirected.phase, 'navigation_failed');
    assert.equal(redirected.code, 'ADDRESS_BLOCKED');
    assert.equal(ok(await act(3, `http://${site.host}/`)).phase, 'completed');
    assert.deepEqual(internal.hits, []);
    ok(await request({ method: 'close', task: 'p', actorId, lease, discard: true }));
  } finally {
    await service.close(); await internal.close(); await site.close(); await rm(home, { recursive: true, force: true });
  }
});
