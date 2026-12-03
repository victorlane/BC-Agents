// Concurrency, timeout and recovery: slot reservation, hung pages, failed connections, large status, the
// run lock and the sysctl fallback. Most run without a browser; the last ones need BCA_TEST_CONNECTOR.
import test from 'node:test';
import assert from 'node:assert/strict';
import { createRequire } from 'node:module';
import { mkdtemp, rm, readFile, writeFile, utimes, lstat } from 'node:fs/promises';
import { join } from 'node:path';
import { tmpdir } from 'node:os';
import os from 'node:os';
import net from 'node:net';
import { spawn } from 'node:child_process';
import { once } from 'node:events';
import { randomUUID } from 'node:crypto';
import { Broker, MAX_RESULT } from '../broker.mjs';
import { BrowserError, PlaywrightProvider } from '../playwright.mjs';
import { createService, call } from '../service.mjs';
import { fixture } from './fixture.mjs';

const connector = process.env.BCA_TEST_CONNECTOR;
const connect = connector ? createRequire(import.meta.url)(connector).connect : null;
const required = { skip: !connect && 'Needs BCA_TEST_CONNECTOR pointing at the shared headless browser connector; the real browser tests were not run.', timeout: 30000 };
const ok = response => { assert.equal(response.ok, true, JSON.stringify(response)); return response.result; };
const sleep = ms => new Promise(resolve => setTimeout(resolve, ms));
// Waits for a fake provider to be reached: the broker saves its state first, which can take a while on a slow disk.
async function until(ready, ms = 5000) {
  const deadline = Date.now() + ms;
  while (!ready()) { if (Date.now() > deadline) throw new Error('timed out waiting for the provider call'); await sleep(5); }
}
const token = 'c'.repeat(64);
const url = 'http://127.0.0.1:9/';

// Opens take a moment, as a real page does, and count how many are open at once.
function fakeProvider() {
  const provider = { live: 0, peak: 0,
    async open() { provider.live++; provider.peak = Math.max(provider.peak, provider.live); await sleep(5); return { pageId: randomUUID(), observation: null }; },
    async close() { provider.live--; } };
  return provider;
}

async function broker(provider, limit) {
  const home = await mkdtemp(join(tmpdir(), 'sf-h-'));
  const value = new Broker({ home, provider, controlToken: token, capacity: () => ({ limit, basis: { test: true } }) });
  await value.init();
  return { broker: value, request: request => value.request(request), done: () => rm(home, { recursive: true, force: true }) };
}

test('Concurrent reservations: one release waking several waiters does not overbook, a same-named task is not overwritten, and no page leaks', { timeout: 20000 }, async () => {
  const provider = fakeProvider();
  const b = await broker(provider, 1);
  try {
    ok(await b.request({ method: 'open', task: 'a', url }));
    const waiting = ['b', 'c', 'd', 'b'].map(task => b.request({ method: 'open', task, url }));
    await sleep(20);
    assert.equal(b.broker.slotWaiters.size, 4);
    ok(await b.request({ method: 'close', task: 'a', controlToken: token, discard: true }));
    await sleep(50);
    assert(b.broker.tasks.size <= 1, `tasks: ${[...b.broker.tasks.keys()]}`);
    assert(provider.peak <= 1, `pages open at once: ${provider.peak}`);
    const results = Promise.all(waiting);
    let finished = false;
    void results.then(() => { finished = true; });
    while (!finished) {
      for (const task of [...b.broker.tasks.values()]) {
        if (task.state === 'active') ok(await b.request({ method: 'close', task: task.id, controlToken: token, discard: true }));
      }
      assert(provider.peak <= 1 && b.broker.tasks.size <= 1);
      await sleep(20);
    }
    const settled = await results;
    assert.deepEqual(settled.filter(r => r.ok).map(r => r.result.task).sort(), ['b', 'c', 'd']);
    assert.deepEqual(settled.filter(r => !r.ok).map(r => r.error.code), ['TASK_EXISTS']);
    for (const task of [...b.broker.tasks.keys()]) ok(await b.request({ method: 'close', task, controlToken: token, discard: true }));
    assert.equal(provider.live, 0);
  } finally { await b.done(); }
});

