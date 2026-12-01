//! 读取：DXF / DWG → 扁平图元 JSON。
//!
//! 这一层只做"把 acadrust 的实体压平"和"组装包围盒"；
//! 解析本身由 acadrust 完成。
//!
//! 字段约定见 `docs/dxf-flat-contract.md`：原有六种 kind 的 `points`
//! 布局**保持不变**，Z 坐标、闭合、bulge、HATCH 边界等一律走**可选字段**
//! 或新 kind，因此旧的调用方不受影响。
//!
//! P317 起，图纸不再只有模型空间图元：块定义（BLOCKS）、布局与视口
//! （LAYOUT / VIEWPORT）、外部参照（xref 块）、命名编组（GROUP 字典）与
//! 真实尺寸标注（DIMENSION）都进入扁平契约。它们全部是**新增的可选顶层
//! 字段或新 kind**，旧调用方忽略即可。

use std::collections::{HashMap, HashSet};
use std::f64::consts::TAU;
use std::io::Cursor;

use acadrust::document::CadDocument;
use acadrust::entities::{
    AttributeEntity, BoundaryEdge, BoundaryPath, CircularArcEdge, Dimension, EllipticArcEdge,
    EntityType, Face3D, Hatch, Insert, LwPolyline, Polyline, Polyline2D, Polyline3D, PolylineEdge,
    Viewport,
};
use acadrust::io::dwg::DwgReader;
use acadrust::io::dxf::DxfReader;
use acadrust::objects::ObjectType;
use acadrust::tables::{BlockRecord, Layer};
use acadrust::types::{aci_to_rgb, Color, Handle, Vector2, Vector3};
use serde::Serialize;

/// 弧段按弦离散时每段的最大圆心角（10°）。
const ARC_CHORD_STEP: f64 = std::f64::consts::PI / 18.0;

/// INSERT 的块属性（ATTRIB）。
#[derive(Serialize)]
struct AttributeJson<'a> {
    /// 属性标签（ATTDEF 的 tag）
    tag: &'a str,
    /// 属性值
    value: &'a str,
}

/// 一个图元的扁平表示。
///
/// `kind` / `raw_type` 是静态字符串；`layer` / `text` **借用**自解析结果——
/// 为每个图元克隆一次字符串是纯浪费（10,000 图元就是 2 万次分配）。
#[derive(Serialize, Default)]
struct EntityJson<'a> {
    /// 类型标记，如 `line` / `circle` / `arc` / `polyline` / `point` / `text` /
    /// `polyline3d` / `face3d` / `hatch` / `insert` / `dimension` / `viewport` / `other`
    kind: &'static str,
    /// 原始 DXF 类型名，便于排查（`other` 时尤其有用）
    raw_type: &'static str,
    /// 图层名
    layer: &'a str,
    /// 绘制用的扁平坐标序列（2D，`[x0,y0,x1,y1,…]`）。
    ///
    /// * `line`：两端点
    /// * `polyline`：各顶点（弧段用 bulge 表示，此处只给顶点）
    /// * `circle`：`[cx,cy, r]`
    /// * `arc`：`[cx,cy, r, start_angle, end_angle]`（弧度）
    /// * `point` / `text` / `insert`：插入点
    /// * `dimension`：无（尺寸的定义点在 `points3d`）
    /// * `viewport`：视口中心 `[cx, cy]`（图纸单位）
    ///
    /// 这个布局是既有契约，**不再改动**；三维信息走 [`Self::points3d`]。
    #[serde(skip_serializing_if = "Vec::is_empty")]
    points: Vec<f64>,
    /// 文字内容（`text` 的文字、`dimension` 的文字覆盖）
    #[serde(skip_serializing_if = "Option::is_none")]
    text: Option<&'a str>,
    /// 扁平三维坐标 `[x0,y0,z0,x1,y1,z1,…]`。
    ///
    /// 仅 `line` / `point` / `polyline` / `polyline3d` / `face3d` / `insert` /
    /// `dimension` 输出；二维图纸里 z 全为 0（此时 `points` 与既有行为完全一致）。
    #[serde(skip_serializing_if = "Option::is_none")]
    points3d: Option<Vec<f64>>,
    /// OCS 平面的 Z：`circle` / `arc` 的圆心 z，`polyline` 的 elevation。
    #[serde(skip_serializing_if = "Option::is_none")]
    elevation: Option<f64>,
    /// 挤出方向（OCS 法向）。缺省 `(0,0,1)` 不写。
    #[serde(skip_serializing_if = "Option::is_none")]
    normal: Option<[f64; 3]>,
    /// 多段线是否闭合（`polyline` / `polyline3d`）。
    #[serde(skip_serializing_if = "Option::is_none")]
    closed: Option<bool>,
    /// 每个顶点的 bulge（`polyline`）。全 0 时不写。
    #[serde(skip_serializing_if = "Option::is_none")]
    bulges: Option<Vec<f64>>,
    /// HATCH 的边界环：每环一组 `[x,y,z]` 点，首尾不重复。
    #[serde(skip_serializing_if = "Option::is_none")]
    loops: Option<Vec<Vec<[f64; 3]>>>,
    /// 边界环含非直线段（弧 / 椭圆 / bulge / 样条），已按弦或拟合点离散。
    #[serde(rename = "arcApprox", skip_serializing_if = "is_false")]
    arc_approx: bool,

    // ── P317 新增：块 / 布局 / 标注 / 视口 ─────────────────────────
    /// 所属布局名（仅图纸空间图元）。缺省 = 模型空间。
    #[serde(skip_serializing_if = "Option::is_none")]
    layout: Option<&'a str>,
    /// `insert` 引用的块名。
    #[serde(rename = "blockName", skip_serializing_if = "Option::is_none")]
    block_name: Option<&'a str>,
    /// `insert` 的 X/Y/Z 比例；全 1 时不写。
    #[serde(skip_serializing_if = "Option::is_none")]
    scale: Option<[f64; 3]>,
    /// `insert` 的旋转角（弧度）/ `dimension` 的尺寸线方向。0 时不写。
    #[serde(skip_serializing_if = "Option::is_none")]
    rotation: Option<f64>,
    /// `insert` 的块属性。
    #[serde(skip_serializing_if = "Option::is_none")]
    attributes: Option<Vec<AttributeJson<'a>>>,
    /// `dimension` 的子类型：`linear` / `aligned`。
    #[serde(rename = "dimType", skip_serializing_if = "Option::is_none")]
    dim_type: Option<&'static str>,
    /// `dimension` 的文字中点（WCS）。
    #[serde(rename = "textPoint", skip_serializing_if = "Option::is_none")]
    text_point: Option<[f64; 3]>,
    /// `dimension` 的实测值（DXF 组码 42）。
    #[serde(skip_serializing_if = "Option::is_none")]
    measurement: Option<f64>,
    /// `dimension` 的标注样式名。
    #[serde(skip_serializing_if = "Option::is_none")]
    style: Option<&'a str>,
    /// `dimension` 的文字附着点（1–9）。
    #[serde(skip_serializing_if = "Option::is_none")]
    attachment: Option<i16>,
    /// `dimension` 的文字旋转角（弧度）。0 时不写。
    #[serde(rename = "textRotation", skip_serializing_if = "Option::is_none")]
    text_rotation: Option<f64>,
    /// `viewport` 的纸面宽 / 高。
    #[serde(rename = "width", skip_serializing_if = "Option::is_none")]
    width: Option<f64>,
    #[serde(rename = "height", skip_serializing_if = "Option::is_none")]
    height: Option<f64>,
    /// `viewport` 的模型视图中心（`[x, y]`）。
    #[serde(rename = "viewCenter", skip_serializing_if = "Option::is_none")]
    view_center: Option<[f64; 2]>,
    /// `viewport` 的模型可见高度（模型空间单位）。
    #[serde(rename = "viewHeight", skip_serializing_if = "Option::is_none")]
    view_height: Option<f64>,
    /// `viewport` 的 DXF 视口编号（≥2；1 是图纸空间的整体视口，不输出）。
    #[serde(rename = "viewportId", skip_serializing_if = "Option::is_none")]
    viewport_id: Option<i16>,
    /// `viewport` 是否被锁定。
    #[serde(rename = "locked", skip_serializing_if = "is_false")]
    locked: bool,
}

