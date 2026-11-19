//! 写出：扁平图元 JSON → DXF。
//!
//! 与 [`crate::read::read_drawing_json`] 严格互逆：读出什么就写回什么。

use acadrust::document::CadDocument;
use acadrust::entities::{Arc, Circle, EntityType, Line, LwPolyline, LwVertex, Point, Text};
use acadrust::io::dxf::DxfWriter;
use acadrust::tables::Layer;
use acadrust::types::{Vector2, Vector3};
use serde::Deserialize;

/// 写入用的图元（与读出的 `EntityJson` 对齐）。
///
/// `kind` / `layer` / `text` 借用输入 JSON：解析时少 3 次分配/图元。
#[derive(Deserialize)]
struct InEntity<'a> {
    #[serde(borrow)]
    kind: &'a str,
    #[serde(borrow)]
    layer: &'a str,
    #[serde(default)]
    points: Vec<f64>,
    #[serde(default, borrow)]
    text: Option<&'a str>,
}

/// 写入用的图纸。
#[derive(Deserialize)]
struct InDrawing<'a> {
    #[serde(default, borrow)]
    layers: Vec<&'a str>,
    #[serde(borrow)]
    entities: Vec<InEntity<'a>>,
}

fn v3(x: f64, y: f64, z: f64) -> Vector3 {
    Vector3 { x, y, z }
}

/// 把扁平 JSON 写成 DXF（ASCII，R2000）。
///
/// 未识别的 `kind` 会**报错而不是静默丢弃**——静默丢图元比报错危险得多。
pub fn write_dxf_json(json: &str) -> Result<Vec<u8>, String> {
    let input: InDrawing =
        serde_json::from_str(json).map_err(|e| format!("解析输入失败: {e}"))?;

    let mut document = CadDocument::new();

    // 图层：先用图纸自带的，再补上图元实际用到的（防止图元引用了表里没有的层）
    let mut layer_names: Vec<&str> = input.layers.clone();
    for entity in &input.entities {
        if !layer_names.contains(&entity.layer) {
            layer_names.push(entity.layer);
        }
    }
    if layer_names.is_empty() {
        layer_names.push("0");
    }
    for name in &layer_names {
        // CadDocument::new() 自带默认图层 "0"，因此用 add_or_replace 而不是 add
        document.layers.add_or_replace(Layer::new((*name).to_string()));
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
        let layer = entity.layer.to_string();

        let built = match entity.kind {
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
                text.value = entity.text.unwrap_or_default().to_string();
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
