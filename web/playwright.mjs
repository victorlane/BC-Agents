import { randomUUID } from 'node:crypto';
import { findText } from './find.mjs';
import { tr } from './lang.mjs';

export class BrowserError extends Error {
  constructor(code, message, phase = 'not_dispatched') {
    super(message);
    this.code = code;
    this.phase = phase;
  }
}

export function targetKey({ role, name }) { return JSON.stringify([role, name]); }

// Playwright's default timeouts do not cover page.evaluate() or raw CDP calls. A page stuck in a script
// would otherwise keep its task in flight forever, so close, stop and SIGTERM could never go through.
export function bounded(promise, ms, error) {
  let timer;
  const expired = new Promise((_, reject) => { timer = setTimeout(() => reject(error()), ms); });
  return Promise.race([promise, expired]).finally(() => clearTimeout(timer));
}

const READ_LIMIT = 256 * 1024;
// Most the broker accepts from the browser for one snapshot before checking its exact size against READ_LIMIT.
const TRANSFER_LIMIT = 1024 * 1024;

// Runs in the page (self-contained). An upper estimate of the serialized AI snapshot of root, in bytes;
// returns early once past cap. Text under k ancestors that take their name from content can appear k+1
// times; labels, aria-labelledby/-describedby targets, control values and naming attributes count too.
function snapshotEstimate(root, { cap, read }) {
  if (!root) return 0;
  const encoder = new TextEncoder();
  const size = value => (value ? encoder.encode(JSON.stringify(String(value))).length : 0);
  if (encoder.encode(root.innerText ?? '').length > read) return Number.MAX_SAFE_INTEGER;
  const nameTags = new Set(['A', 'BUTTON', 'H1', 'H2', 'H3', 'H4', 'H5', 'H6', 'TD', 'TH', 'TR', 'OPTION', 'SUMMARY', 'LABEL', 'LEGEND', 'CAPTION', 'FIGCAPTION', 'LI', 'DT', 'DD', 'OUTPUT']);
  const nameRoles = /^(button|link|heading|cell|gridcell|columnheader|rowheader|row|option|tab|menuitem|menuitemcheckbox|menuitemradio|treeitem|checkbox|radio|switch|tooltip|listitem|term|definition|caption|legend|label|status)$/;
  const skip = new Set(['SCRIPT', 'STYLE', 'TEMPLATE', 'NOSCRIPT']);
  const attributes = ['aria-label', 'title', 'alt', 'placeholder', 'aria-placeholder', 'aria-valuetext', 'aria-description', 'aria-roledescription', 'href', 'src', 'value'];
  let total = 0;
  const stack = [[root, 1]];
  while (stack.length) {
    const [node, times] = stack.pop();
    if (skip.has(node.tagName)) continue;
    const own = times + (nameTags.has(node.tagName) || nameRoles.test(node.getAttribute('role') ?? '') ? 1 : 0);
    total += 64;
    for (const attribute of attributes) total += size(node.getAttribute(attribute)) * own;
    if (typeof node.value === 'string') total += size(node.value) * own;
    for (const reference of ['aria-labelledby', 'aria-describedby']) {
      for (const id of (node.getAttribute(reference) ?? '').split(/\s+/)) if (id) total += size(node.ownerDocument.getElementById(id)?.textContent) * own;
    }
    if (node.labels) for (const label of node.labels) total += size(label.textContent) * own;
    if (total > cap) return total;
    const children = node.shadowRoot ? [...node.childNodes, ...node.shadowRoot.childNodes] : node.childNodes;
    for (const child of children) {
      if (child.nodeType === 3) total += size(child.data) * own;
      else if (child.nodeType === 1) stack.push([child, own]);
    }
    if (total > cap) return total;
  }
  return total;
}
const HTML_LIMIT = 4 * 1024 * 1024;
const observationTooLarge = () => new BrowserError('OBSERVATION_TOO_LARGE', tr('观察内容超过256 KiB，请指定正文等区域，例如scope:{role:"main",name:""}。', 'The observation exceeds 256 KiB; narrow it to a region such as the main content, e.g. scope:{role:"main",name:""}.'));
const readTooLarge = () => new BrowserError('READ_TOO_LARGE', tr('正文超过256 KiB，请缩小scope后查找。', 'The text exceeds 256 KiB; narrow the scope and search again.'));
const unavailable = () => new BrowserError('CONNECTION_UNAVAILABLE', tr('本机Playwright端点没有及时响应；检查服务，不会自行启动浏览器。', 'The local Playwright endpoint did not respond in time; check the service. No browser is started automatically.'));
const unresponsive = () => new BrowserError('PAGE_UNRESPONSIVE', tr('页面长时间没有响应（可能卡在脚本里）；本次未派发动作。可稍后再试、换页，或由本人释放任务。', 'The page did not respond in time (it may be stuck in a script); nothing was dispatched this time. Try again later, go to another page, or have the owner release the task.'), 'not_dispatched');

