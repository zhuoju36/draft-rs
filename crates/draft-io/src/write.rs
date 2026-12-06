//! 写出：扁平图元 JSON → DXF。
//!
//! 与 [`crate::read::read_drawing_json`] 严格互逆：读出什么就写回什么。
//! 读出侧新增的可选字段（`points3d` / `elevation` / `closed` / `bulges` /
//! `loops` / `insunits`，以及 P317 的 `blocks` / `layouts` / `xrefs` /
//! `groups` / `insert` / `dimension` / `viewport`）在这里被消费；缺省时按旧
//! 行为写成零值或省略。
//!
//! 支持的顶层字段见 `docs/dxf-flat-contract.md`；**未识别的图元 type 一律
//! 报错**，绝不静默丢图元。

use std::borrow::Cow;

use acadrust::document::CadDocument;
use acadrust::entities::{
    Arc, AttachmentPoint, AttachmentPointType, AttributeEntity, BoundaryEdge, BoundaryPath, Circle,
    Dimension, DimensionAligned, DimensionLinear, DrawingDirection, EntityType, Face3D, Hatch,
    Insert, Line, LwPolyline, LwVertex, MText, Point, Polyline3D, PolylineEdge, Text,
    TextHorizontalAlignment, TextVerticalAlignment, Vertex3DPolyline, Viewport,
};
use acadrust::io::dxf::DxfWriter;
use acadrust::objects::{Group, ObjectType};
use acadrust::tables::{BlockRecord, DimStyle, Layer, TextStyle};
use acadrust::types::{aci_to_rgb, Color, Handle, Vector2, Vector3};
use serde::Deserialize;

/// 写入用的块属性。
#[derive(Deserialize)]
struct InAttribute<'a> {
    #[serde(borrow)]
    tag: &'a str,
    #[serde(borrow)]
    value: &'a str,
}

/// 写入用的图元（与读出的 `EntityJson` 对齐）。
///
/// `kind` / `layer` 借用输入 JSON：解析时少 2 次分配/图元。
/// `text` 是 `Cow`：普通文字仍可零拷贝，含转义换行的 MTEXT 正文必须拥有
/// 一份——借用的 `&str` 无法反序列化带 `\n` 的 JSON 字符串。
/// 新增字段全部可选：旧的 JSON（只有 `points`）照样能写出。
#[derive(Deserialize)]
struct InEntity<'a> {
    #[serde(borrow)]
    kind: &'a str,
    #[serde(borrow)]
    layer: &'a str,
    #[serde(default)]
    points: Vec<f64>,
    #[serde(default)]
    text: Option<Cow<'a, str>>,
    /// 文字高度（图纸单位；仅 `text`）。缺省 300：与历史写出行为一致。
    #[serde(default, rename = "textHeight")]
    text_height: Option<f64>,
    /// 文字宽高比（仅 `text`）。缺省 1。
    #[serde(default, rename = "widthFactor")]
    width_factor: Option<f64>,
    /// 文字倾斜角（弧度，仅 `text`）。缺省 0。
    #[serde(default)]
    oblique: Option<f64>,
    /// 单行文字水平对齐（0–5）；缺省 0（左）。
    #[serde(default)]
    halign: Option<i16>,
    /// 单行文字垂直对齐（0–3）；缺省 0（基线）。
    #[serde(default)]
    valign: Option<i16>,
    /// 单行文字对齐点 `[x,y,z]`；缺省时非零对齐用插入点兜底。
    #[serde(default, rename = "alignmentPoint")]
    alignment_point: Option<[f64; 3]>,
    /// MTEXT 行距因子；缺省 1。
    #[serde(default, rename = "lineSpacing")]
    line_spacing: Option<f64>,
    /// MTEXT 绘制方向（1 / 3 / 5）；缺省 1（左→右）。
    #[serde(default)]
    direction: Option<i16>,
    /// 扁平 `[x,y,z,…]`；`line` / `point` / `polyline3d` / `face3d` / `insert` /
    /// `dimension` 用它保留真实 Z。
    #[serde(default)]
    points3d: Vec<f64>,
    /// 圆心 z（circle/arc）或多段线 elevation。
    #[serde(default)]
    elevation: Option<f64>,
    /// 挤出方向；缺省为单位 Z。
    #[serde(default)]
    normal: Option<[f64; 3]>,
    /// 多段线是否闭合。
    #[serde(default)]
    closed: bool,
    /// 多段线每个顶点的 bulge（长度不足时按 0 处理）。
    #[serde(default)]
    bulges: Vec<f64>,
    /// HATCH 的边界环，每环一组 `[x,y,z]`。
    #[serde(default)]
    loops: Vec<Vec<[f64; 3]>>,

    // ── P317：块 / 布局 / 标注 / 视口 ─────────────────────────
    /// 所属布局名；缺省 = 模型空间。
    #[serde(default, borrow)]
    layout: Option<&'a str>,
    #[serde(default, rename = "blockName", borrow)]
    block_name: Option<&'a str>,
    #[serde(default)]
    scale: Option<[f64; 3]>,
    #[serde(default)]
    rotation: Option<f64>,
    #[serde(default)]
    attributes: Option<Vec<InAttribute<'a>>>,
    #[serde(default, rename = "dimType")]
    dim_type: Option<&'a str>,
    #[serde(default, rename = "textPoint")]
    text_point: Option<[f64; 3]>,
    #[serde(default)]
    measurement: Option<f64>,
    #[serde(default, borrow)]
    style: Option<&'a str>,
    #[serde(default)]
    attachment: Option<i16>,
    #[serde(default, rename = "textRotation")]
    text_rotation: Option<f64>,
    #[serde(default)]
    width: Option<f64>,
    #[serde(default)]
    height: Option<f64>,
    #[serde(default, rename = "viewCenter")]
    view_center: Option<[f64; 2]>,
    #[serde(default, rename = "viewHeight")]
    view_height: Option<f64>,
    #[serde(default, rename = "viewportId")]
    viewport_id: Option<i16>,
    #[serde(default)]
    locked: bool,
}

/// 写入用的块定义。
#[derive(Deserialize)]
struct InBlock<'a> {
    #[serde(borrow)]
    name: &'a str,
    #[serde(default, rename = "basePoint")]
    base_point: Option<[f64; 3]>,
    #[serde(default, borrow)]
    description: &'a str,
    #[serde(default)]
    anonymous: bool,
    #[serde(default)]
    entities: Vec<InEntity<'a>>,
}