fn is_false(value: &bool) -> bool {
    !*value
}

/// 块定义（BLOCKS 段里一个 BLOCK…ENDBLK）。
#[derive(Serialize)]
struct BlockJson<'a> {
    name: &'a str,
    /// 插入基点 `[x, y, z]`
    #[serde(rename = "basePoint")]
    base_point: [f64; 3],
    #[serde(skip_serializing_if = "str::is_empty")]
    description: &'a str,
    /// 匿名块（`*D1` / `*U2` / `*T3` 等，通常由标注/填充生成）
    #[serde(skip_serializing_if = "is_false")]
    anonymous: bool,
    /// 块定义内部的图元（模型/图纸空间之外的第三类图元集合）
    entities: Vec<EntityJson<'a>>,
}

/// 布局（LAYOUT 表项）。`Model` 是模型布局，不在此列表里。
#[derive(Serialize)]
struct LayoutJson<'a> {
    name: &'a str,
    #[serde(rename = "tabOrder")]
    tab_order: i16,
    /// 纸张宽度（mm，来自 PlotSettings）；未知为 0
    #[serde(rename = "paperWidth")]
    paper_width: f64,
    /// 纸张高度（mm）；未知为 0
    #[serde(rename = "paperHeight")]
    paper_height: f64,
    flags: i16,
    #[serde(rename = "plotRotation")]
    plot_rotation: i16,
}

/// 外部参照（带 xref 标志的块记录 + 指向它的 INSERT 变换）。
#[derive(Serialize)]
struct XrefJson<'a> {
    /// 块记录名（也是参照名）
    name: &'a str,
    /// 参照文件路径（DXF 组码 1）
    path: &'a str,
    /// 参照插入点 `[x, y, z]`；没有 INSERT 时为缺省
    #[serde(rename = "insertPoint", skip_serializing_if = "Option::is_none")]
    insert_point: Option<[f64; 3]>,
    /// 参照 X/Y/Z 比例；全 1 或没有 INSERT 时不写
    #[serde(skip_serializing_if = "Option::is_none")]
    scale: Option<[f64; 3]>,
    /// 参照旋转角（弧度）；0 或没有 INSERT 时不写
    #[serde(skip_serializing_if = "Option::is_none")]
    rotation: Option<f64>,
    #[serde(skip_serializing_if = "is_false")]
    overlay: bool,
    #[serde(skip_serializing_if = "is_false")]
    unloaded: bool,
}

/// 命名编组（ACAD_GROUP 字典里的 GROUP 对象）。
#[derive(Serialize)]
struct GroupJson<'a> {
    name: &'a str,
    #[serde(skip_serializing_if = "str::is_empty")]
    description: &'a str,
    #[serde(skip_serializing_if = "is_false")]
    unselectable: bool,
    /// 成员：**顶层 `entities` 数组的下标**（0 起）。
    ///
    /// 用下标而不是 DXF 句柄：句柄在写出时会被重新分配，下标在
    /// "读入 → 写出 → 再读入"里稳定，且新建图元天然有下标。
    entities: Vec<usize>,
}

/// 图层颜色（P325）。
///
/// 同时给 `aci` 与 `rgb` 两个字段，各有各的用途：
///
///  * `aci` 是 DXF 组码 `62` 的**原始索引色**（1–255）。用户的图层颜色绝大多数
///    是索引色，原样写回才能"读进来什么样、写出去什么样"；
///  * `rgb` 是**可显示形式**（`#rrggbb`）：索引色按 ACAD 标准色表换算，真彩色
///    （组码 `420`）原样给出。UI 因此不必自己维护 256 色表、也不可能与本模块
///    的换算结果不一致。
///
/// 只有真彩色时没有 `aci`；`ByLayer` / `ByBlock` / `None`（畸形文件里偶见）
/// 不输出——它们不是"某个颜色"。
#[derive(Serialize)]
struct LayerColorJson<'a> {
    /// 图层名
    name: &'a str,
    /// ACAD 索引色（1–255）；真彩色时不写
    #[serde(skip_serializing_if = "Option::is_none")]
    aci: Option<u8>,
    /// 显示色 `#rrggbb`（小写）
    #[serde(skip_serializing_if = "Option::is_none")]
    rgb: Option<String>,
}

/// RGB → `#rrggbb`（小写十六进制）。
fn rgb_hex(r: u8, g: u8, b: u8) -> String {
    format!("#{r:02x}{g:02x}{b:02x}")
}