test('A page stuck in a script: evaluate and CDP calls fail on time, the task stops being in flight and can be released', { timeout: 10000 }, async () => {
  const never = () => new Promise(() => {});
  const frame = { frameTree: { frame: { loaderId: 'L', id: 'F' } } };
  const hungPage = { page: { evaluate: never, url: () => url }, cdp: { send: async () => frame } };
  const hungCdp = { page: { evaluate: async () => false, url: () => url }, cdp: { send: never } };
  const provider = new PlaywrightProvider(null, { actionTimeout: 200 });
  for (const resource of [hungPage, hungCdp]) {
    await assert.rejects(provider.observe(resource), error => error.code === 'PAGE_UNRESPONSIVE' && error.phase === 'not_dispatched');
  }
  await assert.rejects(provider.find(hungCdp, ['x'], null), error => error.code === 'PAGE_UNRESPONSIVE');

  // Through the broker: the read fails in time, the task is free again and its actor can release it.
  class Hung extends PlaywrightProvider { async open() { return { ...hungPage, pageId: randomUUID(), observation: null }; } async close() {} }
  const b = await broker(new Hung(null, { actionTimeout: 200 }), 2);
  try {
    ok(await b.request({ method: 'open', task: 'hung', url }));
    const actorId = ok(await b.request({ method: 'join', task: 'hung', label: 'A' })).actorId;
    const { lease } = ok(await b.request({ method: 'claim', task: 'hung', actorId }));
    const read = await b.request({ method: 'observe', task: 'hung', actorId, lease });
    assert.equal(read.error.code, 'PAGE_UNRESPONSIVE');
    assert.equal(ok(await b.request({ method: 'status' })).tasks[0].inFlight, false);
    ok(await b.request({ method: 'close', task: 'hung', actorId, lease, discard: true }));
  } finally { await b.done(); }
});

test('The owner can force-release a task still in flight; when release fails the task returns to its previous state instead of sticking in disposing', { timeout: 10000 }, async () => {
  let failClose = true;
  let finishRead;
  const provider = { ...fakeProvider(),
    async observe() { await new Promise(resolve => { finishRead = resolve; }); throw new Error('closed'); },
    async close() { if (failClose) throw new BrowserError('DISPOSE_FAILED', 'x', 'outcome_unknown'); } };
  const b = await broker(provider, 2);
  try {
    ok(await b.request({ method: 'open', task: 'busy', url }));
    const actorId = ok(await b.request({ method: 'join', task: 'busy', label: 'A' })).actorId;
    const { lease } = ok(await b.request({ method: 'claim', task: 'busy', actorId }));
    const read = b.request({ method: 'observe', task: 'busy', actorId, lease });
    await sleep(10);
    const close = { method: 'close', task: 'busy', controlToken: token, discard: true };
    assert.equal((await b.request(close)).error.code, 'BUSY');
    assert.equal((await b.request({ ...close, force: true, controlToken: 'wrong' })).error.code, 'CONTROL_REQUIRED');
    assert.equal((await b.request({ ...close, force: true })).error.code, 'DISPOSE_FAILED');
    const kept = b.broker.tasks.get('busy');
    assert.deepEqual([kept.state, kept.inFlight], ['active', true]);
    failClose = false;
    ok(await b.request({ ...close, force: true }));
    assert.equal(b.broker.tasks.size, 0);
    finishRead();
    assert.equal((await read).ok, false);
  } finally { await b.done(); }
});

test('After a failed connection or a browser disconnect the old connection is not reused; the next call reconnects', { timeout: 5000 }, async () => {
  let calls = 0;
  const handlers = [];
  const browser = { newBrowserCDPSession: async () => ({ send: async () => ({ userAgent: 'HeadlessChrome/1' }), detach: async () => {} }),
    on: (event, handler) => { if (event === 'disconnected') handlers.push(handler); }, isConnected: () => true, close: async () => {} };
  const provider = new PlaywrightProvider(async () => {
    if (++calls === 1) throw new BrowserError('CONNECTION_UNAVAILABLE', 'transient');
    return browser;
  }, { actionTimeout: 200 });
  await assert.rejects(provider.browser(), error => error.code === 'CONNECTION_UNAVAILABLE');
  assert.equal(await provider.browser(), browser);
  assert.equal(await provider.browser(), browser);
  assert.equal(calls, 2);
  for (const handler of handlers) handler();
  assert.equal(await provider.browser(), browser);
  assert.equal(calls, 3);

  // A connection that never answers the version check fails in time and is not kept either.
  const silent = { ...browser, newBrowserCDPSession: () => new Promise(() => {}) };
  let attempts = 0;
  const stuck = new PlaywrightProvider(async () => (++attempts === 1 ? silent : browser), { actionTimeout: 200 });
  await assert.rejects(stuck.browser(), error => error.code === 'CONNECTION_UNAVAILABLE');
  assert.equal(await stuck.browser(), browser);
});