/// 写入用的布局。
#[derive(Deserialize)]
struct InLayout<'a> {
    #[serde(borrow)]
    name: &'a str,
    #[serde(default, rename = "tabOrder")]
    tab_order: Option<i16>,
    #[serde(default, rename = "paperWidth")]
    paper_width: Option<f64>,
    #[serde(default, rename = "paperHeight")]
    paper_height: Option<f64>,
    #[serde(default)]
    flags: Option<i16>,
    #[serde(default, rename = "plotRotation")]
    plot_rotation: Option<i16>,
}

/// 写入用的外部参照。
#[derive(Deserialize)]
struct InXref<'a> {
    #[serde(borrow)]
    name: &'a str,
    #[serde(default, borrow)]
    path: &'a str,
    #[serde(default, rename = "insertPoint")]
    insert_point: Option<[f64; 3]>,
    #[serde(default)]
    scale: Option<[f64; 3]>,
    #[serde(default)]
    rotation: Option<f64>,
    #[serde(default)]
    overlay: bool,
    #[serde(default)]
    unloaded: bool,
}

/// 写入用的编组。
#[derive(Deserialize)]
struct InGroup<'a> {
    #[serde(borrow)]
    name: &'a str,
    #[serde(default, borrow)]
    description: &'a str,
    #[serde(default)]
    unselectable: bool,
    /// 顶层 `entities` 的下标。
    #[serde(default)]
    entities: Vec<usize>,
}

/// 写入用的图层颜色（P325，与读出的 `LayerColorJson` 对齐）。
///
/// `aci` 优先：用户在 CAD 里选的是"索引色 1"这类语义，写回真彩色会把它变成
/// 一个"看起来一样但不再是索引色"的图层。只有拿到 `rgb`（自定义颜色）时才
/// 写 `420` 真彩色。
#[derive(Deserialize)]
struct InLayerColor<'a> {
    #[serde(borrow)]
    name: &'a str,
    /// ACAD 索引色（1–255）
    #[serde(default)]
    aci: Option<u8>,
    /// 显示色 `#rrggbb`
    #[serde(default, borrow)]
    rgb: Option<&'a str>,
}

/// 写入用的标注样式（与读出的 `DimStyleJson` 对齐）。
///
/// 全部参数可选：缺省字段沿用 acadrust 的新建默认值（DIMTXT/DIMASZ=2.5 等），
/// 因此旧调用方只给名字也能写出一个合法样式。
#[derive(Deserialize)]
struct InDimStyle<'a> {
    #[serde(borrow)]
    name: &'a str,
    #[serde(default, rename = "textHeight")]
    text_height: Option<f64>,
    #[serde(default, rename = "arrowSize")]
    arrow_size: Option<f64>,
    #[serde(default, rename = "extensionOffset")]
    extension_offset: Option<f64>,
    #[serde(default, rename = "extensionExtend")]
    extension_extend: Option<f64>,
    #[serde(default, rename = "dimLineGap")]
    dim_line_gap: Option<f64>,
    #[serde(default)]
    precision: Option<i16>,
    #[serde(default)]
    scale: Option<f64>,
    #[serde(default, rename = "textStyle", borrow)]
    text_style: Option<&'a str>,
    /// `#rrggbb`；DXF 只存索引色，写出时取**最接近**的 ACI（见 `nearest_aci`）。
    #[serde(default, borrow)]
    color: Option<&'a str>,
}

/// 写入用的文字样式（与读出的 `TextStyleJson` 对齐）。
///
/// 注意：DXF 的 STYLE 表没有颜色字段，所以这里**没有** color——不接受一个
/// 写不进文件的参数（免得用户改了却静默丢失）。
#[derive(Deserialize)]
struct InTextStyle<'a> {
    #[serde(borrow)]
    name: &'a str,
    #[serde(default, rename = "fontFamily", borrow)]
    font_family: Option<&'a str>,
    #[serde(default, rename = "bigFont", borrow)]
    big_font: Option<&'a str>,
    #[serde(default)]
    height: Option<f64>,
    #[serde(default, rename = "widthFactor")]
    width_factor: Option<f64>,
    /// 倾斜角（弧度）。
    #[serde(default)]
    oblique: Option<f64>,
}

/// 写入用的图纸。
#[derive(Deserialize)]
struct InDrawing<'a> {
    #[serde(default, borrow)]
    layers: Vec<&'a str>,
    #[serde(default, rename = "layerColors")]
    layer_colors: Vec<InLayerColor<'a>>,
    #[serde(borrow)]
    entities: Vec<InEntity<'a>>,
    /// `$INSUNITS`；缺省不写。
    #[serde(default)]
    insunits: Option<i16>,
    #[serde(default)]
    blocks: Vec<InBlock<'a>>,
    #[serde(default)]
    layouts: Vec<InLayout<'a>>,
    #[serde(default)]
    xrefs: Vec<InXref<'a>>,
    #[serde(default)]
    groups: Vec<InGroup<'a>>,
    /// 标注样式表；缺省时保留 CadDocument 自带的 Standard。
    #[serde(default, rename = "dimStyles")]
    dim_styles: Vec<InDimStyle<'a>>,
    /// 文字样式表；缺省时保留 CadDocument 自带的 Standard。
    #[serde(default, rename = "textStyles")]
    text_styles: Vec<InTextStyle<'a>>,
    /// 当前标注样式名；缺省 Standard。
    #[serde(default, rename = "dimStyleCurrent", borrow)]
    dim_style_current: Option<&'a str>,
    /// 当前文字样式名；缺省 Standard。
    #[serde(default, rename = "textStyleCurrent", borrow)]
    text_style_current: Option<&'a str>,
}

fn v3(x: f64, y: f64, z: f64) -> Vector3 {
    Vector3 { x, y, z }
}

/// 从 `points3d` 里取第 `index` 个点的 z；没有就退回 0。
fn point_z(entity: &InEntity<'_>, index: usize) -> f64 {
    entity.points3d.get(index * 3 + 2).copied().unwrap_or(0.0)
}

