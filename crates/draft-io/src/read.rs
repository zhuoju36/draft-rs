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

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::f64::consts::TAU;
use std::io::Cursor;
use std::time::Instant;

use acadrust::document::CadDocument;
use acadrust::entities::{
    AttachmentPoint, AttributeEntity, BoundaryEdge, BoundaryPath, CircularArcEdge, Dimension,
    DrawingDirection, EllipticArcEdge, EntityType, Face3D, Hatch, Insert, LwPolyline, MText,
    Polyline, Polyline2D, Polyline3D, PolylineEdge, TextHorizontalAlignment, TextVerticalAlignment,
    Viewport,
};
use acadrust::io::dwg::DwgReader;
use acadrust::io::dxf::DxfReader;
use acadrust::objects::ObjectType;
use acadrust::tables::{BlockRecord, Layer};
use acadrust::types::{aci_to_rgb, Color, DxfVersion, Handle, Vector2, Vector3};
use serde::Serialize;

use crate::stream::{BlockCatalogEntry, BlockMode, DrawingSink, StreamOptions, StreamSummary};

/// 弧段按弦离散时每段的最大圆心角（10°）。
const ARC_CHORD_STEP: f64 = std::f64::consts::PI / 18.0;

/// INSERT 的块属性（ATTRIB）。
#[derive(Serialize)]
pub struct AttributeJson<'a> {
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
pub struct EntityJson<'a> {
    /// 图元句柄（仅流式 sidecar 协议输出；draft-io 的整份 JSON 不带）。
    ///
    /// 用数字而不是十六进制字符串：每个图元都格式化一次句柄，在 356 万
    /// 图元的图纸上是几百万次小分配。DWG 句柄在实践中 < 2^32，JS 的
    /// number 足够精确（> 2^53 的超大句柄不在支持范围内）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) handle: Option<u64>,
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
    /// 文字内容（`text` 的文字、`mtext` 的纯文本、`dimension` 的文字覆盖）。
    ///
    /// MTEXT 的段落标记 `\P` 在这里已转成换行（`\n`）；写出时 acadrust 会
    /// 把换行重新写回 `\P`。用 `Cow` 是因为只有 MTEXT 需要一次转换分配，
    /// 其余图元仍然直接借用解析结果（不为每个图元克隆字符串）。
    #[serde(skip_serializing_if = "Option::is_none")]
    text: Option<Cow<'a, str>>,
    /// 文字高度（图纸单位）：`text` / `mtext`（DXF 组码 40）。缺省时由渲染方决定。
    #[serde(rename = "textHeight", skip_serializing_if = "Option::is_none")]
    text_height: Option<f64>,
    /// 文字宽高比：仅 `text`（DXF 组码 41）。1 时不写。
    ///
    /// MTEXT 没有自己的宽高比（DXF 里组码 41 是参考宽度）：它的宽高比来自
    /// 文字样式，所以在 MTEXT 上这里填**样式的宽高比**（只读派生值）。
    #[serde(rename = "widthFactor", skip_serializing_if = "Option::is_none")]
    width_factor: Option<f64>,
    /// 文字倾斜角（弧度）：仅 `text`（DXF 组码 50 以度存储）。0 时不写。
    #[serde(skip_serializing_if = "Option::is_none")]
    oblique: Option<f64>,
    /// 单行文字的水平对齐（DXF 组码 72）：0 左 / 1 中 / 2 右 / 3 对齐 / 4 中间 / 5 适应。
    #[serde(skip_serializing_if = "Option::is_none")]
    halign: Option<i16>,
    /// 单行文字的垂直对齐（DXF 组码 73）：0 基线 / 1 底 / 2 中 / 3 顶。
    #[serde(skip_serializing_if = "Option::is_none")]
    valign: Option<i16>,
    /// `text` 的对齐点（DXF 组码 11/21/31，WCS）。
    ///
    /// **没有对齐点时等于插入点**：渲染方可以无条件用它当锚点，不必再判断
    /// "有没有 11 组码"。插入点仍然在 `points` 里（旧调用方口径不变）。
    #[serde(rename = "alignmentPoint", skip_serializing_if = "Option::is_none")]
    alignment_point: Option<[f64; 3]>,
    /// MTEXT 的行距因子（DXF 组码 44）。缺省 1（单倍行距）。
    #[serde(rename = "lineSpacing", skip_serializing_if = "Option::is_none")]
    line_spacing: Option<f64>,
    /// MTEXT 的绘制方向（DXF 组码 72）：1 左→右 / 3 上→下 / 5 随样式。
    #[serde(skip_serializing_if = "Option::is_none")]
    direction: Option<i16>,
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
    /// `dimension` / `text` 的样式名（标注样式 / 文字样式）。
    ///
    /// 空字符串不写：调用方按 `Standard` 处理（旧图没有样式表时也走这条路）。
    #[serde(skip_serializing_if = "Option::is_none")]
    style: Option<&'a str>,
    /// `dimension` / `mtext` 的附着点（1–9）。
    #[serde(skip_serializing_if = "Option::is_none")]
    attachment: Option<i16>,
    /// `dimension` 的文字旋转角（弧度）。0 时不写。
    #[serde(rename = "textRotation", skip_serializing_if = "Option::is_none")]
    text_rotation: Option<f64>,
    /// `viewport` 的纸面宽度 / `mtext` 的参考宽度（图纸单位）。
    ///
    /// 同一个名字两种语义按 `kind` 区分——都是"这个图元的宽度"，不另造字段。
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
pub struct BlockJson<'a> {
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
pub struct LayoutJson<'a> {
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
pub struct XrefJson<'a> {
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
pub struct GroupJson<'a> {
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

