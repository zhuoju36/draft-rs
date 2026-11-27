//! 写出：扁平图元 JSON → DXF。
//!
//! 与 [`crate::read::read_drawing_json`] 严格互逆：读出什么就写回什么。
//! 读出侧新增的可选字段（`points3d` / `elevation` / `closed` / `bulges` /
//! `loops` / `insunits`）在这里被消费；缺省时按旧行为写成零值。

use acadrust::document::CadDocument;
use acadrust::entities::{
    Arc, BoundaryEdge, BoundaryPath, Circle, EntityType, Face3D, Hatch, Line, LwPolyline, LwVertex,
    Point, Polyline3D, PolylineEdge, Text, Vertex3DPolyline,
};
use acadrust::io::dxf::DxfWriter;
use acadrust::tables::Layer;
use acadrust::types::{Vector2, Vector3};
use serde::Deserialize;

/// 写入用的图元（与读出的 `EntityJson` 对齐）。
///
/// `kind` / `layer` / `text` 借用输入 JSON：解析时少 3 次分配/图元。
/// 新增字段全部可选：旧的 JSON（只有 `points`）照样能写出。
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
    /// 扁平 `[x,y,z,…]`；`line` / `point` / `polyline3d` / `face3d` 用它保留真实 Z。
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
}

/// 写入用的图纸。
#[derive(Deserialize)]
struct InDrawing<'a> {
    #[serde(default, borrow)]
    layers: Vec<&'a str>,
    #[serde(borrow)]
    entities: Vec<InEntity<'a>>,
    /// `$INSUNITS`；缺省不写。
    #[serde(default)]
    insunits: Option<i16>,
}

fn v3(x: f64, y: f64, z: f64) -> Vector3 {
    Vector3 { x, y, z }
}

/// 从 `points3d` 里取第 `index` 个点的 z；没有就退回 0。
fn point_z(entity: &InEntity<'_>, index: usize) -> f64 {
    entity.points3d.get(index * 3 + 2).copied().unwrap_or(0.0)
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
        document
            .layers
            .add_or_replace(Layer::new((*name).to_string()));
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
                text.value = entity.text.unwrap_or_default().to_string();
                text.height = 300.0;
                EntityType::Text(text)
            }
            other => {
                return Err(format!(
                    "第 {index} 个图元的类型 {other:?} 不支持写出。
                    支持的图元：line/circle/arc/polyline/polyline3d/point/text/face3d/hatch；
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