/// 取第 `index` 个三维点：优先 `points3d`，不足时用 `points` 的 xy + 0。
fn point_at(entity: &InEntity<'_>, index: usize) -> (f64, f64, f64) {
    let p = &entity.points;
    let x = entity
        .points3d
        .get(index * 3)
        .copied()
        .or_else(|| p.get(index * 2).copied())
        .unwrap_or(0.0);
    let y = entity
        .points3d
        .get(index * 3 + 1)
        .copied()
        .or_else(|| p.get(index * 2 + 1).copied())
        .unwrap_or(0.0);
    let z = entity.points3d.get(index * 3 + 2).copied().unwrap_or(0.0);
    (x, y, z)
}

/// 往图层表里补一个名字（保持输入顺序，重复不追加）。
fn push_layer<'a>(name: &'a str, names: &mut Vec<&'a str>) {
    if !names.iter().any(|existing| *existing == name) {
        names.push(name);
    }
}

/// `#rrggbb` → RGB。格式不认识就返回 `None`：不猜颜色，交给调用方决定
/// （当前调用方按"颜色无效 → 保持默认色"处理，图层本身仍然写出）。
fn parse_hex_color(text: &str) -> Option<(u8, u8, u8)> {
    let value = text.strip_prefix('#')?;
    if value.len() != 6 || !value.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    let channel = |range: std::ops::Range<usize>| {
        u8::from_str_radix(value.get(range).unwrap_or_default(), 16)
    };
    Some((
        channel(0..2).ok()?,
        channel(2..4).ok()?,
        channel(4..6).ok()?,
    ))
}

/// 把输入的图层颜色应用到已建好的图层表。
///
/// 名字找不到就跳过：图层表已经包含"图纸自带 + 图元实际用到"的全部名字，
/// 一个颜色条目指向不存在的图层说明输入本身不一致；这里不新增图层，
/// 也不静默改别的图层颜色。
fn apply_layer_colors(document: &mut CadDocument, colors: &[InLayerColor<'_>]) {
    for entry in colors {
        let Some(layer) = document.layers.get_mut(entry.name) else {
            continue;
        };
        match entry.aci {
            // 索引色优先：写回 `62`，与用户在 CAD 里选的语义一致。
            Some(index) if (1..=255).contains(&index) => layer.color = Color::Index(index),
            _ => {
                if let Some((r, g, b)) = entry.rgb.and_then(parse_hex_color) {
                    layer.color = Color::Rgb { r, g, b };
                }
            }
        }
    }
}

/// 取与 `#rrggbb` **最接近**的 ACAD 索引色（1–255）。
///
/// DXF 的 DIMSTYLE 只有 `DIMCLRD` 之类的索引色字段（真彩色不在表记录里），
/// 所以界面选的真彩色写回时会落成最接近的索引色——这是有损但**可读**的
/// 换算（见报告「限制」一节），不会静默丢掉颜色。
fn nearest_aci(text: &str) -> Option<i16> {
    let (r, g, b) = parse_hex_color(text)?;
    let mut best: Option<i16> = None;
    let mut best_distance = i32::MAX;
    for index in 1u16..=255 {
        let Some((cr, cg, cb)) = aci_to_rgb(index as u8) else {
            continue;
        };
        let dr = r as i32 - cr as i32;
        let dg = g as i32 - cg as i32;
        let db = b as i32 - cb as i32;
        let distance = dr * dr + dg * dg + db * db;
        if distance < best_distance {
            best_distance = distance;
            best = Some(index as i16);
        }
    }
    best
}

/// 把输入里的文字样式 / 标注样式写进 DXF 表，并设置当前样式。
///
/// 顺序不能反：标注样式引用文字样式的**句柄**（DIMTXSTY 组码 340），所以必须
/// 先建 STYLE 表、再建 DIMSTYLE 表。表项用 `add_or_replace`：同名（不区分
/// 大小写）覆盖而不是叠加，否则 AutoCAD 会把后一条当成重名样式。
fn apply_style_tables(document: &mut CadDocument, input: &InDrawing<'_>) -> Result<(), String> {
    // ── 文字样式（STYLE）──────────────────────────────────────
    let mut text_names: Vec<&str> = Vec::new();
    for (index, style) in input.text_styles.iter().enumerate() {
        if style.name.is_empty() {
            return Err(format!("第 {index} 个文字样式没有名字"));
        }
        if text_names
            .iter()
            .any(|name| name.eq_ignore_ascii_case(style.name))
        {
            return Err(format!(
                "文字样式名 {:?} 重复（DXF 表名不区分大小写）",
                style.name
            ));
        }
        text_names.push(style.name);
        let existing = document
            .text_styles
            .get(style.name)
            .map(|entry| entry.handle);
        let mut built = document
            .text_styles
            .get(style.name)
            .cloned()
            .unwrap_or_else(|| TextStyle::new(style.name));
        built.handle = existing.unwrap_or_else(|| document.allocate_handle());
        built.name = style.name.to_string();
        if let Some(font) = style.font_family {
            let font = font.trim();
            if !font.is_empty() {
                // 组码 3 是"主字体文件名"：SHX 与 TTF 文件都写这里。TrueType
                // 族名在 acadrust 里走 XDATA，读写两边不一致的话 AutoCAD 会
                // 只认文件名——这里统一用文件名，读回时作为字体族展示。
                built.font_file = font.to_string();
                built.true_type_font = String::new();
            }
        }
        if let Some(big_font) = style.big_font {
            built.big_font_file = big_font.trim().to_string();
        }
        if let Some(height) = style.height {
            built.height = if height.is_finite() && height > 0.0 {
                height
            } else {
                0.0
            };
        }
        if let Some(factor) = style.width_factor {
            built.width_factor = if factor.is_finite() && factor > 0.0 {
                factor
            } else {
                1.0
            };
        }
        if let Some(oblique) = style.oblique {
            built.oblique_angle = if oblique.is_finite() { oblique } else { 0.0 };
        }
        document.text_styles.add_or_replace(built);
    }

    // ── 标注样式（DIMSTYLE）─────────────────────────────────────
    let mut dim_names: Vec<&str> = Vec::new();
    for (index, style) in input.dim_styles.iter().enumerate() {
        if style.name.is_empty() {
            return Err(format!("第 {index} 个标注样式没有名字"));
        }
        if dim_names
            .iter()
            .any(|name| name.eq_ignore_ascii_case(style.name))
        {
            return Err(format!(
                "标注样式名 {:?} 重复（DXF 表名不区分大小写）",
                style.name
            ));
        }
        dim_names.push(style.name);
        let existing = document
            .dim_styles
            .get(style.name)
            .map(|entry| entry.handle);
        let mut built = document
            .dim_styles
            .get(style.name)
            .cloned()
            .unwrap_or_else(|| DimStyle::new(style.name));
        built.handle = existing.unwrap_or_else(|| document.allocate_handle());
        built.name = style.name.to_string();
        if let Some(value) = style.text_height {
            built.dimtxt = value.max(0.0);
        }
        if let Some(value) = style.arrow_size {
            built.dimasz = value.max(0.0);
        }
        if let Some(value) = style.extension_offset {
            built.dimexo = value.max(0.0);
        }
        if let Some(value) = style.extension_extend {
            built.dimexe = value.max(0.0);
        }
        if let Some(value) = style.dim_line_gap {
            built.dimgap = value.max(0.0);
        }
        if let Some(value) = style.precision {
            built.dimdec = value.clamp(0, 6);
        }
        if let Some(value) = style.scale {
            built.dimscale = if value.is_finite() && value > 0.0 {
                value
            } else {
                1.0
            };
        }
        let text_style = style.text_style.unwrap_or("Standard");
        // 悬空引用**报错**而不是偷偷换成 Standard：写进文件的 DIMTXSTY 必须
        // 指向真实存在的 STYLE（bio 层会在保存前回退并给 warning）。
        let Some(target) = document.text_styles.get(text_style) else {
            return Err(format!(
                "标注样式 {:?} 引用了不存在的文字样式 {text_style:?}：\n                 请在同一份输入的 textStyles 里声明它（调用方应回退 Standard）",
                style.name
            ));
        };
        built.dimtxsty = target.name.clone();
        built.dimtxsty_handle = target.handle;
        if let Some(color) = style.color {
            if let Some(index) = nearest_aci(color) {
                // 一条 DIMSTYLE 只有三个颜色字段：线 / 界线 / 文字。契约里
                // 只有一个 `color`，因此三个都写同一个索引色（同一语义）。
                built.dimclrd = index;
                built.dimclre = index;
                built.dimclrt = index;
            }
        }
        document.dim_styles.add_or_replace(built);
    }

    // ── 当前样式：名字必须在表里；否则报错而不是静默改回 Standard ──
    let text_current = input.text_style_current.unwrap_or("Standard");
    let text_current = match document.text_styles.get(text_current) {
        Some(style) => (style.name.clone(), style.handle),
        None => {
            return Err(format!(
                "当前文字样式 {text_current:?} 不在文字样式表里：请先声明该样式，或改用 Standard"
            ))
        }
    };
    document.header.current_text_style_name = text_current.0;
    document.header.current_text_style_handle = text_current.1;

    let dim_current = input.dim_style_current.unwrap_or("Standard");
    let dim_current = match document.dim_styles.get(dim_current) {
        Some(style) => (style.name.clone(), style.handle),
        None => {
            return Err(format!(
                "当前标注样式 {dim_current:?} 不在标注样式表里：请先声明该样式，或改用 Standard"
            ))
        }
    };
    document.header.current_dimstyle_name = dim_current.0;
    document.header.current_dimstyle_handle = dim_current.1;
    Ok(())
}

/// 校验图元引用的样式名都存在。
///
/// 调用方（bio-draft）应在写出**之前**把悬空引用回退成 Standard 并给 warning；
/// 这里仍要拒绝，否则落盘的是"指向不存在样式的标注"，重开图纸时才暴露。
fn validate_style_references(document: &CadDocument, input: &InDrawing<'_>) -> Result<(), String> {
    let check = |entity: &InEntity<'_>, where_: &str| -> Result<(), String> {
        let Some(name) = entity.style else {
            return Ok(());
        };
        if name.is_empty() {
            return Ok(());
        }
        let exists = match entity.kind {
            "dimension" => document.dim_styles.get(name).is_some(),
            // 其余 kind 的 `style` 字段不参与 DXF 表引用（例如 line 没有样式）。
            "text" | "mtext" => document.text_styles.get(name).is_some(),
            _ => return Ok(()),
        };
        if exists {
            return Ok(());
        }
        Err(format!(
            "{where_}（{}）引用了不存在的样式 {name:?}：\n             请在同一份输入的 dimStyles / textStyles 里声明它（调用方应回退 Standard）",
            entity.kind
        ))
    };
    for (index, entity) in input.entities.iter().enumerate() {
        check(entity, &format!("第 {index} 个图元"))?;
    }
    for block in &input.blocks {
        for (index, entity) in block.entities.iter().enumerate() {
            check(entity, &format!("块 {:?} 的第 {index} 个图元", block.name))?;
        }
    }
    Ok(())
}