test('status still answers with many tasks and waiters: shortened and marked, with the full state available per task', { timeout: 20000 }, async () => {
  const home = await mkdtemp(join(tmpdir(), 'sf-st-'));
  const service = await createService({ home, connect: async () => { throw new Error('should not connect'); }, capacity: () => ({ limit: 32, basis: { test: true } }) });
  Object.assign(service.provider, fakeProvider());
  try {
    const label = '€'.repeat(64); // 64 characters but 192 bytes, so the full status cannot fit in one answer
    for (let i = 0; i < 8; i++) {
      const task = `t${i}`;
      ok(await call(home, { method: 'open', task, url }));
      for (let j = 0; j < 32; j++) {
        const actorId = ok(await call(home, { method: 'join', task, label })).actorId;
        ok(await call(home, { method: 'claim', task, actorId }));
      }
    }
    const status = ok(await call(home, { method: 'status' }));
    assert.equal(status.truncated, true);
    assert.equal(status.tasks.length, 8);
    assert.equal(status.tasks[0].queueLength, 31);
    assert.equal(status.capacity.used, 8);
    const one = ok(await call(home, { method: 'status', task: 't3' }));
    assert.equal(one.truncated, undefined);
    assert.deepEqual([one.tasks.length, one.tasks[0].task, one.tasks[0].queue.length], [1, 't3', 31]);
    assert(Buffer.byteLength(JSON.stringify(status)) < MAX_RESULT);
    for (let i = 0; i < 8; i++) ok(await call(home, { method: 'close', task: `t${i}`, controlToken: service.controlToken, discard: true }));
  } finally { await service.close(); await rm(home, { recursive: true, force: true }); }
});

async function deadPid(socketPath) {
  // A process that held the socket and died without cleaning up, as after a crash or SIGKILL.
  const child = spawn(process.execPath, ['-e', `require('net').createServer().listen(${JSON.stringify(socketPath)}, () => console.log('up'))`], { stdio: ['ignore', 'pipe', 'inherit'] });
  await once(child.stdout, 'data');
  const exited = once(child, 'exit');
  child.kill('SIGKILL');
  await exited;
  return child.pid;
}

test('Run lock: a lock and socket left by an old process are taken over by exactly one new service; an empty lock file no longer blocks startup forever', { timeout: 20000 }, async () => {
  const home = await mkdtemp(join(tmpdir(), 'sf-lock-'));
  const lockPath = join(home, 'runtime.lock');
  const socketPath = join(home, 'browser.sock');
  const options = { home, connect: async () => { throw new Error('should not connect'); } };
  try {
    for (let round = 0; round < 5; round++) {
      const pid = await deadPid(socketPath);
      assert((await lstat(socketPath)).isSocket());
      await writeFile(lockPath, JSON.stringify({ kind: 'bca-browser-v1', pid, nonce: randomUUID() }));
      const started = await Promise.allSettled([createService(options), createService(options), createService(options)]);
      const winners = started.filter(result => result.status === 'fulfilled').map(result => result.value);
      assert.equal(winners.length, 1, started.map(result => result.reason?.message).join(' | '));
      // The one that won still owns the lock and a live socket.
      assert.equal(ok(await call(home, { method: 'status' })).epoch, winners[0].broker.epoch);
      await winners[0].close();
    }

    // A lock emptied by a crash mid-write: refused while it could still be someone starting, then taken over.
    await writeFile(lockPath, '');
    await assert.rejects(createService(options), /is starting/);
    const old = new Date(Date.now() - 60000);
    await utimes(lockPath, old, old);
    const service = await createService(options);
    assert.equal(JSON.parse(await readFile(lockPath, 'utf8')).pid, process.pid);
    await service.close();
    await assert.rejects(lstat(lockPath), { code: 'ENOENT' });
  } finally { await rm(home, { recursive: true, force: true }); }
});

test('After stop no new task opens, and the service stops even when the caller disconnects early', { timeout: 10000 }, async () => {
  const home = await mkdtemp(join(tmpdir(), 'sf-stop-'));
  const service = await createService({ home, connect: async () => { throw new Error('should not connect'); } });
  Object.assign(service.provider, fakeProvider());
  try {
    // The caller sends stop and hangs up at once, before the answer is written.
    const socket = net.connect(service.socketPath);
    socket.on('error', () => {});
    await once(socket, 'connect');
    socket.write(JSON.stringify({ method: 'stop', controlToken: service.controlToken }) + '\n', () => socket.destroy());
    await once(socket, 'close');
    await service.closed;
    await assert.rejects(call(home, { method: 'open', task: 'late', url }), error => error.phase === 'not_dispatched');
    assert.equal(service.broker.tasks.size, 0);
  } finally { await rm(home, { recursive: true, force: true }); }
});

