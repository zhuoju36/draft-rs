# draft-rs

**图纸内核**：DXF / DWG ↔ 扁平图元，以及图元上的**批量几何运算**，
供 [bio](../bio) 的 `ctx.draft` / `ctx.cad` 消费。

## 定位

bio 把 CAD 编辑定为 **L2 基础专业**（见 `bio/docs/adr/0011-cad-editing-as-base-profession.md`）。
本仓库提供其中两个**纯计算**的部分：

```
DXF / DWG ──draft-io──▶ 扁平图元 JSON ──▶ bio 的 ctx.draft
扁平图元  ──draft-geom──▶ 交点 / 切分结果 ──▶ bio 的 ctx.cad
```

两个 crate 刻意分开：

| crate | 职责 | 依赖 | wasm 编译 | wasm 体积 |
|---|---|---|---|---|
| `draft-io` | 格式解析与写出 | acadrust | 约 15 分钟 | 3.7 MB |
| `draft-geom` | 批量求交与按点切分 | 只有 serde | **约 6 秒** | **196 KB** |

> 合成一个 crate 会让"改一行求交"也付一次十几分钟的编译代价。

**不做**：编辑状态（撤销栈、选择集）、交互、出图。那些属于编辑引擎与应用层。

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

# WASM（Node 目标）：格式解析
cargo build -p draft-io --target wasm32-unknown-unknown --release
wasm-bindgen --target nodejs --out-dir pkg --out-name draft_io \
  target/wasm32-unknown-unknown/release/draft_io.wasm

# WASM（Node 目标）：几何内核（快，几秒钟）
cargo build -p draft-geom --target wasm32-unknown-unknown --release
wasm-bindgen --target nodejs --out-dir pkg-geom --out-name draft_geom \
  target/wasm32-unknown-unknown/release/draft_geom.wasm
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

## 几何内核：draft-geom

只做两件事，都是**批量**语义：

### 求交

```js
intersections(json) -> JSON
// 输入 { entities: [{ id, kind, layer, points }] }
// 输出 { points: [{ x, y, a, b }], testedPairs, skipped }
```

`n` 个图元两两求交，返回全部交点与参与图元 id。先按包围盒剪枝，
只有包围盒相交的图元对才逐基元精确求交——大规模图纸里绝大多数图元对在这步就排除。

几何覆盖与交互侧一致：线段×线段（含共线首尾相接的唯一交点；共线重叠不报）、
线段×圆、线段×弧（按角度区间过滤）、圆×圆、弧×弧、弧×圆。

### 按点切分

```js
split_at_points(json) -> JSON
// 输入 { entities, points: [[x, y], ...], tolerance?: 1e-6 }
// 输出 { splits: [{ sourceId, pieces: [{ kind, layer, points }] }], skipped }
```

把图元在给定点处切开，**不删材料**——切出来的段拼回去就是原图。
两点之间删材料是交互式 BREAK 的事，不该由批量运算替用户决定。

| 图元 | 行为 |
|---|---|
| 线段 | 每个切点切一段 |
| 多段线 | 段中间切点会插值补点 |
| 圆弧 | 按角度切 |
| 圆 | 至少两个切点才切；`k` 个切点 → `k` 段弧（拼回去仍是整圆） |
| 点 / 文字 | 不切 |

只返回**真的被切开**的图元；没切开的图元不出现，调用方据此替换。

> `points` 落在图元上的判定用 `tolerance`（默认 1e-6）。
> 求交结果直接喂给切分是最常见的用法——两者用的是同一套容差。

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
