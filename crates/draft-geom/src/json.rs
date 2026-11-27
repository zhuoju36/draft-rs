//! JSON 编解码层：唯一的编码边界。
//!
//! 这里是"契约"与"几何"之间的适配层：输入 DTO → 几何类型 → 输出 DTO。
//! 换编码（列式数组、会话句柄）只动这一层。

use serde::{Deserialize, Serialize};

use crate::constants::POINT_EPS;
use crate::geom::entity::{entity_bbox, prepare, EntityIn, Prepared};
use crate::geom::extend::{extend_arc_ends, extend_line_ends, extend_polyline_ends};
use crate::geom::index::{BoundaryIndex, Sweep};
use crate::geom::intersect::{primitive_intersections, primitives_intersections};
use crate::geom::split::split_entity;
use crate::geom::trim::trim_outer_piece;
use crate::geom::vec::{BBox, Vec2};


// ───────────────────────────── 求交：批量入口 ─────────────────────────────

#[derive(Deserialize)]
pub struct IntersectInput {
    #[serde(default)]
    pub entities: Vec<EntityIn>,
}

#[derive(Serialize)]
pub struct IntersectionOut {
    pub x: f64,
    pub y: f64,
    /// 参与求交的第一个图元 id
    pub a: u32,
    /// 参与求交的第二个图元 id
    pub b: u32,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IntersectOutput {
    pub points: Vec<IntersectionOut>,
    /// 实际做了精确求交的图元对数（包围盒剪枝之后）
    pub tested_pairs: usize,
    /// 没有可求交几何的图元数
    pub skipped: usize,
}

/// 批量求交：`n` 个图元两两求交。
///
/// 输入 `{ "entities": [{ "id", "kind", "layer", "points" }] }`，
/// 输出 `{ "points": [{ "x", "y", "a", "b" }], "testedPairs", "skipped" }`。
pub fn intersections_json(input: &str) -> Result<String, String> {
    let parsed: IntersectInput =
        serde_json::from_str(input).map_err(|error| format!("解析求交输入失败: {error}"))?;

    // 基元只拆一次；候选对由扫描索引给出（不再两两比较全部图元）
    let (prepared, skipped) = prepare(&parsed.entities);
    let boxes: Vec<BBox> = prepared.iter().map(|item| item.bbox).collect();
    let candidates = Sweep::build(&boxes).pairs();

    let mut points: Vec<IntersectionOut> = Vec::new();
    let tested_pairs = candidates.len();
    for (left, right) in candidates {
        let left_item = &prepared[left];
        let right_item = &prepared[right];
        for point in primitives_intersections(&left_item.primitives, &right_item.primitives) {
            points.push(IntersectionOut {
                x: point.x,
                y: point.y,
                a: left_item.entity.id,
                b: right_item.entity.id,
            });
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

#[derive(Serialize)]
pub struct PieceOut {
    pub kind: String,
    pub layer: String,
    pub points: Vec<f64>,
    /// 场景会话分配的新图元 id；无状态通道为 `None`（客户端自己分配）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<u32>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SplitOut {
    pub source_id: u32,
    pub pieces: Vec<PieceOut>,
}

#[derive(Serialize)]
pub struct SplitOutput {
    pub splits: Vec<SplitOut>,
    /// 无法切分（点不在图元上 / 图元没有可切几何）的图元数
    pub skipped: usize,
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

    let mut cuts: Vec<Vec2> = parsed
        .points
        .iter()
        .filter(|pair| pair.len() >= 2)
        .map(|pair| Vec2::new(pair[0], pair[1]))
        .collect();
    sort_cuts(&mut cuts);

    let output = split_entities(&parsed.entities, &cuts, tolerance);
    serde_json::to_string(&output).map_err(|error| format!("序列化切分结果失败: {error}"))
}

/// 切点按 x 排序（切分时用二分缩小范围）。
fn sort_cuts(cuts: &mut Vec<Vec2>) {
    cuts.sort_by(|left, right| left.x.total_cmp(&right.x));
}

/// 按切点切分一批图元（`cuts` 必须已按 x 排序）。
fn split_entities(entities: &[EntityIn], cuts: &[Vec2], tolerance: f64) -> SplitOutput {
    let mut splits = Vec::new();
    let mut skipped = 0usize;
    for entity in entities {
        let Some(bbox) = entity_bbox(entity) else {
            skipped += 1;
            continue;
        };
        // 二分缩小候选切点：代价是「图元数 × 落在包围盒里的切点数」，
        // 而不是图元数 × 全部切点数
        let low = cuts.partition_point(|cut| cut.x < bbox.min_x - tolerance);
        let high = cuts.partition_point(|cut| cut.x <= bbox.max_x + tolerance);
        // 圆切开之后是**弧**：段还是圆的"形状"不成立，kind 必须跟着变。
        // 其余图元切开后类型不变。
        let piece_kind = if entity.kind == "circle" {
            "arc".to_string()
        } else {
            entity.kind.clone()
        };
        match split_entity(entity, &cuts[low..high], tolerance) {
            Some(pieces) => splits.push(SplitOut {
                source_id: entity.id,
                pieces: pieces
                    .into_iter()
                    .map(|points| PieceOut {
                        kind: piece_kind.clone(),
                        layer: entity.layer.clone(),
                        points,
                        id: None,
                    })
                    .collect(),
            }),
            None => skipped += 1,
        }
    }

    SplitOutput { splits, skipped }
}

// ───────────────────────────── 批量修剪 / 延伸 ─────────────────────────────

/// 批量运算的输入：目标是"要动的图元"，边界是"剪刀/尺子"。
#[derive(Deserialize)]
pub struct BatchInput {
    #[serde(default)]
    pub targets: Vec<EntityIn>,
    #[serde(default)]
    pub boundaries: Vec<EntityIn>,
    #[serde(default)]
    pub tolerance: f64,
}

/// 一个图元与可能相交的边界的交点（去重）。
///
/// 边界由扫描索引缩小到"包围盒可能相交"的那一批，再做精确求交；
/// 自反比较直接跳过（目标与边界是同一张图纸时很常见）。
pub fn boundary_intersections(
    target: &Prepared,
    boundaries: &[Prepared],
    sweep: &Sweep,
) -> Vec<Vec2> {
    let mut points: Vec<Vec2> = Vec::new();
    for index in sweep.query(target.bbox) {
        let boundary = &boundaries[index];
        if boundary.entity.id == target.entity.id {
            continue;
        }
        for primitive in &target.primitives {
            for boundary_primitive in &boundary.primitives {
                for hit in primitive_intersections(primitive, boundary_primitive) {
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

    let (targets, skipped) = prepare(&parsed.targets);
    let (boundaries, _) = prepare(&parsed.boundaries);
    let output = trim_outer_prepared(&targets, &boundaries, tolerance, skipped);
    serde_json::to_string(&output).map_err(|error| format!("序列化修剪结果失败: {error}"))
}

/// 修剪的核心（基于已预热的图元，JSON 与场景会话共用）。
pub fn trim_outer_prepared(
    targets: &[Prepared],
    boundaries: &[Prepared],
    tolerance: f64,
    skipped: usize,
) -> SplitOutput {
    // 边界只拆一次、索引只建一次：目标再多也不重复这项成本
    let boxes: Vec<BBox> = boundaries.iter().map(|item| item.bbox).collect();
    let sweep = Sweep::build(&boxes);

    let mut splits = Vec::new();
    let mut skipped = skipped;
    for target in targets {
        let points = boundary_intersections(target, boundaries, &sweep);
        match trim_outer_piece(target.entity, &points, tolerance) {
            Some(piece) => splits.push(SplitOut {
                source_id: target.entity.id,
                pieces: vec![PieceOut {
                    kind: target.entity.kind.clone(),
                    layer: target.entity.layer.clone(),
                    points: piece,
                    id: None,
                }],
            }),
            None => skipped += 1,
        }
    }

    SplitOutput { splits, skipped }
}

/// 批量延伸：把每个目标图元的**两端**都延伸到最近的边界。
///
/// 输入输出与 `trim_outer` 同构。没有边界的端保持不动；
/// 两端都没有边界时该图元计入 `skipped`。
pub fn extend_ends_json(input: &str) -> Result<String, String> {
    let parsed: BatchInput =
        serde_json::from_str(input).map_err(|error| format!("解析延伸输入失败: {error}"))?;

    let (targets, skipped) = prepare(&parsed.targets);
    let (boundaries, _) = prepare(&parsed.boundaries);
    let output = extend_ends_prepared(&targets, &boundaries, skipped);
    serde_json::to_string(&output).map_err(|error| format!("序列化延伸结果失败: {error}"))
}

/// 延伸的核心（基于已预热的图元，JSON 与场景会话共用）。
pub fn extend_ends_prepared(
    targets: &[Prepared],
    boundaries: &[Prepared],
    skipped: usize,
) -> SplitOutput {
    let boundary_boxes: Vec<BBox> = boundaries.iter().map(|item| item.bbox).collect();
    let index = BoundaryIndex::build(&boundary_boxes);

    let mut splits = Vec::new();
    let mut skipped = skipped;
    for target in targets {
        let points = &target.entity.points;
        let extended = match target.entity.kind.as_str() {
            "line" if points.len() >= 4 => extend_line_ends(points, boundaries, &index),
            "polyline" if points.len() >= 4 => extend_polyline_ends(points, boundaries, &index),
            "arc" if points.len() >= 5 => extend_arc_ends(points, boundaries, &index),
            // 圆是闭合图元，没有"端"
            _ => None,
        };
        match extended {
            Some(points) => splits.push(SplitOut {
                source_id: target.entity.id,
                pieces: vec![PieceOut {
                    kind: target.entity.kind.clone(),
                    layer: target.entity.layer.clone(),
                    points,
                    id: None,
                }],
            }),
            None => skipped += 1,
        }
    }

    SplitOutput { splits, skipped }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BreakOutput {
    pub splits: Vec<SplitOut>,
    pub skipped: usize,
    /// 找到的交点数（去重后）
    pub intersections: usize,
}

/// 求交 + 在交点处切分：**一次调用**完成，省掉一整趟实体序列化。
///
/// 客户端原先要发两次请求（求交 → 切分），两次都要把全部图元编码一遍。
/// 合并之后 Rust 内部直接复用交点，不再经过 JSON。
///
/// 输入 `{ "entities": [...], "tolerance"?: 1e-6 }`。
pub fn break_at_intersections_json(input: &str) -> Result<String, String> {
    let parsed: IntersectInput =
        serde_json::from_str(input).map_err(|error| format!("解析求交输入失败: {error}"))?;
    let output = break_entities(&parsed.entities);
    serde_json::to_string(&output).map_err(|error| format!("序列化打断结果失败: {error}"))
}

/// 求交 + 切分的核心（不经过 JSON，供 JSON / parcel 两条通道共用）。
pub fn break_entities(entities: &[EntityIn]) -> BreakOutput {
    let (prepared, skipped) = prepare(entities);
    let boxes: Vec<BBox> = prepared.iter().map(|item| item.bbox).collect();
    let candidates = Sweep::build(&boxes).pairs();

    let mut cuts: Vec<Vec2> = Vec::new();
    for (left, right) in candidates {
        let left_item = &prepared[left];
        let right_item = &prepared[right];
        cuts.extend(primitives_intersections(
            &left_item.primitives,
            &right_item.primitives,
        ));
    }
    cuts.sort_by(|left, right| {
        left.x
            .total_cmp(&right.x)
            .then(left.y.total_cmp(&right.y))
    });
    cuts.dedup_by(|left, right| left.distance_to(*right) <= POINT_EPS);
    let intersections = cuts.len();

    BreakOutput {
        splits: split_entities(entities, &cuts, POINT_EPS).splits,
        skipped,
        intersections,
    }
}

#[derive(Deserialize)]
pub struct SplitInput {
    #[serde(default)]
    pub entities: Vec<EntityIn>,
    #[serde(default)]
    pub points: Vec<Vec<f64>>,
    #[serde(default)]
    pub tolerance: f64,
}
