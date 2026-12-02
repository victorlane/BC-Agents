#!/bin/bash
# Windows counterpart of prepare-desktop.sh, run by `tauri build` (tauri.windows.conf.json) from Git Bash.
# Builds the frontend and the matching `bca.exe` CLI the installer carries in `<install dir>\bin`. Windows has no
# bundled tmux, remote gateway or Computer Use helper: sessions run on psmux (`winget install marlocarlo.psmux`).
set -euo pipefail
project_root=$(cd "$(dirname "$0")/.." && pwd)
bash "$project_root/scripts/build-remote-crypto.sh"
npm --prefix "$project_root/app" run build
cargo build --locked --release --manifest-path "$project_root/Cargo.toml" --bin bca
target_dir=${CARGO_TARGET_DIR:-"$project_root/target"}
mkdir -p "$project_root/app/src-tauri/cli-bundle"
cp -f "$target_dir/release/bca.exe" "$project_root/app/src-tauri/cli-bundle/bca.exe"
