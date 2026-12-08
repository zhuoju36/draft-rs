//! 原生测试：求交与切分的**语义**。
//!
//! 与 `draft-io` 的测试同一套路：不经过 wasm，`cargo test` 几秒钟跑完。
//! wasm 只验证"能编译、能导出"，语义正确性全在这里锁住。

use serde_json::{json, Value};

/// 调批量求交，返回 `(points, tested_pairs, skipped)`。
/// `intersect` 的返回值：交点 `(x, y, 图元 a, 图元 b)`、跳过数、图元数。
type IntersectResult = (Vec<(f64, f64, u32, u32)>, usize, usize);

fn intersect(entities: Value) -> IntersectResult {
    let input = json!({ "entities": entities }).to_string();
    let output = draft_geom::intersections_json(&input).expect("求交应成功");
    let value: Value = serde_json::from_str(&output).expect("应产出合法 JSON");
    let points = value["points"]
        .as_array()
        .expect("points 应为数组")
        .iter()
        .map(|point| {
            (
                point["x"].as_f64().unwrap(),
                point["y"].as_f64().unwrap(),
                point["a"].as_u64().unwrap() as u32,
                point["b"].as_u64().unwrap() as u32,
            )
        })
        .collect();
    (
        points,
        value["testedPairs"].as_u64().unwrap() as usize,
        value["skipped"].as_u64().unwrap() as usize,
    )
}

/// 调按点切分，返回 `[(source_id, [pieces])]`。
fn split(entities: Value, points: Vec<(f64, f64)>) -> Vec<(u32, Vec<Vec<f64>>)> {
    let input = json!({
        "entities": entities,
        "points": points.iter().map(|(x, y)| json!([x, y])).collect::<Vec<_>>(),
    })
    .to_string();
    let output = draft_geom::split_at_points_json(&input).expect("切分应成功");
    let value: Value = serde_json::from_str(&output).expect("应产出合法 JSON");
    value["splits"]
        .as_array()
        .expect("splits 应为数组")
        .iter()
        .map(|split| {
            (
                split["sourceId"].as_u64().unwrap() as u32,
                split["pieces"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|piece| {
                        piece["points"]
                            .as_array()
                            .unwrap()
                            .iter()
                            .map(|value| value.as_f64().unwrap())
                            .collect()
                    })
                    .collect(),
            )
        })
        .collect()
}

fn line(id: u32, points: [f64; 4]) -> Value {
    json!({ "id": id, "kind": "line", "layer": "梁", "points": points })
}

fn polyline(id: u32, points: Vec<f64>) -> Value {
    json!({ "id": id, "kind": "polyline", "layer": "梁", "points": points })
}

fn circle(id: u32, cx: f64, cy: f64, r: f64) -> Value {
    json!({ "id": id, "kind": "circle", "layer": "柱", "points": [cx, cy, r] })
}

fn arc(id: u32, cx: f64, cy: f64, r: f64, start: f64, end: f64) -> Value {
    json!({ "id": id, "kind": "arc", "layer": "梁", "points": [cx, cy, r, start, end] })
}

fn near(a: f64, b: f64) -> bool {
    (a - b).abs() <= 1e-9
}

// ───────────────────────────── 求交 ─────────────────────────────

#[test]
fn line_line_cross() {
    let (points, _, _) = intersect(json!([
        line(1, [0.0, 0.0, 10.0, 10.0]),
        line(2, [0.0, 10.0, 10.0, 0.0])
    ]));
    assert_eq!(points.len(), 1);
    let (x, y, a, b) = points[0];
    assert!(
        near(x, 5.0) && near(y, 5.0),
        "交点应是 (5,5)，实际 ({x},{y})"
    );
    assert_eq!((a, b), (1, 2));
}

