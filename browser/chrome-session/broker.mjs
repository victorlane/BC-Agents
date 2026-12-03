import { randomUUID, createHash, timingSafeEqual } from 'node:crypto';
import { readFile, writeFile, rename } from 'node:fs/promises';
import { join } from 'node:path';
import { BrowserError, targetKey } from './playwright.mjs';

export const MAX_REQUEST = 64 * 1024;
export const MAX_RESULT = 32 * 1024;
const fail = (code, message, phase) => { throw new BrowserError(code, message, phase); };
const object = value => value && typeof value === 'object' && !Array.isArray(value);
const string = (value, max = 128) => typeof value === 'string' && value.length > 0 && value.length <= max;
const id = value => typeof value === 'string' && /^[a-zA-Z0-9_-]{1,80}$/.test(value);
const roles = new Set(['textbox', 'button', 'link', 'combobox', 'checkbox', 'radio', 'region', 'main', 'group', 'dialog', 'form', 'heading', 'status']);

function target(value, allowUnnamed = false) {
  if (!object(value) || !roles.has(value.role) || !(string(value.name, 512) || allowUnnamed && value.name === '')) fail('INVALID_REQUEST', 'The target needs a supported role and an exact name.');
  return { role: value.role, name: value.name };
}

function findQueries(value) {
  if (!Array.isArray(value) || value.length < 1 || value.length > 8 || value.some(query => !string(query, 128) || !query.trim())) {
    fail('INVALID_REQUEST', 'queries needs 1 to 8 non-empty keywords, each at most 128 characters; they are matched literally, not as regular expressions.');
  }
  return value.map(query => query.trim());
}

function url(value) {
  try {
    const parsed = new URL(value);
    if (!['http:', 'https:'].includes(parsed.protocol) || parsed.username || parsed.password) throw new Error();
    return parsed.href;
  } catch { fail('INVALID_REQUEST', 'Only HTTP/HTTPS URLs without embedded usernames or passwords are supported.'); }
}

function operation(value) {
  if (!object(value)) fail('INVALID_REQUEST', 'Missing operation.');
  if (value.type === 'navigate') return { type: value.type, url: url(value.url) };
  if (value.type === 'click') {
    const op = { type: value.type, target: target(value.target) };
    if (value.expect !== undefined) {
      if (!object(value.expect) || !string(value.expect.text, 512)) fail('INVALID_REQUEST', 'expect needs an exact target and non-empty text.');
      op.expect = { target: target(value.expect.target), text: value.expect.text };
    }
    return op;
  }
  if (value.type === 'select_option' && string(value.label, 512)) {
    const locator = target(value.target);
    if (locator.role !== 'combobox') fail('INVALID_REQUEST', 'select_option needs a combobox target.');
    return { type: value.type, target: locator, label: value.label };
  }
  if (value.type === 'upload_file' && id(value.fileRef)) return { type: value.type, target: target(value.target), fileRef: value.fileRef };
  if (value.type === 'fill_form' && Array.isArray(value.fields) && value.fields.length > 0 && value.fields.length <= 32) {
    return { type: value.type, fields: value.fields.map(field => {
      const locator = target(field);
      if (locator.role !== 'textbox' || typeof field.value !== 'string' || Buffer.byteLength(field.value) > 8192) {
        fail('INVALID_REQUEST', 'This version only fills textbox fields, at most 8 KiB each.');
      }
      return { ...locator, value: field.value };
    }) };
  }
  fail('UNSUPPORTED_OPERATION', 'This page operation is not supported; JS/CDP and native input are not accepted.');
}

export function snapshotPart(observation, cursor = 0) {
  const bytes = Buffer.from(observation.text);
  if (!Number.isInteger(cursor) || cursor < 0 || cursor > bytes.length || (cursor < bytes.length && (bytes[cursor] & 0xc0) === 0x80)) {
    fail('INVALID_REQUEST', 'Invalid observation cursor.');
  }
  let end = Math.min(bytes.length, cursor + 8192);
  while (end < bytes.length && (bytes[end] & 0xc0) === 0x80) end--;
  return { observationId: observation.id, snapshot: bytes.subarray(cursor, end).toString(), nextCursor: end < bytes.length ? end : null, totalBytes: bytes.length };
}

export class Broker {
  constructor({ home, provider, controlToken, maxTasks = 3, maxReceipts = 1000 }) {
    this.home = home;
    this.provider = provider;
    this.controlToken = controlToken;
    this.maxTasks = maxTasks;
    this.maxReceipts = maxReceipts;
    this.epoch = randomUUID();
    this.tasks = new Map();
    this.receipts = new Map();
    this.recovery = [];
    this.saves = Promise.resolve();
  }

