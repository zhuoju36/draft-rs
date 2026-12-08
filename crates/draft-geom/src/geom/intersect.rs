//! 基元求交与射线求交。

use crate::constants::POINT_EPS;
use crate::geom::entity::{Prepared, Prim};
use crate::geom::index::{ray_intersects_bbox, BoundaryIndex};
use crate::geom::vec::{arc_offset, arc_span, lerp, Vec2};

// ───────────────────────────── 求交 ─────────────────────────────

/// 线段 × 线段。
///
/// 平行且共线时：只在**一个点相接**才算交点（首尾相接的两段线很常见），
/// 重叠成一整段则有无穷多交点，不给出"唯一交点"。
pub fn segment_segment(a1: Vec2, a2: Vec2, b1: Vec2, b2: Vec2) -> Option<Vec2> {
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
pub fn segment_circle(a: Vec2, b: Vec2, center: Vec2, radius: f64) -> Vec<Vec2> {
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
        if !out
            .iter()
            .any(|existing: &Vec2| existing.distance_to(point) <= POINT_EPS)
        {
            out.push(point);
        }
    }
    out
}

/// 圆 × 圆。同心（含完全重合）没有孤立交点。
pub fn circle_circle(c1: Vec2, r1: f64, c2: Vec2, r2: f64) -> Vec<Vec2> {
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
    vec![Vec2::new(mx + ox, my + oy), Vec2::new(mx - ox, my - oy)]
}

/// 点是否落在圆/弧基元上（弧还要在角度区间内）。
pub fn point_on_curve(curve: &Prim, point: Vec2) -> bool {
    match curve {
        Prim::Circle { .. } => true,
        Prim::Arc {
            center, start, end, ..
        } => {
            let angle = (point.y - center.y).atan2(point.x - center.x);
            let span = arc_span(*start, *end);
            let offset = arc_offset(angle, *start);
            offset <= span + 1e-9
        }
        Prim::Segment { .. } => false,
    }
}

pub fn primitive_intersections(left: &Prim, right: &Prim) -> Vec<Vec2> {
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
        (
            Prim::Segment { a, b },
            Prim::Arc {
                center,
                radius,
                start,
                end,
            },
        ) => segment_circle(*a, *b, *center, *radius)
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
            .collect(),
        (
            Prim::Arc {
                center,
                radius,
                start,
                end,
            },
            Prim::Segment { a, b },
        ) => {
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
            Prim::Circle {
                center: c1,
                radius: r1,
            },
            Prim::Circle {
                center: c2,
                radius: r2,
            },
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
            Prim::Arc {
                center: c1,
                radius: r1,
                start: s1,
                end: e1,
            },
            Prim::Arc {
                center: c2,
                radius: r2,
                start: s2,
                end: e2,
            },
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
pub fn primitives_intersections(left: &[Prim], right: &[Prim]) -> Vec<Vec2> {
    let mut out: Vec<Vec2> = Vec::new();
    for pa in left {
        for pb in right {
            for point in primitive_intersections(pa, pb) {
                if !out
                    .iter()
                    .any(|existing| existing.distance_to(point) <= POINT_EPS)
                {
                    out.push(point);
                }
            }
        }
    }
    out
}

// ── 延伸：射线求交 ─────────────────────────────────────────────

/// 射线 × 基元的交点（只保留射线正方向上的）。
pub fn ray_hits(origin: Vec2, direction: Vec2, primitive: &Prim) -> Vec<(f64, Vec2)> {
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
            vec![(
                t,
                Vec2::new(origin.x + t * direction.x, origin.y + t * direction.y),
            )]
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
pub fn nearest_ray_hit(
    origin: Vec2,
    direction: Vec2,
    boundaries: &[Prepared],
    index: &BoundaryIndex,
) -> Option<Vec2> {
    let mut best: Option<(f64, Vec2)> = None;
    for boundary_index in index.candidates(origin, direction) {
        let boundary = &boundaries[boundary_index];
        // 射线穿过盒子才值得精确求交
        if !ray_intersects_bbox(origin, direction, &boundary.bbox) {
            continue;
        }
        for primitive in &boundary.primitives {
            for (t, point) in ray_hits(origin, direction, primitive) {
                if best.map_or(true, |(best_t, _)| t < best_t) {
                    best = Some((t, point));
                }
            }
        }
    }
    best.map(|(_, point)| point)
}