/// 取图层表里一个图层的颜色；不是"某个颜色"时返回 `None`。
fn layer_color_entry(layer: &Layer) -> Option<LayerColorJson<'_>> {
    match layer.color {
        Color::Index(index) => {
            // 0 是 ByBlock 的占位；真实图层色从 1 起。
            let (r, g, b) = aci_to_rgb(index)?;
            Some(LayerColorJson {
                name: layer.name.as_str(),
                aci: Some(index),
                rgb: Some(rgb_hex(r, g, b)),
            })
        }
        Color::Rgb { r, g, b } => Some(LayerColorJson {
            name: layer.name.as_str(),
            aci: None,
            rgb: Some(rgb_hex(r, g, b)),
        }),
        Color::ByLayer | Color::None | Color::ByBlock => None,
    }
}

/// 图纸的扁平表示。
#[derive(Serialize)]
struct DrawingJson<'a> {
    /// 实际解析出的格式：`dxf` 或 `dwg`
    format: &'static str,
    /// 图层名（按文件顺序，借用自解析结果）
    layers: Vec<&'a str>,
    /// 图层颜色（P325）；没有颜色的图层不出现，旧调用方忽略即可。
    #[serde(rename = "layerColors", skip_serializing_if = "Vec::is_empty")]
    layer_colors: Vec<LayerColorJson<'a>>,
    entities: Vec<EntityJson<'a>>,
    /// 二维包围盒 `[minx, miny, maxx, maxy]`；无图元时为 `null`
    bbox: Option<[f64; 4]>,
    /// 解析过程中无法处理的记录数（如实报告，不静默丢弃）
    skipped: usize,
    /// DXF `$INSUNITS`（插入单位）。0（无单位）或不写时不输出。
    #[serde(skip_serializing_if = "Option::is_none")]
    insunits: Option<i16>,
    /// 块定义（BLOCKS）。
    #[serde(skip_serializing_if = "Vec::is_empty")]
    blocks: Vec<BlockJson<'a>>,
    /// 图纸空间布局（不含 `Model`）。
    #[serde(skip_serializing_if = "Vec::is_empty")]
    layouts: Vec<LayoutJson<'a>>,
    /// 外部参照表。
    #[serde(skip_serializing_if = "Vec::is_empty")]
    xrefs: Vec<XrefJson<'a>>,
    /// 命名编组。
    #[serde(skip_serializing_if = "Vec::is_empty")]
    groups: Vec<GroupJson<'a>>,
}

/// 判断是 DWG 还是 DXF。
///
/// DWG 以 `AC10`/`AC1` 版本串开头；DXF 是文本，通常以 `0\nSECTION` 开头或含 `ACAD`。
pub fn detect_format(bytes: &[u8]) -> &'static str {
    if bytes.len() >= 6 && &bytes[0..4] == b"AC10" {
        return "dwg";
    }
    // DWG R13/R14 的版本串是 AC1012/AC1014/AC1015 等，统一以 AC1 开头
    if bytes.len() >= 6 && &bytes[0..3] == b"AC1" {
        return "dwg";
    }
    "dxf"
}

/// 布局信息（读侧内部用；名字借用自 Layout 对象）。
struct LayoutInfo<'a> {
    name: &'a str,
    tab_order: i16,
    paper_width: f64,
    paper_height: f64,
    flags: i16,
    plot_rotation: i16,
    /// 该布局背后的图纸空间块记录句柄
    block_record: Handle,
}

/// 收集所有布局，按 `tab_order` 排序（`Model` 排在最前但不进 `layouts`）。
fn collect_layouts(doc: &CadDocument) -> Vec<LayoutInfo<'_>> {
    let mut layouts: Vec<LayoutInfo<'_>> = doc
        .objects
        .values()
        .filter_map(|object| match object {
            ObjectType::Layout(layout) => Some(LayoutInfo {
                name: layout.name.as_str(),
                tab_order: layout.tab_order,
                paper_width: layout.paper_width,
                paper_height: layout.paper_height,
                flags: layout.flags,
                plot_rotation: layout.plot_rotation,
                block_record: layout.block_record,
            }),
            _ => None,
        })
        .collect();
    layouts.sort_by(|left, right| {
        let left_model = left.name.eq_ignore_ascii_case("Model");
        let right_model = right.name.eq_ignore_ascii_case("Model");
        right_model
            .cmp(&left_model)
            .then(left.tab_order.cmp(&right.tab_order))
            .then(left.name.cmp(right.name))
    });
    layouts
}