/// 命名编组（**句柄形式**，sidecar 协议用）。
///
/// 与 [`GroupJson`] 的区别只有成员表示：sidecar 的实体行本来就带 `handle`，
/// 消费方（bio）自己把 handle 映射成实体下标/id；这里不做第二份下标计算，
/// 也就不会出现"编组说第 3 个图元、实体行却是另一个"的漂移。
///
/// 只有能解析成 `ObjectType::Group` 的字典项才会走到这里；`unnamed` 来自
/// GROUP 对象自身的标志（DWG 二进制里它与字典键无关，不能事后推断）。
#[derive(Serialize)]
pub struct GroupHandlesJson<'a> {
    pub name: &'a str,
    #[serde(skip_serializing_if = "str::is_empty")]
    pub description: &'a str,
    #[serde(skip_serializing_if = "is_false")]
    pub unselectable: bool,
    /// 成员图元句柄（十进制数字）。已被本次输出过滤：截断/图层投影后不在
    /// 输出里的成员不会出现（消费方因此不会拿到悬空句柄，但组本身仍保留）。
    pub handles: Vec<u64>,
    #[serde(skip_serializing_if = "is_false")]
    pub unnamed: bool,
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
pub struct LayerColorJson<'a> {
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

/// 标注样式（DIMSTYLE 表项）的扁平表示。
///
/// 只输出绘图与界面真正用到的参数：文字高度、箭头大小、尺寸界线偏移/超出、
/// 尺寸线间距、小数位、总比例、文字样式引用与颜色。DIMSTYLE 里其余几十个
/// 字段（公差、换算单位、箭头块…）**不假装支持**：它们既没有进契约，也没有
/// 对应的界面。
#[derive(Serialize)]
pub struct DimStyleJson<'a> {
    /// 样式名
    name: &'a str,
    /// 标注文字高度（DIMTXT，图纸单位）
    #[serde(rename = "textHeight")]
    text_height: f64,
    /// 箭头大小（DIMASZ，图纸单位）
    #[serde(rename = "arrowSize")]
    arrow_size: f64,
    /// 尺寸界线相对原点的偏移（DIMEXO）
    #[serde(rename = "extensionOffset")]
    extension_offset: f64,
    /// 尺寸界线超出尺寸线的长度（DIMEXE）
    #[serde(rename = "extensionExtend")]
    extension_extend: f64,
    /// 尺寸线与文字的间隙（DIMGAP）
    #[serde(rename = "dimLineGap")]
    dim_line_gap: f64,
    /// 线性标注小数位（DIMDEC，0–6）
    precision: i16,
    /// 标注总比例（DIMSCALE）
    scale: f64,
    /// 标注文字使用的文字样式名（DIMTXSTY）
    #[serde(rename = "textStyle")]
    text_style: &'a str,
    /// 标注线/箭头/文字颜色 `#rrggbb`；`0`（ByBlock）或非法索引时不写。
    ///
    /// DXF 的 DIMSTYLE 只有索引色（DIMCLRD 组码 176）：这里按 ACAD 色表换算成
    /// 可显示色，写回时再取**最接近**的索引色（见 `write.rs`）。
    #[serde(skip_serializing_if = "Option::is_none")]
    color: Option<String>,
}

/// 文字样式（STYLE 表项）的扁平表示。
///
/// DXF 的 STYLE 表**没有颜色字段**：文字颜色只能来自图元/图层，所以这里
/// 不提供 `color`（不伪造一个写不进文件的字段）。
#[derive(Serialize)]
pub struct TextStyleJson<'a> {
    /// 样式名
    name: &'a str,
    /// 字体族：优先 TrueType 族名，没有时退回 SHX 字体文件名
    #[serde(rename = "fontFamily")]
    font_family: &'a str,
    /// 大字体文件名（中文图纸常见 `bigfont.shx`）；没有时不写
    #[serde(rename = "bigFont", skip_serializing_if = "str::is_empty")]
    big_font: &'a str,
    /// 固定文字高度（0 = 可变，由文字图元自己的高度决定）
    height: f64,
    /// 宽高比（组码 41）
    #[serde(rename = "widthFactor")]
    width_factor: f64,
    /// 倾斜角（弧度；DXF 组码 50 以度存储）
    oblique: f64,
}

/// DIMSTYLE 表 → 扁平列表。
///
/// 保证内置 `Standard` 一定在列表里：旧图（或最小 DXF）没有 DIMSTYLE 表时，
/// 契约仍给出 `Standard`，调用方不必到处判空。
fn collect_dim_styles(doc: &CadDocument) -> Vec<DimStyleJson<'_>> {
    let mut styles: Vec<DimStyleJson<'_>> = doc
        .dim_styles
        .iter()
        .map(|style| DimStyleJson {
            name: style.name.as_str(),
            text_height: style.dimtxt,
            arrow_size: style.dimasz,
            extension_offset: style.dimexo,
            extension_extend: style.dimexe,
            dim_line_gap: style.dimgap,
            // DIMDEC 在畸形文件里可能是负数/超大值：夹到契约声明的 0–6。
            precision: style.dimdec.clamp(0, 6),
            scale: if style.dimscale.is_finite() && style.dimscale > 0.0 {
                style.dimscale
            } else {
                1.0
            },
            text_style: style.dimtxsty.as_str(),
            color: dimstyle_color(style.dimclrd),
        })
        .collect();
    if !styles
        .iter()
        .any(|style| style.name.eq_ignore_ascii_case("Standard"))
    {
        styles.push(DimStyleJson {
            name: "Standard",
            text_height: 2.5,
            arrow_size: 2.5,
            extension_offset: 0.625,
            extension_extend: 1.25,
            dim_line_gap: 0.625,
            precision: 2,
            scale: 1.0,
            text_style: "Standard",
            color: None,
        });
    }
    styles
}

/// DIMCLRD 索引色 → `#rrggbb`；0（ByBlock）、负值、超出 ACAD 色表时不写。
fn dimstyle_color(index: i16) -> Option<String> {
    if !(1..=255).contains(&index) {
        return None;
    }
    let (r, g, b) = aci_to_rgb(index as u8)?;
    Some(rgb_hex(r, g, b))
}

