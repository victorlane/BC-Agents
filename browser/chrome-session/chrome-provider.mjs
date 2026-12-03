import { randomUUID, createHash } from 'node:crypto';
import { readFile } from 'node:fs/promises';
import { isAbsolute } from 'node:path';
import { setTimeout as delay } from 'node:timers/promises';
import { BrowserError, targetKey } from './playwright.mjs';
import { findText } from './find.mjs';

const reject = (code, message) => { throw new BrowserError(code, message); };
const match = (node, target) => node.role?.value === target.role && node.name?.value === target.name && !node.ignored;
const approvedFile = file => file && isAbsolute(file.path ?? '') && /^[a-f0-9]{64}$/.test(file.sha256 ?? '');

// Only fixed operations are exposed to the broker; callers cannot submit JS/CDP.
export class ChromeProvider {
  constructor(transport, { files = {}, loadFiles, timeoutMs = 5000 } = {}) {
    this.transport = transport;
    this.timeoutMs = timeoutMs;
    this.used = new Set();
    this.files = new Map();
    this.loadFiles = loadFiles;
    this.mode = 'chrome-native-extension';
    this.releaseClosesPage = false;
    this.coverage = 'Once automatic attach is on, tasks connect in the background by exact tab ID and URL, up to three pages; releasing keeps the page. Main documents and native forms only.';
    for (const [ref, file] of Object.entries(files)) {
      if (!/^[a-zA-Z0-9_-]{1,80}$/.test(ref) || !approvedFile(file)) {
        reject('INVALID_FILE', 'A file needs a registered reference, an absolute path and a SHA256.');
      }
      this.files.set(ref, file);
    }
  }

  listBindings() { return [...this.transport.bindings.values()].map(({ grant, ...binding }) => binding); }
  connectionStatus() { return { autoConnectEnabled: this.transport.autoEnabled, extensionConnected: !this.transport.closed }; }
  supports(op) { return ['fill_form', 'select_option', 'upload_file', 'click'].includes(op.type); }
  async open() { reject('ATTACH_REQUIRED', 'Attach to an existing task page with an exact bindingId and expectedUrl; no browser is opened.'); }

  async attach(id, expectedUrl) {
    if (this.used.has(id)) reject('TAB_ALREADY_BOUND', 'This page already has a task.');
    // Reserve before transport awaits so concurrent tasks cannot claim one tab.
    this.used.add(id);
    try {
      let binding = this.transport.bindings.get(id);
      if (!binding) {
        if (!this.transport.autoEnabled) reject('AUTO_DISABLED', 'Automatic attach is off; check the global switch.');
        const tabId = /^chrome_([1-9][0-9]*)$/.exec(id)?.[1];
        if (!tabId || !Number.isSafeInteger(Number(tabId)) || !expectedUrl) reject('EXPECTED_URL_REQUIRED', 'Automatic attach needs the exact tab ID and the URL observed this time.');
        await this.transport.request(Number(tabId), 'bridge_connect', { expectedUrl });
        binding = this.transport.bindings.get(id);
        if (!binding) reject('BINDING_NOT_FOUND', 'Chrome did not return the exact connected task page.');
      }
      const resource = { pageId: randomUUID(), binding: { ...binding }, observation: null,
        target: { browserId: 'chrome', windowId: binding.windowId, tabId: binding.tabId } };
      const info = await this.info(resource);
      if (expectedUrl !== undefined && info.url !== expectedUrl) reject('PAGE_CHANGED', 'The task URL changed; input was not attached.');
      return resource;
    } catch (error) {
      this.used.delete(id);
      throw error;
    }
  }

  async cdp(resource, method, params = {}) {
    const binding = resource.binding;
    if (this.transport.bindings.get(binding.id)?.grant !== binding.grant) {
      reject('TAB_AUTHORIZATION_CHANGED', "This page's authorization was revoked or re-established; the old task cannot continue.");
    }
    return this.transport.request(binding.tabId, method, params, binding.grant);
  }