#[test]
fn line_line_parallel_and_collinear() {
    // 平行（斜线，包围盒相交 → 会走到精确判定，但平行无交点）
    let (points, tested, _) = intersect(json!([
        line(1, [0.0, 0.0, 10.0, 10.0]),
        line(2, [0.0, 1.0, 10.0, 11.0])
    ]));
    assert!(points.is_empty(), "平行线无交点");
    assert_eq!(tested, 1, "包围盒相交，做了精确判定");

    // 共线首尾相接：1 个交点
    let (points, _, _) = intersect(json!([
        line(1, [0.0, 0.0, 10.0, 0.0]),
        line(2, [10.0, 0.0, 20.0, 0.0])
    ]));
    assert_eq!(points.len(), 1);
    assert!(near(points[0].0, 10.0));

    // 共线重叠：无穷多交点，不报
    let (points, _, _) = intersect(json!([
        line(1, [0.0, 0.0, 10.0, 0.0]),
        line(2, [5.0, 0.0, 15.0, 0.0])
    ]));
    assert!(points.is_empty(), "重叠段不该给出唯一交点");
}

#[test]
fn line_circle_two_points() {
    let (points, _, _) = intersect(json!([
        line(1, [-5.0, 0.0, 5.0, 0.0]),
        circle(2, 0.0, 0.0, 2.0)
    ]));
    assert_eq!(points.len(), 2);
    let xs: Vec<f64> = points.iter().map(|point| point.0).collect();
    assert!(xs.iter().any(|x| near(*x, -2.0)) && xs.iter().any(|x| near(*x, 2.0)));
}

#[test]
fn line_arc_filters_by_angle_range() {
    // 四分之一圆：只保留第一象限
    let quarter = arc(2, 0.0, 0.0, 2.0, 0.0, std::f64::consts::FRAC_PI_2);
    let (points, _, _) = intersect(json!([line(1, [-5.0, 0.0, 5.0, 0.0]), quarter]));
    assert_eq!(points.len(), 1, "圆的两个交点只有一个落在弧上");
    assert!(near(points[0].0, 2.0) && near(points[0].1, 0.0));
}

#[test]
fn circle_circle_two_points() {
    let (points, _, _) = intersect(json!([circle(1, 0.0, 0.0, 1.0), circle(2, 1.0, 0.0, 1.0)]));
    assert_eq!(points.len(), 2);
    for (x, _, _, _) in &points {
        assert!(near(*x, 0.5));
    }
}

#[test]
fn bbox_pruning_skips_far_pairs() {
    // 三条相距很远的线：只有真正相邻的才需要精确求交
    let (points, tested, _) = intersect(json!([
        line(1, [0.0, 0.0, 1.0, 0.0]),
        line(2, [100.0, 100.0, 101.0, 100.0]),
        line(3, [200.0, 200.0, 201.0, 200.0]),
    ]));
    assert!(points.is_empty());
    assert_eq!(tested, 0, "包围盒都不相交，精确判定一次都不该做");
}

#[test]
fn unsupported_entities_are_counted() {
    let (points, tested, skipped) = intersect(json!([
        line(1, [0.0, 0.0, 10.0, 0.0]),
        line(2, [5.0, -5.0, 5.0, 5.0]),
        json!({ "id": 3, "kind": "text", "layer": "标注", "points": [1.0, 1.0], "text": "B1" }),
        json!({ "id": 4, "kind": "point", "layer": "标注", "points": [2.0, 2.0] }),
        json!({ "id": 5, "kind": "other", "layer": "0", "points": [] }),
    ]));
    assert_eq!(points.len(), 1, "只有两条线相交");
    assert_eq!(tested, 1);
    assert_eq!(skipped, 3, "文字、点、other 都应如实计入 skipped");
}

#[test]
fn output_is_deterministic() {
    let entities = json!([
        line(3, [0.0, 0.0, 10.0, 10.0]),
        line(1, [0.0, 10.0, 10.0, 0.0]),
        line(2, [-5.0, 5.0, 5.0, 5.0]),
    ]);
    let first =
        draft_geom::intersections_json(&json!({ "entities": entities }).to_string()).unwrap();
    let second =
        draft_geom::intersections_json(&json!({ "entities": entities }).to_string()).unwrap();
    assert_eq!(first, second, "同样的输入必须给出同样的顺序");
}