/// STYLE 表 → 扁平列表（保证 `Standard` 存在，理由同 [`collect_dim_styles`]）。
fn collect_text_styles(doc: &CadDocument) -> Vec<TextStyleJson<'_>> {
    let mut styles: Vec<TextStyleJson<'_>> = doc
        .text_styles
        .iter()
        .map(|style| TextStyleJson {
            name: style.name.as_str(),
            font_family: text_style_font(style),
            big_font: style.big_font_file.as_str(),
            height: if style.height.is_finite() && style.height > 0.0 {
                style.height
            } else {
                0.0
            },
            width_factor: if style.width_factor.is_finite() && style.width_factor > 0.0 {
                style.width_factor
            } else {
                1.0
            },
            oblique: if style.oblique_angle.is_finite() {
                style.oblique_angle
            } else {
                0.0
            },
        })
        .collect();
    if !styles
        .iter()
        .any(|style| style.name.eq_ignore_ascii_case("Standard"))
    {
        styles.push(TextStyleJson {
            name: "Standard",
            font_family: "txt",
            big_font: "",
            height: 0.0,
            width_factor: 1.0,
            oblique: 0.0,
        });
    }
    styles
}

/// 文字样式的字体族：TrueType 族名优先，其次 SHX 文件名。
fn text_style_font(style: &acadrust::tables::TextStyle) -> &str {
    if !style.true_type_font.trim().is_empty() {
        style.true_type_font.trim()
    } else {
        style.font_file.as_str()
    }
}

/// 当前样式名：header 里写了**且表里真的有**就用（保持表里的原大小写），
/// 否则回退 `Standard`——旧图没有 `$DIMSTYLE` / `$TEXTSTYLE` 时不能返回空串。
fn resolve_current_name<'a>(declared: &'a str, available: &[&'a str]) -> &'a str {
    let declared = declared.trim();
    if !declared.is_empty() {
        if let Some(name) = available
            .iter()
            .copied()
            .find(|name| name.eq_ignore_ascii_case(declared))
        {
            return name;
        }
    }
    available
        .iter()
        .copied()
        .find(|name| name.eq_ignore_ascii_case("Standard"))
        .unwrap_or("Standard")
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
pub struct DrawingJson<'a> {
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
    /// 标注样式表（DIMSTYLE）；没有表时也有内置 `Standard`。
    #[serde(rename = "dimStyles")]
    dim_styles: Vec<DimStyleJson<'a>>,
    /// 文字样式表（STYLE）；没有表时也有内置 `Standard`。
    #[serde(rename = "textStyles")]
    text_styles: Vec<TextStyleJson<'a>>,
    /// 当前标注样式名（`$DIMSTYLE`）。
    #[serde(rename = "dimStyleCurrent")]
    dim_style_current: &'a str,
    /// 当前文字样式名（`$TEXTSTYLE`）。
    #[serde(rename = "textStyleCurrent")]
    text_style_current: &'a str,
}

/// 流式头部的计数（**文件事实**，不是本次输出条数）。
///
/// `max_entities` / `--layers` 只影响输出，不影响这里的文件总量；
/// 实际输出条数在 `done` 行与 [`StreamSummary`] 里。
#[derive(Serialize, Default, Clone, Copy)]
pub struct CountsJson {
    /// 文件里的图元总数（不含 BLOCK/ENDBLK 结构标记）
    pub entities: usize,
    /// 块定义数量（不含模型/图纸空间与 xref 块）
    pub blocks: usize,
    /// 外部参照数量
    pub xrefs: usize,
}

/// 流式头部的一个图层。
///
/// `color` 是可显示色（`#rrggbb`，索引色已按 ACAD 标准色表换算）；
/// `aci` 是原始索引色（1–255）。两者都可能缺省：`ByLayer` / `ByBlock` /
/// `None` 不是"某个颜色"。
#[derive(Serialize)]
pub struct HeaderLayerJson<'a> {
    pub name: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub aci: Option<u8>,
    /// 图层是否可见（既没关也没冻结）
    pub visible: bool,
    /// 图层是否锁定
    pub locked: bool,
}

/// 流式头部：sidecar 协议的第一行。
#[derive(Serialize)]
pub struct HeaderJson<'a> {
    /// 实际解析出的格式：`dwg` / `dxf`
    pub format: &'static str,
    /// 文件版本串（`AC1032` 等）；未知时省略
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<&'static str>,
    /// `$INSUNITS`（0 = 无单位，不输出）
    #[serde(skip_serializing_if = "Option::is_none")]
    pub units: Option<i16>,
    /// 图层（按文件顺序；`--layers` 时只含被选中的图层）
    pub layers: Vec<HeaderLayerJson<'a>>,
    pub counts: CountsJson,
    /// 标注样式表（DIMSTYLE）；旧图没有表时也有内置 `Standard`。
    ///
    /// 协议加法：sidecar 的 header 行与 `read_drawing_json` 的整份 JSON 都带它，
    /// 旧消费方忽略即可。
    #[serde(rename = "dimStyles")]
    pub dim_styles: Vec<DimStyleJson<'a>>,
    /// 文字样式表（STYLE）。
    #[serde(rename = "textStyles")]
    pub text_styles: Vec<TextStyleJson<'a>>,
    /// 当前标注样式名（`$DIMSTYLE`，缺失回退 `Standard`）。
    #[serde(rename = "dimStyleCurrent")]
    pub dim_style_current: &'a str,
    /// 当前文字样式名（`$TEXTSTYLE`，缺失回退 `Standard`）。
    #[serde(rename = "textStyleCurrent")]
    pub text_style_current: &'a str,
}

