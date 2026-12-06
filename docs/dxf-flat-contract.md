# DXF / DWG → 扁平图元 JSON：字段契约

> 状态：**TEXT 对齐 / MTEXT 已落地**（P317 的块 / 布局与视口 / 外部参照 /
> 编组 / DIMENSION，P6.2 / P6.3 的面导入 / 真实 Z / 闭合多段线保持不变）
> 实现：`crates/draft-io/src/read.rs`（读）、`write.rs`（写）
> 出口：`read_drawing(bytes, format) -> JSON`（wasm 签名不变）
> 适用范围：`draft-io` 的 JSON 契约，也是 bio `ctx.draft` 的输入格式

本文是 `read_drawing` 输出的字段契约。它只描述 **read.rs 实际产出的 JSON**；
acadrust 的实体类型不出现在契约里（见 bio ADR-0011：不暴露第三方类型）。

## 兼容性原则

1. **旧字段不动**：`line` / `circle` / `arc` / `polyline` / `point` / `text`
   六种 kind 的 `points` 布局与语义**完全不变**（见下表）。
2. **新增只走可选字段或新 kind**：`points3d`、`elevation`、`normal`、
   `closed`、`bulges`、`loops`、`arcApprox`、`insunits` 全部是可选的；
   旧调用方（bio 的 `document.ts`）不认识这些键时会直接忽略，
   行为与升级前一致。
3. **`skipped` 语义不变**：仍是"归为 `other` 的图元数"，
   不因新增字段而变化；新增的 `other` 分支（取不到边界的 HATCH、
   退化 3DFACE）也计入 `skipped`。
4. **新 kind 是新增枚举值**：`polyline3d` / `face3d` / `hatch` 只可能出现在
   新版本输出里；按 `kind` 分支的旧代码需要给未知 kind 一个兜底分支。

## 顶层结构

```jsonc
{
  "format": "dxf",            // "dxf" | "dwg"
  "layers": ["0", "梁", "填充"],
  "layerColors": [            // 可选；P325：有颜色的图层（没有颜色的图层不出现）
    { "name": "梁", "aci": 1, "rgb": "#ff0000" }
  ],
  "entities": [ /* 见下 */ ],
  "bbox": [0.0, 0.0, 10.0, 6.5], // [minX, minY, maxX, maxY]；无图元时为 null
  "skipped": 0,
  "insunits": 6               // 可选；DXF $INSUNITS
}
```

| 字段 | 类型 | 说明 |
|---|---|---|
| `format` | `"dxf"` \| `"dwg"` | 实际解析出的格式 |
| `layers` | `string[]` | 图层名，按文件顺序 |
| `layerColors` | `{name,aci?,rgb}[]?` | 图层颜色（P325）；`aci` 是 DXF 组码 62 的索引色（1–255），`rgb` 是可显示的 `#rrggbb`（索引色按 ACAD 标准色表换算）。没有颜色的图层不出现 |
| `entities` | `Entity[]` | 图元列表，按文件顺序 |
| `bbox` | `[number, number, number, number]` \| `null` | 二维包围盒；含 HATCH / 3DFACE 等新 kind 的 xy 范围 |
| `skipped` | `number` | 无法处理的图元数（如实报告，不静默丢弃） |
| `insunits` | `number?` | DXF `$INSUNITS`；**0（无单位）或文件未写该变量时不输出** |

`bbox` 的计算：原有六种 kind 仍只按 `points` 计算（包含 arc/circle 的既有口径，
本次未改）；新 kind 没有 `points`，改用 `points3d` / `loops` 的 xy。

## 图元通用字段