// ───────────────────────────── 切分 ─────────────────────────────

#[test]
fn split_line_at_middle() {
    let splits = split(json!([line(7, [0.0, 0.0, 10.0, 0.0])]), vec![(4.0, 0.0)]);
    assert_eq!(splits.len(), 1);
    let (source_id, pieces) = &splits[0];
    assert_eq!(*source_id, 7);
    assert_eq!(pieces.len(), 2);
    assert_eq!(pieces[0], vec![0.0, 0.0, 4.0, 0.0]);
    assert_eq!(pieces[1], vec![4.0, 0.0, 10.0, 0.0]);
}

#[test]
fn split_line_at_two_points_keeps_material() {
    // 批量切分**不删材料**：两点之间那段保留
    let splits = split(
        json!([line(1, [0.0, 0.0, 10.0, 0.0])]),
        vec![(3.0, 0.0), (7.0, 0.0)],
    );
    let pieces = &splits[0].1;
    assert_eq!(pieces.len(), 3);
    assert_eq!(pieces[1], vec![3.0, 0.0, 7.0, 0.0], "中间段必须保留");
}

#[test]
fn split_line_ignores_endpoints_and_far_points() {
    // 端点不切；不在线段上的点不切；tolerance 之外不切
    let splits = split(
        json!([line(1, [0.0, 0.0, 10.0, 0.0])]),
        vec![(0.0, 0.0), (5.0, 3.0)],
    );
    assert!(splits.is_empty(), "没有有效切点就不该产出切分结果");
}

#[test]
fn split_polyline_at_vertex_and_mid_segment() {
    let entity = polyline(2, vec![0.0, 0.0, 5.0, 0.0, 10.0, 5.0]);

    // 顶点处
    let splits = split(json!([entity.clone()]), vec![(5.0, 0.0)]);
    let pieces = &splits[0].1;
    assert_eq!(pieces.len(), 2);
    assert_eq!(pieces[0], vec![0.0, 0.0, 5.0, 0.0]);
    assert_eq!(pieces[1], vec![5.0, 0.0, 10.0, 5.0]);

    // 段中间：插值补点
    let splits = split(json!([entity]), vec![(2.5, 0.0)]);
    let pieces = &splits[0].1;
    assert_eq!(pieces.len(), 2);
    assert_eq!(pieces[0], vec![0.0, 0.0, 2.5, 0.0]);
    assert_eq!(pieces[1], vec![2.5, 0.0, 5.0, 0.0, 10.0, 5.0]);
}

#[test]
fn split_arc_by_angle() {
    let entity = arc(3, 0.0, 0.0, 5.0, 0.0, std::f64::consts::PI);
    let splits = split(json!([entity]), vec![(0.0, 5.0)]);
    let pieces = &splits[0].1;
    assert_eq!(pieces.len(), 2);
    assert!(near(pieces[0][3], 0.0) && near(pieces[0][4], std::f64::consts::FRAC_PI_2));
    assert!(
        near(pieces[1][3], std::f64::consts::FRAC_PI_2) && near(pieces[1][4], std::f64::consts::PI)
    );
}

#[test]
fn split_circle_needs_two_points_and_becomes_arcs() {
    // 一个点切不开圆
    let splits = split(json!([circle(4, 0.0, 0.0, 2.0)]), vec![(2.0, 0.0)]);
    assert!(splits.is_empty(), "单点切不开圆");

    // 两个点 → 两段弧，拼回去还是整圆
    let splits = split(
        json!([circle(4, 0.0, 0.0, 2.0)]),
        vec![(2.0, 0.0), (0.0, 2.0)],
    );
    let pieces = &splits[0].1;
    assert_eq!(pieces.len(), 2);
    assert!(pieces.iter().all(|piece| piece.len() == 5));

    // 切开的圆是**弧**，不是圆——类型必须跟着变
    let input = json!({
        "entities": [circle(4, 0.0, 0.0, 2.0)],
        "points": [[2.0, 0.0], [0.0, 2.0]],
    })
    .to_string();
    let value: Value =
        serde_json::from_str(&draft_geom::split_at_points_json(&input).unwrap()).unwrap();
    let kinds: Vec<&str> = value["splits"][0]["pieces"]
        .as_array()
        .unwrap()
        .iter()
        .map(|piece| piece["kind"].as_str().unwrap())
        .collect();
    assert_eq!(kinds, vec!["arc", "arc"]);
    assert!(pieces
        .iter()
        .any(|piece| near(piece[3], 0.0) && near(piece[4], std::f64::consts::FRAC_PI_2)));
    assert!(pieces
        .iter()
        .any(|piece| near(piece[3], std::f64::consts::FRAC_PI_2) && near(piece[4], 0.0)));
}

