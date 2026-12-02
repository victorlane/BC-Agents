import { createRequire } from "node:module";
import { expect, it } from "vitest";
import { createServer } from "vite";

const connector = process.env.BCA_TEST_CONNECTOR;

it.skipIf(!connector)("drags the sidebar's edge to a remembered width; double-click restores the default", async () => {
  const browser = await createRequire(import.meta.url)(connector).connect();
  const server = await createServer({
    configFile: false,
    optimizeDeps: { entries: ["src/sidebarresize.ts"] },
    server: { host: "127.0.0.1", port: 0, hmr: false },
    logLevel: "error",
  });
  try {
    await server.listen();
    const page = await browser.newPage();
    await page.setViewportSize({ width: 1200, height: 700 });
    await page.route("**/sidebar-test", route => route.fulfill({
      contentType: "text/html",
      body: `<style>body{margin:0;display:flex;height:100vh}.sidebar{position:relative;flex:none;width:var(--sidebar-width,248px)}
        .sidebar-resizer{position:absolute;top:0;right:-3px;bottom:0;width:6px}main{flex:1}</style>
        <aside class="sidebar"></aside><main></main>`,
    }));
    await page.goto(server.resolvedUrls.local[0] + "sidebar-test");
    await page.evaluate(`(async () => {
      const { applyStoredFontSizes } = await import("/src/fontsize.ts");
      const { bindSidebarResize } = await import("/src/sidebarresize.ts");
      applyStoredFontSizes();
      bindSidebarResize(document.querySelector(".sidebar"));
    })()`);
    const width = () => page.locator(".sidebar").evaluate(el => el.getBoundingClientRect().width);
    expect(await width()).toBe(248);

    const edge = await page.locator(".sidebar-resizer").boundingBox();
    const y = edge.y + 200;
    await page.mouse.move(edge.x + 3, y);
    await page.mouse.down();
    await page.mouse.move(edge.x + 63, y, { steps: 5 });
    expect(await width()).toBe(308);
    await page.mouse.up();
    expect(JSON.parse(await page.evaluate(() => localStorage.getItem("bca.fontSizes"))).sidebarWidth).toBe(308);

    // Past the limits it stops at them.
    await page.mouse.move(edge.x + 63, y);
    await page.mouse.down();
    await page.mouse.move(edge.x + 1000, y, { steps: 3 });
    await page.mouse.up();
    expect(await width()).toBe(520);

    await page.reload();
    await page.evaluate(`(async () => {
      const { applyStoredFontSizes } = await import("/src/fontsize.ts");
      const { bindSidebarResize } = await import("/src/sidebarresize.ts");
      applyStoredFontSizes();
      bindSidebarResize(document.querySelector(".sidebar"));
    })()`);
    expect(await width()).toBe(520);
    await page.locator(".sidebar-resizer").dblclick();
    expect(await width()).toBe(248);

    // With the real stylesheet, at the narrowest window, the widest setting still leaves the dock its room.
    const narrow = await browser.newPage();
    await narrow.setViewportSize({ width: 720, height: 600 });
    await narrow.route("**/sidebar-narrow", route => route.fulfill({
      contentType: "text/html",
      body: `<div style="display:flex;height:100vh"><nav style="flex:0 0 var(--tool-rail-width)"></nav><aside class="sidebar"></aside><main style="flex:1;min-width:0"></main></div>`,
    }));
    await narrow.goto(server.resolvedUrls.local[0] + "sidebar-narrow");
    await narrow.evaluate(`(async () => {
      await import("/src/style.css");
      localStorage.setItem("bca.fontSizes", JSON.stringify({ terminal: 14, sidebar: 100, sidebarWidth: 520 }));
      const { setFontSizes } = await import("/src/fontsize.ts");
      setFontSizes({ sidebarWidth: 520 });
    })()`);
    const main = () => narrow.locator("main").evaluate(el => el.getBoundingClientRect().width);
    expect(await main()).toBeGreaterThanOrEqual(240);
    // Three groups side by side need more: the dock's own minimum (main.ts sets --dock-min from Dockview).
    await narrow.evaluate(() => document.documentElement.style.setProperty("--dock-min", "300px"));
    expect(await main()).toBeGreaterThanOrEqual(320);

    // A click on the edge without dragging leaves the saved width as it was, though less is shown.
    await narrow.evaluate(`(async () => {
      const { bindSidebarResize } = await import("/src/sidebarresize.ts");
      bindSidebarResize(document.querySelector(".sidebar"));
    })()`);
    await narrow.locator(".sidebar-resizer").click();
    expect(JSON.parse(await narrow.evaluate(() => localStorage.getItem("bca.fontSizes"))).sidebarWidth).toBe(520);
  } finally {
    await browser.close();
    await server.close();
  }
}, 30000);