| 字段 | 类型 | 说明 |
|---|---|---|
| `kind` | `string` | 图元种类，见下表 |
| `raw_type` | `string` | 原始 DXF 类型名（排查用；`other` 时尤其有用） |
| `layer` | `string` | 图层名 |
| `points` | `number[]?` | 扁平二维坐标，布局随 `kind`（见下表）；没有时为缺省 |
| `text` | `string?` | 文字内容（`text` / `mtext`；`mtext` 的 `\P` 已转成换行） |
| `textHeight` | `number?` | 文字高度（图纸单位；`text` / `mtext`） |
| `widthFactor` | `number?` | 宽高比（`text`；`mtext` 上是文字样式的只读派生值） |
| `oblique` | `number?` | 倾斜角（弧度；`text`） |
| `rotation` | `number?` | 文字旋转角（弧度）；0 时不写 |
| `halign` | `number?` | `text` 水平对齐（72）：0 左 / 1 中 / 2 右 / 3 对齐 / 4 中间 / 5 适应 |
| `valign` | `number?` | `text` 垂直对齐（73）：0 基线 / 1 底 / 2 中 / 3 顶 |
| `alignmentPoint` | `[x,y,z]?` | `text` 对齐点（11/21/31）；**没有对齐点时等于插入点** |
| `attachment` | `number?` | `mtext` 附着点（71，1–9）/ `dimension` 文字附着点 |
| `width` | `number?` | `mtext` 参考宽度（41，图纸单位）/ `viewport` 纸面宽 |
| `lineSpacing` | `number?` | `mtext` 行距因子（44）；缺省 1 |
| `direction` | `number?` | `mtext` 绘制方向（72）：1 左→右 / 3 上→下 / 5 随样式 |
| `points3d` | `number[]?` | 扁平三维坐标 `[x0,y0,z0,…]` |
| `elevation` | `number?` | OCS 平面的 Z |
| `normal` | `[number, number, number]?` | 挤出方向；缺省 `(0,0,1)` 不写 |
| `closed` | `boolean?` | 多段线是否闭合 |
| `bulges` | `number[]?` | 每个顶点的 bulge；全 0 不写 |
| `loops` | `number[][][]?` | HATCH 边界环，每环一组 `[x,y,z]`，首尾不重复 |
| `arcApprox` | `true?` | 边界含非直线段（弧 / 椭圆 / bulge / 样条），已按弦或拟合点离散 |

## kind 与 `points` 布局

| kind | `raw_type` | `points` | 新增字段 |
|---|---|---|---|
| `line` | `LINE` | `[x0,y0,x1,y1]` | `points3d`（6 个分量，含真实 Z） |
| `circle` | `CIRCLE` | `[cx,cy,r]` | `elevation`（圆心 z）、`normal`（非缺省时） |
| `arc` | `ARC` | `[cx,cy,r,start,end]`（弧度） | `elevation`（圆心 z）、`normal`（非缺省时） |
| `polyline` | `LWPOLYLINE` \| `POLYLINE` | 各顶点 `[x0,y0,x1,y1,…]` | `points3d`、`elevation`、`closed`、`bulges`（LWPOLYLINE） |
| `point` | `POINT` | `[x,y]` | `points3d`（3 个分量） |
| `text` | `TEXT` | `[x,y]`（插入点） | `text`、`halign`、`valign`、`alignmentPoint`、`rotation`、`oblique`、`widthFactor`、`textHeight`、`style` |
| `mtext` | `MTEXT` | `[x,y]`（插入点 / 附着点） | `text`（多行）、`textHeight`、`width`、`rotation`、`attachment`、`style`、`widthFactor`、`lineSpacing`、`direction` |
| `polyline3d` | `POLYLINE`（3D 标志位） | 无 | `points3d`、`closed` |
| `face3d` | `3DFACE` | 无 | `points3d`（3 或 4 个顶点，扁平 9 或 12 个分量） |
| `hatch` | `HATCH` | 无 | `loops`、`arcApprox`（必要时） |
| `other` | 原类型名 | 无 | 无（如实报告"没处理"） |

### 说明

* **`polyline` 的两种来源**：轻量多段线 `LWPOLYLINE` 与重多段线 `POLYLINE2D`
  都输出 `kind: "polyline"`（`raw_type` 区分）。二者都带 `points3d`；
  z 取 OCS 的 `elevation`（LWPOLYLINE 顶点没有独立 z，POLYLINE2D 的顶点按
  elevation 平面解释）。