test('A missing sysctl or odd output falls back to free memory without failing the service', { timeout: 5000 }, async () => {
  const { availableMemory } = await import('../capacity.mjs');
  assert.equal(typeof availableMemory, 'function');
  assert.equal(availableMemory({ platform: 'darwin', read: () => '50\n' }), os.totalmem() / 2);
  for (const read of [() => { throw Object.assign(new Error('missing'), { code: 'ENOENT' }); }, () => 'garbage', () => '0']) {
    const value = availableMemory({ platform: 'darwin', read });
    assert(Number.isFinite(value) && value > 0 && value <= os.totalmem());
  }
  assert(availableMemory({ platform: 'linux', read: () => { throw new Error('not used'); } }) > 0);
});

async function realService(options = {}) {
  const home = await mkdtemp(join(tmpdir(), 'sf-r-'));
  const web = await fixture();
  const service = await createService({ home, connect, allowLocal: new URL(web.url).host, ...options });
  return { home, web, service, request: value => call(home, value),
    cleanup: async () => { await service.close(); await web.close(); await rm(home, { recursive: true, force: true }); } };
}

test('Real page in an endless loop: reads fail on time, the task stops being in flight, and the service can stop after release', required, async () => {
  const s = await realService({ providerOptions: { actionTimeout: 800, navigationTimeout: 5000 } });
  try {
    ok(await s.request({ method: 'open', task: 'loop', url: s.web.url + 'hang' }));
    const actorId = ok(await s.request({ method: 'join', task: 'loop', label: 'A' })).actorId;
    const { lease } = ok(await s.request({ method: 'claim', task: 'loop', actorId }));
    await sleep(600);
    for (const method of ['observe', 'find']) {
      const started = Date.now();
      const read = await s.request({ method, task: 'loop', actorId, lease, ...(method === 'find' ? { queries: ['Button'] } : {}) });
      assert.equal(read.ok, false);
      assert(['PAGE_UNRESPONSIVE', 'READ_FAILED'].includes(read.error.code), JSON.stringify(read.error));
      assert(Date.now() - started < 5000);
    }
    assert.equal(ok(await s.request({ method: 'status' })).tasks[0].inFlight, false);
    ok(await s.request({ method: 'close', task: 'loop', actorId, lease, discard: true }));
    assert.equal(s.service.provider.owned.size, 0);
  } finally { await s.cleanup(); }
});

test('After the real browser connection drops, the next open reconnects', required, async () => {
  const s = await realService();
  try {
    ok(await s.request({ method: 'open', task: 'first', url: s.web.url }));
    ok(await s.request({ method: 'close', task: 'first', controlToken: s.service.controlToken, discard: true }));
    const browser = await s.service.provider.connection;
    await browser.close(); // Only our connection; the shared browser server keeps running.
    const second = await s.request({ method: 'open', task: 'second', url: s.web.url });
    ok(second);
    assert.notEqual(await s.service.provider.connection, browser);
    ok(await s.request({ method: 'close', task: 'second', controlToken: s.service.controlToken, discard: true }));
  } finally { await s.cleanup(); }
});

// ---- Review round 2 (#267) ----

test('A rolled-back force release does not rewrite the in-flight state of a finished call: the task is no longer BUSY after the read ends', { timeout: 10000 }, async () => {
  let finishRead;
  let failClose;
  const provider = { ...fakeProvider(),
    async observe() { if (!finishRead) await new Promise(resolve => { finishRead = resolve; }); return { id: 'o', pageId: 'p', documentId: 'd', text: '{}' }; },
    async close() { await new Promise((_, reject) => { failClose = () => reject(new BrowserError('DISPOSE_FAILED', 'x', 'outcome_unknown')); }); } };
  const b = await broker(provider, 2);
  try {
    ok(await b.request({ method: 'open', task: 't', url }));
    const actorId = ok(await b.request({ method: 'join', task: 't', label: 'A' })).actorId;
    const { lease } = ok(await b.request({ method: 'claim', task: 't', actorId }));
    const read = b.request({ method: 'observe', task: 't', actorId, lease });
    await until(() => finishRead); // The read is in the provider.
    const close = b.request({ method: 'close', task: 't', controlToken: token, discard: true, force: true });
    await until(() => failClose); // The forced release is in the provider too.
    assert.equal((await b.request({ method: 'close', task: 't', controlToken: token, discard: true, force: true })).error.code, 'BUSY');
    finishRead();
    ok(await read);
    failClose();
    assert.equal((await close).error.code, 'DISPOSE_FAILED');
    const status = ok(await b.request({ method: 'status' })).tasks[0];
    assert.deepEqual([status.state, status.inFlight], ['active', false]);
    ok(await b.request({ method: 'observe', task: 't', actorId, lease }));
  } finally { await b.done(); }
});

