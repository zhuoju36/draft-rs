//! 按点切分：参数换算与切分实现。

use crate::constants::{PARAM_EPS, TWO_PI};
use crate::geom::entity::{vertex_at, vertex_count, EntityIn};
use crate::geom::vec::{arc_offset, arc_span, lerp, normalize_angle, project_on_segment, Vec2};

/// 多段线全局参数 u 处的点：`u = 段号 + 段内参数`。
pub fn point_at_param(points: &[f64], u: f64) -> Vec2 {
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
    lerp(
        vertex_at(points, index),
        vertex_at(points, index + 1),
        local,
    )
}

/// 截取多段线 [uFrom, uTo] 的一段；端点落在段中间时插值补点。
pub fn slice_polyline(points: &[f64], u_from: f64, u_to: f64) -> Vec<f64> {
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
pub fn locate_on_polyline(points: &[f64], point: Vec2) -> Option<(f64, f64)> {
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

pub fn sort_dedupe(values: &mut Vec<f64>) {
    values.sort_by(f64::total_cmp);
    values.dedup_by(|left, right| (*left - *right).abs() <= PARAM_EPS);
}

/// 线段上的切点参数（只保留严格在内部的）。
pub fn segment_cut_params(points: &[f64], cuts: &[Vec2], tolerance: f64) -> Vec<f64> {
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

pub fn split_segment(points: &[f64], params: &[f64]) -> Vec<Vec<f64>> {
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

pub fn polyline_cut_params(points: &[f64], cuts: &[Vec2], tolerance: f64) -> Vec<f64> {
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

pub fn split_polyline(points: &[f64], params: &[f64]) -> Vec<Vec<f64>> {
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

pub fn arc_cut_offsets(points: &[f64], cuts: &[Vec2], tolerance: f64) -> Vec<f64> {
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

pub fn split_arc(points: &[f64], offsets: &[f64]) -> Vec<Vec<f64>> {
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

pub fn circle_cut_angles(points: &[f64], cuts: &[Vec2], tolerance: f64) -> Vec<f64> {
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

pub fn split_circle(points: &[f64], angles: &[f64]) -> Vec<Vec<f64>> {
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

pub fn split_entity(entity: &EntityIn, cuts: &[Vec2], tolerance: f64) -> Option<Vec<Vec<f64>>> {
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