* **`polyline3d` 的来源**：`POLYLINE3D`（DXF `POLYLINE` + 3D 标志位）。
  顶点是真正的三维点，因此没有二维 `points`，只有 `points3d` + `closed`。
* **`bulges` 与 `closed`**：`bulges` 长度恒等于顶点数；全 0 时不写。
  `closed` 对 `polyline` / `polyline3d` 恒写（`true`/`false`），
  不依赖调用方推断。
* **`points3d` 的 z**：二维图纸里全 0，此时坐标数值与旧版 `points` 一致；
  真实 Z 图纸（结构构件、地形面）里逐点保留。
* **退化 3DFACE**：少于 3 个不同角点时归 `other` + `skipped`，不造面。
* **文字没有 `points3d`**：本次不扩展 TEXT 的 Z（见"遗留"）。
* **MTEXT 的正文**：段落标记 `\P` 已转成换行（`\n`），空行保留；
  格式码（`\f` / `\H` 等）不解析，按原样保留为可见字符——不猜格式。

## TEXT 对齐 / MTEXT 多行

### 为什么 `alignmentPoint` 总是给

DXF 的 TEXT 只有在 72/73 非 0（或显式写了 11 组码）时才有对齐点。渲染方若
每次自己判断"有没有 11 组码、没有就用 10 组码"，这段逻辑会在每个消费端
复制一遍。读侧因此**统一填**：有 11 用 11，没有就填插入点。
`points` 仍然是**插入点**（旧调用方口径不变），`alignmentPoint` 是新增的
可选字段——旧调用方忽略即可。

### 对齐码

| 字段 | 值 | 含义 |
|---|---|---|
| `halign`（72） | 0 / 1 / 2 / 3 / 4 / 5 | 左 / 中 / 右 / 对齐 / 中间 / 适应 |
| `valign`（73） | 0 / 1 / 2 / 3 | 基线 / 底 / 中 / 顶 |

`halign = 4`（中间）在 AutoCAD 里同时表示"垂直居中"；渲染方应覆盖 `valign`。
`halign = 3 / 5`（对齐 / 适应）用插入点与对齐点两点定义跨度：对齐调整字高、
适应调整宽高比（客户端 `text-layout.js` 里实现）。

### MTEXT

- 正文：组码 1 / 3 由 acadrust 按出现顺序拼接；`\P`（段落标记）在读出时
  转成 `\n`，写出时 acadrust 再把 `\n` 写回 `\P`。
- 位置：`points` = 插入点（也就是附着点），与 TEXT 的 `points` 同构。
- `width` 是**参考矩形宽度**：0 / 缺省 = 不自动换行。
- `widthFactor` 是**文字样式的宽高比**（MTEXT 在 DXF 里没有逐图元的宽高比），
  布局/渲染可直接用它；写出时忽略这个字段（样式表决定）。
- `lineSpacing`（44）与 `direction`（72，1/3/5）可选；缺省 1 / 左→右。

### 写出

- TEXT：72/73 原样写回；只有非左/基线对齐才写 11/21/31（缺省对齐不写，
  避免给文件塞 AutoCAD 不会写的组码）。
- MTEXT：正文（含换行）、位置、字高、参考宽度、旋转（11 方向向量）、附着点、
  行距、方向、样式名都写回；`widthFactor` 不写（来自样式）。
- 图元的文字样式名必须在 `textStyles` 表里，否则**报错**（与 P317 的 DIMSTYLE
  引用同一口径）；调用方应在写出前把悬空引用回退 `Standard` 并给 warning。

### 测试

* `crates/draft-io/tests/text_mtext.rs`：TEXT 9 种对齐组合、3/4/5 + 顶对齐、
  无对齐点回退、MTEXT `\P` / 空行 / 中文 / 1+3 拼接、附着点 1–9、
  TEXT+MTEXT 往返字段一致、悬空 MTEXT 样式报错。