/// 把扁平 JSON 写成 DXF（ASCII，R2000）。
///
/// 未识别的 `kind` 会**报错而不是静默丢弃**——静默丢图元比报错危险得多。
pub fn write_dxf_json(json: &str) -> Result<Vec<u8>, String> {
    let input: InDrawing = serde_json::from_str(json).map_err(|e| format!("解析输入失败: {e}"))?;

    let mut document = CadDocument::new();
    if let Some(units) = input.insunits {
        document.header.insertion_units = units;
    }

    // 图层：先用图纸自带的，再补上图元（含块定义）实际用到的
    // （防止图元引用了表里没有的层）。
    let mut layer_names: Vec<&str> = input.layers.clone();
    for entity in &input.entities {
        push_layer(entity.layer, &mut layer_names);
    }
    for block in &input.blocks {
        for entity in &block.entities {
            push_layer(entity.layer, &mut layer_names);
        }
    }
    if layer_names.is_empty() {
        layer_names.push("0");
    }
    for name in &layer_names {
        // CadDocument::new() 自带默认图层 "0"，因此用 add_or_replace 而不是 add
        document
            .layers
            .add_or_replace(Layer::new((*name).to_string()));
    }
    // P325：图层颜色在图层表建好之后再应用（add_or_replace 会重置成默认白）。
    apply_layer_colors(&mut document, &input.layer_colors);

    // 样式表（STYLE 先于 DIMSTYLE：标注样式引用文字样式句柄）+ 当前样式。
    apply_style_tables(&mut document, &input)?;
    validate_style_references(&document, &input)?;

    // ── 布局：按输入重建（默认的 Layout1 在输入没提及时移除）────────
    let declared_layouts: Vec<&str> = input.layouts.iter().map(|layout| layout.name).collect();
    if !declared_layouts.is_empty() {
        let existing: Vec<String> = document
            .objects
            .values()
            .filter_map(|object| match object {
                ObjectType::Layout(layout) => Some(layout.name.clone()),
                _ => None,
            })
            .filter(|name| !name.eq_ignore_ascii_case("Model"))
            .collect();
        for name in existing {
            if !declared_layouts
                .iter()
                .any(|declared| declared.eq_ignore_ascii_case(&name))
            {
                remove_paper_layout(&mut document, &name);
            }
        }
    }
    for (order, layout) in input.layouts.iter().enumerate() {
        let handle = match find_layout_handle(&document, layout.name) {
            Some(handle) => handle,
            // add_layout 会建出 *Paper_Space 块记录 + 整体视口（id=1）
            None => document
                .add_layout(layout.name)
                .map_err(|e| format!("创建布局 {:?} 失败: {e:?}", layout.name))?,
        };
        if let Some(ObjectType::Layout(stored)) = document.objects.get_mut(&handle) {
            stored.tab_order = layout.tab_order.unwrap_or(order as i16 + 1);
            if let Some(width) = layout.paper_width {
                stored.paper_width = width;
            }
            if let Some(height) = layout.paper_height {
                stored.paper_height = height;
            }
            if let Some(flags) = layout.flags {
                stored.flags = flags;
            }
            if let Some(rotation) = layout.plot_rotation {
                stored.plot_rotation = rotation;
            }
        }
    }

    // ── 块定义 ──────────────────────────────────────────────
    for (index, block) in input.blocks.iter().enumerate() {
        if block.name.is_empty() {
            return Err(format!("第 {index} 个块定义没有名字"));
        }
        if matches!(
            block.name.to_ascii_lowercase().as_str(),
            "*model_space" | "*paper_space"
        ) || find_block_record(&document, block.name).is_some()
        {
            return Err(format!(
                "第 {index} 个块定义名 {:?} 与系统块/已有块冲突（块名必须唯一）",
                block.name
            ));
        }
        let mut record = BlockRecord::new(block.name);
        record.handle = document.allocate_handle();
        record.block_entity_handle = document.allocate_handle();
        record.block_end_handle = document.allocate_handle();
        record.base_point = block
            .base_point
            .map(|point| v3(point[0], point[1], point[2]))
            .unwrap_or(Vector3::ZERO);
        record.description = block.description.to_string();
        record.flags.anonymous = block.anonymous;
        let record_handle = record.handle;
        document
            .block_records
            .add(record)
            .map_err(|e| format!("添加块定义 {:?} 失败: {e:?}", block.name))?;

        let mut block_viewport_id: i16 = 2;
        for (entity_index, entity) in block.entities.iter().enumerate() {
            let mut built = build_entity(entity, entity_index, &mut block_viewport_id)
                .map_err(|error| format!("块 {:?} 的{error}", block.name))?;
            built.common_mut().owner_handle = record_handle;
            document
                .add_entity(built)
                .map_err(|e| format!("添加块 {:?} 的图元失败: {e:?}", block.name))?;
        }
    }

    // ── 外部参照：xref 标志的块记录 + 可选 INSERT ─────────────────
    for (index, xref) in input.xrefs.iter().enumerate() {
        if xref.name.is_empty() {
            return Err(format!("第 {index} 个外部参照没有名字"));
        }
        if find_block_record(&document, xref.name).is_some() {
            return Err(format!(
                "第 {index} 个外部参照名 {:?} 与已有块冲突（参照名必须唯一）",
                xref.name
            ));
        }
        let mut record = BlockRecord::new(xref.name);
        record.handle = document.allocate_handle();
        record.block_entity_handle = document.allocate_handle();
        record.block_end_handle = document.allocate_handle();
        record.flags.is_xref = true;
        record.flags.is_external = true;
        record.flags.is_xref_overlay = xref.overlay;
        record.flags.is_xref_unloaded = xref.unloaded;
        record.xref_path = xref.path.to_string();
        document
            .block_records
            .add(record)
            .map_err(|e| format!("添加外部参照 {:?} 失败: {e:?}", xref.name))?;

        // 没有插入点 = 只登记参照表，不画实例（卸载状态常见）。
        if let Some(point) = xref.insert_point {
            let mut insert = Insert::new(xref.name, v3(point[0], point[1], point[2]));
            if let Some(scale) = xref.scale {
                insert.set_x_scale(scale[0]);
                insert.set_y_scale(scale[1]);
                insert.set_z_scale(scale[2]);
            }
            insert.rotation = xref.rotation.unwrap_or(0.0);
            document
                .add_entity(EntityType::Insert(insert))
                .map_err(|e| format!("添加外部参照 {:?} 的实例失败: {e:?}", xref.name))?;
        }
    }

    // ── 图元（模型空间 / 布局空间）──────────────────────────────
    let mut handles: Vec<Handle> = Vec::with_capacity(input.entities.len());
    let mut next_viewport_id: i16 = 2;
    for (index, entity) in input.entities.iter().enumerate() {
        let built = build_entity(entity, index, &mut next_viewport_id)?;
        let handle = match entity.layout {
            None => document
                .add_entity(built)
                .map_err(|e| format!("添加第 {index} 个图元失败: {e:?}"))?,
            Some(layout) => {
                if find_layout_handle(&document, layout).is_none() {
                    return Err(format!(
                        "第 {index} 个图元引用了不存在的布局 {layout:?}；\
                         请先在同一次写出的 `layouts` 里声明该布局"
                    ));
                }
                document
                    .add_entity_to_layout(built, layout)
                    .map_err(|e| format!("添加第 {index} 个图元到布局 {layout:?} 失败: {e:?}"))?
            }
        };
        handles.push(handle);
    }

    // ── 命名编组 ────────────────────────────────────────────
    for (index, group) in input.groups.iter().enumerate() {
        if group.name.is_empty() {
            return Err(format!("第 {index} 个编组没有名字"));
        }
        let members: Vec<Handle> = group
            .entities
            .iter()
            .map(|member| {
                handles.get(*member).copied().ok_or_else(|| {
                    format!(
                        "第 {index} 个编组 {:?} 的成员下标 {member} 越界：\
                         只有 {} 个顶层图元",
                        group.name,
                        handles.len()
                    )
                })
            })
            .collect::<Result<_, _>>()?;

        let mut stored = Group::new(group.name);
        stored.handle = document.allocate_handle();
        stored.owner = document.header.acad_group_dict_handle;
        stored.description = group.description.to_string();
        stored.selectable = !group.unselectable;
        stored.entities = members;
        let group_handle = stored.handle;
        document
            .objects
            .insert(group_handle, ObjectType::Group(stored));
        let group_dict = document.header.acad_group_dict_handle;
        if let Some(ObjectType::Dictionary(dictionary)) = document.objects.get_mut(&group_dict) {
            dictionary
                .entries
                .push((group.name.to_string(), group_handle));
        }
    }

    let writer = DxfWriter::new(&document);
    writer
        .write_to_vec()
        .map_err(|e| format!("写出 DXF 失败: {e:?}"))
}