/// 流式 warning 行（截断、未知图层名等）。
#[derive(Serialize)]
pub struct WarningJson {
    /// 机器可读的类别（`truncated` / `unknown-layer`）
    pub code: &'static str,
    /// 可读说明（中文，直接给用户看）
    pub message: String,
    /// 可选的结构化补充值（如被跳过的条数）
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<u64>,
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
/// 廉价嗅探：DXF 文本 / 二进制 DXF 的前 64KB 里一定有 `SECTION`。
///
/// 只用于把"误传了别的文件"变成一句人话错误；真正的格式校验仍由 acadrust 做。
fn looks_like_dxf(bytes: &[u8]) -> bool {
    let probe = &bytes[..bytes.len().min(64 * 1024)];
    probe.windows(7).any(|window| window == b"SECTION")
}

/// 解析文件 → 文档。错误信息是给用户看的中文（sidecar 直接转 stderr）。
fn parse_document(bytes: &[u8], format: &str) -> Result<(CadDocument, &'static str), String> {
    let resolved: &'static str = match format {
        "auto" | "" => detect_format(bytes),
        "dxf" => "dxf",
        "dwg" => "dwg",
        other => {
            return Err(format!("不支持的格式 {other:?}（只支持 dxf / dwg / auto）"));
        }
    };

    // 非 CAD 文件不该报一句难懂的 DXF 解析器内部错误：先做一次廉价嗅探。
    if resolved == "dxf" && !looks_like_dxf(bytes) {
        return Err(
            "不是可识别的 CAD 文件：既没有 DWG 版本头（AC10xx），也不像 DXF 文本（找不到 SECTION）"
                .to_string(),
        );
    }