## HATCH 边界：实现方式与限制

HATCH 不输出 `points`，只输出 `loops`——每个边界路径（含 islands）一个环，
按文件顺序排列：

```jsonc
{
  "kind": "hatch",
  "raw_type": "HATCH",
  "layer": "填充",
  "loops": [
    [[0, 0, 1.25], [10, 0, 1.25], [10, 6, 1.25], [0, 6, 1.25]],   // 外环
    [[2, 2, 1.25], [4, 2, 1.25], [4, 4, 1.25], [2, 4, 1.25]]      // island
  ]
}
```

实现：

1. 直接使用 acadrust 解析出的 `Hatch.paths`（`BoundaryPath` / `BoundaryEdge`），
   **不重新解析 DXF 文本，也不猜测边界**。
2. 每条路径的边按顺序连成环，相邻重复点去重；闭合时**去掉重复的首尾点**
   （即"首尾不重复"）。
3. 环上每个点的 z 取 HATCH 的 `elevation`（边界路径都在同一个 OCS 平面）。
4. 直线边直接用端点；弧 / 椭圆 / 带 bulge 的多段线按弦离散：

   | 边 | 处理 |
   |---|---|
   | 直线 `Line` | 两端点 |
   | 圆弧 `CircularArc` | 按圆心角离散，每段 ≤ 10°，总段数 2–128 |
   | 椭圆弧 `EllipticArc` | 按椭圆参数角离散，同样 10° 上限 |
   | 多段线 `Polyline` | 逐段直线；`bulge ≠ 0` 时展开为圆弧再离散 |
   | 样条 `Spline` | 有拟合点（fit points）时按拟合点折线；否则**整条路径丢弃**（不拿控制多边形冒充曲线） |

   只要用过上述任一非直线离散，就输出 `arcApprox: true`。
5. 环少于 3 个有效点时丢弃该路径；一个环都拿不到时，
   HATCH 保持 `kind: "other"`、`raw_type: "HATCH"`，并计入 `skipped`
   ——符合"无法取得边界时如实报告，不造几何"。

限制（已知且刻意）：

* 环坐标是 **OCS**：HATCH 的 `normal` 不是 `(0,0,1)` 时未做 OCS→WCS 变换，
  x/y 与文件里的边界一致，z 等于 `elevation`。
* `loops` 里不区分"外环 / island"，只有文件顺序；需要内外判断时应由调用方
  按面积或点在多边形内自行判定。
* 部分路径被丢弃（例如没有拟合点的样条）时，其余环照常输出，
  但**不会**额外报告"少了几条环"（`skipped` 只统计整个图元）。

## 写出：`write_dxf_json` 消费的字段

写出与读取互逆：读出的 JSON 直接写回，新增可选字段会被消费；
缺省时按旧行为写成零值。

| 字段 | 写出行 |
|---|---|
| `points` | `line` / `circle` / `arc` / `polyline` / `point` / `text` 的二维主坐标（布局同上） |
| `points3d` | `line` / `point` 的真实 Z；`polyline3d` 的全部顶点；`face3d` 的 3/4 个顶点 |
| `elevation` | `circle` / `arc` 的圆心 z；`polyline` / `polyline3d` 的 elevation |
| `normal` | `circle` / `arc` 的挤出方向 |
| `closed` | `polyline` / `polyline3d` 的闭合标志 |
| `bulges` | `polyline` 每个顶点的 bulge（长度不足按 0） |
| `loops` | `hatch` 的边界环：每环写成一条闭合边界路径（`Polyline` 边，弧段近似已丢失） |
| `insunits` | 文档 `$INSUNITS` |
| `layerColors` | 图层表颜色（P325）：有 `aci` 写索引色（组码 62），否则按 `rgb` 写真彩色（组码 420）；名字不在图层表里的条目被忽略，非法 `rgb` 保持默认色（不中断写出） |

写出侧的限制：