function fakeBrowser(context) {
  return { newBrowserCDPSession: async () => ({ send: async () => ({ userAgent: 'HeadlessChrome/1' }), detach: async () => {} }),
    on: () => {}, isConnected: () => true, close: async () => {}, newContext: () => context() };
}
function fakeContext({ newPage = async () => ({}), close = async () => {} } = {}) {
  const context = { closed: 0, setDefaultTimeout() {}, setDefaultNavigationTimeout() {}, pages: () => [], newPage,
    newCDPSession: async () => ({ send: async () => ({ frameTree: { frame: { id: 'F', loaderId: 'L' } } }), on() {} }),
    close: async () => { await close(); context.closed++; } };
  return context;
}

test('Page creation has an overall deadline: a late context is closed when it arrives and holds its slot until then', { timeout: 10000 }, async () => {
  const context = fakeContext();
  let arrive;
  const browser = fakeBrowser(() => new Promise(resolve => { arrive = () => resolve(context); }));
  const provider = new PlaywrightProvider(async () => browser, { actionTimeout: 100, openTimeout: 200 });
  const b = await broker(provider, 1);
  try {
    const started = Date.now();
    assert.equal((await b.request({ method: 'open', task: 'slow', url })).error.code, 'PAGE_UNRESPONSIVE');
    assert(Date.now() - started < 2000);
    assert.equal(b.broker.tasks.size, 0);
    assert.equal(ok(await b.request({ method: 'status' })).capacity.used, 1);
    assert.equal((await b.request({ method: 'open', task: 'next', url, wait: false })).error.code, 'CAPACITY_REACHED');
    arrive();
    await sleep(50);
    assert.equal(context.closed, 1);
    assert.equal(ok(await b.request({ method: 'status' })).capacity.used, 0);
    assert.equal(provider.owned.size, 0);
  } finally { await b.done(); }
});

test('When page creation fails and the page cannot be closed, its ownership and slot are kept until the owner releases it', { timeout: 10000 }, async () => {
  let closeWorks = false;
  const context = fakeContext({ newPage: async () => { throw new Error('newPage failed'); },
    close: async () => { if (!closeWorks) throw new Error('close failed'); } });
  const provider = new PlaywrightProvider(async () => fakeBrowser(async () => context), { actionTimeout: 100, openTimeout: 500 });
  const b = await broker(provider, 2);
  try {
    assert.equal((await b.request({ method: 'open', task: 'stuck', url })).error.code, 'DISPOSE_FAILED');
    assert.equal(provider.owned.has(context), true);
    const status = ok(await b.request({ method: 'status' }));
    assert.deepEqual([status.capacity.used, status.tasks[0].state], [1, 'paused']);
    assert.equal((await b.request({ method: 'close', task: 'stuck', controlToken: token, discard: true })).error.code, 'DISPOSE_FAILED');
    assert.equal(b.broker.used(), 1);
    closeWorks = true;
    ok(await b.request({ method: 'close', task: 'stuck', controlToken: token, discard: true }));
    assert.deepEqual([b.broker.used(), provider.owned.size], [0, 0]);
  } finally { await b.done(); }
});

test('The startup guard is held by a process: however old, it is not taken by path, and it is released when the holder exits', { timeout: 20000 }, async () => {
  const service = await import('../service.mjs');
  assert.equal(typeof service.takeoverGuard, 'function');
  const home = await mkdtemp(join(tmpdir(), 'sf-guard-'));
  const lockPath = join(home, 'runtime.lock');
  const options = { home, connect: async () => { throw new Error('should not connect'); } };
  let holder;
  try {
    const pid = await deadPid(join(home, 'browser.sock'));
    await writeFile(lockPath, JSON.stringify({ kind: 'bca-browser-v1', pid, nonce: randomUUID() }));
    // A holder in this process that is merely slow: however old, its guard is not taken away.
    const release = await service.takeoverGuard(home);
    const old = new Date(Date.now() - 3600000);
    for (const name of ['runtime.lock.guard', 'runtime.lock.takeover']) await utimes(join(home, name), old, old).catch(() => {});
    await assert.rejects(createService(options), /starting or taking over/);
    assert((await lstat(join(home, 'browser.sock'))).isSocket()); // The stale socket was not touched meanwhile.
    await release();

    // A holder that dies (SIGKILL) releases it with its process.
    holder = spawn(process.execPath, ['--input-type=module', '-e',
      `const { takeoverGuard } = await import(${JSON.stringify(new URL('../service.mjs', import.meta.url).href)}); await takeoverGuard(${JSON.stringify(home)}); console.log('held'); setInterval(() => {}, 1000);`],
      { stdio: ['ignore', 'pipe', 'inherit'] });
    await once(holder.stdout, 'data');
    await assert.rejects(createService(options), /starting or taking over/);
    const exited = once(holder, 'exit');
    holder.kill('SIGKILL');
    await exited;
    holder = null;
    const started = await createService(options);
    assert.equal(JSON.parse(await readFile(lockPath, 'utf8')).pid, process.pid);
    await started.close();
  } finally { holder?.kill('SIGKILL'); await rm(home, { recursive: true, force: true }); }
});

