//! 图纸几何：**批量求交**与**按点切分**。
//!
//! 职责边界（见 bio 的 `docs/cad-base-plugin.md`）：
//!
//!  * 只做几何运算，不做格式解析（那是 `draft-io`）、不做编辑状态（撤销栈在编辑器）；
//!  * 输入输出都是 bio 的**扁平图元 JSON**，不暴露任何第三方类型；
//!  * 图元没有专业语义——线、弧、圆、多段线，仅此而已。
//!
//! 为什么单独一个 crate / 一个 wasm 产物：
//!
//! `draft-io` 链接 acadrust，wasm release 要十几分钟、3.7 MB。
//! 几何内核只依赖 serde，编译几秒钟、体积几十 KB——
//! 两者混在一起会让"改一个求交"也付一次全量编译的代价。
//!
//! 批量语义（与交互式单点编辑刻意不同）：
//!
//!  * **求交**：`n` 个图元两两求交，输出全部交点（带参与图元 id）；
//!  * **切分**：按给定点把图元切开，**不删材料**——切出来的段拼回去就是原图；
//!    两点之间删材料是交互式 BREAK 的事，不该由批量运算替用户决定；
//!  * **批量修剪**：只保留最外侧两个交点之间的一段（剪掉两端伸出边界的部分）；
//!  * **批量延伸**：两端沿射线 / 同圆延伸到最近的边界。
//!
//! 交互式的单点修剪/延伸在 bio 的客户端 JS 里：规模是"目标 × 边界"，
//! 即时算完比跨 wasm 边界更直接；批量才需要剪枝与统一实现。
//!
//! 性能上先按包围盒剪枝：只有包围盒相交的图元对才做逐基元求交。
//! 大规模图纸里绝大多数图元对在这步就被排除。

use serde::{Deserialize, Serialize};
use std::f64::consts::PI;
use wasm_bindgen::prelude::*;

/// 参数（0..1、角度、多段线参数 u）判定容差。
const PARAM_EPS: f64 = 1e-9;
/// 点重合容差（世界坐标）。与 bio 侧 `POINT_EPS` 一致。
const POINT_EPS: f64 = 1e-6;
/// 整圆。
const TWO_PI: f64 = 2.0 * PI;

// ───────────────────────────── 基础类型 ─────────────────────────────

#[derive(Clone, Copy, Debug)]
struct Vec2 {
    x: f64,
    y: f64,
}

impl Vec2 {
    fn new(x: f64, y: f64) -> Self {
        Self { x, y }
    }

    fn distance_to(self, other: Vec2) -> f64 {
        (self.x - other.x).hypot(self.y - other.y)
    }
}

/// 轴对齐包围盒（求交剪枝用）。
#[derive(Clone, Copy, Debug)]
struct BBox {
    min_x: f64,
    min_y: f64,
    max_x: f64,
    max_y: f64,
}

impl BBox {
    fn intersects(self, other: BBox) -> bool {
        // 留一点余量：相切/端点接触也算"可能相交"，交给精确求交判定
        self.min_x <= other.max_x + POINT_EPS
            && other.min_x <= self.max_x + POINT_EPS
            && self.min_y <= other.max_y + POINT_EPS
            && other.min_y <= self.max_y + POINT_EPS
    }
}

/// 输入图元：扁平表示 + id（输出要指回原图元，所以必须有 id）。
#[derive(Deserialize, Clone)]
struct EntityIn {
    id: u32,
    #[serde(default)]
    kind: String,
    #[serde(default)]
    layer: String,
    #[serde(default)]
    points: Vec<f64>,
}

/// 求交用的基元：线段 / 圆 / 弧。
#[derive(Clone, Copy, Debug)]
enum Prim {
    Segment { a: Vec2, b: Vec2 },
    Circle { center: Vec2, radius: f64 },
    Arc { center: Vec2, radius: f64, start: f64, end: f64 },
}

// ───────────────────────────── 角度与投影 ─────────────────────────────

/// 归一化到 [0, 2π)。
fn normalize_angle(angle: f64) -> f64 {
    let wrapped = angle % TWO_PI;
    if wrapped < 0.0 {
        wrapped + TWO_PI
    } else {
        wrapped
    }
}

/// 圆弧跨度；起止角重合按整圆处理（与 bio 的 `arcPolyline` 同一约定）。
fn arc_span(start: f64, end: f64) -> f64 {
    let span = normalize_angle(end - start);
    if span < PARAM_EPS {
        TWO_PI
    } else {
        span
    }
}

fn arc_offset(angle: f64, start: f64) -> f64 {
    normalize_angle(angle - start)
}

/// 点到线段的投影：返回参数 t（夹到 [0,1]）、投影点、距离。
fn project_on_segment(point: Vec2, a: Vec2, b: Vec2) -> (f64, Vec2, f64) {
    let dx = b.x - a.x;
    let dy = b.y - a.y;
    let length_sq = dx * dx + dy * dy;
    if length_sq < 1e-24 {
        return (0.0, a, point.distance_to(a));
    }
    let raw = ((point.x - a.x) * dx + (point.y - a.y) * dy) / length_sq;
    let t = raw.clamp(0.0, 1.0);
    let projected = Vec2::new(a.x + t * dx, a.y + t * dy);
    (t, projected, point.distance_to(projected))
}