/// 按名字找块记录。
fn find_block_record(document: &CadDocument, name: &str) -> Option<Handle> {
    document
        .block_records
        .iter()
        .find(|record| record.name.eq_ignore_ascii_case(name))
        .map(|record| record.handle)
}

/// 按名字找布局对象。
fn find_layout_handle(document: &CadDocument, name: &str) -> Option<Handle> {
    document
        .objects
        .iter()
        .find_map(|(handle, object)| match object {
            ObjectType::Layout(layout) if layout.name.eq_ignore_ascii_case(name) => Some(*handle),
            _ => None,
        })
}

/// 移除一个图纸空间布局（对象 + 字典项 + 背后的块记录）。
///
/// 不删 `entities` 里的图元：它们只通过块记录被写出，块记录没了就不会
/// 出现在 DXF 里（与"移除布局"的语义一致）。
fn remove_paper_layout(document: &mut CadDocument, name: &str) {
    let mut layout_handle = None;
    let mut record_handle = None;
    for (handle, object) in &document.objects {
        if let ObjectType::Layout(layout) = object {
            if layout.name.eq_ignore_ascii_case(name) {
                layout_handle = Some(*handle);
                record_handle = Some(layout.block_record);
            }
        }
    }
    let layout_dict = document.header.acad_layout_dict_handle;
    if let Some(ObjectType::Dictionary(dictionary)) = document.objects.get_mut(&layout_dict) {
        dictionary
            .entries
            .retain(|(key, _)| !key.eq_ignore_ascii_case(name));
    }
    if let Some(handle) = layout_handle {
        document.objects.remove(&handle);
    }
    if let Some(record_handle) = record_handle {
        let record_name = document
            .block_records
            .iter()
            .find(|record| record.handle == record_handle)
            .map(|record| record.name.clone());
        if let Some(record_name) = record_name {
            document.block_records.remove(&record_name);
        }
    }
}