export class PlaywrightProvider {
  // The defaults keep the slowest valid open inside the caller's REQUEST_TIMEOUT (90 s): slot wait 30 s,
  // connect 10 s, version check 5 s, page setup and first load within openTimeout 30 s.
  constructor(connect, { actionTimeout = 5000, navigationTimeout = 15000, settleTimeout = 5000, connectTimeout = 10000,
    openTimeout = navigationTimeout + settleTimeout + 2 * actionTimeout, egress = null } = {}) {
    this.connect = connect;
    // Where task pages may connect (egress.mjs): each context goes through its proxy. Null only in unit tests.
    this.egress = egress;
    this.actionTimeout = actionTimeout;
    this.navigationTimeout = navigationTimeout;
    this.settleTimeout = settleTimeout;
    this.connectTimeout = connectTimeout;
    this.openTimeout = openTimeout;
    this.owned = new Set();
    // Cleanup records for contexts whose creation outlived the open deadline: each holds a slot until the
    // browser confirms the context closed. A failed close stays as 'failed' for sweep() to retry.
    this.lingering = new Map();
    this.onFreed = null; // Set by the broker: a slot was returned.
  }

  // One shared connection. A failed attempt or a browser that went away is forgotten, so the next open
  // connects again instead of failing forever on the cached rejection or dead Browser.
  browser() {
    if (!this.connection) {
      const connected = Promise.resolve().then(() => this.connect());
      // A connection that arrives after the deadline is closed, not left open behind a failed open.
      const timed = bounded(connected, this.connectTimeout, unavailable);
      timed.catch(() => connected.then(late => late.close().catch(() => {}), () => {}));
      const connection = timed.then(async browser => {
        try {
          // One deadline for the whole check; a session that arrives late is detached when it does.
          const opening = browser.newBrowserCDPSession();
          const userAgent = await bounded(opening.then(async session => {
            try { return (await session.send('Browser.getVersion')).userAgent; }
            finally { session.detach().catch(() => {}); }
          }), this.actionTimeout, unavailable);
          if (!userAgent.includes('HeadlessChrome')) {
            throw new BrowserError('HEADLESS_REQUIRED', tr('最小版只连接独立无界面 Chromium，不接管本人浏览器。', 'This version only connects to a separate headless Chromium; it does not take over your own browser.'));
          }
        } catch (error) {
          // This Browser was connected, never launched: close only our connection.
          await bounded(browser.close(), this.actionTimeout, unavailable).catch(() => {});
          throw error;
        }
        browser.on('disconnected', () => {
          if (this.connection === connection) this.connection = null;
          this.lingering.clear(); // Everything in that browser is gone with it.
        });
        if (browser.isConnected && !browser.isConnected()) throw unavailable();
        return browser;
      });
      this.connection = connection;
      connection.catch(() => { if (this.connection === connection) this.connection = null; });
    }
    return this.connection;
  }

  evaluate(resource, fn, arg) { return bounded(resource.page.evaluate(fn, arg), this.actionTimeout, unresponsive); }

  cdp(resource, method, params) { return bounded(resource.cdp.send(method, params), this.actionTimeout, unresponsive); }

  // Runs fn in an isolated world of the main frame, so the page's own scripts cannot replace what it uses
  // (DOMParser, querySelector, ...). The page still shares the thread, so this is bounded too.
  async isolated(resource, fn, arg) {
    const { frameTree } = await this.cdp(resource, 'Page.getFrameTree');
    const { executionContextId } = await this.cdp(resource, 'Page.createIsolatedWorld', { frameId: frameTree.frame.id, worldName: 'bca-read' });
    const { result, exceptionDetails } = await this.cdp(resource, 'Runtime.evaluate',
      { expression: `(${fn})(${JSON.stringify(arg)})`, contextId: executionContextId, returnByValue: true });
    if (exceptionDetails) throw new Error('isolated read failed');
    return result.value;
  }