test('With an automatic capacity above 32, status still stays under 32 KiB, and paging by cursor returns every task', { timeout: 30000 }, async () => {
  const home = await mkdtemp(join(tmpdir(), 'sf-page-'));
  const service = await createService({ home, connect: async () => { throw new Error('should not connect'); }, capacity: () => ({ limit: 256, basis: { cpus: 128 } }) });
  Object.assign(service.provider, fakeProvider());
  try {
    const names = Array.from({ length: 200 }, (_, i) => `research-task-${String(i).padStart(3, '0')}-${'x'.repeat(40)}`);
    for (const task of names) ok(await call(home, { method: 'open', task, url }));
    const seen = [];
    let cursor;
    let pages = 0;
    do {
      const page = ok(await call(home, { method: 'status', ...(cursor === undefined ? {} : { cursor }) }));
      assert.equal(page.truncated, true);
      assert.equal(page.total.tasks, 200);
      seen.push(...page.tasks.map(task => task.task));
      cursor = page.nextCursor;
      pages++;
    } while (cursor !== null && pages < 50);
    assert(pages > 1);
    assert.deepEqual(seen, names);
    assert.equal((await call(home, { method: 'status', cursor: -1 })).error.code, 'INVALID_REQUEST');
    for (const task of names) ok(await call(home, { method: 'close', task, controlToken: service.controlToken, discard: true }));
  } finally { await service.close(); await rm(home, { recursive: true, force: true }); }
});

// A page whose frame and isolated world answer, with the given body state, locator and response.
function readableResource({ bodyBuilt = true, locator, response = null, document = null }) {
  return { pageId: 'p', observation: null, response, document,
    page: { url: () => url, evaluate: async () => !bodyBuilt ? true : false, locator: () => locator, getByRole: () => locator },
    cdp: { send: async method => method === 'Page.getFrameTree' ? { frameTree: { frame: { id: 'F', loaderId: 'L' } } }
      : method === 'Page.createIsolatedWorld' ? { executionContextId: 1 } : { result: { value: bodyBuilt } } } };
}

test('Read limits apply at the source: over-limit text, observations and HTML are not transferred whole before the check', { timeout: 10000 }, async () => {
  const provider = new PlaywrightProvider(null, { actionTimeout: 500 });
  const huge = 'x'.repeat(300 * 1024);
  const locator = {
    evaluate: async (fn, arg) => fn({ innerText: huge, getElementsByTagName: () => ({ length: 10 }) }, arg),
    innerText: async () => { throw new Error('the whole text was transferred'); },
    ariaSnapshotJSON: async () => { throw new Error('the whole tree was built'); },
  };
  await assert.rejects(provider.find(readableResource({ locator }), ['x'], null), error => error.code === 'READ_TOO_LARGE');
  await assert.rejects(provider.observe(readableResource({ locator }), null), error => error.code === 'OBSERVATION_TOO_LARGE');
  const response = { url: () => url, headers: () => ({}), text: async () => { throw new Error('the whole body was transferred'); } };
  await assert.rejects(provider.find(readableResource({ bodyBuilt: false, response, document: { url, bytes: 5 * 1024 * 1024 } }), ['x'], null),
    error => error.code === 'READ_TOO_LARGE');
  await assert.rejects(provider.find(readableResource({ bodyBuilt: false, response, document: null }), ['x'], null),
    error => error.code === 'PAGE_NOT_READY');
});