  async init() {
    try {
      const state = JSON.parse(await readFile(join(this.home, 'state.json'), 'utf8'));
      if (state.version !== 1 || !Array.isArray(state.tasks) || !Array.isArray(state.recovery)) throw new Error('version');
      for (const receipt of (state.receipts ?? []).slice(-this.maxReceipts)) {
        this.receipts.set(`${receipt.result.task}/${receipt.requestId}`, receipt);
      }
      // A disconnected worker cannot restore its incognito pages or replay a request.
      this.recovery = [...state.recovery, ...state.tasks.map(task => ({ task: task.id,
        pending: task.pending ? { ...task.pending, phase: task.pending.phase === 'dispatched' ? 'outcome_unknown' : task.pending.phase } : null,
        previousEpoch: state.epoch, state: 'connection_lost' }))];
      if (this.recovery.length > this.maxTasks) fail('STATE_INVALID', 'The recovery records exceed the task limit; keep the original records and check them.');
    } catch (error) {
      if (error.code !== 'ENOENT') throw error;
    }
    await this.persist();
  }

  persist() {
    const data = JSON.stringify({ version: 1, epoch: this.epoch, tasks: [...this.tasks.values()].map(task => ({
      id: task.id, pageId: task.resource?.pageId ?? null, state: task.state, pending: task.pending,
    })), recovery: this.recovery, receipts: [...this.receipts.values()].map(({ digest, ...receipt }) => receipt) });
    const save = this.saves.then(async () => {
      const temporary = join(this.home, `state-${randomUUID()}.tmp`);
      await writeFile(temporary, data, { mode: 0o600 });
      await rename(temporary, join(this.home, 'state.json'));
    });
    this.saves = save.catch(() => {}); // The caller still receives the failure; later explicit saves may recover.
    return save;
  }

  control(request) {
    const supplied = Buffer.from(typeof request.controlToken === 'string' ? request.controlToken : '');
    const actual = Buffer.from(this.controlToken);
    if (supplied.length !== actual.length || !timingSafeEqual(supplied, actual)) fail('CONTROL_REQUIRED', 'This needs the owner control entry; an agent cannot confirm a release or an unknown result by itself.');
  }

  task(request) {
    const task = this.tasks.get(request.task);
    if (!task) fail('TASK_NOT_FOUND', 'No such task; after a restart, old tasks can only be checked, not continued automatically.');
    return task;
  }

  actor(task, request) {
    const actor = task.actors.get(request.actorId);
    if (!actor) fail('ACTOR_INVALID', 'This actor does not belong to the task; register again.');
    return actor;
  }

  lease(task, request, active = true) {
    this.actor(task, request);
    if (request.lease?.epoch !== this.epoch || request.lease?.generation !== task.generation || task.owner !== request.actorId) {
      fail('STALE_LEASE', 'Control was handed to another actor; the old request was not dispatched.');
    }
    if (active && task.state !== 'active') fail('TASK_PAUSED', 'The task is paused or being handed over; no new action was dispatched.');
  }

  summary(task) {
    return { task: task.id, state: task.state, pageId: task.resource?.pageId ?? null,
      ...(task.resource?.target ? { target: task.resource.target } : {}),
      owner: task.owner ? task.actors.get(task.owner)?.label : null, generation: task.generation,
      inFlight: task.inFlight, pendingRequestId: task.pending?.requestId ?? null,
      queue: task.queue.map(actor => ({ actorId: actor, label: task.actors.get(actor)?.label })) };
  }

  handoff(task) {
    task.owner = task.queue.shift() ?? null;
    task.generation++;
    task.state = 'active';
    if (task.resource) task.resource.observation = null;
    this.notify(task);
  }

  ownership(task, actorId) {
    return { acquired: true, task: task.id, pageId: task.resource.pageId, lease: { epoch: this.epoch, generation: task.generation } };
  }

  notify(task) {
    for (const [actorId, waiter] of task.waiters) {
      if (task.state === 'active' && task.owner === actorId) waiter.finish(this.ownership(task, actorId));
      else if (!['active', 'draining'].includes(task.state) || !task.queue.includes(actorId) && task.owner !== actorId) {
        waiter.finish({ acquired: false, queued: false, ...this.summary(task) });
      }
    }
  }