  // Page setup has one overall deadline (newContext, newPage and newCDPSession have no timeout of their own).
  // A context that arrives after the deadline is closed when it does, and counts as used until then. If the
  // setup fails and the context then cannot be closed either, it stays owned and the error carries it, so
  // the broker keeps the task and its slot for the person to release.
  async open(url) {
    // An internal address is refused before any page is set up; redirects and later requests meet the proxy.
    await this.egress?.check(url);
    const browser = await this.browser();
    const deadline = Date.now() + this.openTimeout;
    const left = () => Math.max(0, deadline - Date.now());
    const late = () => new BrowserError('PAGE_UNRESPONSIVE', tr('浏览器没有及时建好任务页；未打开任务，可稍后再试。', 'The browser did not set up the task page in time; the task was not opened. Try again later.'), 'not_dispatched');
    const lease = this.egress?.lease() ?? null;
    const creating = browser.newContext({ acceptDownloads: false, ...(lease ? { proxy: lease.proxy } : {}) });
    // The proxy keeps a context's record until the browser reports that context closed.
    if (lease) creating.then(arrived => arrived.once('close', () => lease.release()), () => lease.release());
    let context;
    try { context = await bounded(creating, left(), late); } catch (error) {
      const record = { id: randomUUID(), context: null, state: 'creating' };
      this.lingering.set(record.id, record);
      // Dropped only once the browser confirms the late context closed (or it never came, or the browser went).
      creating.then(arrived => { record.context = arrived; this.owned.add(arrived); this.closeRecord(record); }, () => this.forget(record));
      throw error;
    }
    this.owned.add(context);
    context.setDefaultTimeout(this.actionTimeout);
    context.setDefaultNavigationTimeout(this.navigationTimeout);
    let resource;
    try {
      const page = await bounded(context.newPage(), left(), late);
      const cdp = await bounded(context.newCDPSession(page), left(), late);
      resource = { context, page, cdp, pageId: randomUUID(), observation: null, document: null, lease };
      await bounded(this.track(resource), left(), late);
      // Popups stay in this owned context and are included in its eventual disposal.
      // A popup is never silently selected as the task's page.
      await bounded(this.goto(resource, url), left(), late);
      return resource;
    } catch (error) {
      if (!await this.dispose(context, this.actionTimeout)) {
        error.resource = resource ?? { context, page: null, cdp: null, pageId: randomUUID(), observation: null, document: null };
      }
      throw error;
    }
  }

  // Closes a context; true if the browser confirms it within the timeout. Ownership is dropped when the close
  // is confirmed, even if that comes after the timeout.
  async dispose(context, timeout = this.navigationTimeout) {
    const closing = context.close();
    closing.then(() => this.owned.delete(context), () => {});
    try { await bounded(closing, timeout, unresponsive); } catch { return false; }
    return true;
  }

  // No deadline here: the record holds its slot until the close is confirmed, however late, or failed.
  closeRecord(record) {
    record.state = 'closing';
    record.context.close().then(() => { this.owned.delete(record.context); this.forget(record); }, () => { record.state = 'failed'; });
  }

  forget(record) {
    if (this.lingering.delete(record.id)) this.onFreed?.();
  }

  // Retries cleanup records whose close failed. Called by the broker while opens wait and on owner request.
  sweep() {
    for (const record of this.lingering.values()) if (record.state === 'failed') this.closeRecord(record);
  }

  cleanup() { return [...this.lingering.values()].map(({ id, state }) => ({ id, state })); }

  // Counts the decoded bytes of the main document as they arrive, so the HTML fallback can refuse an
  // oversized page before transferring its body (content-length is absent or compressed on many pages).
  async track(resource) {
    const { cdp } = resource;
    const { frameTree } = await cdp.send('Page.getFrameTree');
    const mainFrame = frameTree.frame.id;
    cdp.on('Network.responseReceived', event => {
      if (event.type !== 'Document' || event.frameId !== mainFrame) return;
      let finish;
      const done = new Promise(resolve => { finish = resolve; });
      resource.document = { requestId: event.requestId, url: event.response.url, bytes: 0, finished: false, failed: false, done, finish };
    });
    cdp.on('Network.dataReceived', event => {
      if (resource.document?.requestId === event.requestId) resource.document.bytes += event.dataLength;
    });
    for (const [name, failed] of [['Network.loadingFinished', false], ['Network.loadingFailed', true]]) {
      cdp.on(name, event => {
        const document = resource.document;
        if (document?.requestId !== event.requestId) return;
        Object.assign(document, { finished: true, failed });
        document.finish();
      });
    }
    await cdp.send('Network.enable', { maxTotalBufferSize: 0, maxResourceBufferSize: 0 });
  }