* `kind: "other"` 与未知 kind 一律**报错而不是丢弃**（静默丢图元比报错危险）。
* 写出沿用既有的最小实现：`polyline` 统一写成 `LWPOLYLINE`
  （重多段线的宽度/拟合信息不保留）。
* `hatch` 写成 **SOLID** 填充，环边界按第一环第一个点的 z 放在一个平面上；
  图案、渐变、OCS 法向不保留。
* `face3d` 的不可见边标志不保留。

## 示例

```jsonc
{
  "format": "dxf",
  "layers": ["0", "梁", "填充", "面"],
  "entities": [
    { "kind": "line", "raw_type": "LINE", "layer": "梁",
      "points": [0.0, 0.0, 10.0, 0.0],
      "points3d": [0.0, 0.0, 5.0, 10.0, 0.0, 5.0] },
    { "kind": "polyline", "raw_type": "LWPOLYLINE", "layer": "梁",
      "points": [0.0, 0.0, 10.0, 0.0, 10.0, 6.0, 0.0, 6.0],
      "points3d": [0.0,0.0,3.5, 10.0,0.0,3.5, 10.0,6.0,3.5, 0.0,6.0,3.5],
      "elevation": 3.5, "closed": true, "bulges": [0.5, 0.0, 0.0, 0.0] },
    { "kind": "face3d", "raw_type": "3DFACE", "layer": "面",
      "points3d": [0.0,0.0,1.0, 10.0,0.0,2.0, 10.0,6.0,3.0, 0.0,6.0,4.0] },
    { "kind": "hatch", "raw_type": "HATCH", "layer": "填充",
      "loops": [
        [[0.0,0.0,1.25], [10.0,0.0,1.25], [10.0,6.0,1.25], [0.0,6.0,1.25]],
        [[2.0,2.0,1.25], [4.0,2.0,1.25], [4.0,4.0,1.25], [2.0,4.0,1.25]]
      ] }
  ],
  "bbox": [0.0, 0.0, 10.0, 6.5],
  "skipped": 0,
  "insunits": 6
}
```

## 测试

* `crates/draft-io/tests/parse.rs`：原有六种 kind 的解析与 bbox。
* `crates/draft-io/tests/roundtrip.rs`：原有往返契约。
* `crates/draft-io/tests/extended.rs`：闭合 LWPOLYLINE / elevation /
  bulge / 3DFACE / HATCH（含 island 与圆弧边界）/ `$INSUNITS` / 真实 Z /
  重多段线 2D-3D / 新 kind 往返。
* `crates/draft-io/tests/text_mtext.rs`：TEXT 对齐 / MTEXT 多行（见上一节）。
* `crates/draft-io/tests/fixtures/hatch-face3d.dxf`：同时被 node 冒烟复用
  （`scripts/wasm-smoke.mjs`）。

## 遗留

* TEXT 的 Z 尚未输出（`text` 只有二维插入点）。
* 所有 OCS→WCS 变换未做：`normal ≠ (0,0,1)` 的 HATCH / LWPOLYLINE
  只输出 OCS 坐标（圆/弧只额外输出 `normal`，由调用方决定是否变换）。
* HATCH 的部分环丢弃不单独计数；样条边界只认拟合点。
* 弧的弦离散步长固定 10°，未按图纸精度自适应。
* `other` 里的 SPLINE / ELLIPSE 仍未展开（MTEXT 已在本次展开；INSERT / 尺寸标注已在 P317 展开）。

---

# P317：块 / 布局 / 视口 / 外部参照 / 编组 / DIMENSION

P317 把 CAD 里"会话级"的四类对象落进 DXF 契约。它们全部是**新增的可选
顶层字段或新 kind**：旧调用方（只认 `entities` / `points`）行为不变。

## 顶层新增字段