fn lerp(a: Vec2, b: Vec2, t: f64) -> Vec2 {
    Vec2::new(a.x + (b.x - a.x) * t, a.y + (b.y - a.y) * t)
}

// ───────────────────────────── 图元 → 基元 ─────────────────────────────

fn entity_primitives(entity: &EntityIn) -> Vec<Prim> {
    let p = &entity.points;
    match entity.kind.as_str() {
        "line" if p.len() >= 4 => vec![Prim::Segment {
            a: Vec2::new(p[0], p[1]),
            b: Vec2::new(p[2], p[3]),
        }],
        "polyline" if p.len() >= 4 => {
            let mut out = Vec::new();
            let mut index = 0;
            while index + 3 < p.len() {
                out.push(Prim::Segment {
                    a: Vec2::new(p[index], p[index + 1]),
                    b: Vec2::new(p[index + 2], p[index + 3]),
                });
                index += 2;
            }
            out
        }
        "circle" if p.len() >= 3 => vec![Prim::Circle {
            center: Vec2::new(p[0], p[1]),
            radius: p[2],
        }],
        "arc" if p.len() >= 5 => vec![Prim::Arc {
            center: Vec2::new(p[0], p[1]),
            radius: p[2],
            start: p[3],
            end: p[4],
        }],
        _ => Vec::new(),
    }
}

/// 图元的包围盒；没有可求交几何时返回 `None`。
fn entity_bbox(entity: &EntityIn) -> Option<BBox> {
    let p = &entity.points;
    let (cx, cy, r) = match entity.kind.as_str() {
        "circle" if p.len() >= 3 => (p[0], p[1], p[2]),
        "arc" if p.len() >= 5 => (p[0], p[1], p[2]),
        _ => {
            if p.len() < 2 {
                return None;
            }
            let mut bbox = BBox {
                min_x: p[0],
                min_y: p[1],
                max_x: p[0],
                max_y: p[1],
            };
            let mut index = 2;
            while index + 1 < p.len() {
                bbox.min_x = bbox.min_x.min(p[index]);
                bbox.max_x = bbox.max_x.max(p[index]);
                bbox.min_y = bbox.min_y.min(p[index + 1]);
                bbox.max_y = bbox.max_y.max(p[index + 1]);
                index += 2;
            }
            return Some(bbox);
        }
    };
    Some(BBox {
        min_x: cx - r,
        min_y: cy - r,
        max_x: cx + r,
        max_y: cy + r,
    })
}

// ───────────────────────────── 求交 ─────────────────────────────

/// 线段 × 线段。
///
/// 平行且共线时：只在**一个点相接**才算交点（首尾相接的两段线很常见），
/// 重叠成一整段则有无穷多交点，不给出"唯一交点"。
fn segment_segment(a1: Vec2, a2: Vec2, b1: Vec2, b2: Vec2) -> Option<Vec2> {
    let r = Vec2::new(a2.x - a1.x, a2.y - a1.y);
    let s = Vec2::new(b2.x - b1.x, b2.y - b1.y);
    let len_r = r.x.hypot(r.y);
    let len_s = s.x.hypot(s.y);
    if len_r < 1e-12 || len_s < 1e-12 {
        return None;
    }

    let denom = r.x * s.y - r.y * s.x;
    let ac = Vec2::new(b1.x - a1.x, b1.y - a1.y);

    if denom.abs() <= 1e-12 * len_r * len_s {
        // 平行：只有共线时才可能有一个孤立交点
        let cross = ac.x * r.y - ac.y * r.x;
        if cross.abs() > 1e-9 * len_r * ac.x.hypot(ac.y).max(1.0) {
            return None;
        }
        let t_c = (ac.x * r.x + ac.y * r.y) / (len_r * len_r);
        let ad = Vec2::new(b2.x - a1.x, b2.y - a1.y);
        let t_d = (ad.x * r.x + ad.y * r.y) / (len_r * len_r);
        let lo = t_c.min(t_d).max(0.0);
        let hi = t_c.max(t_d).min(1.0);
        if hi - lo > 1e-9 || hi < lo - 1e-9 {
            return None;
        }
        return Some(lerp(a1, a2, (lo + hi) / 2.0));
    }

    let t = (ac.x * s.y - ac.y * s.x) / denom;
    let u = (ac.x * r.y - ac.y * r.x) / denom;
    let eps = 1e-9;
    if t < -eps || t > 1.0 + eps || u < -eps || u > 1.0 + eps {
        return None;
    }
    Some(lerp(a1, a2, t.clamp(0.0, 1.0)))
}

/// 线段 × 圆：返回落在**线段上**的交点。
fn segment_circle(a: Vec2, b: Vec2, center: Vec2, radius: f64) -> Vec<Vec2> {
    let dx = b.x - a.x;
    let dy = b.y - a.y;
    let qa = dx * dx + dy * dy;
    if qa < 1e-24 {
        return Vec::new();
    }
    let fx = a.x - center.x;
    let fy = a.y - center.y;
    let qb = 2.0 * (fx * dx + fy * dy);
    let qc = fx * fx + fy * fy - radius * radius;
    let disc = qb * qb - 4.0 * qa * qc;
    // 判别式量纲是长度的四次方，容差必须跟着放大
    let tolerance = 1e-12 * qa.max(1.0) * (radius * radius).max(1.0);
    if disc < -tolerance {
        return Vec::new();
    }

    let root = disc.max(0.0).sqrt();
    let mut out = Vec::new();
    let candidates: Vec<f64> = if root < 1e-12 {
        vec![-qb / (2.0 * qa)]
    } else {
        vec![(-qb - root) / (2.0 * qa), (-qb + root) / (2.0 * qa)]
    };
    for raw in candidates {
        if raw < -1e-9 || raw > 1.0 + 1e-9 {
            continue;
        }
        let point = lerp(a, b, raw.clamp(0.0, 1.0));
        if !out.iter().any(|existing: &Vec2| existing.distance_to(point) <= POINT_EPS) {
            out.push(point);
        }
    }
    out
}

