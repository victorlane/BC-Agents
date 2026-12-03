import { createRequire } from "node:module";
import { expect, it } from "vitest";
import { createServer } from "vite";

const connector = process.env.BCA_TEST_CONNECTOR;

it.skipIf(!connector)("keeps the same update and live download when minimized to the toolbar", async () => {
  const browser = await createRequire(import.meta.url)(connector).connect();
  const server = await createServer({
    configFile: false,
    optimizeDeps: { entries: ["src/update.ts"] },
    server: { host: "127.0.0.1", port: 0, hmr: false },
    logLevel: "error",
  });
  try {
    await server.listen();
    const page = await browser.newPage();
    await page.route("**/update-test", route => route.fulfill({ contentType: "text/html", body: "<nav></nav>" }));
    await page.goto(server.resolvedUrls.local[0] + "update-test");
    await page.evaluate(`(async () => {
      const { mockIPC } = await import("/node_modules/@tauri-apps/api/mocks.js");
      const { emit } = await import("/node_modules/@tauri-apps/api/event.js");
      window.installs = 0;
      window.checks = 0;
      window.progress = (downloaded) => emit("update-progress", { phase: "download", downloaded, total: 100 });
      mockIPC((cmd) => {
        if (cmd === "update_check") {
          window.checks++;
          return { status: "available", current: "1.0", version: "1.1" };
        }
        if (cmd === "update_install") {
          window.installs++;
          return new Promise(() => {});
        }
      }, { shouldMockEvents: true });
      const { updateButton } = await import("/src/update.ts");
      document.querySelector("nav").append(updateButton());
    })()`);

    const entry = page.locator("nav button");
    const card = page.getByRole("dialog");
    await entry.click();
    await card.getByRole("button", { name: "Minimize" }).click();
    expect(await entry.getAttribute("aria-expanded")).toBe("false");
    expect(await card.count()).toBe(0);
    await entry.click();
    await card.getByRole("button", { name: "Update and Restart" }).click();
    await card.getByRole("button", { name: "Minimize" }).click();
    await page.evaluate(() => window.progress(71));
    expect(await card.count()).toBe(0);
    await entry.click();
    expect(await card.locator("progress").evaluate(bar => bar.value)).toBe(0.71);
    expect(await card.locator(".update-status").textContent()).toContain("71%");
    expect(await page.evaluate(() => [window.checks, window.installs])).toEqual([1, 1]);
  } finally {
    await browser.close();
    await server.close();
  }
}, 30000);
