# draft-rs

**图纸读写内核**：DXF / DWG → 扁平的图元数据，供 [bio](../bio) 的 `ctx.draft` 消费。

## 定位

bio 把 CAD 编辑定为 **L2 基础专业**（见 `bio/docs/adr/0011-cad-editing-as-base-profession.md`）。
本仓库只提供其中**最底层的一件事**：把图纸文件解析成扁平图元。

```
DXF / DWG  ──draft-rs──▶  扁平图元 JSON  ──▶  bio 的 ctx.draft
```

**不做**：编辑、捕捉、拓扑、出图。那些属于编辑引擎与应用层。

## 依赖与许可

| 组件 | 许可 | 说明 |
|---|---|---|
| `acadrust` | **MPL-2.0** | 纯 Rust DXF/DWG 读写，文件级 copyleft，不传染平台 |
| 本仓库 | MIT OR Apache-2.0 | |

> ⚠️ **不要换成 GNU LibreDWG**（GPL-3.0）——会让整个平台被迫 GPL，
> 闭源专业插件将无处可去（见 bio 的 ADR-0004）。

## 构建

```bash
cargo test                      # 原生测试，几秒钟
cargo build --release           # 原生库

# WASM（Node 目标）
cargo build -p draft-io --target wasm32-unknown-unknown --release
wasm-bindgen --target nodejs --out-dir pkg --out-name draft_io \
  target/wasm32-unknown-unknown/release/draft_io.wasm
```

### 实测成本

| 项 | 数值 |
|---|---|
| 首次原生编译 | **14 分 32 秒** |
| 首次 wasm32 release 编译 | 约 15 分钟 |
| 依赖数 | 51（`default-features = false` 已去掉 rayon） |
| wasm 体积 | **3.7 MB**（真实实现）；0.5 MB 是只调两个读函数的探针下界 |

> `acadrust` 是覆盖整套 DXF/DWG schema 的大 crate，编译慢是它的固有成本。
> 因此刻意把依赖**隔离在本仓库**：bio 侧只依赖 `pkg/` 产物。

## 接口

只有一个入口：

```js
read_drawing(bytes, format) -> JSON
```

`format` 取 `"auto" | "dxf" | "dwg"`。返回结构见
`crates/draft-io/src/lib.rs` 的 `DrawingJson`，与
`bio/packages/bio-draft/src/types.ts` 的 `DraftBackend` 契约对应。

**为什么返回 JSON 而不是 TypedArray**：最小实现阶段图元种类多、字段差异大，
JSON 的接线成本远低于逐类型手写绑定。契约稳定后换编码不改接口形状。

## 已支持

| 图元 | 说明 |
|---|---|
| `LINE` | 两端点 |
| `CIRCLE` | 圆心 + 半径 |
| `ARC` | 圆心 + 半径 + 起止角 |
| `LWPOLYLINE` | 顶点序列（bulge 弧段信息暂未输出） |
| `POINT` | 插入点 |
| `TEXT` | 插入点 + 内容 |
| 其余 | 归为 `other`，保留原始类型名，**计入 `skipped` 如实上报** |

## 测试

`cargo test` 覆盖：图元种类与数量、中文图层名、几何坐标、
文字内容、包围盒、空输入与未知格式的显式失败。