/// 圆 × 圆。同心（含完全重合）没有孤立交点。
fn circle_circle(c1: Vec2, r1: f64, c2: Vec2, r2: f64) -> Vec<Vec2> {
    let dx = c2.x - c1.x;
    let dy = c2.y - c1.y;
    let d = dx.hypot(dy);
    if d < 1e-12 {
        return Vec::new();
    }
    if d > r1 + r2 + 1e-9 || d < (r1 - r2).abs() - 1e-9 {
        return Vec::new();
    }

    let a = (r1 * r1 - r2 * r2 + d * d) / (2.0 * d);
    let h = (r1 * r1 - a * a).max(0.0).sqrt();
    let mx = c1.x + a * dx / d;
    let my = c1.y + a * dy / d;
    if h < 1e-9 {
        return vec![Vec2::new(mx, my)];
    }
    let ox = -dy / d * h;
    let oy = dx / d * h;
    vec![
        Vec2::new(mx + ox, my + oy),
        Vec2::new(mx - ox, my - oy),
    ]
}

/// 点是否落在圆/弧基元上（弧还要在角度区间内）。
fn point_on_curve(curve: &Prim, point: Vec2) -> bool {
    match curve {
        Prim::Circle { .. } => true,
        Prim::Arc { center, start, end, .. } => {
            let angle = (point.y - center.y).atan2(point.x - center.x);
            let span = arc_span(*start, *end);
            let offset = arc_offset(angle, *start);
            offset <= span + 1e-9
        }
        Prim::Segment { .. } => false,
    }
}

fn primitive_intersections(left: &Prim, right: &Prim) -> Vec<Vec2> {
    match (left, right) {
        (Prim::Segment { a, b }, Prim::Segment { a: c, b: d }) => {
            segment_segment(*a, *b, *c, *d).into_iter().collect()
        }
        (Prim::Segment { a, b }, Prim::Circle { center, radius }) => {
            segment_circle(*a, *b, *center, *radius)
        }
        (Prim::Circle { center, radius }, Prim::Segment { a, b }) => {
            segment_circle(*a, *b, *center, *radius)
        }
        (Prim::Segment { a, b }, Prim::Arc { center, radius, start, end }) => {
            segment_circle(*a, *b, *center, *radius)
                .into_iter()
                .filter(|point| {
                    let arc = Prim::Arc {
                        center: *center,
                        radius: *radius,
                        start: *start,
                        end: *end,
                    };
                    point_on_curve(&arc, *point)
                })
                .collect()
        }
        (Prim::Arc { center, radius, start, end }, Prim::Segment { a, b }) => {
            let arc = Prim::Arc {
                center: *center,
                radius: *radius,
                start: *start,
                end: *end,
            };
            segment_circle(*a, *b, *center, *radius)
                .into_iter()
                .filter(|point| point_on_curve(&arc, *point))
                .collect()
        }
        (
            Prim::Circle { center: c1, radius: r1 },
            Prim::Circle { center: c2, radius: r2 },
        ) => circle_circle(*c1, *r1, *c2, *r2),
        (Prim::Circle { center, radius }, arc @ Prim::Arc { .. })
        | (arc @ Prim::Arc { .. }, Prim::Circle { center, radius }) => {
            let Prim::Arc {
                center: arc_center,
                radius: arc_radius,
                ..
            } = *arc
            else {
                unreachable!()
            };
            circle_circle(*center, *radius, arc_center, arc_radius)
                .into_iter()
                .filter(|point| point_on_curve(arc, *point))
                .collect()
        }
        (
            Prim::Arc { center: c1, radius: r1, start: s1, end: e1 },
            Prim::Arc { center: c2, radius: r2, start: s2, end: e2 },
        ) => {
            let left = Prim::Arc {
                center: *c1,
                radius: *r1,
                start: *s1,
                end: *e1,
            };
            let right = Prim::Arc {
                center: *c2,
                radius: *r2,
                start: *s2,
                end: *e2,
            };
            circle_circle(*c1, *r1, *c2, *r2)
                .into_iter()
                .filter(|point| point_on_curve(&left, *point) && point_on_curve(&right, *point))
                .collect()
        }
    }
}

/// 两组基元两两求交（组内去重）。
fn primitives_intersections(left: &[Prim], right: &[Prim]) -> Vec<Vec2> {
    let mut out: Vec<Vec2> = Vec::new();
    for pa in left {
        for pb in right {
            for point in primitive_intersections(pa, pb) {
                if !out.iter().any(|existing| existing.distance_to(point) <= POINT_EPS) {
                    out.push(point);
                }
            }
        }
    }
    out
}

// ───────────────────────────── 求交：批量入口 ─────────────────────────────

#[derive(Deserialize)]
struct IntersectInput {
    #[serde(default)]
    entities: Vec<EntityIn>,
}

