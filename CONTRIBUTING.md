# Working on BC Agents

BC Agents is an internal fork of [Shifu](https://github.com/Nalu-Lab/shifu) (MIT). `main` builds on macOS and Windows.

## Changes

- Work on a branch and open a pull request against `main` on [victorlane/BC-Agents](https://github.com/victorlane/BC-Agents).
- `checks` must pass: the Linux CLI tests, the Windows job (platform tests and a check of both crates) and the frontend tests and build. The macOS job runs after each merge to `main`.
- Keep platform differences in `src/platform.rs` (or behind `cfg(...)` in the app) instead of `std::os::unix` / `libc` calls in shared code, so both platforms keep building.

## Testing locally

```bash
cargo test                                    # CLI (Windows skips the tmux session tests that use sh fixtures)
cd app/src-tauri && cargo test                # app backend
bash scripts/build-remote-crypto.sh           # once: the WASM module the frontend imports
cd app && npm test && npm run build           # frontend tests and type check
cd app && npx tauri dev                       # run the app from source
```

Set `BCA_APP_HOME` and `BCA_APP_SOCKET` while developing so test sessions stay apart from the agents you use.

## Pulling from upstream

Upstream lives at `upstream` (`https://github.com/Nalu-Lab/shifu`). After merging upstream changes, run the rename
again over the new code (Shifu → BC Agents, `shifu` → `bca`, `SHIFU_` → `BCA_`, `dev.longado.shifu` →
`eu.bmlabs.bcagents`) and check that new Unix-only calls go through `src/platform.rs`.