  async documentId(resource) {
    const { frameTree } = await this.cdp(resource, 'Page.getFrameTree');
    return frameTree.frame.loaderId;
  }

  async requireDocument(resource, documentId) {
    if (await this.documentId(resource) !== documentId) {
      throw new BrowserError('PAGE_CHANGED', tr('页面已跳转或重载，请重新观察后再操作。', 'The page navigated or reloaded; observe it again before acting.'));
    }
  }

  async observe(resource, scope) {
    resource.observation = null;
    const documentId = await this.documentId(resource);
    if (await this.evaluate(resource, () => document.body === null)) {
      throw new BrowserError('PAGE_NOT_READY', tr('页面主体尚未建成，暂不能观察控件；可用find读取已到正文，或稍后再观察。', 'The page body is not built yet, so controls cannot be observed; use find to read the text that has arrived, or observe again later.'), 'not_dispatched');
    }
    const locator = scope ? resource.page.getByRole(scope.role, { name: scope.name, exact: true }) : resource.page.locator('body');
    await this.snapshotBound(resource, locator, scope);
    const tree = await bounded(locator.ariaSnapshotJSON({ mode: 'ai', timeout: this.actionTimeout }), this.actionTimeout + 1000, unresponsive);
    await this.requireDocument(resource, documentId);
    const targets = new Map();
    const refs = new Map();
    const visit = node => {
      if (!node || typeof node !== 'object') return;
      if (Array.isArray(node)) { node.forEach(visit); return; }
      // AI snapshots can expand frames. The task pool observes and acts in the main document.
      if (node.role === 'iframe') { delete node.children; return; }
      if (node.role && typeof node.name === 'string') {
        const key = targetKey(node);
        targets.set(key, (targets.get(key) || 0) + 1);
        if (node.ref) refs.set(key, node.ref);
      }
      if (node.children) visit(node.children);
    };
    visit(tree);
    const text = JSON.stringify(tree, null, 2);
    if (Buffer.byteLength(text) > READ_LIMIT) throw observationTooLarge();
    resource.observation = { id: randomUUID(), pageId: resource.pageId, documentId, text, targets, refs, locator, scope };
    return resource.observation;
  }

  // The snapshot is built and sent whole, so its size is bounded before it is asked for: in the page, an
  // upper estimate of the serialized snapshot (text, names from content, labels and aria references, control
  // values, attributes, per-element overhead, open shadow roots, and child frames in scope) is summed and
  // the observation refused once it passes TRANSFER_LIMIT. Visible text over READ_LIMIT alone also refuses.
  async snapshotBound(resource, locator, scope) {
    const timeout = { timeout: this.actionTimeout };
    let total = await bounded(locator.evaluate(snapshotEstimate, { cap: TRANSFER_LIMIT, read: READ_LIMIT }, timeout), this.actionTimeout + 1000, unresponsive);
    if (total > TRANSFER_LIMIT) throw observationTooLarge();
    const main = resource.page.mainFrame();
    const frames = resource.page.frames().filter(frame => frame !== main);
    if (frames.length > 64) throw observationTooLarge();
    const inScope = new Map();
    for (const frame of frames) {
      let top = frame;
      while (top.parentFrame() && top.parentFrame() !== main) top = top.parentFrame();
      if (scope && !inScope.has(top)) {
        const element = await bounded(top.frameElement(), this.actionTimeout, unresponsive).catch(() => null);
        inScope.set(top, element ? await bounded(locator.evaluate((root, node) => root.contains(node), element, timeout), this.actionTimeout + 1000, unresponsive).finally(() => element.dispose().catch(() => {})) : false);
      }
      if (scope && !inScope.get(top)) continue;
      const left = TRANSFER_LIMIT - total;
      const expression = `(${snapshotEstimate})(document.body ?? document.documentElement, { cap: ${left}, read: Number.MAX_SAFE_INTEGER })`;
      // A frame that went away meanwhile adds nothing to the snapshot.
      total += await bounded(frame.evaluate(expression).catch(() => 0), this.actionTimeout, unresponsive);
      if (total > TRANSFER_LIMIT) throw observationTooLarge();
    }
  }