    let doc = match resolved {
        "dwg" => {
            // DwgReader 的流没有 'static 约束，直接借用字节，省一次 200MB 级拷贝。
            let mut reader = DwgReader::from_stream(Cursor::new(bytes));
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
    Ok((doc, resolved))
}

/// 核心实现：解析 + 压平 + 组装整份扁平 JSON。
///
/// 内部走 [`read_drawing_stream`] 同一条遍历（收集器实现 sink），
/// 保证 wasm 后端与原生 sidecar 的图元口径只有一份实现。
pub fn read_drawing_json(bytes: &[u8], format: &str) -> Result<String, String> {
    let (doc, resolved) = parse_document(bytes, format)?;
    let mut builder = DrawingBuilder::new(resolved);
    let summary = walk(&doc, resolved, &StreamOptions::default(), &mut builder)?;
    let payload = builder.finish(summary);
    serde_json::to_string(&payload).map_err(|e| format!("序列化失败: {e}"))
}

/// 流式读取：解析一次，逐事件交给 `sink`（sidecar 用它逐行写 NDJSON）。
///
/// `sink` 必须对**任意**文档生命周期可用（`for<'x>`）——事件里借用的
/// 图层名 / 文字内容在下一行写出后就会随解析结果一起释放。
pub fn read_drawing_stream<S>(
    bytes: &[u8],
    format: &str,
    options: &StreamOptions,
    sink: &mut S,
) -> Result<StreamSummary, String>
where
    S: for<'x> DrawingSink<'x> + ?Sized,
{
    let started = Instant::now();
    let (doc, resolved) = parse_document(bytes, format)?;
    let parse_ms = started.elapsed().as_millis();
    let mut summary = walk(&doc, resolved, options, sink)?;
    summary.parse_ms = parse_ms;
    Ok(summary)
}

/// 唯一的遍历实现：把文档按固定顺序压平成事件流。
///
/// 顺序：header → 顶层 entity* → block* → xref* → layout* → group*。
/// 带 `--layers` 时头部只列被选中的图层；带 `max_entities` 时在达到上限
/// 后停止扫描并补一条 warning（块定义不受该上限约束）。
fn walk<'a, S>(
    doc: &'a CadDocument,
    resolved: &'static str,
    options: &StreamOptions,
    sink: &mut S,
) -> Result<StreamSummary, String>
where
    S: DrawingSink<'a> + ?Sized,
{
    let layer_filter = options.layers.as_ref();
    let mut summary = StreamSummary {
        format: resolved,
        ..StreamSummary::default()
    };

    // ── 头部 ──────────────────────────────────────────────
    let file_layers: Vec<&'a str> = doc.layers.iter().map(|layer| layer.name.as_str()).collect();
    let mut header_layers: Vec<HeaderLayerJson<'a>> = Vec::new();
    for layer in doc.layers.iter() {
        if let Some(filter) = layer_filter {
            if !filter.contains(layer.name.as_str()) {
                continue;
            }
        }
        let color = layer_color_entry(layer);
        header_layers.push(HeaderLayerJson {
            name: layer.name.as_str(),
            color: color.as_ref().and_then(|entry| entry.rgb.clone()),
            aci: color.as_ref().and_then(|entry| entry.aci),
            // CAD 的"可见"：图层既没关（off）也没冻结（frozen）
            visible: !(layer.flags.off || layer.flags.frozen),
            locked: layer.flags.locked,
        });
    }
    // --layers 里写错 / 文件里没有的名字不能静默：给一条 warning。
    // 先攒着，等 header 写出去之后再发（协议要求第一行必须是 header）。
    let mut unknown_layers: Vec<&str> = layer_filter
        .map(|filter| {
            filter
                .iter()
                .map(String::as_str)
                .filter(|name| !file_layers.iter().any(|candidate| *candidate == *name))
                .collect()
        })
        .unwrap_or_default();
    unknown_layers.sort_unstable();

    let layouts = collect_layouts(doc);
    let mut block_defs: Vec<&'a BlockRecord> = Vec::new();
    let mut xref_blocks: Vec<&'a BlockRecord> = Vec::new();
    for record in doc.block_records.iter() {
        if record.flags.is_xref || record.flags.is_xref_overlay {
            xref_blocks.push(record);
        } else if !record.is_model_space() && !record.is_paper_space() {
            block_defs.push(record);
        }
    }
    let xref_names: HashSet<&str> = xref_blocks
        .iter()
        .map(|record| record.name.as_str())
        .collect();

    let total_entities = doc.entities().count();
    summary.total_entities = total_entities;
    summary.layers = header_layers.len();
    // 样式表（DIMSTYLE / STYLE）+ 当前样式：旧图没有表时也有内置 Standard。
    let dim_styles = collect_dim_styles(doc);
    let text_styles = collect_text_styles(doc);
    let dim_names: Vec<&str> = dim_styles.iter().map(|style| style.name).collect();
    let text_names: Vec<&str> = text_styles.iter().map(|style| style.name).collect();
    // MTEXT 的宽高比来自文字样式：先建一张小表，压平时顺手带上。
    let text_width_factors: HashMap<String, f64> = text_styles
        .iter()
        .map(|style| (style.name.to_ascii_lowercase(), style.width_factor))
        .collect();
    let dim_style_current = resolve_current_name(&doc.header.current_dimstyle_name, &dim_names);
    let text_style_current = resolve_current_name(&doc.header.current_text_style_name, &text_names);
    sink.header(HeaderJson {
        format: resolved,
        // 版本串由 acadrust 解析（AC1032 等）；Unknown 时不写字段
        version: (doc.version != DxfVersion::Unknown).then(|| doc.version.as_str()),
        units: (doc.header.insertion_units != 0).then_some(doc.header.insertion_units),
        layers: header_layers,
        counts: CountsJson {
            entities: total_entities,
            blocks: block_defs.len(),
            xrefs: xref_blocks.len(),
        },
        dim_styles,
        text_styles,
        dim_style_current,
        text_style_current,
    })?;

    // header 之后再发图层名警告（协议：第一行必须是 header）。
    for name in unknown_layers {
        sink.warning(WarningJson {
            code: "unknown-layer",
            message: format!("图层 {name:?} 不存在（--layers 拼错或文件里没有该图层）"),
            detail: None,
        })?;
    }

    // `--block-names` 只在 All 模式有意义（top-level / none 本来就不输出块行）。
    // 被忽略要说明，不能让用户以为"指定了却没生效"。
    let block_mode = if options.no_blocks {
        BlockMode::None
    } else {
        options.block_mode
    };
    if block_mode != BlockMode::All && options.block_names.is_some() {
        sink.warning(WarningJson {
            code: "block-names-ignored",
            message: "--block-names 在 top-level / none 模式下无效：这些模式不输出块定义；"
                .to_string()
                + "要按名加载块请用 --blocks-mode all --block-names …",
            detail: None,
        })?;
    }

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
    let mut paper_layouts: HashMap<Handle, &'a str> = HashMap::new();
    for layout in &layouts {
        if !layout.name.eq_ignore_ascii_case("Model") {
            paper_layouts.insert(layout.block_record, layout.name);
        }
    }
    let mut handle_layout: HashMap<u64, &'a str> = HashMap::new();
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

    // 命名编组：只有文件里真的存在 ACAD_GROUP 字典时才收集成员映射，
    // 避免给 356 万图元的普通图纸白建一张索引表（没有编组的图零开销）。
    let group_entries: Vec<(&'a str, Handle)> = if options.no_groups {
        Vec::new()
    } else {
        match doc.objects.get(&doc.header.acad_group_dict_handle) {
            Some(ObjectType::Dictionary(dictionary)) => dictionary
                .entries
                .iter()
                .map(|(name, handle)| (name.as_str(), *handle))
                .collect(),
            _ => Vec::new(),
        }
    };
    let want_groups = !group_entries.is_empty();
    // 下标形式的编组（wasm / read_drawing_json）需要句柄→顶层下标表。
    let need_index = want_groups && !options.group_handles;
    // 句柄形式的编组（sidecar）需要"本次真的输出了哪些顶层图元"的句柄集合：
    // 截断 / 图层投影后不在输出里的成员不能出现在编组里（避免悬空句柄）。
    let mut emitted_handles: HashSet<u64> = HashSet::new();

    // ── 顶层图元 ──────────────────────────────────────────
    let mut bbox = BBox2::new();
    let mut top_entities = 0usize;
    let mut truncated = false;
    // 已收录实体的句柄：用于最后兜底（不属于任何块记录的孤儿图元）
    let mut seen: HashSet<u64> = HashSet::new();
    // 编组成员是"顶层 entries 的下标"；只有下标模式且真的有编组时才建表。
    let mut handle_index: HashMap<u64, usize> = HashMap::new();

    'entities: for entity in doc.entities() {
        let handle = entity.common().handle.value();
        if block_entity_handles.contains(&handle) {
            continue;
        }
        let mut flat = flatten(entity, &text_width_factors);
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
        // 顶层候选（含后面被图层过滤掉的）都算"见过"，兜底扫描不会重复输出。
        seen.insert(handle);
        if let Some(filter) = layer_filter {
            if !filter.contains(flat.layer) {
                continue;
            }
        }
        if options
            .max_entities
            .is_some_and(|limit| top_entities >= limit)
        {
            truncated = true;
            break 'entities;
        }
        if flat.kind == "other" {
            summary.skipped += 1;
        }
        // 图纸空间图元带上所属布局名；模型 / 块定义里的图元留空。
        if let Some(name) = handle_layout.get(&handle) {
            flat.layout = Some(*name);
        }
        if options.include_handles {
            flat.handle = Some(handle);
        }
        include_bbox(&mut bbox, &flat);
        if want_groups && options.group_handles {
            emitted_handles.insert(handle);
        }
        if need_index {
            handle_index.insert(handle, top_entities);
        }
        top_entities += 1;
        sink.entity(flat)?;
    }

    // 兜底：不属于模型空间 / 图纸空间 / 任何块定义的图元也要出现（不静默丢）。
    // 截断模式下不再扫尾——再扫就是输出上限之外的东西了。
    if !truncated {
        for entity in doc.entities() {
            let handle = entity.common().handle.value();
            if seen.contains(&handle) || block_entity_handles.contains(&handle) {
                continue;
            }
            let mut flat = flatten(entity, &text_width_factors);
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
            if let Some(filter) = layer_filter {
                if !filter.contains(flat.layer) {
                    continue;
                }
            }
            // 兜底扫描同样受 `--max-entities` 约束
            if options
                .max_entities
                .is_some_and(|limit| top_entities >= limit)
            {
                truncated = true;
                break;
            }
            if flat.kind == "other" {
                summary.skipped += 1;
            }
            if let Some(name) = handle_layout.get(&handle) {
                flat.layout = Some(*name);
            }
            if options.include_handles {
                flat.handle = Some(handle);
            }
            include_bbox(&mut bbox, &flat);
            if want_groups && options.group_handles {
                emitted_handles.insert(handle);
            }
            if need_index {
                handle_index.insert(handle, top_entities);
            }
            top_entities += 1;
            sink.entity(flat)?;
        }
    }

