//! 读取：DXF / DWG → 扁平图元 JSON。
//!
//! 这一层只做"把 acadrust 的实体压平"和"组装包围盒"；
//! 解析本身由 acadrust 完成。
//!
//! 字段约定见 `docs/dxf-flat-contract.md`：原有六种 kind 的 `points`
//! 布局**保持不变**，Z 坐标、闭合、bulge、HATCH 边界等一律走**可选字段**
//! 或新 kind，因此旧的调用方不受影响。

use std::f64::consts::TAU;
use std::io::Cursor;

use acadrust::entities::{
    BoundaryEdge, BoundaryPath, CircularArcEdge, EllipticArcEdge, EntityType, Face3D, Hatch,
    LwPolyline, Polyline, Polyline2D, Polyline3D, PolylineEdge,
};
use acadrust::io::dwg::DwgReader;
use acadrust::io::dxf::DxfReader;
use acadrust::types::{Vector2, Vector3};
use serde::Serialize;

/// 弧段按弦离散时每段的最大圆心角（10°）。
const ARC_CHORD_STEP: f64 = std::f64::consts::PI / 18.0;

/// 一个图元的扁平表示。
///
/// `kind` / `raw_type` 是静态字符串；`layer` / `text` **借用**自解析结果——
/// 为每个图元克隆一次字符串是纯浪费（10,000 图元就是 2 万次分配）。
#[derive(Serialize, Default)]
struct EntityJson<'a> {
    /// 类型标记，如 `line` / `circle` / `arc` / `polyline` / `point` / `text` /
    /// `polyline3d` / `face3d` / `hatch` / `other`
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
    /// * `point` / `text`：插入点
    ///
    /// 这个布局是既有契约，**不再改动**；三维信息走 [`Self::points3d`]。
    #[serde(skip_serializing_if = "Vec::is_empty")]
    points: Vec<f64>,
    /// 文字内容（仅 text/mtext）
    #[serde(skip_serializing_if = "Option::is_none")]
    text: Option<&'a str>,
    /// 扁平三维坐标 `[x0,y0,z0,x1,y1,z1,…]`。
    ///
    /// 仅 `line` / `point` / `polyline` / `polyline3d` / `face3d` 输出；
    /// 二维图纸里 z 全为 0（此时 `points` 与既有行为完全一致）。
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
}

fn is_false(value: &bool) -> bool {
    !*value
}

/// 图纸的扁平表示。
#[derive(Serialize)]
struct DrawingJson<'a> {
    /// 实际解析出的格式：`dxf` 或 `dwg`
    format: &'static str,
    /// 图层名（按文件顺序，借用自解析结果）
    layers: Vec<&'a str>,
    entities: Vec<EntityJson<'a>>,
    /// 二维包围盒 `[minx, miny, maxx, maxy]`；无图元时为 `null`
    bbox: Option<[f64; 4]>,
    /// 解析过程中无法处理的记录数（如实报告，不静默丢弃）
    skipped: usize,
    /// DXF `$INSUNITS`（插入单位）。0（无单位）或不写时不输出。
    #[serde(skip_serializing_if = "Option::is_none")]
    insunits: Option<i16>,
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
    let insunits = (doc.header.insertion_units != 0).then_some(doc.header.insertion_units);

    let iterator = doc.entities();
    let mut entities = Vec::with_capacity(iterator.size_hint().0);
    let mut skipped = 0usize;
    let mut bbox = BBox2::new();

    for entity in iterator {
        let flat = flatten(entity);
        if flat.kind == "other" {
            skipped += 1;
        }
        // 包围盒只看 xy：既有六种 kind 仍只按 `points` 计算（行为不变），
        // 新 kind 没有 `points`，用 `points3d` / `loops` 补上。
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
        entities.push(flat);
    }

    let bbox = if entities.is_empty() {
        None
    } else {
        Some([bbox.min_x, bbox.min_y, bbox.max_x, bbox.max_y])
    };

    let payload = DrawingJson {
        format: resolved,
        layers,
        entities,
        bbox,
        skipped,
        insunits,
    };

    serde_json::to_string(&payload).map_err(|e| format!("序列化失败: {e}"))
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
        other => EntityJson {
            kind: "other",
            raw_type: type_name(other),
            layer: layer_of(other),
            ..EntityJson::default()
        },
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
        EntityType::Hatch(e) => &e.common.layer,
        EntityType::Face3D(e) => &e.common.layer,
        EntityType::Polyline(e) => &e.common.layer,
        EntityType::Polyline2D(e) => &e.common.layer,
        EntityType::Polyline3D(e) => &e.common.layer,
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
        _ => "UNKNOWN",
    }
}