/// 核心实现（不依赖 wasm 运行时，因此可在原生环境直接测试）。
pub fn read_drawing_json(bytes: &[u8], format: &str) -> Result<String, String> {
    // 解析出的格式只可能是 dxf / dwg，所以是静态字符串（省一次分配）
    let resolved: &'static str = match format {
        "auto" | "" => detect_format(bytes),
        "dxf" => "dxf",
        "dwg" => "dwg",
        other => {
            return Err(format!("不支持的格式 {other:?}（只支持 dxf / dwg / auto）"));
        }
    };

    let doc = match resolved {
        "dwg" => {
            let mut reader = DwgReader::from_stream(Cursor::new(bytes.to_vec()));
            reader.read().map_err(|e| format!("DWG 解析失败: {e:?}"))?
        }
        "dxf" => {
            // DxfReader::from_reader 要求 'static，必须给拥有所有权的缓冲区
            let reader = DxfReader::from_reader(Cursor::new(bytes.to_vec()))
                .map_err(|e| format!("DXF 读取器初始化失败: {e:?}"))?;
            reader.read().map_err(|e| format!("DXF 解析失败: {e:?}"))?
        }
        // resolved 只可能是上面两种（非法值已在前面返回）
        _ => unreachable!("resolved 只可能是 dxf / dwg"),
    };

    let layers: Vec<&str> = doc.layers.iter().map(|layer| layer.name.as_str()).collect();
    // P325：图层颜色与图层名用同一次遍历；借用 `doc.layers`，不复制图层名。
    let layer_colors: Vec<LayerColorJson<'_>> =
        doc.layers.iter().filter_map(layer_color_entry).collect();
    let insunits = (doc.header.insertion_units != 0).then_some(doc.header.insertion_units);
    let layouts = collect_layouts(&doc);

    // 块记录名 ↔ 句柄；同时挑出 xref 块。
    let mut record_names: HashMap<Handle, &str> = HashMap::new();
    let mut xref_blocks: Vec<&BlockRecord> = Vec::new();
    for record in doc.block_records.iter() {
        record_names.insert(record.handle, record.name.as_str());
        if record.flags.is_xref || record.flags.is_xref_overlay {
            xref_blocks.push(record);
        }
    }
    let xref_names: HashSet<&str> = xref_blocks
        .iter()
        .map(|record| record.name.as_str())
        .collect();

    // 块定义 / 外部参照的图元只出现在 `blocks` / `xrefs` 里，不能混进顶层
    // `entities`（模型空间与图纸空间才是绘图层）。
    let mut block_entity_handles: HashSet<u64> = HashSet::new();
    for record in doc.block_records.iter() {
        if record.is_model_space() || record.is_paper_space() {
            continue;
        }
        for handle in &record.entity_handles {
            block_entity_handles.insert(handle.value());
        }
    }

    // 图纸空间图元的句柄 → 布局名（供图元的 `layout` 字段）。
    let mut paper_layouts: HashMap<Handle, &str> = HashMap::new();
    for layout in &layouts {
        if !layout.name.eq_ignore_ascii_case("Model") {
            paper_layouts.insert(layout.block_record, layout.name);
        }
    }
    let mut handle_layout: HashMap<u64, &str> = HashMap::new();
    for record in doc.block_records.iter() {
        let Some(name) = paper_layouts.get(&record.handle) else {
            continue;
        };
        for handle in &record.entity_handles {
            handle_layout.insert(handle.value(), name);
        }
    }

    // 外部参照的第一次 INSERT 提供插入变换。
    let mut xref_inserts: HashMap<&str, &Insert> = HashMap::new();
    for entity in doc.entities() {
        if let EntityType::Insert(insert) = entity {
            if xref_names.contains(insert.block_name.as_str()) {
                xref_inserts
                    .entry(insert.block_name.as_str())
                    .or_insert(insert);
            }
        }
    }

    let iterator = doc.entities();
    let mut entities = Vec::with_capacity(iterator.size_hint().0);
    let mut skipped = 0usize;
    let mut bbox = BBox2::new();
    // 已收录实体的句柄：用于最后兜底（不属于任何块记录的孤儿图元）
    let mut seen: HashSet<u64> = HashSet::new();

    let mut handle_index: HashMap<u64, usize> = HashMap::new();
    for entity in iterator {
        if block_entity_handles.contains(&entity.common().handle.value()) {
            continue;
        }
        let mut flat = flatten(entity);
        // 外部参照的 INSERT 由 `xrefs` 表达（含插入变换），不再重复出现在图元里。
        if flat.kind == "insert"
            && flat
                .block_name
                .is_some_and(|name| xref_names.contains(name))
        {
            continue;
        }
        // 图纸空间整体视口（id=1）是布局的纸框，不是用户视口。
        if flat.kind == "viewport" && flat.viewport_id == Some(1) {
            continue;
        }
        if flat.kind == "other" {
            skipped += 1;
        }
        // 图纸空间图元带上所属布局名；模型/块定义里的图元留空。
        if let Some(name) = handle_layout.get(&entity.common().handle.value()) {
            flat.layout = Some(*name);
        }
        include_bbox(&mut bbox, &flat);
        let handle = entity.common().handle.value();
        seen.insert(handle);
        handle_index.insert(handle, entities.len());
        entities.push(flat);
    }

    // 兜底：不属于模型空间 / 图纸空间 / 任何块定义的图元也要出现（不静默丢）。
    for entity in doc.entities() {
        let handle_value = entity.common().handle.value();
        if seen.contains(&handle_value) || block_entity_handles.contains(&handle_value) {
            continue;
        }
        let flat = flatten(entity);
        if flat.kind == "insert"
            && flat
                .block_name
                .is_some_and(|name| xref_names.contains(name))
        {
            continue;
        }
        if flat.kind == "viewport" && flat.viewport_id == Some(1) {
            continue;
        }
        if flat.kind == "other" {
            skipped += 1;
        }
        let mut flat = flat;
        if let Some(name) = handle_layout.get(&entity.common().handle.value()) {
            flat.layout = Some(*name);
        }
        include_bbox(&mut bbox, &flat);
        let handle = entity.common().handle.value();
        handle_index.insert(handle, entities.len());
        entities.push(flat);
    }

    // ── 块定义 ──────────────────────────────────────────────
    let mut blocks: Vec<BlockJson<'_>> = Vec::new();
    for record in doc.block_records.iter() {
        if record.is_model_space() || record.is_paper_space() {
            continue;
        }
        if record.flags.is_xref || record.flags.is_xref_overlay {
            continue;
        }
        let mut block_entities = Vec::new();
        for handle in &record.entity_handles {
            let Some(entity) = doc.get_entity(*handle) else {
                continue;
            };
            let flat = flatten(entity);
            if flat.kind == "other" {
                skipped += 1;
            }
            include_bbox(&mut bbox, &flat);
            block_entities.push(flat);
        }
        blocks.push(BlockJson {
            name: record.name.as_str(),
            base_point: [
                record.base_point.x,
                record.base_point.y,
                record.base_point.z,
            ],
            description: record.description.as_str(),
            anonymous: record.flags.anonymous
                || (record.name.starts_with('*')
                    && !record.is_model_space()
                    && !record.is_paper_space()),
            entities: block_entities,
        });
    }

    // ── 外部参照表 ──────────────────────────────────────────
    let mut xrefs: Vec<XrefJson<'_>> = Vec::new();
    for record in &xref_blocks {
        let insert = xref_inserts.get(record.name.as_str());
        xrefs.push(XrefJson {
            name: record.name.as_str(),
            path: record.xref_path.as_str(),
            insert_point: insert.map(|insert| {
                [
                    insert.insert_point.x,
                    insert.insert_point.y,
                    insert.insert_point.z,
                ]
            }),
            scale: insert.and_then(|insert| {
                let scale = [insert.x_scale(), insert.y_scale(), insert.z_scale()];
                (scale != [1.0, 1.0, 1.0]).then_some(scale)
            }),
            rotation: insert.and_then(|insert| (insert.rotation != 0.0).then_some(insert.rotation)),
            overlay: record.flags.is_xref_overlay,
            unloaded: record.flags.is_xref_unloaded,
        });
    }

    // ── 命名编组（ACAD_GROUP 字典：键是组名，值是 GROUP 对象）────────
    let mut groups: Vec<GroupJson<'_>> = Vec::new();
    if let Some(ObjectType::Dictionary(dictionary)) = doc
        .objects
        .get(&doc.header.acad_group_dict_handle)
        .map(|object| object)
    {
        for (name, handle) in &dictionary.entries {
            let Some(ObjectType::Group(group)) = doc.objects.get(handle) else {
                continue;
            };
            let members: Vec<usize> = group
                .entities
                .iter()
                .filter_map(|handle| handle_index.get(&handle.value()).copied())
                .collect();
            groups.push(GroupJson {
                name: name.as_str(),
                description: group.description.as_str(),
                unselectable: !group.selectable,
                entities: members,
            });
        }
    }

    let layouts_out: Vec<LayoutJson<'_>> = layouts
        .iter()
        .filter(|layout| !layout.name.eq_ignore_ascii_case("Model"))
        .map(|layout| LayoutJson {
            name: layout.name,
            tab_order: layout.tab_order,
            paper_width: layout.paper_width,
            paper_height: layout.paper_height,
            flags: layout.flags,
            plot_rotation: layout.plot_rotation,
        })
        .collect();

    let bbox = if entities.is_empty() && blocks.iter().all(|block| block.entities.is_empty()) {
        None
    } else {
        Some([bbox.min_x, bbox.min_y, bbox.max_x, bbox.max_y])
    };

    let payload = DrawingJson {
        format: resolved,
        layers,
        layer_colors,
        entities,
        bbox,
        skipped,
        insunits,
        blocks,
        layouts: layouts_out,
        xrefs,
        groups,
    };

    serde_json::to_string(&payload).map_err(|e| format!("序列化失败: {e}"))
}