    // ── 块定义 ────────────────────────────────────────────
    //
    // `BlockMode::All` 的 `--max-entities` 预算**同时约束块内图元**（真实图纸
    // 里 3.56M 图元有 3.54M 在块定义里，只数顶层等于没截断）。块按**整块**
    // 输出：装不下的块整块丢弃，不产出"看起来正常但少了图元"的半块。
    //
    // 2D-B 的 `TopLevel` / `None` 不输出块内图元，预算只算顶层——这是大图
    // 首屏能秒开的原因；块定义按需用 `--block-names` 单独拉取。
    // 块名清单（sidecar 的 `done.blockNames`）：名字 / 图元数 / 是否被引用。
    // `referenced` 需要扫一遍所有 INSERT（顶层 + 块内嵌套），只在需要清单时做。
    let mut block_referenced: HashSet<String> = HashSet::new();
    if options.collect_block_catalog {
        for entity in doc.entities() {
            if let EntityType::Insert(insert) = entity {
                if !insert.block_name.is_empty() {
                    block_referenced.insert(insert.block_name.to_lowercase());
                }
            }
        }
    }
    let mut block_catalog: Vec<BlockCatalogEntry> = Vec::new();
    let mut catalog_index: HashMap<String, usize> = HashMap::new();
    let mut block_total_entities = 0usize;
    for record in &block_defs {
        block_total_entities += record.entity_handles.len();
        if !options.collect_block_catalog {
            continue;
        }
        let key = record.name.to_lowercase();
        catalog_index.insert(key.clone(), block_catalog.len());
        block_catalog.push(BlockCatalogEntry {
            name: record.name.clone(),
            entity_count: record.entity_handles.len(),
            referenced: block_referenced.contains(&key),
            emitted: false,
        });
    }

    let mut block_entity_total = 0usize;
    if block_mode == BlockMode::All && !truncated {
        'blocks: for record in &block_defs {
            // `--block-names`：只输出指定块定义（大小写不敏感）。
            let selected = options.block_names.as_ref().map_or(true, |names| {
                block_name_selected(names, record.name.as_str())
            });
            if !selected {
                continue;
            }
            let mut block_entities = Vec::new();
            let mut pending_skipped = 0usize;
            let mut block_too_big = false;
            for handle in &record.entity_handles {
                let Some(entity) = doc.get_entity(*handle) else {
                    continue;
                };
                let mut flat = flatten(entity, &text_width_factors);
                if let Some(filter) = layer_filter {
                    if !filter.contains(flat.layer) {
                        continue;
                    }
                }
                if let Some(limit) = options.max_entities {
                    if top_entities + block_entity_total + block_entities.len() >= limit {
                        block_too_big = true;
                        break;
                    }
                }
                if flat.kind == "other" {
                    pending_skipped += 1;
                }
                if options.include_handles {
                    flat.handle = Some(handle.value());
                }
                include_bbox(&mut bbox, &flat);
                block_entities.push(flat);
            }
            if block_too_big {
                truncated = true;
                break 'blocks;
            }
            // 只有真的输出这个块，才把它计入 skipped / bbox / 清单统计
            summary.skipped += pending_skipped;
            block_entity_total += block_entities.len();
            summary.blocks += 1;
            if let Some(index) = catalog_index.get(&record.name.to_lowercase()) {
                block_catalog[*index].emitted = true;
            }
            sink.block(BlockJson {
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
            })?;
        }
    }
    summary.block_entities_skipped = block_total_entities.saturating_sub(block_entity_total);
    summary.block_catalog = block_catalog;

    // 截断警告：等块也走完再发（截断可能发生在块里，而不是顶层）。
    if truncated {
        let limit = options.max_entities.unwrap_or(0);
        let emitted = top_entities + block_entity_total;
        let remaining = total_entities.saturating_sub(emitted);
        let budget_note = if block_mode == BlockMode::All {
            "（顶层 + 块内图元共享预算）"
        } else {
            "（块内图元不参与该上限，未展开）"
        };
        sink.warning(WarningJson {
            code: "truncated",
            message: format!(
                "已达到 --max-entities {limit} 上限{budget_note}，其余图元未输出（文件共 {total_entities} 个图元）"
            ),
            detail: Some(remaining as u64),
        })?;
    }

    // ── 外部参照表（只元数据，不解析嵌套文件）────────────────
    for record in &xref_blocks {
        let insert = xref_inserts.get(record.name.as_str());
        summary.xrefs += 1;
        sink.xref(XrefJson {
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
        })?;
    }

    // ── 图纸空间布局（`Model` 不进列表）────────────────────
    if !options.no_layouts {
        for layout in &layouts {
            if layout.name.eq_ignore_ascii_case("Model") {
                continue;
            }
            summary.layouts += 1;
            sink.layout(LayoutJson {
                name: layout.name,
                tab_order: layout.tab_order,
                paper_width: layout.paper_width,
                paper_height: layout.paper_height,
                flags: layout.flags,
                plot_rotation: layout.plot_rotation,
            })?;
        }
    }

    // ── 命名编组（ACAD_GROUP 字典：键是组名，值是 GROUP 对象）────
    //
    // 只有能解析成 GROUP 对象的字典项才输出（坏项跳过、不伪造）。
    // 成员分两种口径：sidecar 用句柄（消费方自己映射），wasm 用顶层下标。
    for (name, handle) in &group_entries {
        let Some(ObjectType::Group(group)) = doc.objects.get(handle) else {
            continue;
        };
        if options.group_handles {
            let handles: Vec<u64> = group
                .entities
                .iter()
                .map(|entity| entity.value())
                .filter(|value| emitted_handles.contains(value))
                .collect();
            summary.groups += 1;
            sink.group_handles(GroupHandlesJson {
                name,
                description: group.description.as_str(),
                unselectable: !group.selectable,
                handles,
                unnamed: group.unnamed,
            })?;
            continue;
        }
        let members: Vec<usize> = group
            .entities
            .iter()
            .filter_map(|entity| handle_index.get(&entity.value()).copied())
            .collect();
        summary.groups += 1;
        sink.group(GroupJson {
            name,
            description: group.description.as_str(),
            unselectable: !group.selectable,
            entities: members,
        })?;
    }

    summary.bbox = if top_entities == 0 && block_entity_total == 0 {
        None
    } else {
        Some([bbox.min_x, bbox.min_y, bbox.max_x, bbox.max_y])
    };
    summary.entities = top_entities;
    summary.block_entities = block_entity_total;
    summary.truncated = truncated;
    Ok(summary)
}