  async find(resource, queries, scope) {
    const url = resource.page.url();
    const fallback = await this.htmlText(resource, scope);
    if (fallback !== null) {
      if (Buffer.byteLength(fallback) > READ_LIMIT) throw readTooLarge();
      return { url, source: 'html', results: findText(fallback, queries) };
    }
    const locator = scope ? resource.page.getByRole(scope.role, { name: scope.name, exact: true }) : resource.page.locator('body');
    // The text is measured in the page; only text within the limit is sent here.
    const text = await bounded(locator.evaluate((root, cap) => {
      const value = root.innerText ?? '';
      return new TextEncoder().encode(value).length > cap ? null : value;
    }, READ_LIMIT, { timeout: this.actionTimeout }), this.actionTimeout + 1000, unresponsive);
    if (text === null) throw readTooLarge();
    if (resource.page.url() !== url) {
      throw new BrowserError('PAGE_CHANGED', tr('读取期间页面已跳转，请在当前页重新查找。', 'The page navigated while it was being read; search the current page again.'));
    }
    return { url, results: findText(text, queries) };
  }

  async act(resource, operation) {
    const observation = resource.observation;
    const handles = [];
    try {
      if (operation.type === 'navigate') {
        await this.goto(resource, operation.url);
        return;
      }
      await this.requireDocument(resource, observation.documentId);
      const targets = operation.type === 'fill_form' ? operation.fields : [operation.target];
      for (const target of targets) {
        const key = targetKey(target);
        const ref = observation.refs.get(key);
        if (!ref) throw new BrowserError('TARGET_CHANGED', tr('原控件已无法定位，请重新观察。', 'The original control can no longer be found; observe again.'));
        const named = observation.scope && targetKey(observation.scope) === key
          ? observation.locator : observation.locator.getByRole(target.role, { name: target.name, exact: true });
        const matches = await bounded(named.and(resource.page.locator(`aria-ref=${ref}`)).elementHandles(), this.actionTimeout, unresponsive);
        handles.push(...matches);
        if (matches.length !== 1) {
          throw new BrowserError('TARGET_CHANGED', tr('原控件已更换，或已离开观察范围，请重新观察。', 'The original control was replaced or left the observed scope; observe again.'));
        }
      }
      await this.requireDocument(resource, observation.documentId);
      // Pin every element before starting writes. A detached handle cannot resolve to a replacement.
      if (operation.type === 'fill_form') {
        for (let i = 0; i < handles.length; i++) await handles[i].fill(operation.fields[i].value);
      } else {
        await handles[0].click();
      }
    } finally {
      resource.observation = null;
      await bounded(Promise.allSettled(handles.map(handle => handle.dispose())), this.actionTimeout, unresponsive).catch(() => {});
    }
  }

  // Some real pages (e.g. MDN behind slow third-party scripts) take 15s+ to reach DOMContentLoaded
  // although their text has arrived. Navigation succeeds once the response commits; a short settle
  // wait then reports whether loading finished, instead of turning the task into an unknown result.
  // Internal addresses are refused before navigating; one reached by a redirect is refused by the proxy, which
  // either answers for it (http) or refuses the tunnel (https), and is reported as ADDRESS_BLOCKED too.
  async goto(resource, url) {
    resource.response = null;
    await this.egress?.check(url);
    const { lease } = resource;
    const mark = lease?.mark();
    let response;
    try { response = await resource.page.goto(url, { waitUntil: 'commit' }); } catch (error) {
      const host = lease?.blockedSince(mark);
      if (host) throw lease.blockedError(host);
      throw error;
    }
    if (lease && this.egress.refused(response)) throw lease.blockedError(lease.blockedSince(mark) ?? new URL(response.url()).hostname);
    resource.response = response;
    resource.loaded = await resource.page.waitForLoadState('domcontentloaded', { timeout: this.settleTimeout }).then(() => true, () => false);
  }