test('Real page: oversized text, observations and chunked HTML with an unbuilt body are all refused before transfer', required, async () => {
  const s = await realService();
  try {
    for (const [task, path] of [['huge', 'read-huge'], ['huge-html', 'blocked-head-huge']]) {
      ok(await s.request({ method: 'open', task, url: s.web.url + path }));
    }
    const lease = async task => {
      const actorId = ok(await s.request({ method: 'join', task, label: 'A' })).actorId;
      return { actorId, lease: ok(await s.request({ method: 'claim', task, actorId })).lease };
    };
    const resource = s.service.broker.tasks.get('huge').resource;
    const Locator = Object.getPrototypeOf(resource.page.locator('body'));
    const calls = { innerText: 0, ariaSnapshotJSON: 0, text: 0 };
    const spies = {};
    for (const name of ['innerText', 'ariaSnapshotJSON']) {
      spies[name] = Locator[name];
      Locator[name] = function (...args) { calls[name]++; return spies[name].apply(this, args); };
    }
    try {
      const a = await lease('huge');
      assert.equal((await s.request({ method: 'find', task: 'huge', ...a, queries: ['Overlong'] })).error.code, 'READ_TOO_LARGE');
      assert.equal((await s.request({ method: 'observe', task: 'huge', ...a })).error.code, 'OBSERVATION_TOO_LARGE');
      const html = s.service.broker.tasks.get('huge-html').resource;
      await html.page.waitForTimeout(500);
      const original = html.response.text.bind(html.response);
      html.response.text = () => { calls.text++; return original(); };
      const b = await lease('huge-html');
      assert.equal((await s.request({ method: 'find', task: 'huge-html', ...b, queries: ['HUGE'] })).error.code, 'READ_TOO_LARGE');
      assert.deepEqual(calls, { innerText: 0, ariaSnapshotJSON: 0, text: 0 });
    } finally { for (const name of Object.keys(spies)) Locator[name] = spies[name]; }
    for (const task of ['huge', 'huge-html']) ok(await s.request({ method: 'close', task, controlToken: s.service.controlToken, discard: true }));
  } finally { s.web.releaseSlow(); await s.cleanup(); }
});

// ---- Review round 3 (#267) ----

test('Force release in progress: a write with an unknown outcome ending does not reopen the task, a second release and inspect are both BUSY, and rollback keeps the pause', { timeout: 10000 }, async () => {
  const target = { role: 'button', name: 'Save' };
  let failWrite;
  let finishClose;
  let closes = 0;
  const provider = { ...fakeProvider(),
    async observe(resource) {
      resource.observation = { id: randomUUID(), pageId: resource.pageId, documentId: 'd', text: '{}', targets: new Map([[JSON.stringify([target.role, target.name]), 1]]) };
      return resource.observation;
    },
    async act() { await new Promise((_, reject) => { failWrite = () => reject(new Error('write ended badly')); }); },
    async close() { closes++; await new Promise((resolve, reject) => { finishClose = ok => (ok ? resolve() : reject(new BrowserError('DISPOSE_FAILED', 'x', 'outcome_unknown'))); }); } };
  const b = await broker(provider, 2);
  try {
    ok(await b.request({ method: 'open', task: 't', url }));
    const actorId = ok(await b.request({ method: 'join', task: 't', label: 'A' })).actorId;
    const { lease } = ok(await b.request({ method: 'claim', task: 't', actorId }));
    const observed = ok(await b.request({ method: 'observe', task: 't', actorId, lease }));
    const write = b.request({ method: 'act', task: 't', actorId, lease, requestId: 'w1', sequence: 1, observationId: observed.observationId, operation: { type: 'click', target } });
    await until(() => failWrite); // The write is in the provider.
    const close = { method: 'close', task: 't', controlToken: token, discard: true, force: true, outcome: 'abandon_unknown' };
    const first = b.request(close);
    await until(() => finishClose); // The forced release is in the provider too.
    failWrite();
    assert.equal(ok(await write).phase, 'outcome_unknown');
    assert.equal((await b.request({ method: 'inspect', task: 't', controlToken: token })).error.code, 'BUSY');
    assert.equal((await b.request(close)).error.code, 'BUSY');
    assert.equal((await b.request({ method: 'resume', task: 't', controlToken: token, outcome: 'checked' })).error.code, 'BUSY');
    assert.equal(closes, 1);
    finishClose(false);
    assert.equal((await first).error.code, 'DISPOSE_FAILED');
    const status = ok(await b.request({ method: 'status' })).tasks[0];
    assert.deepEqual([status.state, status.inFlight, status.pendingRequestId], ['paused', false, 'w1']);
    // Released for real now; a new task with the same name is not touched by anything left over.
    finishClose = null;
    const second = b.request(close);
    await until(() => finishClose);
    finishClose(true);
    ok(await second);
    ok(await b.request({ method: 'open', task: 't', url }));
    assert.equal(b.broker.tasks.get('t').state, 'active');
  } finally { await b.done(); }
});

