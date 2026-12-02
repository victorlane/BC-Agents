import net from 'node:net';
import { randomUUID, randomBytes, createHash } from 'node:crypto';
import { constants } from 'node:fs';
import { mkdir, open, readFile, writeFile, unlink, lstat, chmod, link, rmdir, stat, realpath, rename } from 'node:fs/promises';
import { join } from 'node:path';
import { StringDecoder } from 'node:string_decoder';
import { LANGUAGE_ALLOWANCE, LANGUAGE_FIELD, callerLanguage, inLanguage, tr } from './lang.mjs';
import { Broker, MAX_REQUEST, MAX_RESULT, REQUEST_TIMEOUT } from './broker.mjs';
import { BrowserError, PlaywrightProvider } from './playwright.mjs';
import { Egress } from './egress.mjs';

// A lock left by a crash mid-write (an older version wrote it in two steps) is empty or not JSON. It is
// only treated as stale once it is clearly not someone's lock being written right now.
const UNREADABLE_LOCK_AGE = 5000;
// How long a starter waits for another starter's guard before giving up.
const GUARD_WAIT = 3000;
const O_EXLOCK = 0x20; // macOS/BSD open(2): take flock(LOCK_EX) on the new descriptor; not exported by Node.

const guardBusy = () => new Error(tr('另一个网页服务正在启动或接管旧运行锁；未重复启动。', 'Another web service is starting or taking over the old run lock; it was not started again.'));

// Mutual exclusion for starting up, held by this process and released by the OS when it exits or crashes,
// so it never goes stale and can never be taken away by path while its holder is merely slow:
// macOS holds flock on runtime.lock.guard (the file is never removed); Linux binds an abstract socket
// named after the runtime folder. Elsewhere a guard directory is used and a crash leaves it for the
// person to remove. Resolves to a release function.
export async function takeoverGuard(home) {
  const deadline = Date.now() + GUARD_WAIT;
  for (;;) {
    try { return await tryGuard(home); } catch (error) {
      if (error.code !== 'GUARD_BUSY') throw error;
      if (Date.now() >= deadline) throw guardBusy();
      await new Promise(resolve => setTimeout(resolve, 25 + Math.random() * 50));
    }
  }
}

async function tryGuard(home) {
  const busy = () => Object.assign(new Error('guard busy'), { code: 'GUARD_BUSY' });
  if (process.platform === 'darwin' || process.platform === 'freebsd') {
    let handle;
    try { handle = await open(join(home, 'runtime.lock.guard'), constants.O_RDWR | constants.O_CREAT | O_EXLOCK | constants.O_NONBLOCK, 0o600); }
    catch (error) { if (error.code === 'EAGAIN' || error.code === 'EWOULDBLOCK') throw busy(); throw error; }
    return () => handle.close();
  }
  if (process.platform === 'linux') {
    const name = '\0bca-web-' + createHash('sha256').update(await realpath(home)).digest('hex').slice(0, 40);
    const server = net.createServer();
    await new Promise((resolve, reject) => {
      server.once('error', error => reject(error.code === 'EADDRINUSE' ? busy() : error));
      server.listen(name, resolve);
    });
    return () => new Promise(resolve => server.close(() => resolve()));
  }
  const guard = join(home, 'runtime.lock.takeover');
  try { await mkdir(guard, { mode: 0o700 }); } catch (error) {
    if (error.code !== 'EEXIST') throw error;
    if (Date.now() - (await stat(guard).catch(() => ({ mtimeMs: Date.now() }))).mtimeMs > 30000) {
      throw new Error(tr(`启动保护目录可能是崩溃遗留：确认没有网页服务在启动后删除${guard}。`, `The startup guard may be left from a crash: make sure no web service is starting, then remove ${guard}.`));
    }
    throw busy();
  }
  return () => rmdir(guard).catch(() => {});
}

async function readLock(lockPath) {
  let text;
  try { text = await readFile(lockPath, 'utf8'); } catch (error) { if (error.code === 'ENOENT') return null; throw error; }
  try { return { text, value: JSON.parse(text) }; } catch { return { text, value: undefined }; }
}

// Takes runtime.lock without split-brain. The whole check-and-take runs under takeoverGuard, so only one
// starter at a time reads, judges and removes a stale lock and socket. The lock is created complete in one
// step (link of a written temp file, which fails if the lock exists), so it is never seen half-written.
async function acquireLock(home, lockPath, socketPath, marker) {
  const release = await takeoverGuard(home);
  try { await takeLock(home, lockPath, socketPath, marker); } finally { await release(); }
}

