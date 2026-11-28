# 覆盖率报告（draft-rs）

> 数据截至 **2026-11-28**，由 `cargo tarpaulin --workspace` 在本机生成。
> 原始报告（HTML / LCOV / JSON）在 `coverage/`，属构建产物，默认不提交。

## 结果

| 指标 | 数值 |
|---|---|
| 行覆盖 | **89.47%**（2,259 / 2,525） |
| 测试 | `cargo test --workspace` **66 passed** |

## 重新生成

```bash
# 首次安装（不需要 pkg-config/OpenSSL）
cargo install cargo-tarpaulin --locked --no-default-features

# 在仓库根目录
./scripts/coverage.sh
# 或
cargo tarpaulin --workspace --out Json --out Lcov --out Html --output-dir coverage
```

打开 `coverage/tarpaulin-report.html` 查看逐文件明细。

## 说明

- 覆盖率是**本机实测**，不是 CI 门禁；新增代码后请重新生成再更新 README 徽章；
- `wasm.rs` 的 wasm 边界代码（`draft-geom/src/wasm.rs`、`draft-io/src/wasm.rs`）在原生测试下为 0%，需要 wasm 目标测试才能覆盖；
- 测试数来自 `cargo test --workspace`；doctest 的 `ignore` 示例不计入覆盖。
