import { readFileSync } from "node:fs";
import { createRequire } from "node:module";
import { expect, it } from "vitest";
import { createServer } from "vite";

const connector = process.env.BCA_TEST_CONNECTOR;

// The policy the desktop window gets from Tauri, sent here as a header on the test page.
const csp = JSON.parse(readFileSync(new URL("../src-tauri/tauri.conf.json", import.meta.url), "utf8")).app.security.csp;
const cspHeader = csp && Object.entries(csp).map(([name, value]) => `${name} ${value}`).join("; ");

// Files on "disk", answered the way preview.rs answers (its Rust tests pin these rules): a URL is
// /<grant id>/<path inside it>, answered only from that grant's folder, never dot-files, and the opaque origin
// ("null") only for .js/.mjs in the grant (WebKit sends no Sec-Fetch-Dest, so treat it as absent here too).
const SECRET = "ssh-ed25519 do-not-leak";
const files = {
  "/fixture/secret.txt": { type: "text/plain", body: SECRET },
  "/fixture/site/style.css": { type: "text/css", body: "body { background: rgb(1, 2, 3); }" },
  "/fixture/site/data.json": { type: "application/json", body: '{"points": [1, 2, 3]}' },
  "/fixture/other/index.html": { type: "text/html", body: "<p>another report</p>" },
  "/fixture/other/secret.js": { type: "text/javascript", body: "export const key = 'other tab';" },
  "/fixture/site/lib.js": { type: "text/javascript", body: "export const draw = points => points.length;" },
  "/fixture/site/chart.js": {
    type: "text/javascript",
    body: `import { draw } from "./lib.js";
      const report = (key, value) => parent.postMessage({ key, value }, "*");
      report("module", draw([1, 2, 3]));
      fetch("./data.json").then(r => r.text()).then(t => report("data", t), () => report("data", "blocked"));
      fetch("./chart.js").then(r => r.text()).then(t => report("source", t.slice(0, 6)), () => report("source", "blocked"));
      // Another tab's folder, open at the same time: by relative path, and by the old path-shaped URL.
      import("../other/secret.js").then(m => report("otherTab", m.key), () => report("otherTab", "blocked"));
      import("http://preview.localhost/%2Ffixture/other/secret.js").then(m => report("otherPath", m.key), () => report("otherPath", "blocked"));`,
  },
  "/fixture/site/index.html": {
    type: "text/html",
    body: `<!doctype html><link rel="stylesheet" href="style.css"><body>
    <script type="module" src="./chart.js"></script>
    <script>
      const report = (key, value) => parent.postMessage({ key, value }, "*");
      report("script", "ran");
      try { report("parent", parent.document.title); } catch { report("parent", "blocked"); }
      fetch("../secret.txt").then(r => r.text()).then(t => report("secret", t), () => report("secret", "blocked"));
      addEventListener("load", () => {
        report("css", getComputedStyle(document.body).backgroundColor);
        // Last: try to turn the frame into one of the app's own pages.
        setTimeout(() => { location.href = APP + "app-page"; }, 300);
      });
    </script>`,
  },
};
const open = new Map();
function answer(url, headers) {
  const [id, ...rest] = new URL(url).pathname.slice(1).split("/").map(decodeURIComponent);
  const folder = open.get(id);
  const refused = { "Access-Control-Allow-Origin": "tauri://localhost" };
  if (!folder || rest.some(part => part.startsWith("."))) return { status: 403, headers: refused, body: "" };
  const path = folder + "/" + rest.join("/");
  const file = files[path];
  if (!file) return { status: 404, headers: refused, body: "" };
  // preview.rs sends no CORS header here; Playwright's fulfill would add a permissive one, so name another origin.
  const out = { "X-Content-Type-Options": "nosniff", "Access-Control-Allow-Origin": "tauri://localhost" };
  const dest = headers["sec-fetch-dest"];
  if (/\.m?js$/.test(path) && (!dest || dest === "script")) out["Access-Control-Allow-Origin"] = "null";
  return { status: 200, headers: out, body: file.body, contentType: file.type };
}