```jsonc
{
  "format": "dxf",
  "layers": ["0", "梁", "标注"],
  "entities": [ /* 模型空间 + 图纸空间图元；块定义内部图元不在这里 */ ],

  "blocks": [                       // 可选；BLOCKS 段（不含 Model/Paper 与 xref）
    {
      "name": "GIRDER",
      "basePoint": [1.0, 2.0, 0.0],
      "description": "梁截面",       // 可选
      "anonymous": false,           // 可选；*D1 / *U2 这类匿名块为 true
      "entities": [ /* 与顶层同构的扁平图元 */ ]
    }
  ],

  "layouts": [                      // 可选；图纸空间布局（不含 Model）
    { "name": "Sheet2", "tabOrder": 2, "paperWidth": 420, "paperHeight": 297,
      "flags": 0, "plotRotation": 0 }
  ],

  "xrefs": [                        // 可选；带 xref 标志的块记录 + 第一个 INSERT
    { "name": "XREF_PLAN", "path": "plan.dxf",
      "insertPoint": [0, 0, 0],     // 没有 INSERT 时省略
      "scale": [1, 1, 1],           // 全 1 时省略
      "rotation": 0.0,              // 0 时省略
      "overlay": false, "unloaded": false }
  ],

  "groups": [                       // 可选；ACAD_GROUP 字典
    { "name": "GRP1", "description": "测试编组",
      "unselectable": false,
      "entities": [0, 1, 2] }       // 顶层 entities 的**下标**
  ]
}
```

### 为什么编组成员用下标

DXF 的 GROUP 用**句柄**（组码 340）指向实体，但句柄在每次写出时会被重新
分配；下标在"读入 → 写出 → 再读入"里稳定，新建图元也天然有下标。契约因此
选下标，写出时在下标 → 新句柄之间做一次映射。

## 图元通用新增字段

| 字段 | 类型 | 说明 |
|---|---|---|
| `layout` | `string?` | 所属布局名（仅图纸空间图元）；缺省 = 模型空间 |
| `blockName` | `string?` | `insert` 引用的块名 |
| `scale` | `[x,y,z]?` | `insert` 的比例；全 1 时不写 |
| `rotation` | `number?` | `insert` 的旋转角（弧度）/ `dimension` 的尺寸线方向 |
| `attributes` | `{tag,value}[]?` | `insert` 的块属性（ATTRIB） |
| `dimType` | `"linear"\|"aligned"?` | `dimension` 的子类型 |
| `textPoint` | `[x,y,z]?` | `dimension` 文字中点（WCS） |
| `measurement` | `number?` | `dimension` 实测值（DXF 组码 42） |
| `style` | `string?` | `dimension` 的标注样式名 |
| `attachment` | `number?` | `dimension` 文字附着点（1–9） |
| `textRotation` | `number?` | `dimension` 文字旋转角（弧度） |
| `width` / `height` | `number?` | `viewport` 纸面宽高 |
| `viewCenter` | `[x,y]?` | `viewport` 模型视图中心 |
| `viewHeight` | `number?` | `viewport` 模型可见高度（模型单位） |
| `viewportId` | `number?` | `viewport` 的 DXF 视口编号（≥2） |
| `locked` | `true?` | `viewport` 被锁定 |

## 新 kind

| kind | raw_type | `points` | 说明 |
|---|---|---|---|
| `insert` | `INSERT` | `[x, y]` 插入点 | `points3d` 带真实 Z；`blockName` 必填 |
| `dimension` | `DIMENSION` | 无 | `points3d` = 第一/第二/尺寸线定义点（9 分量）；`dimType` 为 `linear` 或 `aligned` |
| `viewport` | `VIEWPORT` | `[cx, cy]` 纸面中心 | 只在 `layout` 里出现；`id == 1` 的纸框视口**不输出** |

### 图元归属

* 模型空间图元：`layout` 缺省。
* 图纸空间图元：`layout` = 布局名。
* 块定义内部图元：只出现在 `blocks[].entities`，**不**混进顶层 `entities`。
* 外部参照的 `INSERT`：只出现在 `xrefs[]`（含插入变换），**不**重复进
  `entities`；xref 块也不进 `blocks`。