/// 构建一个图元。`index` 只用于错误信息；`next_viewport_id` 给没编号的视口分配。
fn build_entity(
    entity: &InEntity<'_>,
    index: usize,
    next_viewport_id: &mut i16,
) -> Result<EntityType, String> {
    let p = &entity.points;
    let need = |n: usize| -> Result<(), String> {
        if p.len() < n {
            Err(format!(
                "第 {index} 个图元（{}）坐标不足：需要 {n} 个分量，实际 {}",
                entity.kind,
                p.len()
            ))
        } else {
            Ok(())
        }
    };
    let layer = entity.layer.to_string();

    let built = match entity.kind {
        "line" => {
            need(4)?;
            let mut line = Line::new();
            line.common.layer = layer;
            line.start = v3(p[0], p[1], point_z(entity, 0));
            line.end = v3(p[2], p[3], point_z(entity, 1));
            EntityType::Line(line)
        }
        "circle" => {
            need(3)?;
            let mut circle = Circle::new();
            circle.common.layer = layer;
            circle.center = v3(p[0], p[1], entity.elevation.unwrap_or(0.0));
            circle.radius = p[2];
            if let Some(normal) = entity.normal {
                circle.normal = v3(normal[0], normal[1], normal[2]);
            }
            EntityType::Circle(circle)
        }
        "arc" => {
            need(5)?;
            let mut arc = Arc::new();
            arc.common.layer = layer;
            arc.center = v3(p[0], p[1], entity.elevation.unwrap_or(0.0));
            arc.radius = p[2];
            arc.start_angle = p[3];
            arc.end_angle = p[4];
            if let Some(normal) = entity.normal {
                arc.normal = v3(normal[0], normal[1], normal[2]);
            }
            EntityType::Arc(arc)
        }
        "polyline" => {
            // 顶点优先取二维 `points`（既有契约）；没有时退回 `points3d` 的 x/y。
            let vertices: Vec<Vector2> = if p.len() >= 4 {
                (0..p.len() / 2)
                    .map(|vertex| Vector2::new(p[vertex * 2], p[vertex * 2 + 1]))
                    .collect()
            } else if entity.points3d.len() >= 6 {
                let points3d = &entity.points3d;
                (0..points3d.len() / 3)
                    .map(|point| Vector2::new(points3d[point * 3], points3d[point * 3 + 1]))
                    .collect()
            } else {
                return Err(format!(
                    "第 {index} 个图元（polyline）坐标不足：需要至少 4 个分量"
                ));
            };
            let mut polyline = LwPolyline::new();
            polyline.common.layer = layer;
            polyline.vertices = vertices
                .into_iter()
                .enumerate()
                .map(|(vertex_index, location)| {
                    let mut vertex = LwVertex::new(location);
                    vertex.bulge = entity.bulges.get(vertex_index).copied().unwrap_or(0.0);
                    vertex
                })
                .collect();
            polyline.elevation = entity.elevation.unwrap_or(0.0);
            polyline.is_closed = entity.closed;
            EntityType::LwPolyline(polyline)
        }
        "polyline3d" => {
            if entity.points3d.len() < 6 || entity.points3d.len() % 3 != 0 {
                return Err(format!(
                    "第 {index} 个图元（polyline3d）坐标不足：需要至少 6 个分量（两个三维点）"
                ));
            }
            let mut polyline = Polyline3D::new();
            polyline.common.layer = layer;
            polyline.elevation = entity.elevation.unwrap_or(0.0);
            polyline.flags.closed = entity.closed;
            let points3d = &entity.points3d;
            polyline.vertices = (0..points3d.len() / 3)
                .map(|point| {
                    Vertex3DPolyline::new(v3(
                        points3d[point * 3],
                        points3d[point * 3 + 1],
                        points3d[point * 3 + 2],
                    ))
                })
                .collect();
            EntityType::Polyline3D(polyline)
        }
        "face3d" => {
            if !matches!(entity.points3d.len(), 9 | 12) {
                return Err(format!(
                    "第 {index} 个图元（face3d）顶点数不对：需要 3 或 4 个三维点，实际 {} 个分量",
                    entity.points3d.len()
                ));
            }
            let points3d = &entity.points3d;
            let corners: Vec<Vector3> = (0..points3d.len() / 3)
                .map(|point| {
                    v3(
                        points3d[point * 3],
                        points3d[point * 3 + 1],
                        points3d[point * 3 + 2],
                    )
                })
                .collect();
            let mut face = if corners.len() == 3 {
                Face3D::triangle(corners[0], corners[1], corners[2])
            } else {
                Face3D::new(corners[0], corners[1], corners[2], corners[3])
            };
            face.common.layer = layer;
            EntityType::Face3D(face)
        }
        "hatch" => {
            if entity.loops.is_empty() {
                return Err(format!(
                    "第 {index} 个图元（hatch）没有边界环：DXF 里至少要有一个环"
                ));
            }
            let mut hatch = Hatch::new();
            hatch.common.layer = layer;
            // 边界在 OCS 平面内，z 取第一个环的第一个点。
            hatch.elevation = entity
                .loops
                .first()
                .and_then(|ring| ring.first())
                .map(|point| point[2])
                .unwrap_or(0.0);
            for (ring_index, ring) in entity.loops.iter().enumerate() {
                if ring.len() < 3 {
                    return Err(format!(
                        "第 {index} 个图元（hatch）第 {ring_index} 个边界环点数不足：需要至少 3 个点"
                    ));
                }
                let mut path = BoundaryPath::new();
                let vertices: Vec<Vector2> = ring
                    .iter()
                    .map(|point| Vector2::new(point[0], point[1]))
                    .collect();
                // 读出的环首尾不重复，写回时用 Closed 标志表达闭合。
                path.add_edge(BoundaryEdge::Polyline(PolylineEdge::new(vertices, true)));
                hatch.paths.push(path);
            }
            EntityType::Hatch(Box::new(hatch))
        }
        "point" => {
            need(2)?;
            let mut point = Point::new();
            point.common.layer = layer;
            point.location = v3(p[0], p[1], point_z(entity, 0));
            EntityType::Point(point)
        }
        "text" => {
            need(2)?;
            let mut text = Text::new();
            text.common.layer = layer;
            text.insertion_point = v3(p[0], p[1], 0.0);
            text.value = entity.text.as_deref().unwrap_or_default().to_string();
            // 高度/宽高比/倾斜/旋转/样式名都读回来了：不写回等于"改样式再存盘
            // 就把文字自身的排版丢掉"。缺省高度 300 与历史输出一致。
            text.height = match entity.text_height {
                Some(height) if height.is_finite() && height > 0.0 => height,
                _ => 300.0,
            };
            text.rotation = entity.rotation.unwrap_or(0.0);
            text.width_factor = match entity.width_factor {
                Some(factor) if factor.is_finite() && factor > 0.0 => factor,
                _ => 1.0,
            };
            text.oblique_angle = entity.oblique.unwrap_or(0.0);
            text.style = entity.style.unwrap_or("Standard").to_string();
            // 72/73 + 11/21/31：对齐方式与对齐点必须原样写回，否则"改字高再存盘"
            // 会让原本居中的文字跳到插入点上。
            text.horizontal_alignment = text_horizontal_alignment(entity.halign.unwrap_or(0));
            text.vertical_alignment = text_vertical_alignment(entity.valign.unwrap_or(0));
            // 只有非左/基线对齐才写 11/21/31：缺省对齐写它会让文件多出一个
            // AutoCAD 本来不会写的组码（110 行 DXF 里这属于噪声，不是数据）。
            let aligned = text.horizontal_alignment != TextHorizontalAlignment::Left
                || text.vertical_alignment != TextVerticalAlignment::Baseline;
            if aligned {
                text.alignment_point = Some(
                    entity
                        .alignment_point
                        .map(|point| v3(point[0], point[1], point[2]))
                        // 非缺省对齐却没有对齐点：用插入点兜底（DXF 缺 11 组码时
                        // AutoCAD 也按 10 组码解释，这里保持同一口径）。
                        .unwrap_or(text.insertion_point),
                );
            }
            EntityType::Text(text)
        }
        "mtext" => {
            need(2)?;
            let mut mtext = MText::new();
            mtext.common.layer = layer;
            mtext.insertion_point = v3(p[0], p[1], point_z(entity, 0));
            // 正文里的换行由 acadrust 写出时转成 `\P`（DXF 的段落标记）。
            mtext.value = entity.text.as_deref().unwrap_or_default().to_string();
            mtext.height = match entity.text_height {
                Some(height) if height.is_finite() && height > 0.0 => height,
                // 与 TEXT 的历史缺省一致：新建文字默认 300（图纸单位）。
                _ => 300.0,
            };
            // 没有参考宽度 = 不自动换行（DXF 缺 41 组码的真实含义）。
            mtext.rectangle_width = match entity.width {
                Some(width) if width.is_finite() && width > 0.0 => width,
                _ => 0.0,
            };
            mtext.rotation = entity.rotation.unwrap_or(0.0);
            mtext.attachment_point = mtext_attachment_point(entity.attachment.unwrap_or(1));
            mtext.style = entity.style.unwrap_or("Standard").to_string();
            mtext.line_spacing_factor = match entity.line_spacing {
                Some(factor) if factor.is_finite() && factor > 0.0 => factor,
                _ => 1.0,
            };
            mtext.drawing_direction = mtext_drawing_direction(entity.direction.unwrap_or(1));
            EntityType::MText(Box::new(mtext))
        }
        "insert" => {
            let block_name = entity.block_name.ok_or_else(|| {
                format!("第 {index} 个图元（insert）缺少 blockName：块插入必须引用一个块定义")
            })?;
            let (x, y, z) = point_at(entity, 0);
            let mut insert = Insert::new(block_name, v3(x, y, z));
            insert.common.layer = layer.clone();
            if let Some(scale) = entity.scale {
                insert.set_x_scale(scale[0]);
                insert.set_y_scale(scale[1]);
                insert.set_z_scale(scale[2]);
            }
            insert.rotation = entity.rotation.unwrap_or(0.0);
            if let Some(attributes) = &entity.attributes {
                insert.attributes = attributes
                    .iter()
                    .map(|attribute| {
                        let mut built =
                            AttributeEntity::new(attribute.tag.to_string(), attribute.value.to_string());
                        built.common.layer = layer.clone();
                        built
                    })
                    .collect();
            }
            EntityType::Insert(insert)
        }
        "dimension" => build_dimension(entity, index)?,
        "viewport" => {
            need(2)?;
            let mut viewport = Viewport::new();
            viewport.common.layer = layer;
            viewport.center = v3(p[0], p[1], entity.elevation.unwrap_or(0.0));
            viewport.width = entity.width.unwrap_or(297.0);
            viewport.height = entity.height.unwrap_or(210.0);
            if let Some(center) = entity.view_center {
                viewport.view_center = v3(center[0], center[1], 0.0);
            }
            viewport.view_height = entity.view_height.unwrap_or(viewport.height);
            viewport.id = entity.viewport_id.unwrap_or_else(|| {
                let id = *next_viewport_id;
                *next_viewport_id = next_viewport_id.saturating_add(1);
                id
            });
            viewport.status.locked = entity.locked;
            viewport.status.is_on = true;
            EntityType::Viewport(Box::new(viewport))
        }
        other => {
            return Err(format!(
                "第 {index} 个图元的类型 {other:?} 不支持写出。
                支持的图元：line/circle/arc/polyline/polyline3d/point/text/mtext/face3d/hatch/insert/dimension/viewport；
                其余图元应显式排除，而不是静默丢弃。"
            ))
        }
    };

    Ok(built)
}