async function takeLock(home, lockPath, socketPath, marker) {
  const temporary = join(home, `runtime-${marker.nonce}.lock.tmp`);
  await writeFile(temporary, JSON.stringify(marker), { mode: 0o600 });
  try {
    for (let attempt = 0; attempt < 5; attempt++) {
      try { await link(temporary, lockPath); return; } catch (error) { if (error.code !== 'EEXIST') throw error; }
      const previous = await readLock(lockPath);
      if (!previous) continue; // Removed in between; try again.
      if (previous.value !== undefined) {
        if (previous.value?.kind !== marker.kind || !Number.isInteger(previous.value.pid)) throw new Error(tr('运行锁格式不明，未触碰原文件。', 'The run lock has an unknown format; the original file was left alone.'));
        let alive = true;
        try { process.kill(previous.value.pid, 0); } catch (error) { if (error.code === 'ESRCH') alive = false; else throw error; }
        if (alive) throw new Error(tr('网页服务已运行；未重复启动或删除其socket。', 'The web service is already running; it was not started again and its socket was not removed.'));
      } else if (Date.now() - (await stat(lockPath).catch(() => ({ mtimeMs: 0 }))).mtimeMs < UNREADABLE_LOCK_AGE) {
        throw new Error(tr('网页服务正在启动；未重复启动。', 'The web service is starting; it was not started again.'));
      }
      try {
        if (!(await lstat(socketPath)).isSocket()) throw new Error(tr('socket路径不是旧服务的socket，未删除。', 'The socket path is not the old service\'s socket; it was not removed.'));
        await unlink(socketPath);
      } catch (error) { if (error.code !== 'ENOENT') throw error; }
      await unlink(lockPath);
    }
    throw new Error(tr('网页服务正在启动；未重复启动。', 'The web service is starting; it was not started again.'));
  } finally { await unlink(temporary).catch(() => {}); }
}

// The runtime folder holds the socket and control token: a real directory of this user, closed to others
// before anything is created in it. mkdir's mode only applies to a folder it creates, so an existing one is
// tightened here too.
async function privateHome(home) {
  await mkdir(home, { recursive: true, mode: 0o700 });
  const info = await lstat(home);
  if (!info.isDirectory()) throw new Error(tr('运行目录必须是真实目录。', 'The runtime folder must be a real directory.'));
  if (typeof process.getuid === 'function' && info.uid !== process.getuid()) {
    throw new Error(tr(`运行目录${home}不属于当前用户，未使用。`, `The runtime folder ${home} does not belong to the current user; it was not used.`));
  }
  if ((info.mode & 0o777) !== 0o700) await chmod(home, 0o700);
}

// Written whole (temporary file, then rename) with 0600, so a reader never sees a partial token and the file
// is never readable by others, whatever was there before.
async function writePrivate(path, text) {
  const temporary = `${path}.${randomUUID()}.tmp`;
  try {
    await writeFile(temporary, text, { mode: 0o600, flag: 'wx' });
    await chmod(temporary, 0o600);
    await rename(temporary, path);
  } catch (error) { await unlink(temporary).catch(() => {}); throw error; }
}

