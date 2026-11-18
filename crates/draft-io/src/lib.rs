//! 图纸读写：DXF / DWG → 扁平的图元数据。
//!
//! 职责边界（见 bio 的 `docs/cad-base-plugin.md`）：
//!
//!  * **只做读写与遍历**，不做编辑、不做捕捉、不做拓扑；
//!  * 输出的数据是**扁平的**（类型标记 + 图层 + 坐标数组），
//!    刻意不暴露 acadrust 的实体类型——bio 的 `ctx.draft` 契约不得依赖第三方类型。
//!
//! 为什么用 JSON 字符串而不是 TypedArray：
//! 最小实现阶段，图元种类多、字段差异大，JSON 的接线成本远低于逐类型手写绑定。
//! 等契约稳定、性能成为瓶颈时再换成扁平数组（届时接口形状不变，只换编码）。

use std::io::Cursor;

use acadrust::entities::EntityType;
use acadrust::io::dwg::DwgReader;
use acadrust::io::dxf::DxfReader;
use serde::Serialize;
use wasm_bindgen::prelude::*;

/// 一个图元的扁平表示。
#[derive(Serialize)]
struct EntityJson {
    /// 类型标记，如 `line` / `circle` / `arc` / `polyline` / `point` / `text` / `other`
    kind: &'static str,
    /// 原始 DXF 类型名，便于排查（`other` 时尤其有用）
    raw_type: String,
    /// 图层名
    layer: String,
    /// 绘制用的扁平坐标序列（2D，`[x0,y0,x1,y1,…]`）。
    ///
    /// * `line`：两端点
    /// * `polyline`：各顶点（弧段用 bulge 表示，此处只给顶点）
    /// * `circle`：`[cx,cy, r]`
    /// * `arc`：`[cx,cy, r, start_angle, end_angle]`（弧度）
    /// * `point` / `text`：插入点
    #[serde(skip_serializing_if = "Vec::is_empty")]
    points: Vec<f64>,
    /// 文字内容（仅 text/mtext）
    #[serde(skip_serializing_if = "Option::is_none")]
    text: Option<String>,
}

/// 图纸的扁平表示。
#[derive(Serialize)]
struct DrawingJson {
    /// 实际解析出的格式：`dxf` 或 `dwg`
    format: String,
    /// 图层名（按文件顺序）
    layers: Vec<String>,
    entities: Vec<EntityJson>,
    /// 二维包围盒 `[minx, miny, maxx, maxy]`；无图元时为 `null`
    bbox: Option<[f64; 4]>,
    /// 解析过程中无法处理的记录数（如实报告，不静默丢弃）
    skipped: usize,
}

/// 判断是 DWG 还是 DXF。
///
/// DWG 以 `AC10`/`AC1` 版本串开头；DXF 是文本，通常以 `0\nSECTION` 开头或含 `ACAD`。
fn detect_format(bytes: &[u8]) -> &'static str {
    if bytes.len() >= 6 && &bytes[0..4] == b"AC10" {
        return "dwg";
    }
    // DWG R13/R14 的版本串是 AC1012/AC1014/AC1015 等，统一以 AC1 开头
    if bytes.len() >= 6 && &bytes[0..3] == b"AC1" {
        return "dwg";
    }
    "dxf"
}

/// 读一张图纸，返回 JSON。
///
/// `format` 传 `"auto"` 时按文件内容判断；也可显式传 `"dxf"` / `"dwg"`。
#[wasm_bindgen]
pub fn read_drawing(bytes: &[u8], format: &str) -> Result<String, JsError> {
    read_drawing_json(bytes, format).map_err(|e| JsError::new(&e))
}

