#!/bin/bash
# Build the Apple Silicon download package for a release tag, e.g. remote-v0.3.8-preview.1.
# Output: target/release-package.noindex/BCAgents-remote-v<version>-apple-silicon.zip and SHA256SUMS; with an updater key
# (TAURI_SIGNING_PRIVATE_KEY or TAURI_SIGNING_PRIVATE_KEY_PATH, plus TAURI_SIGNING_PRIVATE_KEY_PASSWORD) also the in-app
# updater's BCAgents-remote-v<version>-apple-silicon.app.tar.gz, its .sig and latest.json.
#
# Signing (docs/RELEASING.md):
#   BCA_RELEASE_IDENTITY  codesign identity; "-" or unset = ad-hoc. A "Developer ID Application: … (TEAMID)" identity
#                           also gets Apple's secure timestamp, and its team id is built into the app (update.rs).
#   BCA_NOTARY_KEY, BCA_NOTARY_KEY_ID, BCA_NOTARY_ISSUER
#                           App Store Connect API key (.p8 path, key id, issuer id): with a Developer ID identity the
#                           helper and the app are notarized and stapled before anything is packed. All three or none.
# Every certificate signature uses the hardened runtime, inside out: the loose executables in Resources, the
# Computer Use helper (signed and stapled before it is copied in), then BC Agents.app with its entitlements.
set -euo pipefail
tag=${1:?usage: package.sh <tag, e.g. remote-v0.3.8-preview.1>}
version=$(printf '%s' "$tag" | sed -E 's/^remote-v([0-9]+\.[0-9]+\.[0-9]+).*/\1/')
[[ $version =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || { echo "tag must look like remote-v1.2.3-...: $tag" >&2; exit 1; }
[ "$(uname -s)-$(uname -m)" = Darwin-arm64 ] || { echo 'Build on an Apple Silicon Mac.' >&2; exit 1; }
root=$(cd "$(dirname "$0")/../.." && pwd)
name="BCAgents-remote-v$version-apple-silicon"
out="$root/target/release-package.noindex"
pkg="$out/$name"
rm -rf "$pkg" "$out/$name.zip" "$out/SHA256SUMS" "$out/notarization"
mkdir -p "$pkg/bin" "$pkg/helpers" "$pkg/scripts" "$pkg/docs"

# One fixed certificate for every release (imported by the release workflow) keeps macOS
# Accessibility and Screen Recording across updates; without it the build falls back to ad-hoc.
identity=${BCA_RELEASE_IDENTITY:--}
rm -f "$out"/*.app.tar.gz "$out"/*.app.tar.gz.sig "$out/latest.json"

# Developer ID and notarization: a Developer ID identity names its team; notarizing needs one and all three key values.
team=""
if [[ $identity =~ ^Developer\ ID\ Application:.*\(([A-Z0-9]{10})\)$ ]]; then team=${BASH_REMATCH[1]}; fi
notary_set=0
for v in BCA_NOTARY_KEY BCA_NOTARY_KEY_ID BCA_NOTARY_ISSUER; do [ -n "${!v:-}" ] && notary_set=$((notary_set + 1)); done
case "$notary_set" in
  0) notarize=0 ;;
  3) notarize=1
     [ -n "$team" ] || { echo "Notarizing needs a Developer ID Application identity, not: $identity" >&2; exit 1; }
     [ -f "$BCA_NOTARY_KEY" ] || { echo "BCA_NOTARY_KEY is not a file: $BCA_NOTARY_KEY" >&2; exit 1; } ;;
  *) echo 'BCA_NOTARY_KEY, BCA_NOTARY_KEY_ID and BCA_NOTARY_ISSUER go together: set all three or none.' >&2; exit 1 ;;
esac
# The app's helper sync (update.rs) moves an installed helper from the old BC Agents Release Signing certificate to
# this team's signature, and only to this team's.
if [ -n "$team" ]; then export BCA_APPLE_TEAM_ID="$team"; else unset BCA_APPLE_TEAM_ID; fi
# Tauri notarizes by itself when it sees these; here notarization happens once, after the inside-out signing.
unset APPLE_API_KEY APPLE_API_ISSUER APPLE_API_KEY_PATH APPLE_ID APPLE_PASSWORD APPLE_TEAM_ID
if [ -n "$team" ]; then export BCA_SIGN_TIMESTAMP=1; else unset BCA_SIGN_TIMESTAMP; fi
timestamp=--timestamp=none
[ -n "$team" ] && timestamp=--timestamp

# codesign with the hardened runtime, and the secure timestamp for Developer ID.
sign() { /usr/bin/codesign --force --sign "$identity" --options runtime "$timestamp" "$@"; }
is_macho() { file -b "$1" | grep -q '^Mach-O'; }

# `xcrun notarytool submit --wait` for one zip; the log goes to target/release-package.noindex/notarization/.
notarize_zip() {
  local zip=$1 label=$2 result id status
  mkdir -p "$out/notarization"
  result=$(xcrun notarytool submit "$zip" --key "$BCA_NOTARY_KEY" --key-id "$BCA_NOTARY_KEY_ID" \
    --issuer "$BCA_NOTARY_ISSUER" --wait --timeout 2h --output-format json) || true
  printf '%s\n' "$result" > "$out/notarization/$label-submit.json"
  id=$(python3 -c 'import json,sys; print(json.loads(sys.stdin.read() or "{}").get("id",""))' <<<"$result" 2>/dev/null || true)
  status=$(python3 -c 'import json,sys; print(json.loads(sys.stdin.read() or "{}").get("status",""))' <<<"$result" 2>/dev/null || true)
  if [ -n "$id" ]; then
    xcrun notarytool log "$id" --key "$BCA_NOTARY_KEY" --key-id "$BCA_NOTARY_KEY_ID" \
      --issuer "$BCA_NOTARY_ISSUER" "$out/notarization/$label-log.json" >/dev/null 2>&1 || true
  fi
  if [ "$status" != Accepted ]; then
    echo "Notarization of $label: ${status:-no answer} (submission ${id:-none})." >&2
    [ -f "$out/notarization/$label-log.json" ] && cat "$out/notarization/$label-log.json" >&2
    printf '%s\n' "$result" >&2
    exit 1
  fi
  echo "Notarized $label (submission $id)." >&2
}

# Computer Use helper first: BC Agents.app carries a copy (Resources/helpers) so that an in-app update can refresh an
# installed helper too (app/src-tauri/src/update.rs). The bundle folder is emptied again afterwards, so a later
# local build does not pick up this copy. A notarized helper is stapled here, before it is copied anywhere, so the
# copy in BC Agents.app, the zip's helpers/ and an installed one are the same bytes.
helper="$root/target/computer-use.noindex/BC Agents Computer Use.app"
BCA_SIGNING_IDENTITY="$identity" bash "$root/native/computer-use-macos/build-app.sh" >/dev/null
if [ "$notarize" = 1 ]; then
  helper_zip="$out/notarization/helper.zip"
  mkdir -p "$out/notarization"
  ditto -c -k --keepParent --norsrc "$helper" "$helper_zip"
  notarize_zip "$helper_zip" helper
  xcrun stapler staple "$helper"
  xcrun stapler validate "$helper"
  rm -f "$helper_zip"
fi
helpers_bundle="$root/app/src-tauri/helpers-bundle"
clear_helpers() { find "$helpers_bundle" -mindepth 1 -maxdepth 1 ! -name README.md -exec rm -rf {} +; }
trap clear_helpers EXIT
clear_helpers
ditto "$helper" "$helpers_bundle/BC Agents Computer Use.app"

# Desktop app (prepare-desktop.sh, run by tauri, builds the frontend and the bundled remote relay).
APPLE_SIGNING_IDENTITY="$identity" npm --prefix "$root/app" run build:desktop -- --config "{\"version\":\"$version\"}"
# This checkout's own desktop cache: another worktree may be building at the same time.
cache=$(cd "$root" && python3 scripts/build-cache.py path --kind desktop)
app="$cache/release/bundle/macos/BC Agents.app"
[ -d "$app" ] || app=""
[ -n "$app" ] || { echo 'BC Agents.app not found after build' >&2; exit 1; }
ditto "$app" "$pkg/BC Agents.app"
clear_helpers
[ "$(/usr/libexec/PlistBuddy -c 'Print CFBundleShortVersionString' "$pkg/BC Agents.app/Contents/Info.plist")" = "$version" ]
[ -x "$pkg/BC Agents.app/Contents/Resources/helpers/BC Agents Computer Use.app/Contents/MacOS/bca-computer-use-macos" ]
# The bundled tmux runs with macOS's own libraries only (no Homebrew).
"$pkg/BC Agents.app/Contents/Resources/bin/tmux" -V >/dev/null
if otool -L "$pkg/BC Agents.app/Contents/Resources/bin/tmux" | tail -n +2 | awk '{print $1}' | grep -vE '^(/usr/lib/|/System/)' | grep -q .; then echo 'bundled tmux links outside macOS' >&2; exit 1; fi

# Inside out: Tauri signs the app bundle but leaves the executables in Resources (CLI, tmux, remote relay) with the
# linker's ad-hoc signature, which notarization refuses. The helper keeps its own (stapled) signature.
if [ "$identity" != - ]; then
  while IFS= read -r -d '' f; do
    if is_macho "$f"; then sign "$f"; fi
  done < <(find "$pkg/BC Agents.app/Contents/Resources" -path '*/helpers/*.app' -prune -o -type f -print0)
  sign --entitlements "$root/app/src-tauri/entitlements/BCAgents.entitlements" "$pkg/BC Agents.app"
fi
/usr/bin/codesign --verify --deep --strict "$pkg/BC Agents.app"

# Matching CLI for terminal use (the app already carries one, so installing it is optional): the same signed bytes
# as the app's, so notarizing the app covers them too. The same tmux as the app's, so the terminal CLI also works
# on a Mac without one.
install -m 755 "$pkg/BC Agents.app/Contents/Resources/bin/bca" "$pkg/bin/bca"
install -m 755 "$pkg/BC Agents.app/Contents/Resources/bin/tmux" "$pkg/bin/tmux"
# bca web looks for web/cli.mjs next to the CLI; ship it with its one pinned dependency (pure JS).
mkdir -p "$pkg/bin/web"
cp "$root"/web/*.mjs "$root/web/package.json" "$root/web/package-lock.json" "$pkg/bin/web/"
npm --prefix "$pkg/bin/web" ci --ignore-scripts --omit=dev --no-audit --no-fund >/dev/null
# Should a dependency ever bring native code, it is signed like the rest (and notarized with the app below).
if [ "$identity" != - ]; then
  while IFS= read -r -d '' f; do
    if is_macho "$f"; then sign "$f"; fi
  done < <(find "$pkg/bin/web" -type f -print0)
fi
# Optional Computer Use helper, the same (stapled) copy as the app's.
ditto "$helper" "$pkg/helpers/BC Agents Computer Use.app"

# Notarize BC Agents.app together with the loose executables in bin/, then staple the app. The zip and the updater
# package below are made from this stapled app.
if [ "$notarize" = 1 ]; then
  app_zip="$out/notarization/app.zip"
  stage="$out/notarization/app"
  rm -rf "$stage" && mkdir -p "$stage"
  ditto "$pkg/BC Agents.app" "$stage/BC Agents.app"
  ditto "$pkg/bin" "$stage/bin"
  ditto -c -k --keepParent --norsrc "$stage" "$app_zip"
  notarize_zip "$app_zip" app
  rm -rf "$stage" "$app_zip"
  xcrun stapler staple "$pkg/BC Agents.app"
  xcrun stapler validate "$pkg/BC Agents.app"
  xcrun stapler validate "$pkg/BC Agents.app/Contents/Resources/helpers/BC Agents Computer Use.app"
  spctl -a -vv --type exec "$pkg/BC Agents.app"
  spctl -a -vv --type exec "$pkg/helpers/BC Agents Computer Use.app"
fi
/usr/bin/codesign --verify --deep --strict "$pkg/BC Agents.app"

# In-app updater package: the same signed BC Agents.app as a .tar.gz (top folder BC Agents.app, no macOS metadata files),
# signed with the updater key for this version, and the latest.json that names it.
if [ -n "${TAURI_SIGNING_PRIVATE_KEY:-}${TAURI_SIGNING_PRIVATE_KEY_PATH:-}" ]; then
  updater="$out/$name.app.tar.gz"
  COPYFILE_DISABLE=1 tar --no-mac-metadata --no-xattrs -czf "$updater" -C "$pkg" "BC Agents.app"
  "$root/app/node_modules/.bin/tauri" signer sign --app-version "$version" "$updater" >/dev/null
  python3 "$root/scripts/release/update-manifest.py" make --tag "$tag" --package "$updater" --signature "$updater.sig" --out "$out/latest.json"
else
  echo 'No updater key (TAURI_SIGNING_PRIVATE_KEY); building without the in-app update package.' >&2
fi

cp "$root/scripts/autopilot.py" "$pkg/scripts/"
for doc in AUTOPILOT BROWSER-USE BUILD-CACHE COMPUTER-USE INSTALL INSTALL.zh-CN REMOTE-RELAY REMOTE-RELAY.zh-CN STEPFUN WEB-POOL; do
  cp "$root/docs/$doc.md" "$pkg/docs/"
done
for lang in zh-CN en; do sed "s/{{VERSION}}/$version/g" "$root/scripts/release/INSTALL.$lang.md" > "$pkg/INSTALL.$lang.md"; done
cp "$root/LICENSE" "$root/THIRD_PARTY_NOTICES.md" "$pkg/"
# Links to files the package leaves out (the READMEs, guides not listed above) go to this tag on GitHub.
python3 "$root/scripts/release/relink-docs.py" "$pkg" "$tag"

commit=$(git -C "$root" rev-parse HEAD)
signature=ad-hoc
[ "$identity" != - ] && signature="certificate: $identity"
notarized=false
[ "$notarize" = 1 ] && notarized=true
built_by=local
[ -n "${GITHUB_RUN_ID:-}" ] && built_by="GitHub Actions run $GITHUB_RUN_ID"
hardened_runtime=false
[ "$identity" != - ] && hardened_runtime=true
# Written by json.dumps, so a tag or identity holding quotes or backslashes cannot break the JSON.
BCA_INFO_VERSION="$version" BCA_INFO_TAG="$tag" BCA_INFO_COMMIT="$commit" \
BCA_INFO_TREE="$(git -C "$root" rev-parse 'HEAD^{tree}')" BCA_INFO_SIGNATURE="$signature" \
BCA_INFO_HARDENED="$hardened_runtime" BCA_INFO_NOTARIZED="$notarized" BCA_INFO_BUILT_BY="$built_by" \
BCA_INFO_BUILT_AT="$(date -u +%Y-%m-%dT%H:%M:%SZ)" python3 - "$pkg/BUILD-INFO.json" <<'PY'
import json, os, sys
e = os.environ
info = {
    "release_version": e["BCA_INFO_VERSION"],
    "release_tag": e["BCA_INFO_TAG"],
    "source_commit": e["BCA_INFO_COMMIT"],
    "source_tree": e["BCA_INFO_TREE"],
    "platform": "macOS-arm64",
    "signature": e["BCA_INFO_SIGNATURE"],
    "hardened_runtime": e["BCA_INFO_HARDENED"] == "true",
    "notarized": e["BCA_INFO_NOTARIZED"] == "true",
    "built_by": e["BCA_INFO_BUILT_BY"],
    "built_at_utc": e["BCA_INFO_BUILT_AT"],
    "included": ["BC Agents.app (with the matching CLI at Contents/Resources/bin/bca and Computer Use helper at Contents/Resources/helpers)", "tmux at Contents/Resources/bin/tmux and bin/tmux (used when no tmux is installed)", "bin/bca (optional, for terminal use)", "helpers/BC Agents Computer Use.app", "scripts/autopilot.py", "public instructions and licenses"],
    "external_runtimes": ["chosen agents", "Node/Pi for StepFun", "browser runtime for Browser Use"],
}
with open(sys.argv[1], "w", encoding="utf-8") as fh:
    json.dump(info, fh, ensure_ascii=False, indent=2)
    fh.write("\n")
PY

(cd "$pkg" && find . -type f ! -name SHA256SUMS | sed 's#^\./##' | LC_ALL=C sort | tr '\n' '\0' | xargs -0 shasum -a 256 > SHA256SUMS)
# SHA256SUMS lists the zip only, so `shasum -c SHA256SUMS` next to a downloaded zip keeps working; the updater
# package carries its own signature, which the app checks before installing it.
(cd "$out" && ditto -c -k --keepParent --norsrc "$name" "$name.zip" && shasum -a 256 "$name.zip" > SHA256SUMS)
echo "$out/$name.zip"