/// 真实 DIMENSION 实体（至少线性 / 对齐）。
fn build_dimension(entity: &InEntity<'_>, index: usize) -> Result<EntityType, String> {
    let kind = entity
        .dim_type
        .ok_or_else(|| format!("第 {index} 个图元（dimension）缺少 dimType（linear / aligned）"))?;
    if entity.points3d.len() < 9 {
        return Err(format!(
            "第 {index} 个图元（dimension）坐标不足：需要 3 个三维点（第一/第二/尺寸线定义点），实际 {} 个分量",
            entity.points3d.len()
        ));
    }
    let first = v3(entity.points3d[0], entity.points3d[1], entity.points3d[2]);
    let second = v3(entity.points3d[3], entity.points3d[4], entity.points3d[5]);
    let definition = v3(entity.points3d[6], entity.points3d[7], entity.points3d[8]);
    let mut dimension = match kind {
        "linear" => {
            let mut linear = DimensionLinear::new(first, second);
            linear.definition_point = definition;
            linear.rotation = entity.rotation.unwrap_or(0.0);
            Dimension::Linear(linear)
        }
        "aligned" => {
            let mut aligned = DimensionAligned::new(first, second);
            aligned.definition_point = definition;
            Dimension::Aligned(aligned)
        }
        other => {
            return Err(format!(
                "第 {index} 个图元（dimension）的子类型 {other:?} 暂不支持写出：\
                 只支持 linear / aligned（其余子类型读入时归 `other` 并计入 skipped）"
            ))
        }
    };
    {
        let base = dimension.base_mut();
        base.common.layer = entity.layer.to_string();
        base.text = entity.text.as_deref().unwrap_or_default().to_string();
        base.style_name = entity.style.unwrap_or("Standard").to_string();
        if let Some(measurement) = entity.measurement {
            base.actual_measurement = measurement;
        }
        if let Some(point) = entity.text_point {
            base.text_middle_point = v3(point[0], point[1], point[2]);
        }
        if let Some(attachment) = entity.attachment {
            base.attachment_point = attachment_point(attachment);
        }
        base.text_rotation = entity.text_rotation.unwrap_or(0.0);
    }
    Ok(EntityType::Dimension(Box::new(dimension)))
}