#[test]
fn split_circle_three_points_three_arcs() {
    let splits = split(
        json!([circle(4, 0.0, 0.0, 1.0)]),
        vec![(1.0, 0.0), (0.0, 1.0), (-1.0, 0.0)],
    );
    assert_eq!(splits[0].1.len(), 3);
}

#[test]
fn split_does_not_touch_unmatched_entities() {
    let splits = split(
        json!([
            line(1, [0.0, 0.0, 10.0, 0.0]),
            line(2, [0.0, 5.0, 10.0, 5.0]),
        ]),
        vec![(5.0, 0.0)],
    );
    assert_eq!(splits.len(), 1, "只有真正被切开的图元出现");
    assert_eq!(splits[0].0, 1);
}

#[test]
fn split_respects_tolerance() {
    let input = json!({
        "entities": [line(1, [0.0, 0.0, 10.0, 0.0])],
        "points": [[5.0, 0.2]],
        "tolerance": 0.1,
    })
    .to_string();
    let value: Value =
        serde_json::from_str(&draft_geom::split_at_points_json(&input).unwrap()).unwrap();
    assert!(
        value["splits"].as_array().unwrap().is_empty(),
        "0.2 超出 0.1 容差，不该切"
    );

    let input = json!({
        "entities": [line(1, [0.0, 0.0, 10.0, 0.0])],
        "points": [[5.0, 0.2]],
        "tolerance": 0.3,
    })
    .to_string();
    let value: Value =
        serde_json::from_str(&draft_geom::split_at_points_json(&input).unwrap()).unwrap();
    assert_eq!(value["splits"].as_array().unwrap().len(), 1);
}

// ───────────────────────────── 端到端 ─────────────────────────────

#[test]
fn intersect_then_split_turns_crossing_lines_into_four() {
    // 两条交叉线 → 1 个交点 → 每条各切成两段
    let entities = json!([
        line(1, [0.0, 0.0, 10.0, 10.0]),
        line(2, [0.0, 10.0, 10.0, 0.0])
    ]);
    let (points, _, _) = intersect(entities.clone());
    assert_eq!(points.len(), 1);

    let cuts: Vec<(f64, f64)> = points.iter().map(|(x, y, _, _)| (*x, *y)).collect();
    let splits = split(entities, cuts);
    assert_eq!(splits.len(), 2, "两条线都被切开");
    let total: usize = splits.iter().map(|(_, pieces)| pieces.len()).sum();
    assert_eq!(total, 4);
}

#[test]
fn empty_input_is_not_an_error() {
    let (points, tested, skipped) = intersect(json!([]));
    assert!(points.is_empty());
    assert_eq!((tested, skipped), (0, 0));

    let splits = split(json!([]), vec![(0.0, 0.0)]);
    assert!(splits.is_empty());
}

#[test]
fn malformed_input_reports_error() {
    assert!(draft_geom::intersections_json("{").is_err());
    assert!(draft_geom::split_at_points_json("not json").is_err());
}

// ───────────────────── 批量修剪 / 延伸 ─────────────────────

