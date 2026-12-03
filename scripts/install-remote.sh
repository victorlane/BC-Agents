#!/bin/bash
set -euo pipefail

script_dir=$(cd "$(dirname "$0")" && pwd)
project_root=$(cd "$script_dir/.." && pwd)
remote_home=${BCA_REMOTE_INSTALL_HOME:-"$HOME/.bca/remote"}
cli_target=${BCA_REMOTE_INSTALL_CLI:-"$HOME/.cargo/bin/bca"}
build_dir=${CARGO_TARGET_DIR:-"$project_root/remote/target"}

if [ -x "$remote_home/bin/bca-remote" ] && BCA_REMOTE_HOME="$remote_home" "$remote_home/bin/bca-remote" status >/dev/null 2>&1; then
  echo 'Stop the relay with bca remote stop before installing the update. Running agents do not need to stop.' >&2
  exit 1
fi
if [ -f "$script_dir/bin/bca-remote" ]; then
  required_platform=$(cat "$script_dir/PLATFORM")
  if [ "$(uname -s)-$(uname -m)" != "$required_platform" ]; then
    echo "This package is for $required_platform; use the one that matches your Mac." >&2
    exit 1
  fi
  cli_source="$script_dir/bin/bca"
  remote_source="$script_dir/bin/bca-remote"
  web_source="$script_dir/web"
else
  if [ ! -d "$project_root/remote/client/node_modules" ]; then npm --prefix "$project_root/remote/client" ci; fi
  npm --prefix "$project_root/remote/client" run build
  cargo build --locked --release --manifest-path "$project_root/remote/Cargo.toml" --target-dir "$build_dir"
  cargo build --locked --release --manifest-path "$project_root/Cargo.toml" --bin bca --target-dir "$build_dir"
  cli_source="$build_dir/release/bca"
  remote_source="$build_dir/release/bca-remote"
  web_source="$project_root/remote/web-dist"
fi

mkdir -p "$remote_home/bin" "$(dirname "$cli_target")"
chmod 700 "$remote_home"
backup="$remote_home/backups/$(date +%Y%m%d-%H%M%S)"
mkdir -p "$backup"
chmod 700 "$backup"
if [ -f "$cli_target" ]; then cp -p "$cli_target" "$backup/bca"; fi
if [ -f "$remote_home/bin/bca-remote" ]; then cp -p "$remote_home/bin/bca-remote" "$backup/bca-remote"; fi
stage=$(mktemp -d "$remote_home/install.XXXXXX")
cp -R "$web_source" "$stage/web"
install -m 755 "$remote_source" "$stage/bca-remote"
cli_stage=$(mktemp "$(dirname "$cli_target")/.bca-remote.XXXXXX")
install -m 755 "$cli_source" "$cli_stage"
mv -f "$cli_stage" "$cli_target"
mv -f "$stage/bca-remote" "$remote_home/bin/bca-remote"
if [ -d "$remote_home/web" ]; then mv "$remote_home/web" "$backup/web"; fi
mv "$stage/web" "$remote_home/web"
rmdir "$stage"
echo 'Phone remote access installed. Run bca remote start to start it; bca remote code shows the access code on this machine.'
echo "Previous components: $backup"
