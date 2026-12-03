#!/bin/bash
# The native app's Windows installer: dist/BC-Agents_<version>_x64-setup.exe (+ .sig for the in-app updater).
#   bash scripts/release/package-native-windows.sh
# Needs makensis (MAKENSIS, PATH, or the copy Tauri keeps in %LOCALAPPDATA%\tauri\NSIS). With an updater key
# (TAURI_SIGNING_PRIVATE_KEY or TAURI_SIGNING_PRIVATE_KEY_PATH, plus TAURI_SIGNING_PRIVATE_KEY_PASSWORD) the installer
# is also signed for bca_app_core::update (minisign, by the Tauri CLI's signer through npx: the key and .sig format the
# updater verifies); without one the .sig is skipped.
set -euo pipefail
root=$(cd "$(dirname "$0")/../.." && pwd)
version=$(sed -n 's/^version = "\(.*\)"/\1/p' "$root/crates/bca-ui/Cargo.toml" | head -1)
target=${CARGO_TARGET_DIR:-"$root/target"}
dist="$root/dist"
stage="$dist/windows-stage"

cargo build --locked --release --manifest-path "$root/Cargo.toml" -p bca-ui --bin bc-agents
cargo build --locked --release --manifest-path "$root/Cargo.toml" --bin bca
# The remote gateway (Machines, phone access) is its own crate with its own lock file and target folder, as on macOS.
remote_target=${BCA_REMOTE_TARGET_DIR:-"$root/remote/target"}
cargo build --locked --release --manifest-path "$root/remote/Cargo.toml" --target-dir "$remote_target"
if [ ! -d "$root/remote/client/node_modules" ]; then npm --prefix "$root/remote/client" ci; fi
npm --prefix "$root/remote/client" run build

rm -rf "$stage"; mkdir -p "$stage/remote"
cp "$target/release/bc-agents.exe" "$target/release/bca.exe" "$root/packaging/icons/icon.ico" "$stage/"
cp "$remote_target/release/bca-remote.exe" "$stage/remote/"
cp -R "$root/remote/web-dist" "$stage/remote/web"

makensis=${MAKENSIS:-}
if [ -z "$makensis" ]; then
  if command -v makensis >/dev/null; then makensis=makensis
  elif [ -x "${LOCALAPPDATA:-}/tauri/NSIS/makensis.exe" ]; then makensis="$LOCALAPPDATA/tauri/NSIS/makensis.exe"
  elif [ -x "/c/Program Files (x86)/NSIS/makensis.exe" ]; then makensis="/c/Program Files (x86)/NSIS/makensis.exe"
  else echo 'makensis not found: install NSIS (winget install NSIS.NSIS) or set MAKENSIS' >&2; exit 1; fi
fi
out="$dist/BC-Agents_${version}_x64-setup.exe"
win() { if command -v cygpath >/dev/null; then cygpath -w "$1"; else echo "$1"; fi; }
"$makensis" -V2 -DVERSION="$version" -DSRC="$(win "$stage")" -DOUT="$(win "$out")" "$(win "$root/packaging/windows/bc-agents.nsi")"

if [ -n "${TAURI_SIGNING_PRIVATE_KEY:-}${TAURI_SIGNING_PRIVATE_KEY_PATH:-}" ]; then
  npx --yes @tauri-apps/cli@2.12.4 signer sign "$out" >/dev/null
  echo "signed: $out.sig"
else
  echo 'No updater key (TAURI_SIGNING_PRIVATE_KEY); the installer has no .sig and cannot be offered as an update.' >&2
fi
rm -rf "$stage"
echo "$out"