/// 调一次批量运算，返回 `[(source_id, [pieces])]`。
fn batch(
    operation: fn(&str) -> Result<String, String>,
    targets: Value,
    boundaries: Value,
) -> Vec<(u32, Vec<Vec<f64>>)> {
    let input = json!({ "targets": targets, "boundaries": boundaries }).to_string();
    let output = operation(&input).expect("批量运算应成功");
    let value: Value = serde_json::from_str(&output).expect("应产出合法 JSON");
    value["splits"]
        .as_array()
        .expect("splits 应为数组")
        .iter()
        .map(|split| {
            (
                split["sourceId"].as_u64().unwrap() as u32,
                split["pieces"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|piece| {
                        piece["points"]
                            .as_array()
                            .unwrap()
                            .iter()
                            .map(|value| value.as_f64().unwrap())
                            .collect()
                    })
                    .collect(),
            )
        })
        .collect()
}

fn trim_targets(targets: Value, boundaries: Value) -> Vec<(u32, Vec<Vec<f64>>)> {
    batch(draft_geom::trim_outer_json, targets, boundaries)
}

fn extend_targets(targets: Value, boundaries: Value) -> Vec<(u32, Vec<Vec<f64>>)> {
    batch(draft_geom::extend_ends_json, targets, boundaries)
}

#[test]
fn trim_outer_keeps_between_outermost_cuts() {
    let splits = trim_targets(
        json!([line(1, [0.0, 0.0, 20.0, 0.0])]),
        json!([
            line(2, [5.0, -5.0, 5.0, 5.0]),
            line(3, [15.0, -5.0, 15.0, 5.0])
        ]),
    );
    assert_eq!(splits.len(), 1);
    assert_eq!(splits[0].0, 1);
    assert_eq!(splits[0].1, vec![vec![5.0, 0.0, 15.0, 0.0]]);
}

#[test]
fn trim_outer_skips_entities_with_fewer_than_two_cuts() {
    // 一条边界只切一刀：不知道该留哪边，跳过而不是猜
    let splits = trim_targets(
        json!([line(1, [0.0, 0.0, 20.0, 0.0])]),
        json!([line(2, [5.0, -5.0, 5.0, 5.0])]),
    );
    assert!(splits.is_empty(), "只切一刀时不做修剪");

    // 边界正好落在端点上：端点上的交点不算切点
    let splits = trim_targets(
        json!([line(1, [0.0, 0.0, 20.0, 0.0])]),
        json!([line(2, [20.0, -5.0, 20.0, 5.0])]),
    );
    assert!(splits.is_empty());
}

#[test]
fn trim_outer_polyline_and_circle() {
    let splits = trim_targets(
        json!([polyline(1, vec![0.0, 0.0, 20.0, 0.0, 20.0, 10.0])]),
        json!([
            line(2, [5.0, -5.0, 5.0, 5.0]),
            line(3, [15.0, -5.0, 15.0, 5.0])
        ]),
    );
    assert_eq!(splits.len(), 1);
    assert_eq!(splits[0].1, vec![vec![5.0, 0.0, 15.0, 0.0]]);

    // 圆是闭合图元，"两端"没有定义
    let splits = trim_targets(
        json!([circle(4, 0.0, 0.0, 2.0)]),
        json!([line(1, [-5.0, 0.0, 5.0, 0.0])]),
    );
    assert!(splits.is_empty());
}

#[test]
fn trim_outer_arc_trims_both_directions() {
    // 上半圆 0→π，两条过圆心的斜线切在 45°、135°、225°、315°
    let splits = trim_targets(
        json!([arc(1, 0.0, 0.0, 5.0, 0.0, std::f64::consts::PI)]),
        json!([
            line(2, [-10.0, -10.0, 10.0, 10.0]),
            line(3, [-10.0, 10.0, 10.0, -10.0]),
        ]),
    );
    assert_eq!(splits.len(), 1);
    let points = &splits[0].1[0];
    assert!(near(points[3], std::f64::consts::FRAC_PI_4), "起点收到 45°");
    assert!(
        near(points[4], 3.0 * std::f64::consts::FRAC_PI_4),
        "终点收到 135°"
    );
}