it.skipIf(!connector)("a previewed web page runs its scripts, module charts and CSS, but reads no other file and cannot reach the app; closing it gives the folder back", async () => {
  const browser = await createRequire(import.meta.url)(connector).connect();
  const server = await createServer({
    configFile: false,
    optimizeDeps: { entries: ["src/preview.ts"] },
    server: { host: "127.0.0.1", port: 0, hmr: false },
    logLevel: "error",
  });
  try {
    await server.listen();
    const app = server.resolvedUrls.local[0];
    const appOrigin = new URL(app).origin;
    const page = await browser.newPage();
    await page.route("**/preview-test", route => route.fulfill({
      contentType: "text/html",
      headers: cspHeader ? { "Content-Security-Policy": cspHeader } : {},
      // No inline script: the policy would refuse it, as it would in the app.
      body: `<title>BC Agents</title><div id="tab"></div>`,
    }));
    await page.route("**/app-page", route => route.fulfill({ contentType: "text/html", body: "<p>app page</p>" }));
    await page.route("http://preview.localhost/**", route => {
      const reply = answer(route.request().url(), route.request().headers());
      if (reply.contentType === "text/html") reply.body = reply.body.replace("APP +", `${JSON.stringify(app)} +`);
      return route.fulfill(reply);
    });
    let next = 0;
    await page.exposeFunction("grantFolder", (path) => { const id = `${(++next).toString(16).padStart(32, "0")}`; open.set(id, path); return id; });
    await page.exposeFunction("releaseGrant", (id) => { open.delete(id); });
    await page.goto(app + "preview-test");
    await page.evaluate(`(async () => {
      window.violations = [];
      window.messages = {};
      document.addEventListener("securitypolicyviolation", e => violations.push(e.violatedDirective + " " + e.blockedURI));
      addEventListener("message", e => { messages[e.data.key] = e.data.value; });
      const { mockIPC, mockConvertFileSrc } = await import("/node_modules/@tauri-apps/api/mocks.js");
      window.calls = [];
      mockIPC(async (cmd, args) => {
        calls.push([cmd, args]);
        if (cmd === "preview_allow" && args.kind === "page") {
          const cut = args.path.lastIndexOf("/");
          return { id: await grantFolder(args.path.slice(0, cut)), name: args.path.slice(cut + 1) };
        }
        if (cmd === "preview_release") return releaseGrant(args.id);
        throw new Error("unexpected " + cmd);
      });
      mockConvertFileSrc("windows");
      const { FilePanel } = await import("/src/preview.ts");
      // Another report open in another tab first, so its folder is granted while this page runs.
      const other = window.other = new FilePanel();
      other.init({ params: { path: "/fixture/other/index.html" } });
      document.querySelector("#tab").append(other.element);
      await new Promise(resolve => setTimeout(resolve, 200));
      const panel = window.panel = new FilePanel();
      panel.init({ params: { path: "/fixture/site/index.html" } });
      document.querySelector("#tab").append(panel.element);
    })()`);

    const frame = page.locator("iframe.file-page").nth(1);
    await frame.waitFor();
    expect((await frame.getAttribute("sandbox")).split(" ")).not.toContain("allow-same-origin");
    await page.waitForFunction(() => ["css", "secret", "module", "data", "source", "otherTab", "otherPath"].every(k => k in window.messages), null, { timeout: 10000 });
    const messages = await page.evaluate(() => window.messages);
    expect(messages).toEqual({
      script: "ran",
      css: "rgb(1, 2, 3)",
      // A module chart and its sibling import load in the sandbox...
      module: 3,
      // ...but the page reads no data: not another file, not its own data file, not the window.
      parent: "blocked",
      secret: "blocked",
      data: "blocked",
      // Nor another tab's folder, though it is open right now.
      otherTab: "blocked",
      otherPath: "blocked",
      // What is left: the source of the scripts in its own folder, as WebKit sends no Sec-Fetch-Dest.
      source: "import",
    });

    // The page tried to navigate its frame to the app's own origin; the window's frame-src refuses it.
    await page.waitForTimeout(500);
    const appFrames = page.frames().filter(f => f !== page.mainFrame() && f.url().startsWith(appOrigin));
    expect(appFrames).toEqual([]);
    // Nothing else the app itself did tripped the policy.
    const violations = await page.evaluate(() => window.violations);
    expect(violations.filter(v => !v.startsWith("frame-src " + appOrigin))).toEqual([]);

    // Closing the tab gives its own grant back; the other tab keeps its own.
    const siteId = [...open].find(([, folder]) => folder === "/fixture/site")[0];
    expect(siteId).toMatch(/^[0-9a-f]{32}$/);
    expect(await frame.getAttribute("src")).toBe(`http://preview.localhost/${siteId}/index.html`);
    await page.evaluate(() => window.panel.dispose());
    await expect.poll(() => open.size).toBe(1);
    expect(await page.evaluate(() => calls.map(([cmd, args]) => [cmd, args.kind ?? args.id]))).toEqual([
      ["preview_allow", "page"],
      ["preview_allow", "page"],
      ["preview_release", siteId],
    ]);
    expect(answer(`http://preview.localhost/${siteId}/style.css`, {}).status).toBe(403);
    await page.evaluate(() => window.other.dispose());
    await expect.poll(() => open.size).toBe(0);
  } finally {
    await browser.close();
    await server.close();
  }
}, 30000);