  async request(request) {
    try {
      if (!object(request) || !string(request.method, 64)) fail('INVALID_REQUEST', 'Needs a JSON object with a method.');
      return { ok: true, result: await this.dispatch(request) };
    } catch (error) {
      if (error instanceof BrowserError) return { ok: false, error: { code: error.code, message: error.message, phase: error.phase } };
      // Provider errors can contain field contents/URLs. Never forward or persist raw errors.
      return { ok: false, error: { code: 'RUNTIME_ERROR', message: 'The run failed; check the task status first and do not retry changing actions automatically.', phase: 'outcome_unknown' } };
    }
  }

  async dispatch(request) {
    if (request.method === 'status') return { version: 1, epoch: this.epoch, mode: this.provider.mode ?? 'headless-owned-contexts', maxTasks: this.maxTasks,
      tasks: [...this.tasks.values()].map(task => this.summary(task)), recovery: this.recovery,
      ...(this.provider.connectionStatus ? { connection: this.provider.connectionStatus() } : {}),
      coverage: this.provider.coverage ?? 'Manages only the separate task pages created through this entry, not your own browser or outside tools.' };
    if (request.method === 'open' || request.method === 'attach') {
      if (!id(request.task)) fail('INVALID_REQUEST', 'task must be 1 to 80 letters, digits, underscores or hyphens.');
      const attaching = request.method === 'attach';
      if (attaching && (!id(request.bindingId) || typeof this.provider.attach !== 'function')) fail('UNSUPPORTED_OPERATION', 'This channel has no such authorized tab binding.');
      const destination = attaching ? request.bindingId : url(request.url);
      const expectedUrl = attaching && request.expectedUrl !== undefined ? url(request.expectedUrl) : undefined;
      if (this.tasks.has(request.task) || this.recovery.some(task => task.task === request.task)) fail('TASK_EXISTS', 'The task already exists; its page or unchecked records cannot be overwritten.');
      if (this.tasks.size + this.recovery.length >= this.maxTasks) fail('CAPACITY_REACHED', 'The task environment is full; check and release an existing task before opening another.');
      const task = { id: request.task, actors: new Map(), owner: null, generation: 0, queue: [], waiters: new Map(), state: 'opening', pending: null, inFlight: true, resource: null };
      this.tasks.set(task.id, task);
      try {
        await this.persist();
        task.resource = attaching ? await this.provider.attach(destination, expectedUrl) : await this.provider.open(destination);
        task.state = 'active';
        task.inFlight = false;
        await this.persist();
        return this.summary(task);
      } catch (error) {
        if (task.resource) {
          task.state = 'paused';
          task.inFlight = false;
          fail('STORAGE_ERROR', 'The task page was created, but saving its state failed; the page and its slot are kept. Fix storage, then check or release it.', 'outcome_unknown');
        }
        this.tasks.delete(task.id);
        await this.persist();
        throw error;
      }
    }
    if (request.method === 'resolve_lost') {
      this.control(request);
      if (!['checked', 'abandon_unknown'].includes(request.outcome)) fail('INVALID_REQUEST', 'Choose checked or abandon_unknown explicitly.');
      const index = this.recovery.findIndex(task => task.task === request.task);
      if (index < 0) fail('TASK_NOT_FOUND', 'No such old task waiting to be checked.');
      this.recovery.splice(index, 1);
      await this.persist();
      return { task: request.task, resolved: true, outcome: request.outcome, replayed: false, pagesRestored: false };
    }
    if (request.method === 'receipt') {
      const receipt = this.receipts.get(`${request.task}/${request.requestId}`);
      if (request.controlToken) this.control(request);
      else {
        this.actor(this.task(request), request);
        if (receipt && receipt.actorId !== request.actorId) fail('ACTOR_INVALID', 'Cannot read another actor\'s action receipt.');
      }
      return receipt ? { known: true, ...receipt.result } : { known: false, message: 'The record does not exist or was rotated out; this does not mean the original action did not run.' };
    }

    const task = this.task(request);
    if (request.method === 'join') {
      if (!string(request.label, 64)) fail('INVALID_REQUEST', 'Needs an actor name of at most 64 characters.');
      if (task.actors.size >= 32) fail('CAPACITY_REACHED', 'This task has no room for more actors.');
      const actorId = randomUUID();
      task.actors.set(actorId, { label: request.label, sequence: 0 });
      return { task: task.id, actorId, label: request.label };
    }
    if (request.method === 'claim') {
      this.actor(task, request);
      if (!['active', 'draining'].includes(task.state)) fail('TASK_PAUSED', 'The task is not ready; check its status first.');
      if (!task.owner && task.state === 'active') { task.owner = request.actorId; task.generation++; }
      if (task.owner !== request.actorId) {
        if (!task.queue.includes(request.actorId)) task.queue.push(request.actorId);
        return { acquired: false, queued: true, position: task.queue.indexOf(request.actorId) + 1, ...this.summary(task) };
      }
      if (task.state === 'draining') fail('TASK_PAUSED', 'The previous actor is handing back control; actions cannot start again yet.');
      return this.ownership(task, request.actorId);
    }
    if (request.method === 'wait') {
      const claimed = await this.dispatch({ ...request, method: 'claim' });
      if (claimed.acquired) return claimed;
      if (task.waiters.has(request.actorId)) fail('BUSY', 'This actor already has a waiting request.');
      return new Promise(resolve => {
        const finish = result => { clearTimeout(timer); task.waiters.delete(request.actorId); resolve(result); };
        const timer = setTimeout(() => finish({ acquired: false, queued: true, ...this.summary(task), reason: 'wait_timeout' }), 30000);
        task.waiters.set(request.actorId, { finish });
        this.notify(task);
      });
    }
    if (request.method === 'cancel_wait') {
      this.actor(task, request);
      task.queue = task.queue.filter(actor => actor !== request.actorId);
      this.notify(task);
      return this.summary(task);
    }
    if (request.method === 'yield' || request.method === 'handoff') {
      if (request.method === 'handoff') {
        this.control(request);
        if (!['active', 'draining'].includes(task.state)) fail('TASK_PAUSED', 'Check the paused task before handing over control.');
      } else this.lease(task, request);
      task.state = 'draining';
      if (!task.inFlight) this.handoff(task);
      await this.persist();
      return this.summary(task);
    }
    if (request.method === 'pause') {
      this.control(request);
      task.state = 'paused';
      this.notify(task);
      await this.persist();
      return this.summary(task);
    }
    if (request.method === 'resume') {
      this.control(request);
      if (task.inFlight) fail('BUSY', 'The earlier call is still in flight; writing cannot resume.');
      if (task.state !== 'paused' || !['checked', 'abandon_unknown'].includes(request.outcome)) fail('INVALID_REQUEST', 'Resume only works on a paused task after it is explicitly checked or abandoned.');
      task.pending = null;
      task.state = 'active';
      task.generation++;
      if (task.resource) task.resource.observation = null;
      await this.persist();
      return { ...this.summary(task), outcome: request.outcome, replayed: false };
    }
    if (request.method === 'close') {
      this.control(request);
      if (this.provider.releaseClosesPage !== false && request.discard !== true) fail('CONFIRM_DISCARD', 'Releasing closes every page of this task; pass discard:true explicitly.');
      if (task.inFlight) fail('BUSY', 'The previous call is still in flight; wait for its result first.');
      if (task.pending && !['checked', 'abandon_unknown'].includes(request.outcome)) fail('REVIEW_REQUIRED', 'The unknown result must be explicitly checked or abandoned first.');
      task.state = 'disposing';
      task.inFlight = true;
      try {
        await this.persist();
        await this.provider.close(task.resource);
        task.state = 'disposed';
        this.notify(task);
        this.tasks.delete(task.id);
        await this.persist();
        return { task: task.id, disposed: true, pageClosed: this.provider.releaseClosesPage !== false, remainingTasks: this.tasks.size };
      } finally { task.inFlight = false; }
    }
    if (request.method === 'observe' || request.method === 'inspect' || request.method === 'find') {
      if (request.method === 'inspect') this.control(request);
      else this.lease(task, request);
      if (task.inFlight) fail('BUSY', 'The earlier page call has not finished; observing is not possible yet.');
      if (!task.resource) fail('TASK_NOT_READY', 'The page is not ready yet.');
      if (request.cursor !== undefined) {
        if (request.method === 'find') fail('INVALID_REQUEST', 'Keyword search does not use an observation cursor; narrow the scope or refine the keywords.');
        if (task.resource.observation?.id !== request.observationId) fail('STALE_OBSERVATION', 'The observation is out of date.');
        return { task: task.id, ...snapshotPart(task.resource.observation, request.cursor) };
      }
      // Landmarks such as <main> commonly have no accessible name. This only
      // relaxes read scope selection; click/fill targets still require names.
      const scope = request.scope === undefined ? null : target(request.scope, true);
      const targets = request.targets === undefined ? undefined : request.targets;
      if (targets !== undefined && (!Array.isArray(targets) || !targets.length || targets.length > 32)) fail('INVALID_REQUEST', 'targets needs 1 to 32 exact targets.');
      const requestedTargets = targets?.map(value => target(value));
      const queries = request.method === 'find' ? findQueries(request.queries) : null;
      task.inFlight = true;
      try {
        if (queries) {
          // Reading excerpts never provides or preserves permission to act on a snapshot.
          task.resource.observation = null;
          return { task: task.id, pageId: task.resource.pageId, ...await this.provider.find(task.resource, queries, scope) };
        }
        const observation = await this.provider.observe(task.resource, scope, requestedTargets);
        return { task: task.id, ...snapshotPart(observation) };
      } finally {
        task.inFlight = false;
        if (task.state === 'draining') this.handoff(task);
      }
    }
    if (request.method === 'act') {
      this.lease(task, request);
      const actor = this.actor(task, request);
      const op = operation(request.operation);
      if (typeof this.provider.supports === 'function' && !this.provider.supports(op)) fail('UNSUPPORTED_OPERATION', 'This channel does not support that operation.');
      if (!string(request.requestId, 128) || !Number.isSafeInteger(request.sequence) || request.sequence < 1) fail('INVALID_REQUEST', 'Actions need a requestId and an increasing sequence.');
      const digest = createHash('sha256').update(JSON.stringify(op)).digest('hex');
      const key = `${task.id}/${request.requestId}`;
      const previous = this.receipts.get(key);
      if (previous) {
        if (previous.actorId !== request.actorId || previous.digest !== digest || previous.sequence !== request.sequence) fail('REQUEST_ID_REUSED', 'This requestId was already used by another action.');
        return { ...previous.result, duplicate: true };
      }
      if (request.sequence !== actor.sequence + 1) fail('SEQUENCE_REUSED', 'The sequence is out of order or already ran; old actions are not dispatched again.');
      if (task.inFlight) fail('BUSY', 'This task is running another call.');
      if (op.type !== 'navigate') {
        const observation = task.resource.observation;
        if (!observation || request.observationId !== observation.id) fail('STALE_OBSERVATION', 'Observe the current page first, then fill or click using that observation.');
        for (const locator of op.type === 'fill_form' ? op.fields : [op.target]) {
          if (observation.targets.get(targetKey(locator)) !== 1) fail('TARGET_NOT_OBSERVED', 'The target must appear exactly once in the current observation; narrow the scope or use the exact name.');
        }
      }
      actor.sequence = request.sequence;
      task.inFlight = true;
      task.pending = { requestId: request.requestId, operation: op.type, actorId: request.actorId, sequence: request.sequence, phase: 'dispatched' };
      try { await this.persist(); }
      catch {
        task.inFlight = false;
        task.state = 'paused';
        this.notify(task);
        task.pending.phase = 'not_dispatched';
        fail('STORAGE_ERROR', 'Could not save the action summary; the action was not dispatched. Fix storage, check, then resume.');
      }
      let result;
      try {
        const verification = await this.provider.act(task.resource, op);
        result = { task: task.id, requestId: request.requestId, phase: 'completed', operation: op.type,
          ...(verification === undefined ? {} : { verification }) };
        task.pending = null;
      } catch (error) {
        task.resource.observation = null;
        task.state = 'paused';
        this.notify(task);
        const phase = error instanceof BrowserError && error.phase === 'not_dispatched' ? 'not_dispatched' : 'outcome_unknown';
        task.pending.phase = phase;
        result = { task: task.id, requestId: request.requestId, phase, operation: op.type,
          ...(error instanceof BrowserError ? { code: error.code } : {}),
          message: phase === 'not_dispatched' ? 'The action was refused before input; check, then resume. Nothing is retried automatically.' : 'The call did not finish normally; the action may have taken effect fully or partly. The owner checks and resumes; nothing is retried automatically.' };
      } finally { task.inFlight = false; }
      this.receipts.set(key, { requestId: request.requestId, actorId: request.actorId, sequence: request.sequence, digest, result });
      while (this.receipts.size > this.maxReceipts) {
        const removable = [...this.receipts.keys()].find(key => ![...this.tasks.values()].some(task => `${task.id}/${task.pending?.requestId}` === key));
        if (!removable) break;
        this.receipts.delete(removable);
      }
      if (task.state === 'draining') this.handoff(task);
      await this.persist();
      return result;
    }
    fail('UNSUPPORTED_METHOD', 'Unsupported method.');
  }
}
