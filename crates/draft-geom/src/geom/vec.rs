//! 基础几何类型：点、包围盒、角度与投影。

use crate::constants::{PARAM_EPS, POINT_EPS, TWO_PI};


// ───────────────────────────── 基础类型 ─────────────────────────────

#[derive(Clone, Copy, Debug)]
pub struct Vec2 {
    pub x: f64,
    pub y: f64,
}

impl Vec2 {
    pub fn new(x: f64, y: f64) -> Self {
        Self { x, y }
    }

    pub fn distance_to(self, other: Vec2) -> f64 {
        (self.x - other.x).hypot(self.y - other.y)
    }
}

/// 轴对齐包围盒（求交剪枝用）。
#[derive(Clone, Copy, Debug)]
pub struct BBox {
    pub min_x: f64,
    pub min_y: f64,
    pub max_x: f64,
    pub max_y: f64,
}

impl BBox {
    /// 两个包围盒是否可能相交（索引用；测试里也用它做暴力对照）。
    #[allow(dead_code)]
    pub fn intersects(self, other: BBox) -> bool {
        // 留一点余量：相切/端点接触也算"可能相交"，交给精确求交判定
        self.min_x <= other.max_x + POINT_EPS
            && other.min_x <= self.max_x + POINT_EPS
            && self.min_y <= other.max_y + POINT_EPS
            && other.min_y <= self.max_y + POINT_EPS
    }
}

// ───────────────────────────── 角度与投影 ─────────────────────────────

/// 归一化到 [0, 2π)。
pub fn normalize_angle(angle: f64) -> f64 {
    let wrapped = angle % TWO_PI;
    if wrapped < 0.0 {
        wrapped + TWO_PI
    } else {
        wrapped
    }
}

/// 圆弧跨度；起止角重合按整圆处理（与 bio 的 `arcPolyline` 同一约定）。
pub fn arc_span(start: f64, end: f64) -> f64 {
    let span = normalize_angle(end - start);
    if span < PARAM_EPS {
        TWO_PI
    } else {
        span
    }
}

pub fn arc_offset(angle: f64, start: f64) -> f64 {
    normalize_angle(angle - start)
}

/// 点到线段的投影：返回参数 t（夹到 [0,1]）、投影点、距离。
pub fn project_on_segment(point: Vec2, a: Vec2, b: Vec2) -> (f64, Vec2, f64) {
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

pub fn lerp(a: Vec2, b: Vec2, t: f64) -> Vec2 {
    Vec2::new(a.x + (b.x - a.x) * t, a.y + (b.y - a.y) * t)
}