export async function createService({ home, endpoint, connect, providerOptions, maxReceipts, capacity, allowLocal = process.env.BCA_WEB_ALLOW_LOCAL, lookup }) {
  await privateHome(home);
  const egress = new Egress({ allowLocal, lookup }); // Parses the opt-in first, so a bad value fails before anything starts.
  const socketPath = join(home, 'browser.sock');
  if (Buffer.byteLength(socketPath) > 100) throw new Error(tr('运行目录路径过长，请用较短的BCA_WEB_HOME。', 'The runtime folder path is too long; use a shorter BCA_WEB_HOME.'));
  const lockPath = join(home, 'runtime.lock');
  const marker = { kind: 'bca-browser-v1', pid: process.pid, nonce: randomUUID() };
  await acquireLock(home, lockPath, socketPath, marker);
  const controlToken = randomBytes(32).toString('hex');
  let provider;
  let server;
  let bound = false;
  let closing;
  const closeServer = () => {
    // server.close() waits for open connections; begin refusing new ones right away, once.
    closing ??= server?.listening ? new Promise((resolve, reject) => server.close(error => error ? reject(error) : resolve())) : Promise.resolve();
    return closing;
  };
  const cleanup = async () => {
    await closeServer();
    if (provider) await provider.disconnect();
    await egress.close();
    const current = (await readLock(lockPath))?.value;
    if (current?.nonce === marker.nonce) {
      if (bound) {
        try { await unlink(socketPath); } catch (error) { if (error.code !== 'ENOENT') throw error; }
      }
      await unlink(lockPath);
    }
  };
  try {
    try {
      await lstat(socketPath);
      throw new Error(tr('socket路径已存在且没有可确认的旧实例归属，未删除原文件。', 'The socket path already exists and no old instance can be confirmed as its owner; the file was not removed.'));
    } catch (error) { if (error.code !== 'ENOENT') throw error; }
    await writePrivate(join(home, 'control.json'), JSON.stringify({ token: controlToken }));
    await egress.start();
    provider = new PlaywrightProvider(connect ?? (async () => {
      const url = new URL(endpoint);
      if (!['ws:', 'wss:'].includes(url.protocol) || !['127.0.0.1', 'localhost', '[::1]'].includes(url.hostname)) {
        throw new BrowserError('ENDPOINT_INVALID', tr('最小版只连接本机Playwright无界面端点。', 'This version only connects to a local headless Playwright endpoint.'));
      }
      let chromium;
      try { ({ chromium } = await import('playwright-core')); }
      catch { throw new BrowserError('DEPENDENCY_MISSING', tr('未安装网页运行依赖。源码目录执行npm --prefix web ci --ignore-scripts，或使用完整候选包。', 'The web runtime dependencies are not installed. In the source folder run npm --prefix web ci --ignore-scripts, or use a full release package.')); }
      return chromium.connect(endpoint, { timeout: 8000 }).catch(() => {
        throw new BrowserError('CONNECTION_UNAVAILABLE', tr('未连上本机Playwright端点；检查服务、地址和客户端版本，不会自行启动浏览器。', 'Could not connect to the local Playwright endpoint; check the service, address and client version. No browser is started automatically.'));
      });
    }), { ...providerOptions, egress });
    const broker = new Broker({ home, provider, controlToken, maxReceipts, capacity });
    await broker.init();
    let closedResolve;
    const closed = new Promise(resolve => { closedResolve = resolve; });
    let stopping = false;
    let stopped;
    const stop = () => {
      if (!stopped) {
        stopping = true;
        broker.stopping = true;
        broker.releaseSlot(); // Opens still waiting for a slot give up instead of starting a page now.
        stopped = cleanup().then(closedResolve);
      }
      return stopped;
    };
    server = net.createServer(socket => {
      let size = 0;
      let buffer = '';
      const decoder = new StringDecoder('utf8');
      let accepted = false;
      socket.setTimeout(REQUEST_TIMEOUT + 5000, () => socket.destroy());
      socket.on('error', () => {}); // A disconnected client does not cancel/replay its dispatched action.
      socket.on('data', chunk => {
        if (accepted) return;
        size += chunk.length;
        if (size > MAX_REQUEST + LANGUAGE_ALLOWANCE) { socket.end(JSON.stringify({ ok: false, error: { code: 'REQUEST_TOO_LARGE', phase: 'not_dispatched' } }) + '\n'); accepted = true; return; }
        buffer += decoder.write(chunk);
        const end = buffer.indexOf('\n');
        if (end < 0) return;
        accepted = true;
        let parsed;
        try { parsed = JSON.parse(buffer.slice(0, end)); } catch { parsed = undefined; }
        const language = parsed && typeof parsed === 'object' && !Array.isArray(parsed) ? parsed[LANGUAGE_FIELD] : undefined;
        if (language !== undefined) delete parsed[LANGUAGE_FIELD];
        void inLanguage(language, async () => {
          let response;
          let shouldStop = false;
          try {
            if (parsed === undefined) throw new SyntaxError('invalid JSON');
            const request = parsed;
            if (request.method === 'stop') {
              broker.control(request);
              // Opening tasks are recorded in broker.tasks before their first await, so none can slip past this check.
              if (broker.tasks.size > 0) throw new BrowserError('TASKS_RETAINED', tr('仍有任务页；先逐项复核释放，不自动关闭草稿。', 'Task pages remain; check and release each one first. Drafts are not closed automatically.'));
              // From here no new task opens and no new connection is accepted, even before this reply is read.
              stopping = true;
              broker.stopping = true;
              broker.releaseSlot();
              void closeServer().catch(() => {});
              response = { ok: true, result: { stopping: true } };
              shouldStop = true;
            } else if (stopping) {
              throw new BrowserError('SERVICE_STOPPING', tr('网页服务正在停止，未派发。', 'The web service is stopping; nothing was dispatched.'));
            } else response = await broker.request(request);
          } catch (error) {
            response = { ok: false, error: { code: error.code ?? 'INVALID_REQUEST', message: error instanceof BrowserError ? error.message : tr('无效请求，未派发。', 'Invalid request; not dispatched.'), phase: 'not_dispatched' } };
          }
          let line = JSON.stringify(response) + '\n';
          if (Buffer.byteLength(line) > MAX_RESULT) line = JSON.stringify({ ok: false, error: { code: 'RESULT_TOO_LARGE', message: tr('结果超过32 KiB，先查任务状态，不自动重发动作。', 'The result exceeds 32 KiB; check the task status first. Actions are not resent automatically.'), phase: 'outcome_unknown' } }) + '\n';
          if (shouldStop) {
            const go = () => { void stop().catch(error => { process.stderr.write(tr(`网页服务停止失败：${error.message}\n`, `The web service failed to stop: ${error.message}\n`)); process.exitCode = 1; }); };
            // The caller may already have gone; then 'close' has fired and would never come again.
            if (socket.destroyed) go(); else socket.once('close', go);
          }
          socket.end(line);
        });
      });
    });
    await new Promise((resolve, reject) => { server.once('error', reject); server.listen(socketPath, resolve); });
    bound = true;
    await chmod(socketPath, 0o600);
    return { broker, provider, egress, socketPath, controlToken, closed, close: stop };
  } catch (error) {
    await cleanup();
    throw error;
  }
}