/// `--block-names` 的匹配：DXF 块名不区分大小写。
///
/// 调用方可以传原始大小写；集合里通常存小写。两边都按 ASCII 忽略大小写比较。
fn block_name_selected(names: &HashSet<String>, name: &str) -> bool {
    names.contains(name)
        || names
            .iter()
            .any(|candidate| candidate.eq_ignore_ascii_case(name))
}

/// `read_drawing_json` 的收集器：把流事件攒回原来的整份 JSON 结构。
struct DrawingBuilder<'a> {
    format: &'static str,
    layers: Vec<&'a str>,
    layer_colors: Vec<LayerColorJson<'a>>,
    entities: Vec<EntityJson<'a>>,
    blocks: Vec<BlockJson<'a>>,
    layouts: Vec<LayoutJson<'a>>,
    xrefs: Vec<XrefJson<'a>>,
    groups: Vec<GroupJson<'a>>,
    insunits: Option<i16>,
    dim_styles: Vec<DimStyleJson<'a>>,
    text_styles: Vec<TextStyleJson<'a>>,
    /// 当前样式名借用自头部（解析结果生命周期 `'a`）。
    dim_style_current: &'a str,
    text_style_current: &'a str,
}

impl<'a> DrawingBuilder<'a> {
    fn new(format: &'static str) -> Self {
        Self {
            format,
            layers: Vec::new(),
            layer_colors: Vec::new(),
            entities: Vec::new(),
            blocks: Vec::new(),
            layouts: Vec::new(),
            xrefs: Vec::new(),
            groups: Vec::new(),
            insunits: None,
            dim_styles: Vec::new(),
            text_styles: Vec::new(),
            dim_style_current: "Standard",
            text_style_current: "Standard",
        }
    }

    fn finish(self, summary: StreamSummary) -> DrawingJson<'a> {
        DrawingJson {
            format: self.format,
            layers: self.layers,
            layer_colors: self.layer_colors,
            entities: self.entities,
            bbox: summary.bbox,
            skipped: summary.skipped,
            insunits: self.insunits,
            blocks: self.blocks,
            layouts: self.layouts,
            xrefs: self.xrefs,
            groups: self.groups,
            dim_styles: self.dim_styles,
            text_styles: self.text_styles,
            dim_style_current: self.dim_style_current,
            text_style_current: self.text_style_current,
        }
    }
}

impl<'a> DrawingSink<'a> for DrawingBuilder<'a> {
    fn header(&mut self, header: HeaderJson<'a>) -> Result<(), String> {
        self.insunits = header.units;
        self.dim_styles = header.dim_styles;
        self.text_styles = header.text_styles;
        self.dim_style_current = header.dim_style_current;
        self.text_style_current = header.text_style_current;
        for layer in header.layers {
            self.layers.push(layer.name);
            // 头部只给了颜色；能进 layerColors 的口径与 layer_color_entry 一致：
            // 有 rgb 才算"某个颜色"（索引色已在头部换算成 rgb）。
            if let Some(rgb) = layer.color {
                self.layer_colors.push(LayerColorJson {
                    name: layer.name,
                    aci: layer.aci,
                    rgb: Some(rgb),
                });
            }
        }
        Ok(())
    }

    fn entity(&mut self, entity: EntityJson<'a>) -> Result<(), String> {
        self.entities.push(entity);
        Ok(())
    }

    fn block(&mut self, block: BlockJson<'a>) -> Result<(), String> {
        self.blocks.push(block);
        Ok(())
    }

    fn xref(&mut self, xref: XrefJson<'a>) -> Result<(), String> {
        self.xrefs.push(xref);
        Ok(())
    }

    fn layout(&mut self, layout: LayoutJson<'a>) -> Result<(), String> {
        self.layouts.push(layout);
        Ok(())
    }

    fn group(&mut self, group: GroupJson<'a>) -> Result<(), String> {
        self.groups.push(group);
        Ok(())
    }

    fn warning(&mut self, _warning: WarningJson) -> Result<(), String> {
        // read_drawing_json 不做投影（没有 max_entities / --layers），
        // 这里不会收到 warning；真收到也忽略，整份 JSON 没有 warning 通道。
        Ok(())
    }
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
///
/// `text_width_factors` 是样式名（小写）→ 宽高比：MTEXT 没有自己的宽高比，
/// 渲染要用文字样式的那一个，读侧顺手带上，客户端就不必再查一遍表。
fn flatten<'a>(
    entity: &'a EntityType,
    text_width_factors: &HashMap<String, f64>,
) -> EntityJson<'a> {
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
        EntityType::Text(text) => {
            // 有 11 组码用 11，没有就退回插入点：下游可以无条件把
            // `alignmentPoint` 当锚点，不必重复"有没有对齐点"的判断。
            let alignment = text.alignment_point.unwrap_or(text.insertion_point);
            EntityJson {
                kind: "text",
                raw_type: "TEXT",
                layer: &text.common.layer,
                points: vec![text.insertion_point.x, text.insertion_point.y],
                text: Some(Cow::Borrowed(text.value.as_str())),
                // 文字的高度/宽高比/倾斜/样式名都是文件里的真实数据：以前没读，
                // 于是"改样式再存盘"会把文字自己的高度与字体丢掉。
                text_height: (text.height > 0.0 && text.height.is_finite()).then_some(text.height),
                width_factor: (text.width_factor.is_finite()
                    && (text.width_factor - 1.0).abs() > f64::EPSILON)
                    .then_some(text.width_factor),
                oblique: (text.oblique_angle.is_finite() && text.oblique_angle != 0.0)
                    .then_some(text.oblique_angle),
                rotation: (text.rotation.is_finite() && text.rotation != 0.0)
                    .then_some(text.rotation),
                style: (!text.style.is_empty()).then_some(text.style.as_str()),
                // 72/73 + 11/21/31：实际对齐方式与对齐点。缺了它们，渲染方只能
                // 把所有文字按"左/基线"画在插入点上，中文图纸的对齐会整体偏。
                halign: Some(text_horizontal_code(text.horizontal_alignment)),
                valign: Some(text_vertical_code(text.vertical_alignment)),
                alignment_point: Some([alignment.x, alignment.y, alignment.z]),
                ..EntityJson::default()
            }
        }
        EntityType::MText(mtext) => mtext_json(mtext, text_width_factors),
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
            text: (!base.text.is_empty()).then_some(Cow::Borrowed(base.text.as_str())),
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
            text: (!base.text.is_empty()).then_some(Cow::Borrowed(base.text.as_str())),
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