## 写出行为

* `blocks` / `layouts` / `xrefs` / `groups` 缺省时按旧行为写出（只有模型空间）。
* 一旦给了 `layouts`，输入没声明的默认布局 `Layout1` 会被移除（不凭空多一页）。
* 图元带 `layout` 时写到对应布局；布局不存在 → **报错**（不悄悄丢）。
* `xrefs` 只登记参照表 + 一个 INSERT，不解析/不合并被参照文件的内容
  （参照内容由调用方另行读取，这与"外部参照"的语义一致）。
* `insert` 引用了不存在的块仍会写出（DXF 允许悬空引用），但回读会如实保留
  `insert`——不伪造块定义。

## 不支持 / 限制（如实报告）

| 项 | 行为 |
|---|---|
| DIMENSION 的 `radius` / `diameter` / `angular` / `ordinate` / `arc` / `largeRadial` | 读入归 `other`（`raw_type: "DIMENSION"`）并计入 `skipped`；写出报错 |
| SPLINE / ELLIPSE / LEADER / 3D 实体等 | 读入 `other` + `skipped`；写出报错 |
| 块定义的**动态块**参数/可见性状态 | 不进入契约（匿名状态块按普通块保留几何） |
| xref 的**多重插入** | 只保留第一个 INSERT 的变换 |
| xref 的 **unloaded（卸载）标志** | DXF 的 BLOCK_RECORD 没有等价位（DWG 的 `is_loaded` 不在 DXF 里）；写出会忽略，读回恒为「加载」。卸载属于会话级状态 |
| 编组引用了不在顶层 `entities` 的图元（如块内图元） | 该成员被丢弃（不报错；DXF 里本来也不允许跨块组） |
| 布局纸张尺寸 | 读自 PlotSettings；文件没写时为 0（不猜） |
| DWG 写出 | 仍不支持（只写 DXF R2000） |

## P317 测试

* `crates/draft-io/tests/schema_blocks.rs`：块+INSERT+属性 / 布局+视口 /
  外部参照 / 编组 / 线性+对齐 DIMENSION / 二次往返稳定 / 不支持类型显式报错。
* `scripts/wasm-smoke.mjs`：同一组用例走 wasm 产物（`pkg/`）。

## P325：图层颜色

DXF 的图层色有两个来源：组码 `62` 的 **ACI 索引色**（1–255）与组码 `420` 的
**真彩色**。两者是不同语义（索引色跟随 CAD 的配色表，真彩色是固定 RGB），
不能互相替代，所以契约同时给出：

```jsonc
{ "layerColors": [ { "name": "梁", "aci": 1, "rgb": "#ff0000" } ] }
```

* `aci`：文件里就是索引色时**原样保留**，写回仍是组码 `62` —— 用户在 CAD 里
  选的"红色（1 号）"不会被换成"看起来一样的真彩色"；
* `rgb`：可显示的 `#rrggbb`。索引色经 ACAD 标准 256 色表换算，真彩色原样给出。
  UI 因此不必自己维护色表，也不可能与这里的换算不一致；
* 真彩色图层只有 `rgb`（没有 `aci`）；`ByLayer` / `ByBlock` / `None` 不输出；
* 旧文件不受影响：没有 `62`/`420` 的图层不产生条目，旧调用方忽略新字段即可。

写出（`write_dxf_json`）：

* 有合法 `aci` → 写索引色；否则有合法 `rgb` → 写真彩色；
* 条目的 `name` 不在图层表里 → 忽略（不新增图层，也不改别的图层）；
* `rgb` 不是 `#rrggbb` → 忽略该条目的颜色，**图层与图元照常写出**
  （畸形颜色不该让整张图存不下去）。

测试：`crates/draft-io/tests/roundtrip.rs` 的
`layer_colors_are_read_from_the_layer_table` / `roundtrip_preserves_layer_colors` /
`true_color_layer_roundtrips_through_dxf` /
`malformed_layer_color_is_ignored_without_failing_the_write`。