#[test]
fn extend_ends_both_directions() {
    let splits = extend_targets(
        json!([line(1, [5.0, 0.0, 15.0, 0.0])]),
        json!([
            line(2, [0.0, -5.0, 0.0, 5.0]),
            line(3, [20.0, -5.0, 20.0, 5.0])
        ]),
    );
    assert_eq!(splits.len(), 1);
    assert_eq!(splits[0].1, vec![vec![0.0, 0.0, 20.0, 0.0]]);
}

#[test]
fn extend_ends_only_extends_ends_with_boundaries() {
    let splits = extend_targets(
        json!([line(1, [5.0, 0.0, 15.0, 0.0])]),
        json!([line(3, [20.0, -5.0, 20.0, 5.0])]),
    );
    assert_eq!(splits.len(), 1);
    assert_eq!(
        splits[0].1,
        vec![vec![5.0, 0.0, 20.0, 0.0]],
        "起点没有边界就保持不动"
    );
}

#[test]
fn extend_ends_skips_without_boundaries_and_circles() {
    let splits = extend_targets(json!([line(1, [5.0, 0.0, 15.0, 0.0])]), json!([]));
    assert!(splits.is_empty());

    let splits = extend_targets(
        json!([circle(4, 0.0, 0.0, 2.0)]),
        json!([line(2, [-5.0, 0.0, 5.0, 0.0])]),
    );
    assert!(splits.is_empty(), "圆没有端点可延伸");
}

#[test]
fn extend_ends_polyline_and_arc() {
    let splits = extend_targets(
        json!([polyline(1, vec![5.0, 0.0, 15.0, 0.0])]),
        json!([
            line(2, [0.0, -5.0, 0.0, 5.0]),
            line(3, [20.0, -5.0, 20.0, 5.0])
        ]),
    );
    assert_eq!(splits[0].1, vec![vec![0.0, 0.0, 20.0, 0.0]]);

    // 四分之一弧：两端各延伸到圆与坐标轴的交点（270° 与 180°）
    let splits = extend_targets(
        json!([arc(1, 0.0, 0.0, 5.0, 0.0, std::f64::consts::FRAC_PI_2)]),
        json!([
            line(2, [0.0, -10.0, 0.0, 10.0]),
            line(3, [-10.0, 0.0, 10.0, 0.0])
        ]),
    );
    assert_eq!(splits.len(), 1);
    let points = &splits[0].1[0];
    assert!(
        near(points[3], 3.0 * std::f64::consts::FRAC_PI_2),
        "起点延到 270°"
    );
    assert!(near(points[4], std::f64::consts::PI), "终点延到 180°");
}

#[test]
fn batch_operations_keep_other_entities_untouched() {
    // 边界只是"尺子"：批量修剪/延伸不应该改动它们
    let boundaries = json!([
        line(2, [5.0, -5.0, 5.0, 5.0]),
        line(3, [15.0, -5.0, 15.0, 5.0])
    ]);
    let splits = trim_targets(json!([line(1, [0.0, 0.0, 20.0, 0.0])]), boundaries.clone());
    assert_eq!(splits.len(), 1);
    assert!(splits.iter().all(|(id, _)| *id != 2 && *id != 3));

    // 延伸用的边界要在线段两端之外（5/15 正好是端点，射线从端点出发时 t=0 不算）
    let splits = extend_targets(
        json!([line(1, [5.0, 0.0, 15.0, 0.0])]),
        json!([
            line(2, [0.0, -5.0, 0.0, 5.0]),
            line(3, [20.0, -5.0, 20.0, 5.0])
        ]),
    );
    assert_eq!(splits.len(), 1);
    assert!(splits.iter().all(|(id, _)| *id != 2 && *id != 3));
}

// ───────────────────── 求交 + 切分（组合命令） ─────────────────────