/// MTEXT → 扁平图元（新 kind `mtext`）。
///
/// 以前 MTEXT 落进 `other`：多行文字在客户端根本不显示，保存一张图纸后
/// 注释会整块消失。这里把它展开成与 `text` 同构的单条图元——
/// 位置仍在 `points`（插入点/附着点），文本是**纯文本**：
/// 段落标记 `\P` 已换成换行，客户端按行排版即可。
fn mtext_json<'a>(mtext: &'a MText, text_width_factors: &HashMap<String, f64>) -> EntityJson<'a> {
    EntityJson {
        kind: "mtext",
        raw_type: "MTEXT",
        layer: &mtext.common.layer,
        points: vec![mtext.insertion_point.x, mtext.insertion_point.y],
        text: Some(Cow::Owned(mtext_plain_text(&mtext.value))),
        // 高度/参考宽度/旋转/附着/行距/方向都是排版必需的事实，不能省。
        text_height: (mtext.height > 0.0 && mtext.height.is_finite()).then_some(mtext.height),
        width: (mtext.rectangle_width > 0.0 && mtext.rectangle_width.is_finite())
            .then_some(mtext.rectangle_width),
        rotation: (mtext.rotation.is_finite() && mtext.rotation != 0.0).then_some(mtext.rotation),
        attachment: Some(mtext_attachment_code(mtext.attachment_point)),
        style: (!mtext.style.is_empty()).then_some(mtext.style.as_str()),
        line_spacing: (mtext.line_spacing_factor.is_finite()
            && (mtext.line_spacing_factor - 1.0).abs() > f64::EPSILON)
            .then_some(mtext.line_spacing_factor),
        direction: Some(drawing_direction_code(mtext.drawing_direction)),
        // MTEXT 的宽高比来自文字样式（DXF 没有逐图元的宽高比）。
        width_factor: style_width_factor(mtext.style.as_str(), text_width_factors),
        ..EntityJson::default()
    }
}

/// 文字样式的宽高比；缺样式 / 等于 1 / 非法时返回 `None`（不写字段）。
fn style_width_factor(name: &str, factors: &HashMap<String, f64>) -> Option<f64> {
    let factor = *factors.get(&name.to_ascii_lowercase())?;
    (factor > 0.0 && factor.is_finite() && (factor - 1.0).abs() > f64::EPSILON).then_some(factor)
}

/// MTEXT 的段落标记 `\P`（以及小写 `\p`）→ 换行。
///
/// 只转段落标记，不解析 `\f` / `\H` 等格式码：把控制码当正文显示是错的，
/// 但"猜格式"更错——这里只保证"能看到换行/空行"，格式留给后续版本。
fn mtext_plain_text(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut chars = value.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            if matches!(chars.peek(), Some('P') | Some('p')) {
                chars.next();
                out.push('\n');
                continue;
            }
        }
        out.push(ch);
    }
    out
}

/// MTEXT 附着点（1–9）。
fn mtext_attachment_code(attachment: AttachmentPoint) -> i16 {
    match attachment {
        AttachmentPoint::TopLeft => 1,
        AttachmentPoint::TopCenter => 2,
        AttachmentPoint::TopRight => 3,
        AttachmentPoint::MiddleLeft => 4,
        AttachmentPoint::MiddleCenter => 5,
        AttachmentPoint::MiddleRight => 6,
        AttachmentPoint::BottomLeft => 7,
        AttachmentPoint::BottomCenter => 8,
        AttachmentPoint::BottomRight => 9,
    }
}

/// MTEXT 绘制方向（DXF 组码 72）。
fn drawing_direction_code(direction: DrawingDirection) -> i16 {
    match direction {
        DrawingDirection::LeftToRight => 1,
        DrawingDirection::TopToBottom => 3,
        DrawingDirection::ByStyle => 5,
    }
}

/// TEXT 水平对齐（DXF 组码 72）。
fn text_horizontal_code(alignment: TextHorizontalAlignment) -> i16 {
    match alignment {
        TextHorizontalAlignment::Left => 0,
        TextHorizontalAlignment::Center => 1,
        TextHorizontalAlignment::Right => 2,
        TextHorizontalAlignment::Aligned => 3,
        TextHorizontalAlignment::Middle => 4,
        TextHorizontalAlignment::Fit => 5,
    }
}

/// TEXT 垂直对齐（DXF 组码 73）。
fn text_vertical_code(alignment: TextVerticalAlignment) -> i16 {
    match alignment {
        TextVerticalAlignment::Baseline => 0,
        TextVerticalAlignment::Bottom => 1,
        TextVerticalAlignment::Middle => 2,
        TextVerticalAlignment::Top => 3,
    }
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
        EntityType::MText(e) => &e.common.layer,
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
