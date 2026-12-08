//! 批量延伸：两端延伸到最近的边界。

use crate::constants::{PARAM_EPS, TWO_PI};
use crate::geom::entity::{vertex_at, vertex_count, Prepared, Prim};
use crate::geom::index::BoundaryIndex;
use crate::geom::intersect::{nearest_ray_hit, primitive_intersections};
use crate::geom::vec::{arc_offset, arc_span, normalize_angle, Vec2};

/// 线段两端各自延伸到最近的边界（没有边界的端保持不动）。
pub fn extend_line_ends(
    p: &[f64],
    boundaries: &[Prepared],
    index: &BoundaryIndex,
) -> Option<Vec<f64>> {
    let start = Vec2::new(p[0], p[1]);
    let end = Vec2::new(p[2], p[3]);
    let mut new_start = start;
    let mut new_end = end;
    let mut changed = false;

    if let Some(hit) = nearest_ray_hit(
        start,
        Vec2::new(start.x - end.x, start.y - end.y),
        boundaries,
        index,
    ) {
        new_start = hit;
        changed = true;
    }
    if let Some(hit) = nearest_ray_hit(
        end,
        Vec2::new(end.x - start.x, end.y - start.y),
        boundaries,
        index,
    ) {
        new_end = hit;
        changed = true;
    }

    changed.then_some(vec![new_start.x, new_start.y, new_end.x, new_end.y])
}

/// 多段线两端沿首/末段方向延伸。
pub fn extend_polyline_ends(
    p: &[f64],
    boundaries: &[Prepared],
    index: &BoundaryIndex,
) -> Option<Vec<f64>> {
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
    if let Some(hit) = nearest_ray_hit(
        first,
        Vec2::new(first.x - second.x, first.y - second.y),
        boundaries,
        index,
    ) {
        points[0] = hit.x;
        points[1] = hit.y;
        changed = true;
    }
    if let Some(hit) = nearest_ray_hit(
        last,
        Vec2::new(last.x - before_last.x, last.y - before_last.y),
        boundaries,
        index,
    ) {
        let end = points.len();
        points[end - 2] = hit.x;
        points[end - 1] = hit.y;
        changed = true;
    }
    changed.then_some(points)
}

/// 圆弧两端沿同一个圆延伸：补集 `(span, 2π)` 里离两端最近的交点。
pub fn extend_arc_ends(
    p: &[f64],
    boundaries: &[Prepared],
    _index: &BoundaryIndex,
) -> Option<Vec<f64>> {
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
        for primitive in &boundary.primitives {
            for hit in primitive_intersections(&arc_circle, primitive) {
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
