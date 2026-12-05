# draft-sidecar

DWG / DXF 的**原生解析进程**，按行输出 NDJSON。

它是 bio 桌面端的大图纸通道：wasm 里的 acadrust 对 218MB / 356 万图元的真实
DWG 解析 >60s 后 `unreachable`；原生 acadrust 0.6.9 约 20s 能解析完。
sidecar 把解析放在独立进程里，避免把 acadrust 塞进 wasm，也避免整份 JSON
字符串在内存里再翻一倍（356 万图元的整份 JSON 是几百 MB 到 GB 级）。

后端在 bio 的 `packages/bio-draft/src/native-sidecar-backend.ts`。

## 构建

Rust 工具链在 `~/.cargo/bin`（非登录 shell 的 PATH 里通常没有），所以用脚本：

```bash
cd draft-rs
scripts/build-sidecar.sh            # 产物: target/release/draft-sidecar
scripts/build-sidecar.sh --debug    # 产物: target/debug/draft-sidecar
```

等价于：

```bash
PATH="$HOME/.cargo/bin:$PATH" cargo build --release -p draft-sidecar
```

> `workspace Cargo.toml` 把 `[profile.release] panic` 从 `abort` 改成了
> `unwind`：sidecar 用 `catch_unwind` 兜住 acadrust 的内部 panic
> （损坏文件 / 未覆盖的分支），把它变成可读的 stderr + 退出码 3。
> wasm32-unknown-unknown 没有展开表，rustc 会自动退化；`wasm-pack` 构建不受影响。

## 用法

```bash
draft-sidecar <文件> [选项]
draft-sidecar -      [选项]        # 从 stdin 读字节（桌面端一般传路径）

--max-entities <N>   最多输出 N 个图元（顶层 + 块定义内）；达到上限后输出 warning 并停止扫描
--layers <a,b>       只输出指定图层（大小写敏感、逗号分隔；块内图元同样过滤）
--no-blocks          不输出块定义（块内图元与它们的包围盒一并省掉）
--format <auto|dwg|dxf>  强制输入格式（默认 auto：按文件头判断）
--stats              结束后把统计写到 stderr（JSON 一行）
-h, --help           帮助
-V, --version        版本
```

示例：

```bash
# 全量：stdout 是 NDJSON，stderr 是统计
draft-sidecar "TS-1区-1H主桁架--布置图、构件图.dwg" --stats > /tmp/out.ndjson

# 只要 20 万个图元、只要两个图层、不要块定义
draft-sidecar big.dwg --max-entities 200000 --layers "梁,柱" --no-blocks --stats > /tmp/out.ndjson

# 桌面端不需要落盘时可以直接数：
draft-sidecar big.dwg --stats > /dev/null
```

退出码：`0` 成功；`2` 参数错误；`1` 读文件 / 解析 / 写输出失败；`3` acadrust 内核 panic
（已被 `catch_unwind` 兜住，stderr 里是 panic 信息）。

## 协议 v1

stdout **每行一个 JSON 对象**（NDJSON），最后一行一定是 `done`。
除 `entity` 行外，多词字段用 camelCase（与 draft-io 的 `basePoint` / `insertPoint`
一致）。

### 第一行 `header`

```json
{"type":"header","protocol":1,"format":"dwg","version":"AC1032","units":6,
 "layers":[{"name":"0","color":"#ffffff","aci":7,"visible":true,"locked":false}],
 "counts":{"entities":3559845,"blocks":123,"xrefs":0}}
```

* `protocol`：协议版本（当前 `1`）。后端不匹配就报错，不猜。
* `format` / `version`：实际解析出的格式与文件版本串（`AC1032` 等；未知时省略）。
* `units`：`$INSUNITS`（0 = 无单位，省略）。
* `layers`：按文件顺序。`color` 是 `#rrggbb`（索引色已按 ACAD 标准色表换算），
  `aci` 是原始索引色；`visible = !(off || frozen)`，`locked` 来自图层标志。
  带 `--layers` 时只列被选中的图层。
* `counts`：**文件事实**（不受截断 / 图层投影影响）。

### 实体行

```json
{"type":"entity","handle":50,"kind":"line","raw_type":"LINE","layer":"梁",
 "points":[0,0,10,0],"points3d":[0,0,5,10,0,5]}
```

**字段与 draft-io 现有扁平 JSON 逐字段一致**（`points` / `points3d` / `text` /
`elevation` / `normal` / `closed` / `bulges` / `loops` / `arcApprox` / `layout` /
`blockName` / `scale` / `rotation` / `attributes` / `dimType` / `textPoint` /
`measurement` / `style` / `attachment` / `textRotation` / `width` / `height` /
`viewCenter` / `viewHeight` / `viewportId` / `locked`），只多两个字段：

* `type: "entity"`；
* `handle`：图元句柄（十进制数字，DWG 实践中 < 2^32）。