fn attachment_point(code: i16) -> AttachmentPointType {
    match code {
        1 => AttachmentPointType::TopLeft,
        2 => AttachmentPointType::TopCenter,
        3 => AttachmentPointType::TopRight,
        4 => AttachmentPointType::MiddleLeft,
        5 => AttachmentPointType::MiddleCenter,
        6 => AttachmentPointType::MiddleRight,
        7 => AttachmentPointType::BottomLeft,
        8 => AttachmentPointType::BottomCenter,
        9 => AttachmentPointType::BottomRight,
        // 未知值按 AutoCAD 缺省（MiddleCenter），不静默改成别的语义
        _ => AttachmentPointType::MiddleCenter,
    }
}

/// 文字水平对齐（缺省 / 未知值按左对齐：与 DXF 的 0 一致）。
fn text_horizontal_alignment(code: i16) -> TextHorizontalAlignment {
    match code {
        1 => TextHorizontalAlignment::Center,
        2 => TextHorizontalAlignment::Right,
        3 => TextHorizontalAlignment::Aligned,
        4 => TextHorizontalAlignment::Middle,
        5 => TextHorizontalAlignment::Fit,
        _ => TextHorizontalAlignment::Left,
    }
}

/// 文字垂直对齐（缺省 / 未知值按基线：与 DXF 的 0 一致）。
fn text_vertical_alignment(code: i16) -> TextVerticalAlignment {
    match code {
        1 => TextVerticalAlignment::Bottom,
        2 => TextVerticalAlignment::Middle,
        3 => TextVerticalAlignment::Top,
        _ => TextVerticalAlignment::Baseline,
    }
}

/// MTEXT 附着点（1–9；未知值按左上，与 DXF 缺省一致）。
fn mtext_attachment_point(code: i16) -> AttachmentPoint {
    match code {
        2 => AttachmentPoint::TopCenter,
        3 => AttachmentPoint::TopRight,
        4 => AttachmentPoint::MiddleLeft,
        5 => AttachmentPoint::MiddleCenter,
        6 => AttachmentPoint::MiddleRight,
        7 => AttachmentPoint::BottomLeft,
        8 => AttachmentPoint::BottomCenter,
        9 => AttachmentPoint::BottomRight,
        _ => AttachmentPoint::TopLeft,
    }
}

/// MTEXT 绘制方向（1 左→右 / 3 上→下 / 5 随样式）。
fn mtext_drawing_direction(code: i16) -> DrawingDirection {
    match code {
        3 => DrawingDirection::TopToBottom,
        5 => DrawingDirection::ByStyle,
        _ => DrawingDirection::LeftToRight,
    }
}