  // On some networks a stylesheet or script in <head> stalls for 15s+ inside the browser, so <body> is
  // never built although the HTML has fully arrived. Reading then parses that HTML without running or
  // fetching anything. Only the unnamed main region or the whole page can be selected this way.
  async htmlText(resource, scope) {
    const { page, response } = resource;
    if (await this.isolated(resource, () => document.body !== null)) return null;
    if (!response || response.url() !== page.url() || scope && !(scope.role === 'main' && scope.name === '')) {
      throw new BrowserError('PAGE_NOT_READY', tr('页面主体尚未建成，暂不能按此范围读取；可稍后再读、改用整页或正文主区域查找，或换页。', 'The page body is not built yet, so this scope cannot be read; read again later, search the whole page or the main content, or go to another page.'), 'not_dispatched');
    }
    const tooLarge = () => new BrowserError('READ_TOO_LARGE', tr('页面HTML过大，未解析。', 'The page HTML is too large; it was not parsed.'));
    // Refuse an oversized body before transferring it: by its declared length, and by the decoded bytes the
    // browser has received for this document. Without that count the size is unknown, so it is not read.
    if (Number(response.headers()['content-length']) > HTML_LIMIT) throw tooLarge();
    if (resource.document?.url !== response.url()) throw new BrowserError('PAGE_NOT_READY', tr('无法确认页面HTML大小，未读取；可稍后再读或换页。', 'The size of the page HTML cannot be confirmed, so it was not read; read again later or go to another page.'), 'not_dispatched');
    const document = resource.document;
    if (document.bytes > HTML_LIMIT) throw tooLarge();
    // The count is final only once the browser has finished receiving this document.
    const notArrived = () => new BrowserError('PAGE_NOT_READY', tr('页面HTML尚未接收完；可稍后再读或换页。', 'The page HTML has not fully arrived; read again later or go to another page.'), 'not_dispatched');
    if (!document.finished) await bounded(document.done, this.actionTimeout, notArrived);
    if (document.failed) throw notArrived();
    if (document.bytes > HTML_LIMIT) throw tooLarge();
    const html = await bounded(response.text(), this.actionTimeout, () => new BrowserError(
      'PAGE_NOT_READY', tr('页面HTML尚未接收完；可稍后再读或换页。', 'The page HTML has not fully arrived; read again later or go to another page.'), 'not_dispatched'));
    if (Buffer.byteLength(html) > HTML_LIMIT) throw tooLarge();
    return this.isolated(resource, ([source, main]) => {
      const document = new DOMParser().parseFromString(source, 'text/html');
      document.querySelectorAll('script, style, noscript, template').forEach(element => element.remove());
      const root = main ? document.querySelector('main, [role=main]') : document.body;
      return (root?.textContent ?? '').replace(/\s+/g, ' ').trim();
    }, [html, Boolean(scope)]);
  }

  async close(resource) {
    if (!resource.page) { // Setup failed before a page existed; only the context is left to close.
      if (!await this.dispose(resource.context)) throw new BrowserError('DISPOSE_FAILED', tr('任务页面没有及时关闭，未归还资源额度；可再次释放。', 'The task page did not close in time; its resource slot was not returned. Release it again.'), 'outcome_unknown');
      return;
    }
    await bounded(resource.context.close(), this.navigationTimeout, () => new BrowserError('DISPOSE_FAILED', tr('任务页面没有及时关闭，未归还资源额度；可再次释放。', 'The task page did not close in time; its resource slot was not returned. Release it again.'), 'outcome_unknown'));
    if (!resource.context.pages().every(page => page.isClosed())) {
      throw new BrowserError('DISPOSE_FAILED', tr('任务页面仍未关闭，未归还资源额度。', 'The task page is still open; its resource slot was not returned.'), 'outcome_unknown');
    }
    this.owned.delete(resource.context);
  }

  // Idempotent, and one context that fails to close does not keep the others or the connection open.
  async disconnect() {
    const contexts = [...this.owned];
    this.owned.clear();
    await Promise.allSettled(contexts.map(context => bounded(context.close(), this.navigationTimeout, unresponsive)));
    const connection = this.connection;
    this.connection = null;
    this.lingering.clear();
    if (connection) {
      let browser;
      try { browser = await connection; } catch { return; } // Failed connections already reported and closed in browser().
      await bounded(browser.close(), this.navigationTimeout, unavailable).catch(() => {});
    }
  }
}