  async info(resource) {
    const info = await this.cdp(resource, 'tab_info');
    if (!/^https?:\/\//.test(info.url ?? '')) reject('PAGE_NOT_SUPPORTED', 'Only HTTP/HTTPS pages are supported.');
    if (info.windowId !== resource.binding.windowId) reject('WINDOW_CHANGED', 'The tab moved to another window; authorize the binding again.');
    return info;
  }

  async document(resource) {
    const { frameTree } = await this.cdp(resource, 'Page.getFrameTree');
    return { frameId: frameTree.frame.id, documentId: frameTree.frame.loaderId };
  }

  async snapshot(resource, scope) {
    const before = await this.info(resource);
    const document = await this.document(resource);
    const { nodes } = await this.cdp(resource, 'Accessibility.getFullAXTree', { frameId: document.frameId });
    const after = await this.document(resource);
    const info = await this.info(resource);
    if (document.documentId !== after.documentId || before.url !== info.url) reject('PAGE_CHANGED', 'The page changed while it was read; observe it again.');
    let selected = nodes;
    if (scope) {
      const roots = nodes.filter(node => match(node, scope));
      if (roots.length !== 1) reject('SCOPE_NOT_UNIQUE', 'The observation scope is not one exact region.');
      const byId = new Map(nodes.map(node => [node.nodeId, node]));
      selected = [];
      const visit = node => { selected.push(node); for (const id of node.childIds ?? []) if (byId.has(id)) visit(byId.get(id)); };
      visit(roots[0]);
    }
    return { nodes: selected, url: info.url, ...document };
  }

  async observe(resource, scope) {
    resource.observation = null;
    const snapshot = await this.snapshot(resource, scope);
    const targets = new Map();
    const visible = snapshot.nodes.filter(node => !node.ignored);
    for (const node of visible) {
      if (!node.backendDOMNodeId || typeof node.name?.value !== 'string') continue;
      const key = targetKey({ role: node.role.value, name: node.name.value });
      targets.set(key, (targets.get(key) ?? 0) + 1);
    }
    // Omit control values, including password values, from the observation.
    const text = visible.map(node => JSON.stringify({ role: node.role?.value, name: node.name?.value })).join('\n');
    if (Buffer.byteLength(text) > 256 * 1024) reject('OBSERVATION_TOO_LARGE', 'The observation exceeds 256 KiB; narrow the scope.');
    resource.observation = { ...snapshot, id: randomUUID(), scope, targets, text };
    return resource.observation;
  }

  node(snapshot, target) {
    const nodes = snapshot.nodes.filter(node => node.backendDOMNodeId && match(node, target));
    if (nodes.length !== 1) reject('TARGET_NOT_UNIQUE', 'The target is not one exact control.');
    return nodes[0];
  }

  async element(resource, node, fn, args = []) {
    const { object } = await this.cdp(resource, 'DOM.resolveNode', { backendNodeId: node.backendDOMNodeId });
    try {
      const result = await this.cdp(resource, 'Runtime.callFunctionOn', { objectId: object.objectId,
        functionDeclaration: fn.toString(), arguments: args.map(value => ({ value })), returnByValue: true, awaitPromise: true });
      if (result.exceptionDetails || !result.result || result.result.subtype === 'error') {
        throw new BrowserError('ELEMENT_CALL_FAILED', 'The page control call failed; check the result.', 'outcome_unknown');
      }
      return result.result.value;
    } finally {
      await this.cdp(resource, 'Runtime.releaseObject', { objectId: object.objectId }).catch(() => {});
    }
  }

  async find(resource, queries, scope) {
    const snapshot = await this.snapshot(resource, scope);
    const root = scope ? this.node(snapshot, scope) : snapshot.nodes.find(node => node.role?.value === 'RootWebArea');
    const text = await this.element(resource, root, function () { return (this.body ?? this).innerText ?? ''; });
    if (Buffer.byteLength(text) > 256 * 1024) reject('READ_TOO_LARGE', 'The text is too large; narrow the scope.');
    if ((await this.info(resource)).url !== snapshot.url || (await this.document(resource)).documentId !== snapshot.documentId) {
      reject('PAGE_CHANGED', 'The page changed while its text was read; read it again.');
    }
    return { url: snapshot.url, results: findText(text, queries) };
  }

  async act(resource, op) {
    const observed = resource.observation;
    const current = await this.snapshot(resource, observed.scope);
    if (current.url !== observed.url || current.documentId !== observed.documentId) reject('PAGE_CHANGED', 'The page navigated or reloaded; the old observation cannot be used for input.');
    const locate = target => {
      const node = this.node(observed, target);
      if (this.node(current, target).backendDOMNodeId !== node.backendDOMNodeId) reject('TARGET_CHANGED', 'The control was replaced; observe again.');
      return node;
    };
    const nodes = op.type === 'fill_form' ? op.fields.map(locate) : [locate(op.target)];
    let file;
    if (op.type === 'fill_form') {
      for (const node of nodes) {
        const editable = await this.element(resource, node, function () {
          return (this.tagName === 'TEXTAREA' || this.tagName === 'INPUT' && ['text', 'email', 'tel', 'url', 'search', 'number'].includes(this.type)) &&
            !this.disabled && !this.readOnly;
        });
        if (!editable) reject('HUMAN_REQUIRED', 'Only editable plain text boxes are filled; credentials and other controls are left to you.');
      }
    } else if (op.type === 'select_option') {
      const valid = await this.element(resource, nodes[0], function (label) {
        return this.tagName === 'SELECT' && !this.disabled && !this.multiple &&
          [...this.options].filter(option => option.label === label && !option.disabled && !option.parentElement?.disabled).length === 1;
      }, [op.label]);
      if (!valid) reject('EXACT_OPTION_REQUIRED', 'There is no single selectable exact native option.');
    } else if (op.type === 'upload_file') {
      const valid = await this.element(resource, nodes[0], function () { return this.tagName === 'INPUT' && this.type === 'file' && !this.disabled; });
      if (!valid) reject('NATIVE_FILE_INPUT_REQUIRED', 'Uploads must target a native file input exactly; custom file dialogs are not triggered yet.');
      file = this.loadFiles ? (await this.loadFiles())[op.fileRef] : this.files.get(op.fileRef);
      if (!file) reject('FILE_NOT_APPROVED', 'This file reference has not been approved.');
      if (!approvedFile(file)) reject('INVALID_FILE', 'A file registration needs an absolute path and a SHA256.');
      if (createHash('sha256').update(await readFile(file.path)).digest('hex') !== file.sha256) reject('FILE_CHANGED', 'The file content changed; nothing was uploaded.');
    }
    // A later error after any mutation is unknown, even if a new call was rejected.
    resource.observation = null;
    try {
      if (op.type === 'fill_form') {
        for (let i = 0; i < nodes.length; i++) {
          const value = op.fields[i].value;
          const actual = await this.element(resource, nodes[i], function (value) {
            const prototype = this.tagName === 'TEXTAREA' ? HTMLTextAreaElement.prototype : HTMLInputElement.prototype;
            Object.getOwnPropertyDescriptor(prototype, 'value').set.call(this, value);
            this.dispatchEvent(new Event('input', { bubbles: true }));
            this.dispatchEvent(new Event('change', { bubbles: true }));
            return this.value;
          }, [value]);
          if (actual !== value) throw new Error('VALUE_NOT_VERIFIED');
        }
        return { state: 'matched', scope: 'field_values', taskCompletion: 'not_checked' };
      }
      if (op.type === 'select_option') {
        const actual = await this.element(resource, nodes[0], function (label) {
          this.selectedIndex = [...this.options].findIndex(option => option.label === label && !option.disabled && !option.parentElement?.disabled);
          this.dispatchEvent(new Event('input', { bubbles: true }));
          this.dispatchEvent(new Event('change', { bubbles: true }));
          return this.selectedOptions[0]?.label;
        }, [op.label]);
        if (actual !== op.label) throw new Error('OPTION_NOT_VERIFIED');
        return { state: 'matched', scope: 'selected_option', taskCompletion: 'not_checked' };
      }
      if (op.type === 'upload_file') {
        await this.cdp(resource, 'DOM.setFileInputFiles', { backendNodeId: nodes[0].backendDOMNodeId, files: [file.path] });
        const selected = await this.element(resource, nodes[0], function () { return this.files.length; });
        if (selected !== 1) throw new Error('FILE_NOT_VERIFIED');
        return { state: 'file_selected', scope: 'native_file_input', fileRef: op.fileRef, sha256: file.sha256,
          draftSaved: 'not_checked', taskCompletion: 'not_checked' };
      }
      await this.element(resource, nodes[0], function () { this.click(); });
      if (!op.expect) return { state: 'not_checked', scope: 'element_action', taskCompletion: 'not_checked' };
      const deadline = Date.now() + this.timeoutMs;
      do {
        const latest = await this.snapshot(resource, observed.scope);
        const matches = latest.nodes.filter(node => match(node, op.expect.target) && node.backendDOMNodeId);
        if (matches.length === 1) {
          const text = await this.element(resource, matches[0], function () { return this.innerText; });
          if (text?.trim() === op.expect.text.trim()) return { state: 'matched', scope: 'declared_condition', taskCompletion: 'not_checked' };
        }
        await delay(100);
      } while (Date.now() < deadline);
      throw new Error('POSTCONDITION_NOT_VERIFIED');
    } catch (error) {
      throw new BrowserError(error.code ?? 'ACTION_NOT_VERIFIED', 'The action may have taken effect; the page is kept for checking and nothing is redone automatically.', 'outcome_unknown');
    }
  }

  async close(resource) {
    if (this.transport.autoEnabled && this.transport.bindings.get(resource.binding.id)?.grant === resource.binding.grant) {
      await this.cdp(resource, 'bridge_release');
    }
    resource.observation = null; this.used.delete(resource.binding.id);
  }
  async disconnect() {
    if (this.transport.autoEnabled && !this.transport.closed) await this.transport.request(null, 'bridge_shutdown');
    this.used.clear();
  }
}