test('A late page returns its slot as soon as closing is confirmed; a failed close is visible in status and the slot returns after a successful retry', { timeout: 10000 }, async t => {
  for (const mode of ['slow-close', 'failed-close']) {
    await t.test(mode, async () => {
      let closeWorks = mode === 'slow-close';
      const context = fakeContext({ close: async () => { await sleep(300); if (!closeWorks) throw new Error('close failed'); } });
      let arrive;
      const browser = fakeBrowser(() => new Promise(resolve => { arrive = () => resolve(context); }));
      const provider = new PlaywrightProvider(async () => browser, { actionTimeout: 100, navigationTimeout: 100, openTimeout: 200 });
      const b = await broker(provider, 1);
      try {
        assert.equal((await b.request({ method: 'open', task: 'late', url })).error.code, 'PAGE_UNRESPONSIVE');
        arrive();
        await sleep(150); // The close has outlived every provider deadline but not finished.
        assert.equal(ok(await b.request({ method: 'status' })).capacity.used, 1);
        await sleep(300);
        if (mode === 'failed-close') {
          const status = ok(await b.request({ method: 'status' }));
          assert.deepEqual([status.capacity.used, status.cleanup[0].state, status.cleanupCount], [1, 'failed', 1]);
          assert.equal((await b.request({ method: 'cleanup' })).error.code, 'CONTROL_REQUIRED');
          closeWorks = true;
          ok(await b.request({ method: 'cleanup', controlToken: token }));
          await sleep(400);
        }
        const status = ok(await b.request({ method: 'status' }));
        assert.deepEqual([status.capacity.used, status.cleanup, provider.owned.size, context.closed], [0, undefined, 0, 1]);
      } finally { await b.done(); }
    });
  }
});

test('The HTML fallback waits for the whole document and judges its final size; the text is not read before it is complete', { timeout: 10000 }, async () => {
  const provider = new PlaywrightProvider(null, { actionTimeout: 300 });
  let reads = 0;
  const response = { url: () => url, headers: () => ({}), text: async () => { reads++; return '<main>x</main>'; } };
  const never = { url, bytes: 10, finished: false, failed: false, done: new Promise(() => {}) };
  await assert.rejects(provider.find(readableResource({ bodyBuilt: false, response, document: never }), ['x'], null), error => error.code === 'PAGE_NOT_READY');
  let finish;
  const growing = { url, bytes: 10, finished: false, failed: false, done: new Promise(resolve => { finish = resolve; }) };
  setTimeout(() => { growing.bytes = 5 * 1024 * 1024; growing.finished = true; finish(); }, 50);
  await assert.rejects(provider.find(readableResource({ bodyBuilt: false, response, document: growing }), ['x'], null), error => error.code === 'READ_TOO_LARGE');
  assert.equal(reads, 0);
});

test('Real page: oversized observations from name references, control names and child frames are refused before the snapshot is built; a small frame is observed as usual', required, async () => {
  const s = await realService();
  try {
    const leaseFor = async task => {
      const actorId = ok(await s.request({ method: 'join', task, label: 'A' })).actorId;
      return { actorId, lease: ok(await s.request({ method: 'claim', task, actorId })).lease };
    };
    for (const path of ['many-names', 'framed', 'framed-small']) ok(await s.request({ method: 'open', task: path, url: s.web.url + path }));
    await s.service.broker.tasks.get('framed').resource.page.waitForTimeout(300);
    const Locator = Object.getPrototypeOf(s.service.broker.tasks.get('framed').resource.page.locator('body'));
    const original = Locator.ariaSnapshotJSON;
    let calls = 0;
    Locator.ariaSnapshotJSON = function (...args) { calls++; return original.apply(this, args); };
    try {
      for (const task of ['many-names', 'framed']) {
        const reply = await s.request({ method: 'observe', task, ...await leaseFor(task) });
        assert.equal(reply.error?.code, 'OBSERVATION_TOO_LARGE', `${task}: ${JSON.stringify(reply).slice(0, 200)}`);
      }
      assert.equal(calls, 0);
      const small = ok(await s.request({ method: 'observe', task: 'framed-small', ...await leaseFor('framed-small') }));
      assert.match(small.snapshot, /Button outside the frame/);
      assert.equal(calls, 1);
    } finally { Locator.ariaSnapshotJSON = original; }
    for (const task of ['many-names', 'framed', 'framed-small']) ok(await s.request({ method: 'close', task, controlToken: s.service.controlToken, discard: true }));
  } finally { await s.cleanup(); }
});
