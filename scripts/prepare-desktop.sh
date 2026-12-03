#!/bin/bash
set -euo pipefail
project_root=$(cd "$(dirname "$0")/.." && pwd)
if [ -z "${CARGO_TARGET_DIR:-}" ] || [ ! -f "$CARGO_TARGET_DIR/.bca-cache.json" ]; then
  echo 'Use npm --prefix app run build:desktop -- <args>; running tauri build directly keeps piling build output into the old directory.' >&2
  exit 1
fi
build_dir=${BCA_REMOTE_BUILD_DIR:-"$project_root/remote/target"}
bundle="$project_root/app/src-tauri/remote-bundle"
npm --prefix "$project_root/app" run build:remote
npm --prefix "$project_root/app" run build
cargo build --locked --release --manifest-path "$project_root/remote/Cargo.toml" --target-dir "$build_dir"
# The app ships its matching CLI (Contents/Resources/bin/bca): hooks, the project manager and `bca` in agents' PATH use it
# when no CLI was installed apart from the app.
cargo build --locked --release --manifest-path "$project_root/Cargo.toml" --bin bca
mkdir -p "$project_root/app/src-tauri/cli-bundle"
install -m 755 "$CARGO_TARGET_DIR/release/bca" "$project_root/app/src-tauri/cli-bundle/bca.tmp"
mv -f "$project_root/app/src-tauri/cli-bundle/bca.tmp" "$project_root/app/src-tauri/cli-bundle/bca"
# tmux ships beside it (Contents/Resources/bin/tmux), so a Mac without tmux needs nothing else; BC Agents prefers a tmux
# the person installed (src/tmux.rs). Built once from pinned sources, then reused (scripts/build-tmux.sh).
tmux_bin=$(bash "$project_root/scripts/build-tmux.sh" | tail -n 1)
install -m 755 "$tmux_bin" "$project_root/app/src-tauri/cli-bundle/tmux.tmp"
mv -f "$project_root/app/src-tauri/cli-bundle/tmux.tmp" "$project_root/app/src-tauri/cli-bundle/tmux"
mkdir -p "$project_root/app/src-tauri/licenses-bundle/tmux"
cp "$(dirname "$tmux_bin")"/licenses/* "$project_root/app/src-tauri/licenses-bundle/tmux/"
stage_root=${BCA_BUILD_STAGE_ROOT:-"$project_root/target/remote-bundle-staging"}
mkdir -p "$bundle" "$stage_root"
stage=$(mktemp -d "$stage_root/release.XXXXXX")
finish_stage() {
  result=$?
  trap - EXIT
  if [ "$result" -eq 0 ]; then
    rm -rf "$stage"
  else
    echo "Build did not finish; keeping this staging directory to resume: $stage" >&2
  fi
  exit "$result"
}
trap finish_stage EXIT
install -m 755 "$build_dir/release/bca-remote" "$stage/bca-remote"
cp -R "$project_root/remote/web-dist" "$stage/web"
if [ -d "$bundle/web" ]; then mv "$bundle/web" "$stage/previous-web"; fi
mv -f "$stage/bca-remote" "$bundle/bca-remote"
mv "$stage/web" "$bundle/web"
