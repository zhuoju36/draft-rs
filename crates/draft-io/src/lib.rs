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

use acadrust::document::CadDocument;
use acadrust::entities::{Arc, Circle, EntityType, Line, LwPolyline, LwVertex, Point, Text};
use acadrust::io::dwg::DwgReader;
use acadrust::io::dxf::{DxfReader, DxfWriter};
use acadrust::tables::Layer;
use acadrust::types::{Vector2, Vector3};
use serde::{Deserialize, Serialize};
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

// ───────────────────────────── 写 ─────────────────────────────

/// 写入用的图元（与读出的 `EntityJson` 对齐）。
#[derive(Deserialize)]
struct InEntity {
    kind: String,
    layer: String,
    #[serde(default)]
    points: Vec<f64>,
    #[serde(default)]
    text: Option<String>,
}

/// 写入用的图纸。
#[derive(Deserialize)]
struct InDrawing {
    #[serde(default)]
    layers: Vec<String>,
    entities: Vec<InEntity>,
}

fn v3(x: f64, y: f64, z: f64) -> Vector3 {
    Vector3 { x, y, z }
}

/// 把扁平 JSON 写成 DXF（ASCII，R2000）。
///
/// 与 [`read_drawing_json`] 严格互逆：读出什么就写回什么。
/// 未识别的 `kind` 会**报错而不是静默丢弃**——静默丢图元比报错危险得多。
pub fn write_dxf_json(json: &str) -> Result<Vec<u8>, String> {
    let input: InDrawing = serde_json::from_str(json).map_err(|e| format!("解析输入失败: {e}"))?;

    let mut document = CadDocument::new();

    // 图层：先用图纸自带的，再补上图元实际用到的（防止图元引用了表里没有的层）
    let mut layer_names: Vec<String> = input.layers.clone();
    for entity in &input.entities {
        if !layer_names.contains(&entity.layer) {
            layer_names.push(entity.layer.clone());
        }
    }
    if layer_names.is_empty() {
        layer_names.push("0".to_string());
    }
    for name in &layer_names {
        // CadDocument::new() 自带默认图层 "0"，因此用 add_or_replace 而不是 add
        document.layers.add_or_replace(Layer::new(name.clone()));
    }

    for (index, entity) in input.entities.iter().enumerate() {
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
        let layer = entity.layer.clone();

        let built = match entity.kind.as_str() {
            "line" => {
                need(4)?;
                let mut line = Line::new();
                line.common.layer = layer;
                line.start = v3(p[0], p[1], 0.0);
                line.end = v3(p[2], p[3], 0.0);
                EntityType::Line(line)
            }
            "circle" => {
                need(3)?;
                let mut circle = Circle::new();
                circle.common.layer = layer;
                circle.center = v3(p[0], p[1], 0.0);
                circle.radius = p[2];
                EntityType::Circle(circle)
            }
            "arc" => {
                need(5)?;
                let mut arc = Arc::new();
                arc.common.layer = layer;
                arc.center = v3(p[0], p[1], 0.0);
                arc.radius = p[2];
                arc.start_angle = p[3];
                arc.end_angle = p[4];
                EntityType::Arc(arc)
            }
            "polyline" => {
                need(4)?;
                let mut polyline = LwPolyline::new();
                polyline.common.layer = layer;
                let mut vertices = Vec::with_capacity(p.len() / 2);
                for chunk in p.chunks_exact(2) {
                    vertices.push(LwVertex::new(Vector2 { x: chunk[0], y: chunk[1] }));
                }
                polyline.vertices = vertices;
                EntityType::LwPolyline(polyline)
            }
            "point" => {
                need(2)?;
                let mut point = Point::new();
                point.common.layer = layer;
                point.location = v3(p[0], p[1], 0.0);
                EntityType::Point(point)
            }
            "text" => {
                need(2)?;
                let mut text = Text::new();
                text.common.layer = layer;
                text.insertion_point = v3(p[0], p[1], 0.0);
                text.value = entity.text.clone().unwrap_or_default();
                text.height = 300.0;
                EntityType::Text(text)
            }
            other => {
                return Err(format!(
                    "第 {index} 个图元的类型 {other:?} 不支持写出。
                    最小实现只写 line/circle/arc/polyline/point/text；
                    其余图元应显式排除，而不是静默丢弃。"
                ))
            }
        };

        document
            .add_entity(built)
            .map_err(|e| format!("添加第 {index} 个图元失败: {e:?}"))?;
    }

    let writer = DxfWriter::new(&document);
    writer
        .write_to_vec()
        .map_err(|e| format!("写出 DXF 失败: {e:?}"))
}

/// wasm 入口：把扁平 JSON 写成 DXF 字节。
#[wasm_bindgen]
pub fn write_dxf(json: &str) -> Result<Vec<u8>, JsError> {
    write_dxf_json(json).map_err(|e| JsError::new(&e))
}
