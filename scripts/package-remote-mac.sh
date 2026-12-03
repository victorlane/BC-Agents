#!/bin/bash
set -euo pipefail
project_root=$(cd "$(dirname "$0")/.." && pwd)
if [ "$(uname -s)" != Darwin ]; then echo 'Package on a Mac of the target architecture.' >&2; exit 1; fi
if [ ! -d "$project_root/remote/client/node_modules" ]; then npm --prefix "$project_root/remote/client" ci; fi
npm --prefix "$project_root/remote/client" run build
cargo build --locked --release --manifest-path "$project_root/remote/Cargo.toml"
cargo build --locked --release --manifest-path "$project_root/Cargo.toml" --bin bca --target-dir "$project_root/remote/target"
mkdir -p "$project_root/target/remote-distribution"
stage=$(mktemp -d "$project_root/target/remote-distribution/payload.XXXXXX")
mkdir "$stage/bin"
install -m 755 "$project_root/remote/target/release/bca" "$stage/bin/bca"
install -m 755 "$project_root/remote/target/release/bca-remote" "$stage/bin/bca-remote"
cp -R "$project_root/remote/web-dist" "$stage/web"
cp "$project_root/scripts/install-remote.sh" "$stage/install.sh"
cp "$project_root/docs/REMOTE-RELAY.md" "$stage/README.md"
python3 "$project_root/scripts/release/relink-docs.py" "$stage" main "README.md=docs/REMOTE-RELAY.md"
printf '%s\n' "$(uname -s)-$(uname -m)" > "$stage/PLATFORM"
archive="$project_root/target/remote-distribution/bca-remote-macos-$(uname -m)-$(date +%Y%m%d-%H%M%S).tar.gz"
tar -czf "$archive" -C "$stage" .
echo "$archive"
