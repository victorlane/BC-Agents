#!/bin/bash
set -euo pipefail
package_dir="$(cd "$(dirname "$0")" && pwd)"
repo_dir="$(cd "$package_dir/../.." && pwd)"
swift build --package-path "$package_dir" -c release
bin_dir="$(swift build --package-path "$package_dir" -c release --show-bin-path)"
app_dir="$repo_dir/target/computer-use.noindex/BC Agents Computer Use.app"
mkdir -p "$app_dir/Contents/MacOS" "$app_dir/Contents/Resources"
cp "$bin_dir/orca-computer-use-macos" "$app_dir/Contents/MacOS/bca-computer-use-macos"
cp "$repo_dir/app/src-tauri/icons/icon.icns" "$app_dir/Contents/Resources/icon.icns"
cp "$package_dir/LICENSE" "$app_dir/Contents/Resources/Orca-LICENSE"
cat > "$app_dir/Contents/Info.plist" <<'PLIST'
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundleIdentifier</key><string>eu.bmlabs.bcagents.computer-use</string>
<key>CFBundleExecutable</key><string>bca-computer-use-macos</string>
<key>CFBundleName</key><string>BC Agents Computer Use</string>
<key>CFBundleDisplayName</key><string>BC Agents Computer Use</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>CFBundleVersion</key><string>1</string>
<key>CFBundleShortVersionString</key><string>0.1.0</string>
<key>CFBundleIconFile</key><string>icon.icns</string>
<key>LSMinimumSystemVersion</key><string>14.0</string>
<key>LSUIElement</key><true/>
<key>NSScreenCaptureUsageDescription</key><string>Lets agents in BC Agents see the app windows you choose.</string>
</dict></plist>
PLIST
# A fixed identity keeps macOS permissions across rebuilds; see scripts/local-signing.sh.
signing_identity="${BCA_SIGNING_IDENTITY:-$(bash "$repo_dir/scripts/local-signing.sh" name)}"
if [ "$signing_identity" = "-" ]; then signing_identity=$(/usr/bin/plutil -extract bundle.macOS.signingIdentity raw "$repo_dir/app/src-tauri/tauri.conf.json"); fi
# A real certificate signs with the hardened runtime (needed for notarization; the entitlements file says why it
# needs no exceptions). BCA_SIGN_TIMESTAMP=1 adds Apple's secure timestamp, which a Developer ID release needs.
if [ "$signing_identity" = "-" ]; then
  /usr/bin/codesign --force --deep --sign - "$app_dir"
else
  timestamp=--timestamp=none
  [ "${BCA_SIGN_TIMESTAMP:-}" = 1 ] && timestamp=--timestamp
  /usr/bin/codesign --force --sign "$signing_identity" --options runtime "$timestamp" \
    --entitlements "$package_dir/BcaComputerUse.entitlements" "$app_dir"
fi
/usr/bin/codesign --verify --deep --strict "$app_dir"
printf '%s\n' "$app_dir"