#[test]
fn break_at_intersections_matches_two_step() {
    // 水平线 y=2 与两条对角线交于 (2,2)、(8,2)，加上两对角线自身的 (5,5)
    let entities = json!([
        line(1, [0.0, 0.0, 10.0, 10.0]),
        line(2, [0.0, 10.0, 10.0, 0.0]),
        line(3, [0.0, 2.0, 10.0, 2.0]),
    ]);

    let combined: Value = serde_json::from_str(
        &draft_geom::break_at_intersections_json(&json!({ "entities": entities }).to_string())
            .unwrap(),
    )
    .unwrap();

    let hits: Value = serde_json::from_str(
        &draft_geom::intersections_json(&json!({ "entities": entities }).to_string()).unwrap(),
    )
    .unwrap();
    let points: Vec<Value> = hits["points"]
        .as_array()
        .unwrap()
        .iter()
        .map(|point| json!([point["x"], point["y"]]))
        .collect();
    let two_step: Value = serde_json::from_str(
        &draft_geom::split_at_points_json(
            &json!({ "entities": entities, "points": points }).to_string(),
        )
        .unwrap(),
    )
    .unwrap();

    assert_eq!(
        combined["splits"], two_step["splits"],
        "组合命令必须与两步等价"
    );
    assert_eq!(
        combined["intersections"].as_u64().unwrap() as usize,
        hits["points"].as_array().unwrap().len()
    );
}

#[test]
fn break_at_intersections_dedupes_shared_points() {
    // 三条线交于同一点：交点会被报告多次，切点去重后段数不应变多
    let entities = json!([
        line(1, [-5.0, 0.0, 5.0, 0.0]),
        line(2, [0.0, -5.0, 0.0, 5.0]),
        line(3, [-5.0, -5.0, 5.0, 5.0]),
    ]);
    let output: Value = serde_json::from_str(
        &draft_geom::break_at_intersections_json(&json!({ "entities": entities }).to_string())
            .unwrap(),
    )
    .unwrap();
    assert_eq!(output["intersections"], 1, "同一交点只算一次");
    let splits = output["splits"].as_array().unwrap();
    assert_eq!(splits.len(), 3, "三条线都在交点处被切开");
    assert!(splits
        .iter()
        .all(|split| split["pieces"].as_array().unwrap().len() == 2));
}

// ───────────────────── 列式二进制通道 ─────────────────────

#[test]
fn parcel_break_matches_json() {
    let entities = vec![
        draft_geom::EntityIn {
            id: 1,
            kind: "line".to_string(),
            layer: "梁".to_string(),
            points: vec![0.0, 0.0, 10.0, 10.0],
        },
        draft_geom::EntityIn {
            id: 2,
            kind: "line".to_string(),
            layer: "梁".to_string(),
            points: vec![0.0, 10.0, 10.0, 0.0],
        },
        draft_geom::EntityIn {
            id: 3,
            kind: "arc".to_string(),
            layer: "柱".to_string(),
            points: vec![0.0, 0.0, 5.0, 0.0, std::f64::consts::PI],
        },
    ];

    let expected = draft_geom::break_entities(&entities);

    // 编码 → 解码 → 再编码，与直接算的结果一致
    let parcel = draft_geom::encode_entities(&entities);
    let decoded = draft_geom::decode_entities(&parcel).unwrap();
    let reconstructed = draft_geom::break_entities(&decoded);
    assert_eq!(reconstructed.intersections, expected.intersections);
    assert_eq!(reconstructed.splits.len(), expected.splits.len());

    let encoded = draft_geom::encode_break(&reconstructed);
    let back = draft_geom::decode_break(&encoded).unwrap();
    assert_eq!(back.intersections, expected.intersections);
    assert_eq!(back.splits.len(), expected.splits.len());
    for (left, right) in back.splits.iter().zip(expected.splits.iter()) {
        assert_eq!(left.source_id, right.source_id);
        assert_eq!(left.pieces.len(), right.pieces.len());
        for (left_piece, right_piece) in left.pieces.iter().zip(right.pieces.iter()) {
            assert_eq!(left_piece.kind, right_piece.kind);
            assert_eq!(left_piece.layer, right_piece.layer);
            assert_eq!(left_piece.points, right_piece.points);
        }
    }
}
