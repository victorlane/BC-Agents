#!/bin/bash
# The native app (bca-ui) as a macOS bundle: dist/BC Agents.app, its zip, and with an updater key the in-app update
# package BC-Agents_<version>_aarch64.app.tar.gz + .sig (bca_app_core::update).
#   bash scripts/release/package-native-mac.sh
# Signing: BCA_RELEASE_IDENTITY ("-" or unset = ad-hoc); with a Developer ID identity and
# BCA_NOTARY_KEY / BCA_NOTARY_KEY_ID / BCA_NOTARY_ISSUER the Computer Use helper and the app are notarized and stapled.
# The app carries the Computer Use helper (Contents/Resources/helpers): `bca computer install` copies it to
# ~/Applications, and the app replaces an installed older copy after an update (bca_app_core::update::sync_computer_helper).
set -euo pipefail
[ "$(uname -s)" = Darwin ] || { echo 'Build on a Mac.' >&2; exit 1; }
root=$(cd "$(dirname "$0")/../.." && pwd)
version=$(sed -n 's/^version = "\(.*\)"/\1/p' "$root/crates/bca-ui/Cargo.toml" | head -1)
arch=$(uname -m); [ "$arch" = arm64 ] && arch=aarch64
target=${CARGO_TARGET_DIR:-"$root/target"}
dist="$root/dist"
app="$dist/BC Agents.app"
identity=${BCA_RELEASE_IDENTITY:--}
helper_name="BC Agents Computer Use.app"
# A Developer ID identity names its team: the app is built knowing it (the helper sync may move an installed helper
# from the old BC Agents Release Signing certificate to this team's signature, and only to this team's), and the
# signatures get Apple's secure timestamp.
team=""
if [[ $identity =~ ^Developer\ ID\ Application:.*\(([A-Z0-9]{10})\)$ ]]; then team=${BASH_REMATCH[1]}; fi
if [ -n "$team" ]; then export BCA_APPLE_TEAM_ID="$team" BCA_SIGN_TIMESTAMP=1; else unset BCA_APPLE_TEAM_ID BCA_SIGN_TIMESTAMP; fi

notarize() { # <zip>: submit and wait
  xcrun notarytool submit "$1" --key "$BCA_NOTARY_KEY" --key-id "$BCA_NOTARY_KEY_ID" --issuer "$BCA_NOTARY_ISSUER" --wait
}

cargo build --locked --release --manifest-path "$root/Cargo.toml" -p bca-ui --bin bc-agents
cargo build --locked --release --manifest-path "$root/Cargo.toml" --bin bca
cargo build --locked --release --manifest-path "$root/remote/Cargo.toml" --target-dir "$root/remote/target"
# The web panel the gateway serves (builds its WASM crypto first).
npm --prefix "$root/remote/client" ci --no-audit --no-fund
npm --prefix "$root/remote/client" run build

# The Computer Use helper, signed with the same identity (a notarized one stapled before it is copied, so the copy in
# the app and an installed one are the same bytes).
helper="$root/target/computer-use.noindex/$helper_name"
BCA_SIGNING_IDENTITY="$identity" bash "$root/native/computer-use-macos/build-app.sh" >/dev/null
if [ -n "${BCA_NOTARY_KEY:-}" ]; then
  mkdir -p "$dist"
  helper_zip="$dist/notarize-helper.zip"
  ditto -c -k --keepParent --norsrc "$helper" "$helper_zip"
  notarize "$helper_zip"
  rm -f "$helper_zip"
  xcrun stapler staple "$helper"
fi

rm -rf "$app"; mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources/bin" "$app/Contents/Resources/helpers"
cp "$target/release/bc-agents" "$app/Contents/MacOS/bc-agents"
cp "$target/release/bca" "$app/Contents/Resources/bin/bca"
# The gateway and its web panel where the app looks for them (bca_app_core::remote::runtime): Remote Access,
# Machines, remote terminals.
mkdir -p "$app/Contents/Resources/remote"
cp "$root/remote/target/release/bca-remote" "$app/Contents/Resources/remote/bca-remote"
cp -R "$root/remote/web-dist" "$app/Contents/Resources/remote/web"
cp "$root/packaging/icons/icon.icns" "$app/Contents/Resources/icon.icns"
ditto "$helper" "$app/Contents/Resources/helpers/$helper_name"
[ -x "$app/Contents/Resources/helpers/$helper_name/Contents/MacOS/bca-computer-use-macos" ]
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
[ -n "$team" ] && timestamp=--timestamp
# Inside out, and never --deep: the helper keeps its own (stapled) signature.
for f in "$app/Contents/Resources/bin/"* "$app/Contents/Resources/remote/bca-remote"; do
  /usr/bin/codesign --force --sign "$identity" --options runtime "$timestamp" "$f"
done
if [ "$identity" != - ]; then
  /usr/bin/codesign --force --sign "$identity" --options runtime "$timestamp" \
    --entitlements "$root/packaging/macos/BCAgents.entitlements" "$app"
else
  /usr/bin/codesign --force --sign - "$app"
fi
/usr/bin/codesign --verify --deep --strict "$app"

if [ -n "${BCA_NOTARY_KEY:-}" ]; then
  zip="$dist/notarize.zip"
  ditto -c -k --keepParent --norsrc "$app" "$zip"
  notarize "$zip"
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
