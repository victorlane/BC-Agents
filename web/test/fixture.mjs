import http from 'node:http';

const escape = value => String(value).replaceAll('&', '&amp;').replaceAll('"', '&quot;').replaceAll('<', '&lt;');
function html(values = {}, count = 0) {
  return `<!doctype html><html lang="en"><meta charset="utf-8"><title>Web collaboration test</title>
  <style>body{font:16px -apple-system,BlinkMacSystemFont,sans-serif;margin:48px;color:#222}main{max-width:540px}h1{font-size:24px}label{display:block;margin:24px 0}input{display:block;box-sizing:border-box;width:100%;font:inherit;padding:8px;margin-top:8px;border:1px solid #aaa;border-radius:4px}button{font:inherit;padding:8px 16px;margin-right:12px}p{line-height:1.6}</style>
  <main><h1>Web collaboration test</h1><p id="login"></p><form>
  <label>Name<input name="name" value="${escape(values.name || '')}"></label>
  <label>Note<input name="note" value="${escape(values.note || '')}"></label>
  <button type="button" id="save">Save draft</button><button type="button" id="slow">Slow save</button>
  <p role="status" id="status">Save count: ${count}</p></form></main>
  <script>
  if(!document.cookie.includes('fixture-session='))document.cookie='fixture-session='+crypto.randomUUID()+';path=/';
  document.querySelector('#login').textContent='Simulated login session: '+document.cookie.split('fixture-session=')[1];
  const values=()=>({name:document.querySelector('[name=name]').value,note:document.querySelector('[name=note]').value});
  document.querySelector('#save').onclick=async()=>{const result=await(await fetch('/save',{method:'POST',body:JSON.stringify(values())})).json();document.querySelector('#status').textContent='Save count: '+result.count;};
  document.querySelector('#slow').onclick=()=>{navigator.sendBeacon('/mark',JSON.stringify(values()));location.href='/slow';};
  </script></html>`;
}

export async function fixture() {
  const saves = [];
  const waits = [];
  const slow = new Set();
  const server = http.createServer(async (request, response) => {
    if (request.method === 'POST') {
      let body = '';
      for await (const chunk of request) body += chunk;
      saves.push(JSON.parse(body));
      for (const wait of waits.splice(0)) { if (saves.length >= wait.count) wait.resolve(); else waits.push(wait); }
      response.setHeader('content-type', 'application/json');
      response.end(JSON.stringify({ count: saves.length }));
    } else if (request.url === '/groups') {
      response.setHeader('content-type', 'text/html; charset=utf-8');
      response.end('<main><section role="group" aria-label="Group one"><label>Name<input></label></section><section role="group" aria-label="Group two"><label>Name<input></label></section></main>');
    } else if (request.url === '/large') {
      response.setHeader('content-type', 'text/html; charset=utf-8');
      response.end('<main><h1>LARGE-PAGE-START</h1><p>' + '中文测试🙂'.repeat(8000) + '</p><button>LARGE-PAGE-END</button></main>');
    } else if (request.url === '/read') {
      response.setHeader('content-type', 'text/html; charset=utf-8');
      response.end('<aside>SIDEBAR-ONLY</aside><main><h1>Article</h1><p>A closed tab returns tab_gone and never takes over another page.</p><p>The literal [a+b]? is not a regex.</p><p id="live">ARTICLE-PRIVATE-FIXTURE current old version</p><label>Name<input></label><button>Save draft</button></main>');
    } else if (request.url === '/read-next') {
      response.setHeader('content-type', 'text/html; charset=utf-8');
      response.end('<main><p>ONLY-NEXT-PAGE material from the new page.</p></main>');
    } else if (request.url === '/read-huge') {
      response.setHeader('content-type', 'text/html; charset=utf-8');
      response.end('<main><h1>Over-limit text</h1><p>' + 'Overlong text🙂 '.repeat(30000) + '</p></main>');
    } else if (request.url === '/stalled') {
      // Body text arrives, but a blocking script never does, so DOMContentLoaded never fires.
      response.setHeader('content-type', 'text/html; charset=utf-8');
      response.end('<main><h1>Text arrived</h1><p>STALLED-BEFORE-SCRIPT material that arrived first.</p></main><script src="/slow"></script><p>After the script</p>');
    } else if (request.url === '/blocked-head') {
      // A stylesheet/script in <head> never arrives, so the browser never builds <body>.
      response.setHeader('content-type', 'text/html; charset=utf-8');
      response.end('<!doctype html><html><head><script src="/slow"></script><style>x{}</style></head><body><nav>NAV-ONLY</nav><main><h1>Head stuck</h1><p>HEAD-BLOCKED-TEXT the text has arrived.</p><script>var HIDDEN_SCRIPT_TEXT=1</script></main></body></html>');
    } else if (request.url === '/blocked-head-huge') {
      // Body never built (blocked head), sent chunked with no content-length: about 5 MiB of text.
      response.setHeader('content-type', 'text/html; charset=utf-8');
      response.write('<!doctype html><html><head><script src="/slow"></script></head><body><main>');
      for (let i = 0; i < 80; i++) response.write('<p>' + 'HUGE-BODY-TEXT '.repeat(4400) + '</p>');
      response.end('</main></body></html>');
    } else if (request.url === '/many-names') {
      // Little visible text and few elements, but every button is named by the same long paragraph: about 2 MB of names.
      response.setHeader('content-type', 'text/html; charset=utf-8');
      response.end('<main><p id="big">' + 'L'.repeat(2000) + '</p>' + '<button aria-labelledby="big">x</button>'.repeat(1000) + '</main>');
    } else if (request.url === '/framed') {
      // The main document is small; a child frame holds about 1.2 MB of text.
      response.setHeader('content-type', 'text/html; charset=utf-8');
      response.end('<main><h1>Frame</h1><iframe srcdoc="<p>' + 'Frame text. '.repeat(100000) + '</p>"></iframe></main>');
    } else if (request.url === '/framed-small') {
      response.setHeader('content-type', 'text/html; charset=utf-8');
      response.end('<main><h1>Small frame</h1><iframe srcdoc="<button>Button inside the frame</button>"></iframe><button>Button outside the frame</button></main>');
    } else if (request.url === '/hang') {
      // Loads normally, then its own script never yields the main thread again.
      response.setHeader('content-type', 'text/html; charset=utf-8');
      response.end('<main><h1>Stuck page</h1><button>Button</button></main><script>setTimeout(() => { for (;;) {} }, 300)</script>');
    } else if (request.url === '/slow') {
      slow.add(response);
      response.on('close', () => slow.delete(response));
    } else {
      response.setHeader('content-type', 'text/html; charset=utf-8');
      response.end(html(saves.at(-1), saves.length));
    }
  });
  await new Promise(resolve => server.listen(0, '127.0.0.1', resolve));
  return {
    url: `http://127.0.0.1:${server.address().port}/`, saves,
    waitFor: count => saves.length >= count ? Promise.resolve() : new Promise(resolve => waits.push({ count, resolve })),
    releaseSlow: () => { for (const response of slow) { response.setHeader('content-type', 'text/html; charset=utf-8'); response.end(html(saves.at(-1), saves.length)); } },
    close: async () => { server.closeAllConnections(); await new Promise(resolve => server.close(resolve)); },
  };
}