> 这是刻意的：用户给的协议草图画的是 `coords:[[x,y,z],...]`，但 bio 的
> `DraftDocument` 依赖 `points` / `points3d` 的既有布局，且两个后端必须对同一张图
> 产出**相同**的文档。再发明一套 `coords` + 每 kind 的反推规则，等于把 draft-io 的
> 压平口径复制第二份、迟早漂移。因此实体行直接复用 draft-io 的字段；`points3d`
> 的语义就是草图中的 `coords`（三维点序列）。

### 块行

块定义**整块一行**（块内图元作为嵌套数组，字段与实体行相同，但不带 `type`）：

```json
{"type":"block","name":"GIRDER","basePoint":[1,2,0],"description":"梁截面",
 "anonymous":false,"entities":[{ "kind":"line","raw_type":"LINE",... }]}
```

块内图元**不计入** `done.entities`（那个数只数模型空间 / 图纸空间的顶层图元），
计入 `done.blockEntities`。

`--max-entities` 的预算**同时约束块内图元**：真实图纸里 3,559,845 个图元有
3,546,357 个在 21,845 个块定义里，只数顶层等于没截断。块按**整块**输出；
装不下的块整块丢弃（不产出"看起来正常但少了图元"的半块）。不要块内容用
`--no-blocks`。

### 外部参照行

只元数据，**不解析嵌套文件**：

```json
{"type":"xref","name":"XREF_PLAN","path":"plan.dxf","insertPoint":[0,0,0],
 "scale":[2,1,1],"rotation":0.5,"overlay":false,"unloaded":false}
```

（`scale` 全 1、`rotation` 为 0 时省略；xref 的 INSERT 不再是普通实体行。）

### 布局行

```json
{"type":"layout","name":"Layout1","tabOrder":0,"paperWidth":420,"paperHeight":297,
 "flags":0,"plotRotation":0}
```

`Model` 不出现。sidecar 协议 v1 **不传命名编组**（`groups`）——桌面端目前不用，
传了还要为 356 万图元建一张句柄→下标表。

### 警告行（不是错误）

```json
{"type":"warning","code":"truncated","message":"已达到 --max-entities 200000 上限，其余图元未输出（文件共 3559845 个图元）","detail":3362633}
{"type":"warning","code":"unknown-layer","message":"图层 \"nope\" 不存在（--layers 拼错或文件里没有该图层）"}
```

### 结束行 `done`

```json
{"type":"done","entities":13488,"blockEntities":183724,"emittedEntities":197212,
 "elapsedMs":26353,"parseMs":21206,"totalEntities":3559845,"skipped":72,
 "truncated":true,"blocks":354,"xrefs":0,"layers":25,
 "bbox":[-520.0151714899202,-12754.999999913854,6242.971599371788,1229.9500092870446]}
```

* `entities`：本次实际输出的**顶层**图元数（不变量：`entities + blockEntities <= N`）。
* `blockEntities`：本次实际输出的块内图元数。
* `emittedEntities`：两者之和（`--max-entities` 比较的就是它）。
* `totalEntities`：文件里的图元总数（不含 BLOCK/ENDBLK 结构标记）。
* `elapsedMs`：从进程启动到写 `done` 前的墙钟（含读文件 / 解析 / 写出）。
* `parseMs`：纯解析耗时（不含压平与写出）。
* `bbox`：`[minx, miny, maxx, maxy]`。与 draft-io 同口径：**含块定义里的图元**，
  `--no-blocks` 时只剩顶层图元；截断时只覆盖已输出的图元。

### `--stats`（stderr）

```json
{"type":"stats","readMs":812,"parseMs":19850,"totalMs":26234,
 "outputBytes":48000000,"peakRssBytes":4200000000,
 "entities":13488,"blockEntities":183724,"emittedEntities":197212,
 "totalEntities":3559845,"skipped":72,"truncated":true,
 "blocks":354,"xrefs":0,"layers":25}
```

stderr **只放诊断**；后端在进程成功退出时忽略它（失败时把它带进错误信息）。
`peakRssBytes` 来自 Linux `/proc/self/status` 的 `VmHWM`。

## 实测

**文件**：`/home/zhuoju36/workspace/strut-helper/TS-1区-1H主桁架--布置图、构件图.dwg`
（218,346,050 B / 208 MiB，DWG **AC1015**（AutoCAD 2000），`$INSUNITS=4`（mm），
3,559,845 个图元，25 个图层）。

**基线**：同一文件用 acadrust 0.6.9 直接解析（`/tmp/dwgtest` 最小工程）：
22.34s、3,559,845 实体、25 图层、峰值 RSS 3,944,692 KiB（3.762 GiB）。

机器：Linux x86_64、16 核、31 GiB 内存、warm page cache。`RSS` 是
`/usr/bin/time -v` 的输出（与 `--stats` 的 `VmHWM` 一致）。

