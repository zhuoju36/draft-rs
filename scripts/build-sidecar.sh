#!/usr/bin/env bash
# 构建原生 DWG/DXF sidecar：产物在 target/release/draft-sidecar。
#
# 用法：
#   scripts/build-sidecar.sh          # release（sidecar / acadrust 按 opt-level 3 构建）
#   scripts/build-sidecar.sh --debug  # 调试构建（target/debug/draft-sidecar）
#
# Rust 工具链在 ~/.cargo/bin（本机非登录 shell 的 PATH 里通常没有）。
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
cd "$root"
export PATH="${CARGO_HOME:-$HOME/.cargo}/bin:$PATH"

profile="release"
cargo_args=()
for arg in "$@"; do
  case "$arg" in
    --debug) profile="debug" ;;
    *) cargo_args+=("$arg") ;;
  esac
done

if [ "$profile" = "release" ]; then
  cargo build --release -p draft-sidecar "${cargo_args[@]}"
else
  cargo build -p draft-sidecar "${cargo_args[@]}"
fi

binary="$root/target/$profile/draft-sidecar"
if [ ! -x "$binary" ]; then
  echo "构建结束但找不到可执行文件: $binary" >&2
  exit 1
fi
size=$(stat -c %s "$binary" 2>/dev/null || stat -f %z "$binary")
echo "draft-sidecar: $binary (${size} bytes)"