fn include_bbox(bbox: &mut BBox2, flat: &EntityJson<'_>) {
    bbox.include_pairs(&flat.points, 2);
    if let Some(points3d) = &flat.points3d {
        bbox.include_pairs(points3d, 3);
    }
    if let Some(loops) = &flat.loops {
        for ring in loops {
            for point in ring {
                bbox.include_xy(point[0], point[1]);
            }
        }
    }
}

/// 二维包围盒累加器。初值取反向无穷，最后原样交给调用方（与既有行为一致）。
struct BBox2 {
    min_x: f64,
    min_y: f64,
    max_x: f64,
    max_y: f64,
}

impl BBox2 {
    fn new() -> Self {
        Self {
            min_x: f64::INFINITY,
            min_y: f64::INFINITY,
            max_x: f64::NEG_INFINITY,
            max_y: f64::NEG_INFINITY,
        }
    }

    fn include_xy(&mut self, x: f64, y: f64) {
        self.min_x = self.min_x.min(x);
        self.min_y = self.min_y.min(y);
        self.max_x = self.max_x.max(x);
        self.max_y = self.max_y.max(y);
    }

    /// 按 `stride` 分组，每组前两个分量当作 x / y。
    fn include_pairs(&mut self, values: &[f64], stride: usize) {
        for chunk in values.chunks_exact(stride) {
            self.include_xy(chunk[0], chunk[1]);
        }
    }
}

/// 把一个 DXF/DWG 实体压成扁平表示。
///
/// 原有六种（线、圆、弧、多段线、点、文字）保持 `points` 布局不变；
/// 新增 Z / 闭合 / bulge / HATCH 边界等一律是可选字段或新 kind。
/// 实在无法表示的实体仍归为 `other` 并保留原始类型名——如实报告"没处理"，
/// 而不是假装读到了。
fn flatten(entity: &EntityType) -> EntityJson<'_> {
    match entity {
        EntityType::Line(line) => EntityJson {
            kind: "line",
            raw_type: "LINE",
            layer: &line.common.layer,
            points: vec![line.start.x, line.start.y, line.end.x, line.end.y],
            points3d: Some(vec![
                line.start.x,
                line.start.y,
                line.start.z,
                line.end.x,
                line.end.y,
                line.end.z,
            ]),
            ..EntityJson::default()
        },
        EntityType::Circle(circle) => EntityJson {
            kind: "circle",
            raw_type: "CIRCLE",
            layer: &circle.common.layer,
            points: vec![circle.center.x, circle.center.y, circle.radius],
            elevation: Some(circle.center.z),
            normal: non_default_normal(circle.normal),
            ..EntityJson::default()
        },
        EntityType::Arc(arc) => EntityJson {
            kind: "arc",
            raw_type: "ARC",
            layer: &arc.common.layer,
            points: vec![
                arc.center.x,
                arc.center.y,
                arc.radius,
                arc.start_angle,
                arc.end_angle,
            ],
            elevation: Some(arc.center.z),
            normal: non_default_normal(arc.normal),
            ..EntityJson::default()
        },
        EntityType::Point(point) => EntityJson {
            kind: "point",
            raw_type: "POINT",
            layer: &point.common.layer,
            points: vec![point.location.x, point.location.y],
            points3d: Some(vec![point.location.x, point.location.y, point.location.z]),
            ..EntityJson::default()
        },
        EntityType::LwPolyline(polyline) => lwpolyline_json(polyline),
        EntityType::Text(text) => EntityJson {
            kind: "text",
            raw_type: "TEXT",
            layer: &text.common.layer,
            points: vec![text.insertion_point.x, text.insertion_point.y],
            text: Some(text.value.as_str()),
            ..EntityJson::default()
        },
        EntityType::Polyline2D(polyline) => polyline2d_json(polyline),
        EntityType::Polyline3D(polyline) => polyline3d_json(polyline),
        // 旧式 POLYLINE（DWG 或旧版本里没有细分到 2D/3D 变体时）按 3D 标志分流。
        EntityType::Polyline(polyline) => legacy_polyline_json(polyline),
        EntityType::Face3D(face) => face3d_json(face),
        EntityType::Hatch(hatch) => hatch_json(hatch),
        EntityType::Insert(insert) => insert_json(insert),
        EntityType::Viewport(viewport) => viewport_json(viewport),
        EntityType::Dimension(dimension) => dimension_json(dimension),
        other => EntityJson {
            kind: "other",
            raw_type: type_name(other),
            layer: layer_of(other),
            ..EntityJson::default()
        },
    }
}

fn insert_json(insert: &Insert) -> EntityJson<'_> {
    let scale = [insert.x_scale(), insert.y_scale(), insert.z_scale()];
    EntityJson {
        kind: "insert",
        raw_type: "INSERT",
        layer: &insert.common.layer,
        points: vec![insert.insert_point.x, insert.insert_point.y],
        points3d: Some(vec![
            insert.insert_point.x,
            insert.insert_point.y,
            insert.insert_point.z,
        ]),
        block_name: Some(insert.block_name.as_str()),
        scale: (scale != [1.0, 1.0, 1.0]).then_some(scale),
        rotation: (insert.rotation != 0.0).then_some(insert.rotation),
        attributes: attributes_json(&insert.attributes),
        ..EntityJson::default()
    }
}

