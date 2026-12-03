import { defineConfig } from "vite";
import { fileURLToPath } from "node:url";

// The page bca-remote serves from its web root (`--web-root`, default ~/.bca/remote/web): install-remote.sh and the
// package scripts copy remote/web-dist there.
export default defineConfig({
  root: fileURLToPath(new URL("./", import.meta.url)),
  publicDir: "public",
  build: {
    target: "safari16",
    outDir: fileURLToPath(new URL("../web-dist/", import.meta.url)),
    emptyOutDir: true,
  },
});
