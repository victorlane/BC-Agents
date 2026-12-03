import { homedir } from 'node:os';
import { join } from 'node:path';
import { readFile } from 'node:fs/promises';
import { call } from './service.mjs';
import { MAX_REQUEST } from './broker.mjs';

const help = `BC Agents Chrome one-time attach

  node <CLI> status        show tasks, usage, waiters and unresolved outcomes
  node <CLI> chrome-prepare --output /absolute/new-directory
                              prepare the standalone Chrome component; installs no extension and changes no Chrome settings
  node <CLI> bindings     list the Chrome pages attached to current tasks
  node <CLI> request       read one JSON request from stdin, keeping form contents out of process arguments
  node <CLI> request --control
                              owner control: pause, resume after checking, release after review, stop

Runtime directory: BCA_BROWSER_HOME, default ~/.bca/browser-chrome.
Keyword text search: in the request JSON use method:"find", queries:["keyword"].
Chrome one-time attach: once turned on globally, attach with bindingId:"chrome_<actual tab ID>" and expectedUrl; no per-page clicks.
Task protocol and examples: docs/CHROME-BRIDGE.md. The Chrome component needs only Node.js.`;

async function main() {
  const [command = 'help', ...args] = process.argv.slice(2);
  if (['help', '--help', '-h'].includes(command)) { console.log(help); return; }
  if (command === 'chrome-prepare' && args.length === 2 && args[0] === '--output') {
    const { prepareChrome } = await import('./chrome-setup.mjs');
    console.log(JSON.stringify(await prepareChrome({ output: args[1], home: process.env.BCA_BROWSER_HOME })));
    return;
  }
  const home = process.env.BCA_BROWSER_HOME || join(homedir(), '.bca/browser-chrome');
  let request;
  if (command === 'status' && !args.length) request = { method: 'status' };
  else if (command === 'bindings' && !args.length) request = { method: 'bindings' };
  else if (command === 'request' && (args.length === 0 || args.length === 1 && args[0] === '--control')) {
    let bytes = 0;
    const chunks = [];
    for await (const chunk of process.stdin) {
      bytes += chunk.length;
      if (bytes > MAX_REQUEST) throw new Error('The request exceeds 64 KiB.');
      chunks.push(chunk);
    }
    request = JSON.parse(Buffer.concat(chunks).toString());
    if (!request || typeof request !== 'object' || Array.isArray(request)) throw new Error('Needs a JSON object.');
    if ('controlToken' in request) throw new Error('stdin cannot carry the control token; use --control for owner control actions.');
    if (args[0] === '--control') request.controlToken = JSON.parse(await readFile(join(home, 'control.json'), 'utf8')).token;
  } else throw new Error('Unsupported arguments; run node <CLI> help.');
  const response = await call(home, request);
  console.log(JSON.stringify(response));
  if (!response.ok) process.exitCode = 1;
}

try { await main(); }
catch (error) {
  console.log(JSON.stringify({ ok: false, error: { code: error.code || 'CLI_ERROR', message: error.message, phase: error.phase || 'not_dispatched' } }));
  process.exitCode = 1;
}