fn attributes_json<'a>(attributes: &'a [AttributeEntity]) -> Option<Vec<AttributeJson<'a>>> {
    if attributes.is_empty() {
        return None;
    }
    Some(
        attributes
            .iter()
            .map(|attribute| AttributeJson {
                tag: attribute.tag.as_str(),
                value: attribute.value.as_str(),
            })
            .collect(),
    )
}

fn viewport_json(viewport: &Viewport) -> EntityJson<'_> {
    EntityJson {
        kind: "viewport",
        raw_type: "VIEWPORT",
        layer: &viewport.common.layer,
        points: vec![viewport.center.x, viewport.center.y],
        elevation: Some(viewport.center.z),
        width: Some(viewport.width),
        height: Some(viewport.height),
        view_center: Some([viewport.view_center.x, viewport.view_center.y]),
        view_height: Some(viewport.view_height),
        viewport_id: Some(viewport.id),
        locked: viewport.status.locked,
        ..EntityJson::default()
    }
}

fn dimension_json(dimension: &Dimension) -> EntityJson<'_> {
    let base = dimension.base();
    match dimension {
        Dimension::Linear(linear) => EntityJson {
            kind: "dimension",
            raw_type: "DIMENSION",
            layer: &base.common.layer,
            points3d: Some(dimension_points(
                linear.first_point,
                linear.second_point,
                linear.definition_point,
            )),
            text: (!base.text.is_empty()).then_some(base.text.as_str()),
            rotation: rot(&linear.rotation),
            ..dimension_base_json(base, "linear")
        },
        Dimension::Aligned(aligned) => EntityJson {
            kind: "dimension",
            raw_type: "DIMENSION",
            layer: &base.common.layer,
            points3d: Some(dimension_points(
                aligned.first_point,
                aligned.second_point,
                aligned.definition_point,
            )),
            text: (!base.text.is_empty()).then_some(base.text.as_str()),
            ..dimension_base_json(base, "aligned")
        },
        // 其它子类型（半径/直径/角度/坐标/弧长）暂不进入契约：
        // 如实归 `other` + `skipped`，而不是假装读到了。
        _ => EntityJson {
            kind: "other",
            raw_type: "DIMENSION",
            layer: &base.common.layer,
            ..EntityJson::default()
        },
    }
}

/// `dimension` 的共用字段。
fn dimension_base_json<'a>(
    base: &'a acadrust::entities::DimensionBase,
    kind: &'static str,
) -> EntityJson<'a> {
    EntityJson {
        dim_type: Some(kind),
        text_point: Some([
            base.text_middle_point.x,
            base.text_middle_point.y,
            base.text_middle_point.z,
        ]),
        measurement: Some(base.actual_measurement),
        style: (!base.style_name.is_empty()).then_some(base.style_name.as_str()),
        attachment: Some(attachment_code(base.attachment_point)),
        text_rotation: (base.text_rotation != 0.0).then_some(base.text_rotation),
        ..EntityJson::default()
    }
}

fn dimension_points(first: Vector3, second: Vector3, definition: Vector3) -> Vec<f64> {
    vec![
        first.x,
        first.y,
        first.z,
        second.x,
        second.y,
        second.z,
        definition.x,
        definition.y,
        definition.z,
    ]
}

fn attachment_code(attachment: acadrust::entities::AttachmentPointType) -> i16 {
    use acadrust::entities::AttachmentPointType as A;
    match attachment {
        A::TopLeft => 1,
        A::TopCenter => 2,
        A::TopRight => 3,
        A::MiddleLeft => 4,
        A::MiddleCenter => 5,
        A::MiddleRight => 6,
        A::BottomLeft => 7,
        A::BottomCenter => 8,
        A::BottomRight => 9,
    }
}

/// 读侧没有"尺寸线方向"这个字段名，但 `rotation` 与 insert 的旋转同名；
/// 这里给 `dimension` 的 `rotation` 一个不会与 `..Default` 打架的构造入口。
fn rot(rotation: &f64) -> Option<f64> {
    (*rotation != 0.0).then_some(*rotation)
}

fn lwpolyline_json(polyline: &LwPolyline) -> EntityJson<'_> {
    let count = polyline.vertices.len();
    let mut points = Vec::with_capacity(count * 2);
    let mut points3d = Vec::with_capacity(count * 3);
    let mut bulges = Vec::with_capacity(count);
    let mut has_bulge = false;
    for vertex in &polyline.vertices {
        points.push(vertex.location.x);
        points.push(vertex.location.y);
        points3d.push(vertex.location.x);
        points3d.push(vertex.location.y);
        // LWPOLYLINE 的顶点没有独立 z，整条线都在 elevation 平面上。
        points3d.push(polyline.elevation);
        bulges.push(vertex.bulge);
        has_bulge |= vertex.bulge != 0.0;
    }
    EntityJson {
        kind: "polyline",
        raw_type: "LWPOLYLINE",
        layer: &polyline.common.layer,
        points,
        points3d: Some(points3d),
        elevation: Some(polyline.elevation),
        closed: Some(polyline.is_closed),
        bulges: has_bulge.then_some(bulges),
        ..EntityJson::default()
    }
}

fn polyline2d_json(polyline: &Polyline2D) -> EntityJson<'_> {
    let count = polyline.vertices.len();
    let mut points = Vec::with_capacity(count * 2);
    let mut points3d = Vec::with_capacity(count * 3);
    for vertex in &polyline.vertices {
        points.push(vertex.location.x);
        points.push(vertex.location.y);
        points3d.push(vertex.location.x);
        points3d.push(vertex.location.y);
        // 二维多段线的顶点在 OCS 的 elevation 平面上。
        points3d.push(polyline.elevation);
    }
    EntityJson {
        kind: "polyline",
        raw_type: "POLYLINE",
        layer: &polyline.common.layer,
        points,
        points3d: Some(points3d),
        elevation: Some(polyline.elevation),
        closed: Some(polyline.flags.is_closed()),
        ..EntityJson::default()
    }
}

fn polyline3d_json(polyline: &Polyline3D) -> EntityJson<'_> {
    let mut points3d = Vec::with_capacity(polyline.vertices.len() * 3);
    for vertex in &polyline.vertices {
        points3d.push(vertex.position.x);
        points3d.push(vertex.position.y);
        points3d.push(vertex.position.z);
    }
    EntityJson {
        kind: "polyline3d",
        raw_type: "POLYLINE",
        layer: &polyline.common.layer,
        points3d: Some(points3d),
        closed: Some(polyline.flags.closed),
        ..EntityJson::default()
    }
}

