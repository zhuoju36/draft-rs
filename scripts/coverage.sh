#!/usr/bin/env bash
# 生成覆盖率报告：需要先安装 cargo-tarpaulin（cargo install cargo-tarpaulin --locked --no-default-features）。
set -euo pipefail
cd "$(dirname "$0")/.."
cargo tarpaulin --workspace --out Json --out Lcov --out Html --output-dir coverage