| 运行 | 墙钟（time -v） | readMs | parseMs | 输出字节 | 顶层 / 块内 / 合计实体 | 块 | 峰值 RSS |
|---|---|---|---|---|---|---|---|
| 全量 `--stats > 文件` | 41.34s | 256 | 22,057 | **854,697,453 B（815.1 MiB）** | 13,488 / 3,546,357 / **3,559,845** | 21,845 | 3.762 GiB |
| 全量 `--stats > /dev/null` | 34.09s | 175 | 18,664 | 854,697,453 B（同上） | 13,488 / 3,546,357 / 3,559,845 | 21,845 | 3.762 GiB |
| `--max-entities 200000` | 27.71s | 210 | 21,206 | **46,560,270 B（44.4 MiB）** | 13,488 / 183,724 / **197,212**（`truncated`） | 354 | 3.762 GiB |
| `--max-entities 200000 --no-blocks` | 25.51s | 168 | 20,872 | **2,577,766 B（2.46 MiB）** | 13,488 / 0 / 13,488 | 0 | 3.762 GiB |
| `--layers Part,0` | 25.73s | 218 | 17,856 | **161,218,066 B（153.7 MiB）** | 13,461 / 645,835 / **659,296** | 21,845 | 3.762 GiB |

要点：

1. **解析耗时与截断无关**：acadrust 先把整个 DWG 读进内存，sidecar 才开始
   逐行输出。所以 `--max-entities` 省的是压平 + 序列化 + 写出（全量约 18s /
   815MiB，约 53 MB/s），解析始终是 18–22s。
2. **流式几乎不增加内存**：全量峰值 3.762 GiB vs 直接解析 3.762 GiB
   （+95 MB / +2.4%，来自 `seen` / 块句柄集合与 1MB 输出缓冲）。整份 JSON
   字符串的做法会在 3.5M 图元上再要一份 800MB 级字符串。
3. **实体大头在块定义里**：顶层只有 13,488 个，21,845 个块里有 3,546,357 个
   （`insert` 21,845、`line` 2,940,340、`arc` 517,530、`text` 70,151、
   `hatch` 2,085、`point` 7,042、`circle` 779…）。所以 `--max-entities`
   的预算必须同时约束块内图元，否则对这张图等于没截断。
4. **按图层投影很划算**：`OtherObjectType` 一层就占 2,831,691 个图元（79.5%），
   `Part` 636,063。只取 `Part,0` 后是 659,296 个图元 / 153.7 MiB。

### bio 后端组装（`packages/bio-draft` 的 native sidecar 后端）

| 场景 | 总耗时 | Node 峰值 RSS | 组装结果 |
|---|---|---|---|
| `maxEntities: 200000`（含块） | 24.3s | 361.6 MiB | 13,488 顶层 + 183,724 块内，354 块，25 图层 |
| 全量 + `noBlocks: true` | 25.4s | 115.8 MiB | 13,488 顶层 |
| **全量（3,559,845 图元，默认 heap）** | **52.0s** | **2.69 GiB**（heapUsed 2.67 GiB） | 13,488 顶层 + 3,546,357 块内，21,845 块 |

结论：3.56M 图元**可以**被 Node 完整组装（默认 heap 就够），但桌面端打开
一张图要 2.7 GiB 常驻内存；交互式入口应先用 `--layers` / `--max-entities`
收窄，或在下一阶段做分块/窗口化。

### 建议的桌面端策略

1. **只读、交互式打开**：先 `--layers` 投影（例如去掉 `OtherObjectType`），
   或 `--max-entities 200000`（44 MiB / 197k 图元），再决定是否后台补全。
2. **需要全量几何**：`--max-entities` 不设上限、允许 2.7 GiB 常驻，约 1 分钟
   可打开；这是"能打开 218MB 真实图纸"的兜底路径。
3. **块很多的大图**：下一阶段给 sidecar 加 `--blocks <name,...>` 或按块分页
   （`--block-offset/--block-limit`），配合 `insert` 按需拉取块内容；比整份
   854 MB 更接近桌面的打开体验。
4. **不要每个图元一行 `JSON.parse` 再 `createDocumentFromRaw` 之外的二次
   `JSON.stringify`**：bio 后端已直接消费 NDJSON 结构（`createDocumentFromRaw`），
   避免整份字符串再 `JSON.parse` 一次。

## 与 wasm 后端的一致性

`draft-io` 的 `read_drawing_json` 与 sidecar 共用**同一条遍历**（`stream.rs` 的
`walk`，前者用一个收集器实现 `DrawingSink`）。因此：

* 同一份文件，两个后端的顶层图元、块、布局、外部参照、`skipped`、`bbox`
  逐字段一致（sidecar 只多 `type` / `handle`）；
* 新增图元 kind 只需改 `read.rs` 的 `flatten`，两个后端同时生效。

`draft-sidecar` 的集成测试 `tests/protocol.rs` 会直接把 sidecar 输出与
`read_drawing_json` 对比，漂移会当场失败。