fn legacy_polyline_json(polyline: &Polyline) -> EntityJson<'_> {
    let is_3d = polyline.flags.is_3d();
    let mut points = Vec::new();
    let mut points3d = Vec::with_capacity(polyline.vertices.len() * 3);
    for vertex in &polyline.vertices {
        if !is_3d {
            points.push(vertex.location.x);
            points.push(vertex.location.y);
        }
        points3d.push(vertex.location.x);
        points3d.push(vertex.location.y);
        points3d.push(vertex.location.z);
    }
    EntityJson {
        kind: if is_3d { "polyline3d" } else { "polyline" },
        raw_type: "POLYLINE",
        layer: &polyline.common.layer,
        points,
        points3d: Some(points3d),
        closed: Some(polyline.flags.is_closed()),
        ..EntityJson::default()
    }
}

fn face3d_json(face: &Face3D) -> EntityJson<'_> {
    // `corners()` 去掉重复的角点：三角形返回 3 个，四边形返回 4 个。
    let corners = face.corners();
    if corners.len() < 3 {
        // 退化面（少于 3 个不同角点）无法表示成面，如实归为 other。
        return EntityJson {
            kind: "other",
            raw_type: "3DFACE",
            layer: &face.common.layer,
            ..EntityJson::default()
        };
    }
    let mut points3d = Vec::with_capacity(corners.len() * 3);
    for corner in &corners {
        points3d.push(corner.x);
        points3d.push(corner.y);
        points3d.push(corner.z);
    }
    EntityJson {
        kind: "face3d",
        raw_type: "3DFACE",
        layer: &face.common.layer,
        points3d: Some(points3d),
        ..EntityJson::default()
    }
}

fn hatch_json(hatch: &Hatch) -> EntityJson<'_> {
    let (loops, arc_approx) = hatch_loops(hatch);
    if loops.is_empty() {
        // 拿不到任何可用边界环：保持 other + skipped，不凭空造几何。
        return EntityJson {
            kind: "other",
            raw_type: "HATCH",
            layer: &hatch.common.layer,
            ..EntityJson::default()
        };
    }
    EntityJson {
        kind: "hatch",
        raw_type: "HATCH",
        layer: &hatch.common.layer,
        loops: Some(loops),
        arc_approx,
        ..EntityJson::default()
    }
}

/// 取出 HATCH 的全部边界环（含 islands），并报告是否做过弦近似。
///
/// 每个环的 z 取 HATCH 的 elevation（边界路径都在 OCS 平面上）。
/// 无法表示的路径（例如没有拟合点的样条边界）整条跳过。
fn hatch_loops(hatch: &Hatch) -> (Vec<Vec<[f64; 3]>>, bool) {
    let mut loops = Vec::with_capacity(hatch.paths.len());
    let mut arc_approx = false;
    for path in &hatch.paths {
        let Some((ring, approx)) = boundary_ring(path) else {
            continue;
        };
        arc_approx |= approx;
        loops.push(
            ring.into_iter()
                .map(|(x, y)| [x, y, hatch.elevation])
                .collect(),
        );
    }
    (loops, arc_approx)
}

/// 一条边界路径 → 一个闭合环（首尾不重复）。
fn boundary_ring(path: &BoundaryPath) -> Option<(Vec<(f64, f64)>, bool)> {
    let mut ring: Vec<(f64, f64)> = Vec::new();
    let mut arc_approx = false;
    for edge in &path.edges {
        let (points, approx) = boundary_edge_points(edge)?;
        arc_approx |= approx;
        for point in points {
            push_distinct(&mut ring, point);
        }
    }
    if ring.len() > 1 && same_point(ring[0], *ring.last()?) {
        ring.pop();
    }
    (ring.len() >= 3).then_some((ring, arc_approx))
}

/// 一条边界边 → 折线点（含首尾端点），以及是否做了弦近似。
///
/// 弧段按 [`ARC_CHORD_STEP`] 的圆心角上限切分；椭圆按参数角切分；
/// 带 bulge 的多段线按弧展开；样条优先用拟合点（都是曲线上的点）。
fn boundary_edge_points(edge: &BoundaryEdge) -> Option<(Vec<(f64, f64)>, bool)> {
    match edge {
        BoundaryEdge::Line(line) => Some((
            vec![(line.start.x, line.start.y), (line.end.x, line.end.y)],
            false,
        )),
        BoundaryEdge::CircularArc(arc) => Some((circular_arc_points(arc), true)),
        BoundaryEdge::EllipticArc(arc) => Some((elliptic_arc_points(arc), true)),
        BoundaryEdge::Polyline(polyline) => Some(polyline_edge_points(polyline)),
        BoundaryEdge::Spline(spline) => {
            if spline.fit_points.len() < 2 {
                // 没有拟合点就无法给出曲线上的点；不拿控制多边形冒充曲线。
                return None;
            }
            Some((
                spline
                    .fit_points
                    .iter()
                    .map(|point| (point.x, point.y))
                    .collect(),
                true,
            ))
        }
    }
}

fn circular_arc_points(arc: &CircularArcEdge) -> Vec<(f64, f64)> {
    let sweep = oriented_sweep(arc.start_angle, arc.end_angle, arc.counter_clockwise);
    if !sweep.is_finite() || sweep <= 0.0 {
        return vec![(arc.center.x, arc.center.y)];
    }
    let direction = if arc.counter_clockwise { 1.0 } else { -1.0 };
    let segments = chord_segments(sweep);
    (0..=segments)
        .map(|index| {
            let angle = arc.start_angle + direction * sweep * index as f64 / segments as f64;
            (
                arc.center.x + arc.radius * angle.cos(),
                arc.center.y + arc.radius * angle.sin(),
            )
        })
        .collect()
}

