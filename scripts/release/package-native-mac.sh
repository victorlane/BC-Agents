#!/bin/bash
# The native app (bca-ui) as a macOS bundle: dist/BC Agents.app, its zip, and with an updater key the in-app update
# package BC-Agents_<version>_aarch64.app.tar.gz + .sig (bca_app_core::update).
#   bash scripts/release/package-native-mac.sh
# Signing: BCA_RELEASE_IDENTITY ("-" or unset = ad-hoc); with a Developer ID identity and
# BCA_NOTARY_KEY / BCA_NOTARY_KEY_ID / BCA_NOTARY_ISSUER the app is notarized and stapled.
set -euo pipefail
[ "$(uname -s)" = Darwin ] || { echo 'Build on a Mac.' >&2; exit 1; }
root=$(cd "$(dirname "$0")/../.." && pwd)
version=$(sed -n 's/^version = "\(.*\)"/\1/p' "$root/crates/bca-ui/Cargo.toml" | head -1)
arch=$(uname -m); [ "$arch" = arm64 ] && arch=aarch64
target=${CARGO_TARGET_DIR:-"$root/target"}
dist="$root/dist"
app="$dist/BC Agents.app"
identity=${BCA_RELEASE_IDENTITY:--}

cargo build --locked --release --manifest-path "$root/Cargo.toml" -p bca-ui --bin bc-agents
cargo build --locked --release --manifest-path "$root/Cargo.toml" --bin bca
cargo build --locked --release --manifest-path "$root/remote/Cargo.toml" --target-dir "$root/remote/target"
# The web panel the gateway serves (builds its WASM crypto first).
npm --prefix "$root/remote/client" ci --no-audit --no-fund
npm --prefix "$root/remote/client" run build

rm -rf "$app"; mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources/bin"
cp "$target/release/bc-agents" "$app/Contents/MacOS/bc-agents"
cp "$target/release/bca" "$app/Contents/Resources/bin/bca"
# The gateway and its web panel where the app looks for them (bca_app_core::remote::runtime): Remote Access,
# Machines, remote terminals.
mkdir -p "$app/Contents/Resources/remote"
cp "$root/remote/target/release/bca-remote" "$app/Contents/Resources/remote/bca-remote"
cp -R "$root/remote/web-dist" "$app/Contents/Resources/remote/web"
cp "$root/packaging/icons/icon.icns" "$app/Contents/Resources/icon.icns"
# A self-contained tmux (bca finds it at Resources/bin/tmux), on Apple Silicon.
if [ "$arch" = aarch64 ]; then
  tmux=$(bash "$root/scripts/build-tmux.sh" | tail -1)
  cp "$tmux" "$app/Contents/Resources/bin/tmux"
fi
cat > "$app/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
  <key>CFBundleName</key><string>BC Agents</string>
  <key>CFBundleDisplayName</key><string>BC Agents</string>
  <key>CFBundleIdentifier</key><string>eu.bmlabs.bcagents</string>
  <key>CFBundleExecutable</key><string>bc-agents</string>
  <key>CFBundleIconFile</key><string>icon</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>$version</string>
  <key>CFBundleVersion</key><string>$version</string>
  <key>LSMinimumSystemVersion</key><string>12.0</string>
  <key>NSHighResolutionCapable</key><true/>
  <key>LSApplicationCategoryType</key><string>public.app-category.developer-tools</string>
</dict></plist>
PLIST

timestamp=--timestamp=none
[[ $identity =~ ^Developer\ ID\ Application: ]] && timestamp=--timestamp
if [ "$identity" != - ]; then
  for f in "$app/Contents/Resources/bin/"* "$app/Contents/Resources/remote/bca-remote"; do /usr/bin/codesign --force --sign "$identity" --options runtime "$timestamp" "$f"; done
  /usr/bin/codesign --force --sign "$identity" --options runtime "$timestamp" \
    --entitlements "$root/packaging/macos/BCAgents.entitlements" "$app"
else
  /usr/bin/codesign --force --deep --sign - "$app"
fi
/usr/bin/codesign --verify --deep --strict "$app"

if [ -n "${BCA_NOTARY_KEY:-}" ]; then
  zip="$dist/notarize.zip"
  ditto -c -k --keepParent --norsrc "$app" "$zip"
  xcrun notarytool submit "$zip" --key "$BCA_NOTARY_KEY" --key-id "$BCA_NOTARY_KEY_ID" --issuer "$BCA_NOTARY_ISSUER" --wait
  rm -f "$zip"
  xcrun stapler staple "$app"
fi

ditto -c -k --keepParent --norsrc "$app" "$dist/BC-Agents_${version}_${arch}.zip"
if [ -n "${TAURI_SIGNING_PRIVATE_KEY:-}${TAURI_SIGNING_PRIVATE_KEY_PATH:-}" ]; then
  updater="$dist/BC-Agents_${version}_${arch}.app.tar.gz"
  COPYFILE_DISABLE=1 tar --no-mac-metadata --no-xattrs -czf "$updater" -C "$dist" "BC Agents.app"
  npx --yes @tauri-apps/cli@2.12.4 signer sign "$updater" >/dev/null
  echo "signed: $updater.sig"
else
  echo 'No updater key (TAURI_SIGNING_PRIVATE_KEY); no in-app update package.' >&2
fi
echo "$app"
