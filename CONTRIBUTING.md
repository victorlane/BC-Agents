# Working on BC Agents

BC Agents is an internal fork of [Shifu](https://github.com/Nalu-Lab/shifu) (MIT). `main` builds on macOS and Windows.

## Changes

- Work on a branch and open a pull request against `main` on [victorlane/BC-Agents](https://github.com/victorlane/BC-Agents).
- `checks` must pass: the Linux CLI tests, the Windows job (platform tests and a check of the workspace), the native app build on macOS and Windows, and the remote web client's tests and build. The macOS CLI job runs after each merge to `main`.
- Keep platform differences in `src/platform.rs` (or behind `cfg(...)` in the app) instead of `std::os::unix` / `libc` calls in shared code, so both platforms keep building.

## Testing locally

```bash
cargo test                                    # CLI (Windows skips the tmux session tests that use sh fixtures)
cargo test -p bca-app-core -p bca-term        # native app logic
cargo run -p bca-ui --bin bc-agents           # run the native app from source
cd remote/client && npm ci && npm run build && npm test   # remote web client (builds the WASM module first)
```

Set `BCA_APP_HOME` and `BCA_APP_SOCKET` while developing so test sessions stay apart from the agents you use.

## Pulling from upstream

Upstream lives at `upstream` (`https://github.com/Nalu-Lab/shifu`). After merging upstream changes, run the rename
again over the new code (Shifu → BC Agents, `shifu` → `bca`, `SHIFU_` → `BCA_`, `dev.longado.shifu` →
`eu.bmlabs.bcagents`) and check that new Unix-only calls go through `src/platform.rs`.
