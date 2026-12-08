# draft-rs

[![license](https://img.shields.io/badge/license-MIT-blue)](LICENSE)
[![coverage](https://img.shields.io/badge/coverage-89.5%25-yellowgreen)](docs/coverage.md)
[![tests](https://img.shields.io/badge/tests-66%20passing-brightgreen)](#测试)

**图纸内核**：DXF / DWG ↔ 扁平图元，以及图元上的**批量几何运算**，
供 [BiO](https://github.com/zhuoju36/bio) 的 `ctx.draft` / `ctx.cad` 消费。

## 定位

bio 把 CAD 编辑定为 **L2 基础专业**（见 `bio/docs/adr/0011-cad-editing-as-base-profession.md`）。
本仓库提供其中**读图纸**所需的三个部分：

```
DXF / DWG ──draft-io──▶ 扁平图元 JSON ──▶ bio 的 ctx.draft
扁平图元  ──draft-geom──▶ 交点 / 切分结果 ──▶ bio 的 ctx.cad
```

大图纸（>100MB / 数百万图元）在**桌面端**走原生进程，不经过 wasm：

```
DXF / DWG ──draft-sidecar（原生，acadrust 0.6.9）──▶ NDJSON 流 ──▶ bio
```

三个 crate 刻意分开：

| crate | 职责 | 依赖 | wasm 编译 | 产物 |
|---|---|---|---|---|
| `draft-io` | 格式解析与写出 | acadrust | 约 15 分钟 | 3.1 MB wasm |
| `draft-geom` | 批量求交、切分、修剪、延伸 | 只有 serde | **约 6 秒** | **210 KB wasm** |
| `draft-sidecar` | 原生 DWG/DXF 解析，流式 NDJSON | acadrust + draft-io | — | 5.3 MB 可执行文件 |

> 合成一个 crate 会让"改一行求交"也付一次十几分钟的编译代价。

**不做**：编辑状态（撤销栈、选择集）、交互、出图。那些属于编辑引擎与应用层。

## 依赖与许可

| 组件 | 许可 | 说明 |
|---|---|---|
| `acadrust` | **MPL-2.0** | 纯 Rust DXF/DWG 读写，文件级 copyleft，不传染平台 |
| 本仓库 | **MIT**（见 [LICENSE](LICENSE)） | |

> ⚠️ **不要换成 GNU LibreDWG**（GPL-3.0）——会让整个平台被迫 GPL，
> 闭源专业插件将无处可去（见 bio 的 ADR-0004）。

## 构建

```bash
cargo test                      # 原生测试，几秒钟
cargo build --release           # 原生库

# 原生 sidecar（DWG/DXF 流式 NDJSON；产物 target/release/draft-sidecar）
PATH="$HOME/.cargo/bin:$PATH" cargo build --release -p draft-sidecar
# 或：scripts/build-sidecar.sh

# WASM（Node 目标）：格式解析
cargo build -p draft-io --target wasm32-unknown-unknown --release
wasm-bindgen --target nodejs --out-dir pkg --out-name draft_io \
  target/wasm32-unknown-unknown/release/draft_io.wasm

# 等价的一步构建（wasm-pack 会顺带跑 wasm-opt；必须在 crate 目录里执行）
(cd crates/draft-io && wasm-pack build --target nodejs --release \
  --out-dir ../../pkg --out-name draft_io)
node scripts/wasm-smoke.mjs      # 读 HATCH/3DFACE 夹具 → 写出 → 读回

# WASM（Node 目标）：几何内核（快，几秒钟）
cargo build -p draft-geom --target wasm32-unknown-unknown --release
wasm-bindgen --target nodejs --out-dir pkg-geom --out-name draft_geom \
  target/wasm32-unknown-unknown/release/draft_geom.wasm

# 性能基准（原生，含分配计数）
cargo run -p draft-geom --release --example bench
```

性能梳理与重构计划见 [`docs/performance-refactor.md`](docs/performance-refactor.md)。

### 实测成本

| 项 | 数值 |
|---|---|
| 首次原生编译 | **14 分 32 秒** |
| 首次 wasm32 release 编译 | 约 15 分钟 |
| 依赖数 | 51（`default-features = false` 已去掉 rayon） |
| wasm 体积 | **3.1 MB**（真实实现，wasm-pack + wasm-opt）；0.5 MB 是只调两个读函数的探针下界 |

> `acadrust` 是覆盖整套 DXF/DWG schema 的大 crate，编译慢是它的固有成本。
> 因此刻意把依赖**隔离在本仓库**：bio 侧只依赖 `pkg/` 产物。

## 接口

只有一个入口：

```js
read_drawing(bytes, format) -> JSON
```

`format` 取 `"auto" | "dxf" | "dwg"`。返回结构见
[`docs/dxf-flat-contract.md`](docs/dxf-flat-contract.md)（字段表、kind 与限制），
与 `bio/packages/bio-draft/src/types.ts` 的 `DraftBackend` 契约对应。

原有六种 kind（`line` / `circle` / `arc` / `polyline` / `point` / `text`）的
`points` 布局保持不变；Z 坐标、闭合、bulge、HATCH 边界环、`$INSUNITS`
等新信息都是**可选字段**或新 kind（`polyline3d` / `face3d` / `hatch`），
旧调用方不受影响。

P317 起，块定义 / 布局与视口 / 外部参照 / 命名编组 / 线性与对齐 DIMENSION
也进入契约：新增顶层 `blocks` / `layouts` / `xrefs` / `groups` 与 kind
`insert` / `viewport` / `dimension`。**未支持的图元/子类型一律显式报错或计入
`skipped`**，不静默丢弃；不支持的范围见契约文档的「不支持 / 限制」一节。

**为什么返回 JSON 而不是 TypedArray**：最小实现阶段图元种类多、字段差异大，
JSON 的接线成本远低于逐类型手写绑定。契约稳定后换编码不改接口形状。

## 代码结构

### draft-io（格式解析）

```
src/
├── lib.rs     门面
├── read.rs    DXF/DWG → 扁平 JSON（layer / text 借用解析结果，不克隆）
├── write.rs   扁平 JSON → DXF（同样借用输入）
└── wasm.rs    绑定
```

### draft-geom（几何内核）

```
src/
├── lib.rs            门面：module 声明 + 重新导出
├── constants.rs      容差常量
├── geom/
│   ├── vec.rs        Vec2 / BBox / 角度 / 投影
│   ├── entity.rs     EntityIn / Prim / Prepared（批量预热）
│   ├── intersect.rs  基元求交与射线
│   ├── split.rs      按点切分
│   ├── trim.rs       批量修剪
│   ├── extend.rs     批量延伸
│   └── index.rs      扫描索引与边界索引
├── json.rs           JSON DTO 与四个入口（唯一编码边界）
└── wasm.rs           wasm 绑定
```

`json.rs` 是唯一的编码边界：换编码（列式数组、会话句柄）只动这一层。
性能数据与重构计划见 [`docs/performance-refactor.md`](docs/performance-refactor.md)。

## 几何内核：draft-geom

只做**批量**语义的四件事（交互式单点操作在 bio 的客户端 JS 里，见下）：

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

### 批量修剪 / 批量延伸

```js
trim_outer(json)   // { targets, boundaries } → { splits, skipped }
extend_ends(json)  // { targets, boundaries } → { splits, skipped }
```

`targets` 是要动的图元，`boundaries` 是尺子（不动它们），输出与
`split_at_points` 同构，客户端直接拿 `splits` 做替换。

| 操作 | 做什么 | 跳过的情况 |
|---|---|---|
| `trim_outer` | 只保留最外侧两个交点之间的一段 | 交点少于两个（只切一刀时"留哪边"没有唯一答案）、圆 |
| `extend_ends` | 两端各自沿射线 / 同圆延伸到最近的边界 | 该端没有边界、圆（闭合无端点） |

延伸用**射线求交**（不是线段求交）：从端点朝外发射，取最近的命中。
线段、圆、弧各一种基元，与求交共用同一套拆分。共线不算命中——
延伸不能"接上一条重合的线"。

### 场景会话（scene）

同一张图纸连续做批量操作时，图元不必每次重传：

```js
const handle = scene_create(parcel)          // 解码一次，图元留在内核内存
scene_break_at_intersections(handle)         // → DGR1
scene_trim_outer(handle, targetIds, boundaryIds)   // → DGS1
scene_extend_ends(handle, targetIds, boundaryIds)  // → DGS1
scene_drop(handle)                           // 用完释放
```

- 句柄 0 无效；上限 32 个场景，超出淘汰最老的
- 释放后再用会明确报错，不会静默给出空结果
- 操作结果会应用回场景，并给新图元分配 id（从 1e9 起的独立空间），
  客户端采用同一批 id —— 场景在批量操作之间**保持有效**
- 8,000 图元：建场景 45ms，之后每次操作 15ms（无状态通道 35ms）

### 为什么批量在 Rust、交互在 JS

| | 交互式（bio 客户端 JS） | 批量（本 crate） |
|---|---|---|
| 规模 | 光标附近 4 个图元 / 单个目标 | 一批目标，可能上千 |
| 关键成本 | 每次鼠标移动 | 图元对数量（平方级） |
| 剪枝 | 不需要 | 包围盒剪枝 |
| 跨边界 | 每帧一次 | 一次请求一次 |

单点修剪/延伸在 JS 里即时算完更直接；批量的图元对是平方级，
且有剪枝与射线/求交的统一实现，才值得单独一个 wasm 产物。

## 两条通道：JSON 与列式二进制

`break_at_intersections` 有两个入口：

| 入口 | 编码 | 适用 |
|---|---|---|
| `break_at_intersections` | JSON | 小批量、调试、肉眼可读 |
| `break_at_intersections_bytes` | parcel（f64 字节 + 偏移表） | 大批量；8,000 图元端到端快 4× |

服务端对 parcel **不做解析**：请求体原样交给 wasm，返回字节原样发出。
格式定义与跨语言测试见 `docs/performance-refactor.md` §7.6。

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