export function call(home, request, { timeout = REQUEST_TIMEOUT } = {}) {
  // The limit is for the request itself, as before; the language field rides on top of it (LANGUAGE_ALLOWANCE).
  if (Buffer.byteLength(JSON.stringify(request) + '\n') > MAX_REQUEST) return Promise.reject(new BrowserError('REQUEST_TOO_LARGE', tr('请求超过64 KiB。', 'The request exceeds 64 KiB.')));
  // The service answers in the caller's language (lang.mjs); the field is removed before the request is handled.
  const line = JSON.stringify({ ...request, [LANGUAGE_FIELD]: callerLanguage() }) + '\n';
  return new Promise((resolve, reject) => {
    let buffer = '';
    let size = 0;
    let sent = false;
    const decoder = new StringDecoder('utf8');
    const socket = net.connect(join(home, 'browser.sock'));
    socket.setTimeout(timeout, () => socket.destroy(new BrowserError('CLIENT_TIMEOUT', tr('等待超时；服务端可能仍在执行，先查status，不自动重试。', 'Timed out waiting; the service may still be running it. Check status first; nothing is retried automatically.'), 'outcome_unknown')));
    socket.on('connect', () => { sent = true; socket.write(line); });
    socket.on('error', error => reject(error instanceof BrowserError ? error : new BrowserError(
      error.code || 'CONNECTION_ERROR', sent ? tr('连接异常；请求可能已执行，先查status/receipt，不自动重试。', 'The connection failed; the request may have run. Check status/receipt first; nothing is retried automatically.') : tr('未连上网页服务，请先启动服务。', 'Could not connect to the web service; start the service first.'),
      sent ? 'outcome_unknown' : 'not_dispatched')));
    socket.on('data', chunk => {
      size += chunk.length;
      if (size > MAX_RESULT) { socket.destroy(new BrowserError('RESULT_TOO_LARGE', tr('返回超过上限，先查status。', 'The response exceeds the limit; check status first.'), 'outcome_unknown')); return; }
      buffer += decoder.write(chunk);
      if (buffer.includes('\n')) {
        try { const value = JSON.parse(buffer.slice(0, buffer.indexOf('\n'))); socket.end(); resolve(value); }
        catch { socket.destroy(); reject(new BrowserError('INVALID_RESPONSE', tr('返回不是完整JSON；请求可能已执行，先核对结果。', 'The response is not complete JSON; the request may have run, so check the result first.'), 'outcome_unknown')); }
      }
    });
    socket.on('end', () => { if (!buffer.includes('\n')) reject(new BrowserError('CONNECTION_LOST', tr('连接中断，先查status核对执行结果。', 'The connection dropped; check status to confirm what ran.'), 'outcome_unknown')); });
  });
}
