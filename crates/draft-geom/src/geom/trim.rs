//! 批量修剪：剪掉两端伸出边界的部分。

use crate::geom::entity::EntityIn;
use crate::geom::split::{
    arc_cut_offsets, polyline_cut_params, segment_cut_params, slice_polyline,
};
use crate::geom::vec::{lerp, normalize_angle, Vec2};

/// 剪掉两端伸出边界的部分：只保留**最外侧两个交点之间**的那一段。
pub fn trim_outer_piece(entity: &EntityIn, points: &[Vec2], tolerance: f64) -> Option<Vec<f64>> {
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
