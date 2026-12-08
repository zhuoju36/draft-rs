//! 图元与它的基元拆分。

use serde::Deserialize;

use crate::geom::vec::{BBox, Vec2};

/// 输入图元：扁平表示 + id（输出要指回原图元，所以必须有 id）。
#[derive(Deserialize, Clone)]
pub struct EntityIn {
    pub id: u32,
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub layer: String,
    #[serde(default)]
    pub points: Vec<f64>,
}

/// 求交用的基元：线段 / 圆 / 弧。
#[derive(Clone, Copy, Debug)]
pub enum Prim {
    Segment {
        a: Vec2,
        b: Vec2,
    },
    Circle {
        center: Vec2,
        radius: f64,
    },
    Arc {
        center: Vec2,
        radius: f64,
        start: f64,
        end: f64,
    },
}

// ───────────────────────────── 图元 → 基元 ─────────────────────────────

pub fn entity_primitives(entity: &EntityIn) -> Vec<Prim> {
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
pub fn entity_bbox(entity: &EntityIn) -> Option<BBox> {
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

// ───────────────────────────── 切分：按点 ─────────────────────────────

pub fn vertex_count(points: &[f64]) -> usize {
    points.len() / 2
}

pub fn vertex_at(points: &[f64], index: usize) -> Vec2 {
    Vec2::new(points[index * 2], points[index * 2 + 1])
}

/// 一次批量运算的准备工作：基元只拆一次、包围盒只算一次。
///
/// 之前每个图元对都会重拆基元（实测 1000 图元 × 1000 边界 = 100 万次分配），
/// 现在整批只拆一次，后续所有操作复用。
pub struct Prepared<'a> {
    pub entity: &'a EntityIn,
    pub bbox: BBox,
    pub primitives: Vec<Prim>,
}

impl<'a> Prepared<'a> {
    pub fn new(entity: &'a EntityIn) -> Option<Self> {
        let primitives = entity_primitives(entity);
        if primitives.is_empty() {
            return None;
        }
        let bbox = entity_bbox(entity)?;
        Some(Self {
            entity,
            bbox,
            primitives,
        })
    }
}

/// 批量准备；返回（可用图元，无法处理的图元数）。
pub fn prepare<'a>(entities: &'a [EntityIn]) -> (Vec<Prepared<'a>>, usize) {
    let mut prepared = Vec::with_capacity(entities.len());
    let mut skipped = 0usize;
    for entity in entities {
        match Prepared::new(entity) {
            Some(item) => prepared.push(item),
            None => skipped += 1,
        }
    }
    (prepared, skipped)
}

/// 按 id 选出一批图元并预热（场景会话用）。
pub fn prepare_selected<'a>(entities: &'a [EntityIn], ids: &[u32]) -> (Vec<Prepared<'a>>, usize) {
    use std::collections::HashSet;

    let wanted: HashSet<u32> = ids.iter().copied().collect();
    let mut prepared = Vec::with_capacity(wanted.len());
    let mut skipped = 0usize;
    for entity in entities {
        if !wanted.contains(&entity.id) {
            continue;
        }
        match Prepared::new(entity) {
            Some(item) => prepared.push(item),
            None => skipped += 1,
        }
    }
    (prepared, skipped)
}