/// 核心实现（不依赖 wasm 运行时，因此可在原生环境直接测试）。
///
/// wasm 入口 [`read_drawing`] 只是它的一层薄封装——把解析逻辑与
/// JS 绑定分开，才能在 `cargo test` 里快速验证真实 DXF 的解析结果，
/// 而不必等一轮十几分钟的 wasm 编译。
pub fn read_drawing_json(bytes: &[u8], format: &str) -> Result<String, String> {
    let resolved = match format {
        "auto" | "" => detect_format(bytes),
        other => other,
    };

    let doc = match resolved {
        "dwg" => {
            let mut reader = DwgReader::from_stream(Cursor::new(bytes.to_vec()));
            reader
                .read()
                .map_err(|e| format!("DWG 解析失败: {e:?}"))?
        }
        "dxf" => {
            // DxfReader::from_reader 要求 'static，必须给拥有所有权的缓冲区
            let reader = DxfReader::from_reader(Cursor::new(bytes.to_vec()))
                .map_err(|e| format!("DXF 读取器初始化失败: {e:?}"))?;
            reader
                .read()
                .map_err(|e| format!("DXF 解析失败: {e:?}"))?
        }
        other => {
            return Err(format!(
                "不支持的格式 {other:?}（只支持 dxf / dwg / auto）"
            ));
        }
    };

    let layers: Vec<String> = doc
        .layers
        .iter()
        .map(|layer| layer.name.clone())
        .collect();

    let mut entities = Vec::new();
    let mut skipped = 0usize;
    let mut min_x = f64::INFINITY;
    let mut min_y = f64::INFINITY;
    let mut max_x = f64::NEG_INFINITY;
    let mut max_y = f64::NEG_INFINITY;

    for entity in doc.entities() {
        let (kind, raw_type, layer, points, text) = flatten(entity);
        if kind == "other" {
            skipped += 1;
        }
        // 更新包围盒（只用点坐标，与图元类型无关）
        for chunk in points.chunks_exact(2) {
            min_x = min_x.min(chunk[0]);
            min_y = min_y.min(chunk[1]);
            max_x = max_x.max(chunk[0]);
            max_y = max_y.max(chunk[1]);
        }
        entities.push(EntityJson {
            kind,
            raw_type: raw_type.to_string(),
            layer: layer.to_string(),
            points,
            text,
        });
    }

    let bbox = if entities.is_empty() {
        None
    } else {
        Some([min_x, min_y, max_x, max_y])
    };

    let payload = DrawingJson {
        format: resolved.to_string(),
        layers,
        entities,
        bbox,
        skipped,
    };

    serde_json::to_string(&payload).map_err(|e| format!("序列化失败: {e}"))
}

/// 把一个 DXF/DWG 实体压成扁平表示。
///
/// 只处理**最小实现需要的五种**：线、圆、弧、多段线、点、文字。
/// 其余一律归为 `other` 并保留原始类型名——如实报告"没处理"，
/// 而不是假装读到了。
fn flatten(entity: &EntityType) -> (&'static str, &'static str, &str, Vec<f64>, Option<String>) {
    match entity {
        EntityType::Line(line) => (
            "line",
            "LINE",
            &line.common.layer,
            vec![line.start.x, line.start.y, line.end.x, line.end.y],
            None,
        ),
        EntityType::Circle(circle) => (
            "circle",
            "CIRCLE",
            &circle.common.layer,
            vec![circle.center.x, circle.center.y, circle.radius],
            None,
        ),
        EntityType::Arc(arc) => (
            "arc",
            "ARC",
            &arc.common.layer,
            vec![
                arc.center.x,
                arc.center.y,
                arc.radius,
                arc.start_angle,
                arc.end_angle,
            ],
            None,
        ),
        EntityType::Point(point) => (
            "point",
            "POINT",
            &point.common.layer,
            vec![point.location.x, point.location.y],
            None,
        ),
        EntityType::LwPolyline(polyline) => {
            let mut points = Vec::with_capacity(polyline.vertices.len() * 2);
            for vertex in &polyline.vertices {
                points.push(vertex.location.x);
                points.push(vertex.location.y);
            }
            ("polyline", "LWPOLYLINE", &polyline.common.layer, points, None)
        }
        EntityType::Text(text) => (
            "text",
            "TEXT",
            &text.common.layer,
            vec![text.insertion_point.x, text.insertion_point.y],
            Some(text.value.clone()),
        ),
        other => ("other", type_name(other), layer_of(other), Vec::new(), None),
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
        EntityType::Polyline2D(_) => "POLYLINE2D",
        EntityType::Polyline3D(_) => "POLYLINE3D",
        EntityType::Dimension(_) => "DIMENSION",
        EntityType::Hatch(_) => "HATCH",
        _ => "UNKNOWN",
    }
}

/// 内核版本（供 provenance 使用）。
#[wasm_bindgen]
pub fn version() -> String {
    env!("CARGO_PKG_VERSION").to_string()
}