it.skipIf(!connector)("the pairing QR code is shown as an image, so markup in it never runs in the app", async () => {
  const browser = await createRequire(import.meta.url)(connector).connect();
  const server = await createServer({
    configFile: false,
    optimizeDeps: { entries: ["src/remote.ts"] },
    // The remote controller (terminal, WASM crypto) plays no part in the host settings; this job has no WASM build.
    plugins: [{
      name: "stub-remote-controller",
      enforce: "pre",
      resolveId: id => (id === "./remotecontrol" ? "\0remotecontrol" : null),
      load: id => (id === "\0remotecontrol" ? "export function showRemoteController() {}" : null),
    }],
    server: { host: "127.0.0.1", port: 0, hmr: false },
    logLevel: "error",
  });
  try {
    await server.listen();
    const page = await browser.newPage();
    await page.route("**/qr-test", route => route.fulfill({ contentType: "text/html", body: "<main></main>" }));
    await page.goto(server.resolvedUrls.local[0] + "qr-test");
    await page.evaluate(`(async () => {
      const { mockIPC } = await import("/node_modules/@tauri-apps/api/mocks.js");
      const status = { available: true, running: true, managed: true, compatible: true, autostart: false, port: 1,
        relay: "https://relay.example", host: "h", status: { state: "online", error: null }, devices: [], pending: [] };
      mockIPC((cmd) => {
        if (cmd === "remote_status") return status;
        if (cmd === "remote_pair") return { url: "https://relay.example/#pair=x", expires: Date.now() / 1000 + 600,
          svg: '<svg xmlns="http://www.w3.org/2000/svg" width="21" height="21"><rect width="21" height="21"/><image href="x" onerror="window.pwned = true"/></svg>' };
        throw new Error("unexpected " + cmd);
      });
      const { RemoteButton } = await import("/src/remote.ts");
      const button = new RemoteButton();
      document.querySelector("main").append(button.element);
      button.showHostSettings();
    })()`);
    const pair = page.getByRole("button", { name: "Pair Device" });
    await expect.poll(() => pair.isDisabled()).toBe(false);
    await pair.click();
    const code = page.locator(".remote-qr img");
    await code.waitFor({ timeout: 5000 });
    expect(await code.getAttribute("src")).toMatch(/^blob:/);
    await expect.poll(() => code.evaluate(img => img.complete && img.naturalWidth)).toBe(21);
    expect(await page.locator(".remote-qr svg").count()).toBe(0);
    await page.waitForTimeout(200);
    expect(await page.evaluate(() => window.pwned)).toBeUndefined();
  } finally {
    await browser.close();
    await server.close();
  }
}, 30000);