#[derive(Serialize)]
struct IntersectionOut {
    x: f64,
    y: f64,
    /// 参与求交的第一个图元 id
    a: u32,
    /// 参与求交的第二个图元 id
    b: u32,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct IntersectOutput {
    points: Vec<IntersectionOut>,
    /// 实际做了精确求交的图元对数（包围盒剪枝之后）
    tested_pairs: usize,
    /// 没有可求交几何的图元数
    skipped: usize,
}

/// 批量求交：`n` 个图元两两求交。
///
/// 输入 `{ "entities": [{ "id", "kind", "layer", "points" }] }`，
/// 输出 `{ "points": [{ "x", "y", "a", "b" }], "testedPairs", "skipped" }`。
pub fn intersections_json(input: &str) -> Result<String, String> {
    let parsed: IntersectInput =
        serde_json::from_str(input).map_err(|error| format!("解析求交输入失败: {error}"))?;

    // 基元只拆一次：剪枝与求交共用，避免逐对重复分配
    let mut prepared: Vec<(u32, BBox, Vec<Prim>)> = Vec::new();
    let mut skipped = 0usize;
    for entity in &parsed.entities {
        let primitives = entity_primitives(entity);
        if primitives.is_empty() {
            skipped += 1;
            continue;
        }
        if let Some(bbox) = entity_bbox(entity) {
            prepared.push((entity.id, bbox, primitives));
        } else {
            skipped += 1;
        }
    }

    let mut points: Vec<IntersectionOut> = Vec::new();
    let mut tested_pairs = 0usize;
    for left in 0..prepared.len() {
        for right in (left + 1)..prepared.len() {
            let (left_id, left_box, ref left_primitives) = prepared[left];
            let (right_id, right_box, ref right_primitives) = prepared[right];
            if !left_box.intersects(right_box) {
                continue;
            }
            tested_pairs += 1;
            for point in primitives_intersections(left_primitives, right_primitives) {
                points.push(IntersectionOut {
                    x: point.x,
                    y: point.y,
                    a: left_id,
                    b: right_id,
                });
            }
        }
    }

    // 顺序固定，便于客户端做快照比对与测试断言
    points.sort_by(|left, right| {
        (left.a, left.b)
            .cmp(&(right.a, right.b))
            .then(left.x.total_cmp(&right.x))
            .then(left.y.total_cmp(&right.y))
    });

    let output = IntersectOutput {
        points,
        tested_pairs,
        skipped,
    };
    serde_json::to_string(&output).map_err(|error| format!("序列化求交结果失败: {error}"))
}

// ───────────────────────────── 切分：按点 ─────────────────────────────

fn vertex_count(points: &[f64]) -> usize {
    points.len() / 2
}

fn vertex_at(points: &[f64], index: usize) -> Vec2 {
    Vec2::new(points[index * 2], points[index * 2 + 1])
}

/// 多段线全局参数 u 处的点：`u = 段号 + 段内参数`。
fn point_at_param(points: &[f64], u: f64) -> Vec2 {
    let last = vertex_count(points) - 1;
    if u <= 0.0 {
        return vertex_at(points, 0);
    }
    if u >= last as f64 {
        return vertex_at(points, last);
    }
    let segment = u.floor();
    let local = u - segment;
    let index = segment as usize;
    lerp(vertex_at(points, index), vertex_at(points, index + 1), local)
}

/// 截取多段线 [uFrom, uTo] 的一段；端点落在段中间时插值补点。
fn slice_polyline(points: &[f64], u_from: f64, u_to: f64) -> Vec<f64> {
    let last = (vertex_count(points) - 1) as f64;
    let lo = u_from.min(u_to).max(0.0);
    let hi = u_from.max(u_to).min(last);
    if hi - lo <= PARAM_EPS {
        return Vec::new();
    }

    let mut out = Vec::new();
    let first = point_at_param(points, lo);
    out.push(first.x);
    out.push(first.y);
    let mut index = lo.floor() as usize + 1;
    while (index as f64) <= hi.ceil() - 1.0 {
        let vertex = vertex_at(points, index);
        out.push(vertex.x);
        out.push(vertex.y);
        index += 1;
    }
    let last_point = point_at_param(points, hi);
    out.push(last_point.x);
    out.push(last_point.y);
    out
}

/// 在多段线上定位一点：返回最近一段的全局参数 u 与距离。
fn locate_on_polyline(points: &[f64], point: Vec2) -> Option<(f64, f64)> {
    let mut best: Option<(f64, f64)> = None;
    let mut index = 0;
    while index + 3 < points.len() {
        let a = Vec2::new(points[index], points[index + 1]);
        let b = Vec2::new(points[index + 2], points[index + 3]);
        let (t, _, distance) = project_on_segment(point, a, b);
        if best.map_or(true, |(_, best_distance)| distance < best_distance) {
            best = Some((index as f64 / 2.0 + t, distance));
        }
        index += 2;
    }
    best
}

fn sort_dedupe(values: &mut Vec<f64>) {
    values.sort_by(f64::total_cmp);
    values.dedup_by(|left, right| (*left - *right).abs() <= PARAM_EPS);
}

/// 线段上的切点参数（只保留严格在内部的）。
fn segment_cut_params(points: &[f64], cuts: &[Vec2], tolerance: f64) -> Vec<f64> {
    let a = Vec2::new(points[0], points[1]);
    let b = Vec2::new(points[2], points[3]);
    let mut params = Vec::new();
    for cut in cuts {
        let (t, _, distance) = project_on_segment(*cut, a, b);
        if distance <= tolerance && t > PARAM_EPS && t < 1.0 - PARAM_EPS {
            params.push(t);
        }
    }
    sort_dedupe(&mut params);
    params
}

fn split_segment(points: &[f64], params: &[f64]) -> Vec<Vec<f64>> {
    if params.is_empty() {
        return Vec::new();
    }
    let a = Vec2::new(points[0], points[1]);
    let b = Vec2::new(points[2], points[3]);
    let mut bounds = vec![0.0];
    bounds.extend_from_slice(params);
    bounds.push(1.0);

    let mut out = Vec::new();
    for window in bounds.windows(2) {
        if window[1] - window[0] <= PARAM_EPS {
            continue;
        }
        let start = lerp(a, b, window[0]);
        let end = lerp(a, b, window[1]);
        out.push(vec![start.x, start.y, end.x, end.y]);
    }
    out
}

fn polyline_cut_params(points: &[f64], cuts: &[Vec2], tolerance: f64) -> Vec<f64> {
    let last = (vertex_count(points) - 1) as f64;
    let mut params = Vec::new();
    for cut in cuts {
        if let Some((u, distance)) = locate_on_polyline(points, *cut) {
            if distance <= tolerance && u > PARAM_EPS && u < last - PARAM_EPS {
                params.push(u);
            }
        }
    }
    sort_dedupe(&mut params);
    params
}

fn split_polyline(points: &[f64], params: &[f64]) -> Vec<Vec<f64>> {
    if params.is_empty() {
        return Vec::new();
    }
    let last = (vertex_count(points) - 1) as f64;
    let mut bounds = vec![0.0];
    bounds.extend_from_slice(params);
    bounds.push(last);

    let mut out = Vec::new();
    for window in bounds.windows(2) {
        if window[1] - window[0] <= PARAM_EPS {
            continue;
        }
        let slice = slice_polyline(points, window[0], window[1]);
        if slice.len() >= 4 {
            out.push(slice);
        }
    }
    out
}

fn arc_cut_offsets(points: &[f64], cuts: &[Vec2], tolerance: f64) -> Vec<f64> {
    let center = Vec2::new(points[0], points[1]);
    let radius = points[2];
    let start = points[3];
    let span = arc_span(points[3], points[4]);

    let mut offsets = Vec::new();
    for cut in cuts {
        let distance = (cut.distance_to(center) - radius).abs();
        if distance > tolerance {
            continue;
        }
        let offset = arc_offset((cut.y - center.y).atan2(cut.x - center.x), start);
        if offset > PARAM_EPS && offset < span - PARAM_EPS {
            offsets.push(offset);
        }
    }
    sort_dedupe(&mut offsets);
    offsets
}

fn split_arc(points: &[f64], offsets: &[f64]) -> Vec<Vec<f64>> {
    if offsets.is_empty() {
        return Vec::new();
    }
    let center = Vec2::new(points[0], points[1]);
    let radius = points[2];
    let start = points[3];
    let span = arc_span(points[3], points[4]);

    let mut bounds = vec![0.0];
    bounds.extend_from_slice(offsets);
    bounds.push(span);

    let mut out = Vec::new();
    for window in bounds.windows(2) {
        if window[1] - window[0] <= PARAM_EPS {
            continue;
        }
        out.push(vec![
            center.x,
            center.y,
            radius,
            normalize_angle(start + window[0]),
            normalize_angle(start + window[1]),
        ]);
    }
    out
}

fn circle_cut_angles(points: &[f64], cuts: &[Vec2], tolerance: f64) -> Vec<f64> {
    let center = Vec2::new(points[0], points[1]);
    let radius = points[2];
    let mut angles = Vec::new();
    for cut in cuts {
        let distance = (cut.distance_to(center) - radius).abs();
        if distance > tolerance {
            continue;
        }
        angles.push(normalize_angle((cut.y - center.y).atan2(cut.x - center.x)));
    }
    sort_dedupe(&mut angles);
    // 跨 0 的重复点：一个刚过 2π、一个在 0 附近
    if angles.len() >= 2 {
        let first = angles[0];
        let last = angles[angles.len() - 1];
        if TWO_PI - last + first <= PARAM_EPS {
            angles.pop();
        }
    }
    angles
}

fn split_circle(points: &[f64], angles: &[f64]) -> Vec<Vec<f64>> {
    // 一个切点切不开圆（会得到零长度缺口）
    if angles.len() < 2 {
        return Vec::new();
    }
    let center = Vec2::new(points[0], points[1]);
    let radius = points[2];
    let mut out = Vec::new();
    for index in 0..angles.len() {
        let start = angles[index];
        let end = angles[(index + 1) % angles.len()];
        out.push(vec![center.x, center.y, radius, start, end]);
    }
    out
}

#[derive(Serialize)]
struct PieceOut {
    kind: String,
    layer: String,
    points: Vec<f64>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SplitOut {
    source_id: u32,
    pieces: Vec<PieceOut>,
}

#[derive(Serialize)]
struct SplitOutput {
    splits: Vec<SplitOut>,
    /// 无法切分（点不在图元上 / 图元没有可切几何）的图元数
    skipped: usize,
}

fn split_entity(entity: &EntityIn, cuts: &[Vec2], tolerance: f64) -> Option<Vec<Vec<f64>>> {
    let p = &entity.points;
    match entity.kind.as_str() {
        "line" if p.len() >= 4 => {
            let params = segment_cut_params(p, cuts, tolerance);
            let pieces = split_segment(p, &params);
            (!pieces.is_empty()).then_some(pieces)
        }
        "polyline" if p.len() >= 4 => {
            let params = polyline_cut_params(p, cuts, tolerance);
            let pieces = split_polyline(p, &params);
            (!pieces.is_empty()).then_some(pieces)
        }
        "arc" if p.len() >= 5 => {
            let offsets = arc_cut_offsets(p, cuts, tolerance);
            let pieces = split_arc(p, &offsets);
            (!pieces.is_empty()).then_some(pieces)
        }
        "circle" if p.len() >= 3 => {
            let angles = circle_cut_angles(p, cuts, tolerance);
            let pieces = split_circle(p, &angles);
            (!pieces.is_empty()).then_some(pieces)
        }
        _ => None,
    }
}

/// 批量切分：按给定点把图元切开，**不删材料**。
///
/// 输入 `{ "entities": [...], "points": [[x, y], ...], "tolerance"?: 1e-6 }`，
/// 输出 `{ "splits": [{ "sourceId", "pieces": [{ "kind", "layer", "points" }] }], "skipped" }`。
///
/// 只返回**真的被切开**的图元；没切开的图元不出现，客户端据此替换。
pub fn split_at_points_json(input: &str) -> Result<String, String> {
    let parsed: SplitInput =
        serde_json::from_str(input).map_err(|error| format!("解析切分输入失败: {error}"))?;

    let tolerance = if parsed.tolerance > 0.0 {
        parsed.tolerance
    } else {
        POINT_EPS
    };

    let cuts: Vec<Vec2> = parsed
        .points
        .iter()
        .filter(|pair| pair.len() >= 2)
        .map(|pair| Vec2::new(pair[0], pair[1]))
        .collect();

    let mut splits = Vec::new();
    let mut skipped = 0usize;
    for entity in &parsed.entities {
        // 圆切开之后是**弧**：段还是圆的"形状"不成立，kind 必须跟着变。
        // 其余图元切开后类型不变。
        let piece_kind = if entity.kind == "circle" {
            "arc".to_string()
        } else {
            entity.kind.clone()
        };
        match split_entity(entity, &cuts, tolerance) {
            Some(pieces) => splits.push(SplitOut {
                source_id: entity.id,
                pieces: pieces
                    .into_iter()
                    .map(|points| PieceOut {
                        kind: piece_kind.clone(),
                        layer: entity.layer.clone(),
                        points,
                    })
                    .collect(),
            }),
            None => skipped += 1,
        }
    }

    let output = SplitOutput { splits, skipped };
    serde_json::to_string(&output).map_err(|error| format!("序列化切分结果失败: {error}"))
}

// ───────────────────────────── 批量修剪 / 延伸 ─────────────────────────────

/// 批量运算的输入：目标是"要动的图元"，边界是"剪刀/尺子"。
#[derive(Deserialize)]
struct BatchInput {
    #[serde(default)]
    targets: Vec<EntityIn>,
    #[serde(default)]
    boundaries: Vec<EntityIn>,
    #[serde(default)]
    tolerance: f64,
}

/// 一个图元与所有边界的交点（去重）。
fn boundary_intersections(entity: &EntityIn, boundaries: &[EntityIn]) -> Vec<Vec2> {
    let primitives = entity_primitives(entity);
    let mut points: Vec<Vec2> = Vec::new();
    for boundary in boundaries {
        for boundary_primitive in entity_primitives(boundary) {
            for primitive in &primitives {
                for hit in primitive_intersections(primitive, &boundary_primitive) {
                    if !points
                        .iter()
                        .any(|existing| existing.distance_to(hit) <= POINT_EPS)
                    {
                        points.push(hit);
                    }
                }
            }
        }
    }
    points
}

/// 剪掉两端伸出边界的部分：只保留**最外侧两个交点之间**的那一段。
fn trim_outer_piece(entity: &EntityIn, points: &[Vec2], tolerance: f64) -> Option<Vec<f64>> {
    let p = &entity.points;
    match entity.kind.as_str() {
        "line" if p.len() >= 4 => {
            let params = segment_cut_params(p, points, tolerance);
            if params.len() < 2 {
                return None;
            }
            let a = Vec2::new(p[0], p[1]);
            let b = Vec2::new(p[2], p[3]);
            let start = lerp(a, b, params[0]);
            let end = lerp(a, b, *params.last().unwrap());
            Some(vec![start.x, start.y, end.x, end.y])
        }
        "polyline" if p.len() >= 4 => {
            let params = polyline_cut_params(p, points, tolerance);
            if params.len() < 2 {
                return None;
            }
            let piece = slice_polyline(p, params[0], *params.last().unwrap());
            (piece.len() >= 4).then_some(piece)
        }
        "arc" if p.len() >= 5 => {
            let offsets = arc_cut_offsets(p, points, tolerance);
            if offsets.len() < 2 {
                return None;
            }
            Some(vec![
                p[0],
                p[1],
                p[2],
                normalize_angle(p[3] + offsets[0]),
                normalize_angle(p[3] + *offsets.last().unwrap()),
            ])
        }
        _ => None,
    }
}

/// 批量修剪：剪掉每个目标图元两端伸出边界的部分。
///
/// 输入 `{ "targets": [...], "boundaries": [...], "tolerance"?: 1e-6 }`，
/// 输出与 `split_at_points` 同构：`{ "splits": [{ "sourceId", "pieces" }], "skipped" }`。
///
/// 圆是闭合图元，"两端"没有定义——用交互式修剪（按点）处理。
pub fn trim_outer_json(input: &str) -> Result<String, String> {
    let parsed: BatchInput =
        serde_json::from_str(input).map_err(|error| format!("解析修剪输入失败: {error}"))?;
    let tolerance = if parsed.tolerance > 0.0 {
        parsed.tolerance
    } else {
        POINT_EPS
    };

    let mut splits = Vec::new();
    let mut skipped = 0usize;
    for target in &parsed.targets {
        let points = boundary_intersections(target, &parsed.boundaries);
        match trim_outer_piece(target, &points, tolerance) {
            Some(piece) => splits.push(SplitOut {
                source_id: target.id,
                pieces: vec![PieceOut {
                    kind: target.kind.clone(),
                    layer: target.layer.clone(),
                    points: piece,
                }],
            }),
            None => skipped += 1,
        }
    }

    let output = SplitOutput { splits, skipped };
    serde_json::to_string(&output).map_err(|error| format!("序列化修剪结果失败: {error}"))
}

// ── 延伸：射线求交 ─────────────────────────────────────────────

/// 射线 × 基元的交点（只保留射线正方向上的）。
fn ray_hits(origin: Vec2, direction: Vec2, primitive: &Prim) -> Vec<(f64, Vec2)> {
    let length_r = direction.x.hypot(direction.y);
    if length_r < 1e-12 {
        return Vec::new();
    }

    match primitive {
        Prim::Segment { a, b } => {
            let s = Vec2::new(b.x - a.x, b.y - a.y);
            let length_s = s.x.hypot(s.y);
            if length_s < 1e-12 {
                return Vec::new();
            }
            let denom = direction.x * s.y - direction.y * s.x;
            // 平行/共线：没有唯一交点，延伸不能"接上一条重合的线"
            if denom.abs() <= 1e-12 * length_r * length_s {
                return Vec::new();
            }
            let ac = Vec2::new(a.x - origin.x, a.y - origin.y);
            let t = (ac.x * s.y - ac.y * s.x) / denom;
            let u = (ac.x * direction.y - ac.y * direction.x) / denom;
            if t <= 1e-9 || u < -1e-9 || u > 1.0 + 1e-9 {
                return Vec::new();
            }
            vec![(t, Vec2::new(origin.x + t * direction.x, origin.y + t * direction.y))]
        }
        Prim::Circle { center, radius } | Prim::Arc { center, radius, .. } => {
            let fx = origin.x - center.x;
            let fy = origin.y - center.y;
            let qa = direction.x * direction.x + direction.y * direction.y;
            let qb = 2.0 * (fx * direction.x + fy * direction.y);
            let qc = fx * fx + fy * fy - radius * radius;
            let disc = qb * qb - 4.0 * qa * qc;
            if disc < 0.0 {
                return Vec::new();
            }
            let root = disc.max(0.0).sqrt();
            let candidates: Vec<f64> = if root < 1e-12 {
                vec![-qb / (2.0 * qa)]
            } else {
                vec![(-qb - root) / (2.0 * qa), (-qb + root) / (2.0 * qa)]
            };

            let mut out = Vec::new();
            for t in candidates {
                if t <= 1e-9 {
                    continue;
                }
                let point = Vec2::new(origin.x + t * direction.x, origin.y + t * direction.y);
                if let Prim::Arc { .. } = primitive {
                    if !point_on_curve(primitive, point) {
                        continue;
                    }
                }
                out.push((t, point));
            }
            out
        }
    }
}

/// 沿射线找最近的边界交点。
fn nearest_ray_hit(origin: Vec2, direction: Vec2, boundaries: &[EntityIn]) -> Option<Vec2> {
    let mut best: Option<(f64, Vec2)> = None;
    for boundary in boundaries {
        for primitive in entity_primitives(boundary) {
            for (t, point) in ray_hits(origin, direction, &primitive) {
                if best.map_or(true, |(best_t, _)| t < best_t) {
                    best = Some((t, point));
                }
            }
        }
    }
    best.map(|(_, point)| point)
}

/// 线段两端各自延伸到最近的边界（没有边界的端保持不动）。
fn extend_line_ends(p: &[f64], boundaries: &[EntityIn]) -> Option<Vec<f64>> {
    let start = Vec2::new(p[0], p[1]);
    let end = Vec2::new(p[2], p[3]);
    let mut new_start = start;
    let mut new_end = end;
    let mut changed = false;

    if let Some(hit) = nearest_ray_hit(start, Vec2::new(start.x - end.x, start.y - end.y), boundaries) {
        new_start = hit;
        changed = true;
    }
    if let Some(hit) = nearest_ray_hit(end, Vec2::new(end.x - start.x, end.y - start.y), boundaries) {
        new_end = hit;
        changed = true;
    }

    changed.then_some(vec![new_start.x, new_start.y, new_end.x, new_end.y])
}

/// 多段线两端沿首/末段方向延伸。
fn extend_polyline_ends(p: &[f64], boundaries: &[EntityIn]) -> Option<Vec<f64>> {
    let count = vertex_count(p);
    if count < 2 {
        return None;
    }
    let first = vertex_at(p, 0);
    let second = vertex_at(p, 1);
    let last = vertex_at(p, count - 1);
    let before_last = vertex_at(p, count - 2);

    let mut points = p.to_vec();
    let mut changed = false;
    if let Some(hit) = nearest_ray_hit(first, Vec2::new(first.x - second.x, first.y - second.y), boundaries) {
        points[0] = hit.x;
        points[1] = hit.y;
        changed = true;
    }
    if let Some(hit) = nearest_ray_hit(
        last,
        Vec2::new(last.x - before_last.x, last.y - before_last.y),
        boundaries,
    ) {
        let end = points.len();
        points[end - 2] = hit.x;
        points[end - 1] = hit.y;
        changed = true;
    }
    changed.then_some(points)
}

/// 圆弧两端沿同一个圆延伸：补集 `(span, 2π)` 里离两端最近的交点。
fn extend_arc_ends(p: &[f64], boundaries: &[EntityIn]) -> Option<Vec<f64>> {
    let center = Vec2::new(p[0], p[1]);
    let radius = p[2];
    let start = p[3];
    let end = p[4];
    let span = arc_span(start, end);
    // 整圆没有可延伸的补集
    if span >= TWO_PI - PARAM_EPS {
        return None;
    }

    let arc_circle = Prim::Circle { center, radius };
    let mut offsets: Vec<f64> = Vec::new();
    for boundary in boundaries {
        for primitive in entity_primitives(boundary) {
            for hit in primitive_intersections(&arc_circle, &primitive) {
                let offset = arc_offset((hit.y - center.y).atan2(hit.x - center.x), start);
                if offset > span + PARAM_EPS && offset < TWO_PI - PARAM_EPS {
                    offsets.push(offset);
                }
            }
        }
    }
    if offsets.is_empty() {
        return None;
    }
    offsets.sort_by(f64::total_cmp);

    let extend_end = offsets[0];
    let extend_start = *offsets.last().unwrap();
    let (new_start, new_end) = if extend_end < extend_start - PARAM_EPS {
        (
            normalize_angle(start + extend_start),
            normalize_angle(start + extend_end),
        )
    } else {
        // 补集太小，两端会撞上：只延伸终点端，保证不越过整圆
        (start, normalize_angle(start + extend_end))
    };

    Some(vec![center.x, center.y, radius, new_start, new_end])
}

/// 批量延伸：把每个目标图元的**两端**都延伸到最近的边界。
///
/// 输入输出与 `trim_outer` 同构。没有边界的端保持不动；
/// 两端都没有边界时该图元计入 `skipped`。
pub fn extend_ends_json(input: &str) -> Result<String, String> {
    let parsed: BatchInput =
        serde_json::from_str(input).map_err(|error| format!("解析延伸输入失败: {error}"))?;

    let mut splits = Vec::new();
    let mut skipped = 0usize;
    for target in &parsed.targets {
        let extended = match target.kind.as_str() {
            "line" if target.points.len() >= 4 => extend_line_ends(&target.points, &parsed.boundaries),
            "polyline" if target.points.len() >= 4 => {
                extend_polyline_ends(&target.points, &parsed.boundaries)
            }
            "arc" if target.points.len() >= 5 => extend_arc_ends(&target.points, &parsed.boundaries),
            // 圆是闭合图元，没有"端"
            _ => None,
        };
        match extended {
            Some(points) => splits.push(SplitOut {
                source_id: target.id,
                pieces: vec![PieceOut {
                    kind: target.kind.clone(),
                    layer: target.layer.clone(),
                    points,
                }],
            }),
            None => skipped += 1,
        }
    }

    let output = SplitOutput { splits, skipped };
    serde_json::to_string(&output).map_err(|error| format!("序列化延伸结果失败: {error}"))
}

#[derive(Deserialize)]
struct SplitInput {
    #[serde(default)]
    entities: Vec<EntityIn>,
    #[serde(default)]
    points: Vec<Vec<f64>>,
    #[serde(default)]
    tolerance: f64,
}

// ───────────────────────────── wasm 入口 ─────────────────────────────

/// wasm：批量求交。
#[wasm_bindgen]
pub fn intersections(json: &str) -> Result<String, JsError> {
    intersections_json(json).map_err(|error| JsError::new(&error))
}

/// wasm：按点批量切分。
#[wasm_bindgen]
pub fn split_at_points(json: &str) -> Result<String, JsError> {
    split_at_points_json(json).map_err(|error| JsError::new(&error))
}

/// wasm：批量修剪（剪掉两端伸出边界的部分）。
#[wasm_bindgen]
pub fn trim_outer(json: &str) -> Result<String, JsError> {
    trim_outer_json(json).map_err(|error| JsError::new(&error))
}

/// wasm：批量延伸（两端延伸到最近的边界）。
#[wasm_bindgen]
pub fn extend_ends(json: &str) -> Result<String, JsError> {
    extend_ends_json(json).map_err(|error| JsError::new(&error))
}

/// 内核版本（供 provenance 使用）。
#[wasm_bindgen]
pub fn version() -> String {
    env!("CARGO_PKG_VERSION").to_string()
}
