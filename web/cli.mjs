import { homedir } from 'node:os';
import { join } from 'node:path';
import { readFile } from 'node:fs/promises';
import { call, createService } from './service.mjs';
import { MAX_REQUEST } from './broker.mjs';

const help = `BC Agents web: a headless web task pool shared by several agents (sized to this machine's memory; it does not take over your own browser)

  bca web serve --endpoint ws://127.0.0.1:9339/pw
                              connect to an existing Playwright endpoint; no browser is started
      [--allow-local 127.0.0.1:3000,...]
                              let task pages open these local/internal addresses (all refused by default; * for all)
  bca web status            show tasks, slots in use, waiters and unresolved results
  bca web request           read one JSON request from stdin, so filled-in content stays out of process arguments
  bca web request --control
                              owner control entry: pause, resume after checking, release after review, stop

Runtime folder: BCA_WEB_HOME, default ~/.bca/web. Local/internal addresses can also be allowed with BCA_WEB_ALLOW_LOCAL.
Keyword text search: in the request JSON use method:"find", queries:["keyword"].
Task protocol and examples: docs/WEB-POOL.md. Needs Node.js and the pinned dependencies in the web folder.`;

async function main() {
  const [command = 'help', ...args] = process.argv.slice(2);
  if (['help', '--help', '-h'].includes(command)) { console.log(help); return; }
  const home = process.env.BCA_WEB_HOME || join(homedir(), '.bca/web');
  if (command === 'serve') {
    const options = {};
    for (let i = 0; i < args.length; i += 2) {
      const [flag, value] = [args[i], args[i + 1]];
      if (!['--endpoint', '--allow-local'].includes(flag) || value === undefined || flag in options) options.bad = true;
      else options[flag] = value;
    }
    if (options.bad || options['--endpoint'] === undefined) throw new Error('Needs serve --endpoint <local Playwright endpoint> [--allow-local <host:port,...>].');
    const allowLocal = options['--allow-local'] ?? process.env.BCA_WEB_ALLOW_LOCAL ?? '';
    const service = await createService({ home, endpoint: options['--endpoint'], allowLocal });
    console.log(JSON.stringify({ listening: true, home, pid: process.pid, allowLocal: allowLocal.trim() || null }));
    for (const signal of ['SIGINT', 'SIGTERM']) process.on(signal, () => {
      if (service.broker.tasks.size) { process.stderr.write('Task pages remain, so the service did not close; check and release each one, then stop the service.\n'); return; }
      void service.close().catch(error => { process.stderr.write(error.message + '\n'); process.exitCode = 1; });
    });
    await service.closed;
    return;
  }
  let request;
  if (command === 'status' && !args.length) request = { method: 'status' };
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
  } else throw new Error('Unsupported arguments; run bca web help.');
  const response = await call(home, request);
  console.log(JSON.stringify(response));
  if (!response.ok) process.exitCode = 1;
}

try { await main(); }
catch (error) {
  console.log(JSON.stringify({ ok: false, error: { code: error.code || 'CLI_ERROR', message: error.message, phase: error.phase || 'not_dispatched' } }));
  process.exitCode = 1;
}