fn elliptic_arc_points(arc: &EllipticArcEdge) -> Vec<(f64, f64)> {
    let sweep = oriented_sweep(arc.start_angle, arc.end_angle, arc.counter_clockwise);
    if !sweep.is_finite() || sweep <= 0.0 {
        return vec![(arc.center.x, arc.center.y)];
    }
    let major = arc.major_axis_endpoint;
    let major_length = major.length();
    if major_length <= 1e-12 {
        return vec![(arc.center.x, arc.center.y)];
    }
    let unit_major = major / major_length;
    let unit_minor = Vector2::new(-unit_major.y, unit_major.x);
    let direction = if arc.counter_clockwise { 1.0 } else { -1.0 };
    let segments = chord_segments(sweep);
    (0..=segments)
        .map(|index| {
            let parameter = arc.start_angle + direction * sweep * index as f64 / segments as f64;
            let point = arc.center
                + unit_major * (major_length * parameter.cos())
                + unit_minor * (major_length * arc.minor_axis_ratio * parameter.sin());
            (point.x, point.y)
        })
        .collect()
}

/// 带 bulge 的多段线边界。返回点序列与"是否含弧段"。
fn polyline_edge_points(polyline: &PolylineEdge) -> (Vec<(f64, f64)>, bool) {
    let count = polyline.vertices.len();
    if count == 0 {
        return (Vec::new(), false);
    }
    let segments = if polyline.is_closed {
        count
    } else {
        count.saturating_sub(1)
    };
    let mut points = Vec::new();
    let mut arc_approx = false;
    for index in 0..segments {
        let start = polyline.vertices[index];
        let end = polyline.vertices[(index + 1) % count];
        if start.z.abs() <= 1e-12 {
            push_distinct(&mut points, (start.x, start.y));
            if index + 1 == segments {
                push_distinct(&mut points, (end.x, end.y));
            }
        } else {
            arc_approx = true;
            for point in bulge_points(start.x, start.y, end.x, end.y, start.z) {
                push_distinct(&mut points, point);
            }
        }
    }
    (points, arc_approx)
}

/// 由 bulge 展开一段圆弧（bulge = tan(圆心角/4)，正值逆时针）。
fn bulge_points(ax: f64, ay: f64, bx: f64, by: f64, bulge: f64) -> Vec<(f64, f64)> {
    let (dx, dy) = (bx - ax, by - ay);
    let chord = dx.hypot(dy);
    if chord <= 1e-12 || bulge.abs() <= 1e-12 {
        return vec![(ax, ay), (bx, by)];
    }
    let theta = 4.0 * bulge.atan();
    let half = theta.abs() / 2.0;
    let radius = chord / (2.0 * half.sin());
    let sagitta = chord / 2.0 * bulge.abs();
    let normal = (-dy / chord, dx / chord);
    let offset = (radius - sagitta) * bulge.signum();
    let center_x = (ax + bx) / 2.0 + normal.0 * offset;
    let center_y = (ay + by) / 2.0 + normal.1 * offset;
    let start_angle = (ay - center_y).atan2(ax - center_x);
    let direction = if bulge > 0.0 { 1.0 } else { -1.0 };
    let segments = chord_segments(theta.abs());
    (0..=segments)
        .map(|index| {
            let angle = start_angle + direction * theta.abs() * index as f64 / segments as f64;
            (
                center_x + radius * angle.cos(),
                center_y + radius * angle.sin(),
            )
        })
        .collect()
}

/// 弧段按最大圆心角 `ARC_CHORD_STEP` 切分，至少 2 段、最多 128 段。
fn chord_segments(sweep: f64) -> usize {
    let segments = (sweep / ARC_CHORD_STEP).ceil() as i64;
    segments.clamp(2, 128) as usize
}

/// 有向扫角，返回 `[0, TAU)` 的幅值（与 acadrust 的 HATCH 采样一致）。
fn oriented_sweep(start: f64, end: f64, counter_clockwise: bool) -> f64 {
    let mut sweep = if counter_clockwise {
        end - start
    } else {
        start - end
    };
    while sweep < 0.0 {
        sweep += TAU;
    }
    while sweep >= TAU {
        sweep -= TAU;
    }
    if sweep <= 1e-12 && (end - start).abs() > 1e-12 {
        TAU
    } else {
        sweep
    }
}

fn push_distinct(points: &mut Vec<(f64, f64)>, point: (f64, f64)) {
    const EPS: f64 = 1e-9;
    if let Some(last) = points.last() {
        if (last.0 - point.0).abs() <= EPS && (last.1 - point.1).abs() <= EPS {
            return;
        }
    }
    points.push(point);
}

fn same_point(left: (f64, f64), right: (f64, f64)) -> bool {
    const EPS: f64 = 1e-9;
    (left.0 - right.0).abs() <= EPS && (left.1 - right.1).abs() <= EPS
}

/// 缺省挤出方向 `(0,0,1)` 返回 `None`（不写字段）。
fn non_default_normal(normal: Vector3) -> Option<[f64; 3]> {
    const EPS: f64 = 1e-12;
    let default = normal.x.abs() <= EPS && normal.y.abs() <= EPS && (normal.z - 1.0).abs() <= EPS;
    if default {
        None
    } else {
        Some([normal.x, normal.y, normal.z])
    }
}

/// 取实体的图层名。
fn layer_of(entity: &EntityType) -> &str {
    match entity {
        EntityType::Line(e) => &e.common.layer,
        EntityType::Circle(e) => &e.common.layer,
        EntityType::Arc(e) => &e.common.layer,
        EntityType::Point(e) => &e.common.layer,
        EntityType::LwPolyline(e) => &e.common.layer,
        EntityType::Text(e) => &e.common.layer,
        EntityType::Hatch(e) => &e.common.layer,
        EntityType::Face3D(e) => &e.common.layer,
        EntityType::Polyline(e) => &e.common.layer,
        EntityType::Polyline2D(e) => &e.common.layer,
        EntityType::Polyline3D(e) => &e.common.layer,
        EntityType::Insert(e) => &e.common.layer,
        EntityType::Viewport(e) => &e.common.layer,
        EntityType::Dimension(e) => &e.base().common.layer,
        _ => "0",
    }
}

/// 取实体的原始类型名（用于 `other` 的排查）。
fn type_name(entity: &EntityType) -> &'static str {
    match entity {
        EntityType::MText(_) => "MTEXT",
        EntityType::Ellipse(_) => "ELLIPSE",
        EntityType::Spline(_) => "SPLINE",
        EntityType::Polyline(_) => "POLYLINE",
        EntityType::Polyline2D(_) => "POLYLINE",
        EntityType::Polyline3D(_) => "POLYLINE",
        EntityType::Dimension(_) => "DIMENSION",
        EntityType::Hatch(_) => "HATCH",
        EntityType::Insert(_) => "INSERT",
        EntityType::Viewport(_) => "VIEWPORT",
        _ => "UNKNOWN",
    }
}
