#!/bin/bash
set -euo pipefail
repo_dir=$(cd "$(dirname "$0")/.." && pwd)
if [ "$(uname -s)" != Darwin ]; then echo 'Computer Use 辅助程序目前只支持 macOS。' >&2; exit 1; fi
bash "$repo_dir/native/computer-use-macos/build-app.sh"
source_app="$repo_dir/target/computer-use.noindex/BC Agents Computer Use.app"
install_dir="$HOME/Applications"
target_app="$install_dir/BC Agents Computer Use.app"
mkdir -p "$install_dir" "$HOME/.bca/computer/backups"
chmod 700 "$HOME/.bca/computer" "$HOME/.bca/computer/backups"
stage=$(mktemp -d "$install_dir/.bca-computer-install.XXXXXX")
trap 'rm -rf "$stage"' EXIT
ditto "$source_app" "$stage/BC Agents Computer Use.app"
/usr/bin/codesign --verify --deep --strict "$stage/BC Agents Computer Use.app"
if [ -d "$target_app" ]; then
  cli="${BCA_CLI:-$HOME/.cargo/bin/bca}"
  "$cli" computer stop
  backup=$(mktemp -d "$HOME/.bca/computer/backups/update-$(date +%Y%m%d-%H%M%S).XXXXXX")
  mv "$target_app" "$backup/BC Agents Computer Use.app"
  if ! mv "$stage/BC Agents Computer Use.app" "$target_app"; then
    mv "$backup/BC Agents Computer Use.app" "$target_app"
    exit 1
  fi
  echo "上一版：$backup"
else
  mv "$stage/BC Agents Computer Use.app" "$target_app"
fi
echo "已安装：$target_app"
echo '下一步：bca computer doctor；需要授权时运行 bca computer permissions，由本人操作系统设置。'
