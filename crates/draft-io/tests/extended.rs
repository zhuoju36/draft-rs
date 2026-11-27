//! P6.2/P6.3 前置：面导入 / 真实 Z / 闭合多段线的读取契约。
//!
//! 这些测试全部用手工构造的最小 DXF 文本，不依赖外部夹具；
//! 唯一的外部夹具是 `fixtures/hatch-face3d.dxf`，供 node 冒烟复用。
//!
//! 断言重点：
//! * 原有六种 kind 的 `points` 布局一个字节都没变；
//! * Z / elevation / normal / closed / bulges / loops / insunits 都是可选字段；
//! * HATCH 边界环真实取自 acadrust，取不到时如实归 `other` + `skipped`。

use draft_io::read_drawing_json;

/// 带 HATCH（外环 + island）与 3DFACE 的夹具，同时覆盖 Z / elevation / 闭合。
const FIXTURE: &str = include_str!("fixtures/hatch-face3d.dxf");

/// 半圆 HATCH：一条直线边 + 一条圆弧边，用来验证弦离散与 `arcApprox`。
const ARC_HATCH: &str = r#"0
SECTION
2
ENTITIES
0
HATCH
8
0
2
SOLID
70
1
71
0
91
1
92
1
93
2
72
1
10
-5.0
20
0.0
11
5.0
21
0.0
72
2
10
0.0
20
0.0
40
5.0
50
0.0
51
180.0
73
1
75
0
76
1
98
0
0
ENDSEC
0
EOF
"#;

/// 没有边界路径的 HATCH：拿不到几何时应保持 `other` + `skipped`。
const EMPTY_HATCH: &str = r#"0
SECTION
2
ENTITIES
0
HATCH
8
0
2
SOLID
70
1
71
0
91
0
75
0
76
1
98
0
0
ENDSEC
0
EOF
"#;

/// 圆 / 弧的 elevation 与 extrusion；其中第二条弧的 extrusion 是 (0,0,-1)。
const CIRCLE_ARC: &str = r#"0
SECTION
2
ENTITIES
0
CIRCLE
8
0
10
6.0
20
0.0
30
2.0
40
0.3
0
ARC
8
0
10
1.0
20
1.0
30
1.5
40
0.5
50
0.0
51
90.0
0
ARC
8
0
10
2.0
20
2.0
30
0.0
40
0.5
50
0.0
51
90.0
210
0.0
220
0.0
230
-1.0
0
ENDSEC
0
EOF
"#;

/// 旧式 POLYLINE：2D（elevation=2.0、闭合）与 3D（闭合、真实 z）。
const HEAVY_POLYLINES: &str = r#"0
SECTION
2
ENTITIES
0
POLYLINE
8
0
66
1
70
1
30
2.0
0
VERTEX
8
0
10
0.0
20
0.0
30
0.0
0
VERTEX
8
0
10
1.0
20
1.0
30
0.0
0
SEQEND
0
POLYLINE
8
0
66
1
70
9
0
VERTEX
8
0
10
1.0
20
2.0
30
3.0
0
VERTEX
8
0
10
4.0
20
5.0
30
6.0
0
SEQEND
0
ENDSEC
0
EOF
"#;

/// 开着的 LWPOLYLINE（无 bulge），用来确认 `bulges` 缺省不写。
const OPEN_POLYLINE: &str = r#"0
SECTION
2
ENTITIES
0
LWPOLYLINE
8
0
90
2
70
0
10
0.0
20
0.0
10
1.0
20
1.0
0
ENDSEC
0
EOF
"#;

fn parse(text: &str) -> serde_json::Value {
    let json = read_drawing_json(text.as_bytes(), "dxf").expect("应能解析");
    serde_json::from_str(&json).expect("应产出合法 JSON")
}

fn find<'a>(drawing: &'a serde_json::Value, kind: &str) -> &'a serde_json::Value {
    drawing["entities"]
        .as_array()
        .expect("entities 应为数组")
        .iter()
        .find(|entity| entity["kind"] == kind)
        .unwrap_or_else(|| panic!("找不到 kind = {kind} 的图元"))
}

fn floats(value: &serde_json::Value) -> Vec<f64> {
    value
        .as_array()
        .expect("应为数组")
        .iter()
        .map(|item| item.as_f64().expect("应为数字"))
        .collect()
}

/// `loops` 转成 `Vec<Vec<[x, y, z]>>`，便于整体比较。
fn loops_of(value: &serde_json::Value) -> Vec<Vec<[f64; 3]>> {
    value
        .as_array()
        .expect("loops 应为数组")
        .iter()
        .map(|ring| {
            ring.as_array()
                .expect("环应为数组")
                .iter()
                .map(|point| {
                    [
                        point[0].as_f64().expect("x"),
                        point[1].as_f64().expect("y"),
                        point[2].as_f64().expect("z"),
                    ]
                })
                .collect()
        })
        .collect()
}

fn near(left: f64, right: f64) -> bool {
    (left - right).abs() < 1e-9
}

#[test]
fn fixture_reports_insunits_and_has_no_skipped() {
    let drawing = parse(FIXTURE);
    assert_eq!(drawing["insunits"], 6, "$INSUNITS 应原样输出");
    assert_eq!(drawing["skipped"], 0, "夹具里所有图元都应被处理");

    let kinds: Vec<&str> = drawing["entities"]
        .as_array()
        .unwrap()
        .iter()
        .map(|entity| entity["kind"].as_str().unwrap())
        .collect();
    assert_eq!(
        kinds,
        vec!["line", "point", "polyline", "face3d", "hatch", "text"],
        "图元顺序与种类"
    );
}

#[test]
fn without_insunits_field_is_omitted() {
    // $INSUNITS 缺省（0 / 不存在）时字段不写，旧调用方看到的 JSON 形状不变。
    let drawing = parse(ARC_HATCH);
    assert!(
        drawing.get("insunits").is_none(),
        "没有 $INSUNITS 时不应输出 insunits: {drawing}"
    );
}

#[test]
fn line_and_point_expose_z_but_keep_2d_points() {
    let drawing = parse(FIXTURE);

    let line = find(&drawing, "line");
    assert_eq!(
        floats(&line["points"]),
        vec![0.0, 0.0, 10.0, 0.0],
        "line 的 points 仍是扁平 x,y"
    );
    assert_eq!(
        floats(&line["points3d"]),
        vec![0.0, 0.0, 5.0, 10.0, 0.0, 5.0],
        "line 的 points3d 带真实 Z"
    );

    let point = find(&drawing, "point");
    assert_eq!(floats(&point["points"]), vec![5.0, 0.0]);
    assert_eq!(floats(&point["points3d"]), vec![5.0, 0.0, 2.5]);
}

#[test]
fn closed_lwpolyline_exposes_elevation_bulges_and_z() {
    let drawing = parse(FIXTURE);
    let polyline = find(&drawing, "polyline");

    assert_eq!(polyline["raw_type"], "LWPOLYLINE");
    assert_eq!(polyline["closed"], true);
    assert_eq!(polyline["elevation"], 3.5);
    assert_eq!(
        floats(&polyline["points"]),
        vec![0.0, 0.0, 10.0, 0.0, 10.0, 6.0, 0.0, 6.0],
        "points 仍是顶点 x,y"
    );

    let points3d = floats(&polyline["points3d"]);
    assert_eq!(points3d.len(), 12, "四个顶点 × 三个分量");
    for z in points3d.chunks(3).map(|chunk| chunk[2]) {
        assert!(near(z, 3.5), "LWPOLYLINE 顶点的 z 应等于 elevation");
    }

    assert_eq!(
        floats(&polyline["bulges"]),
        vec![0.5, 0.0, 0.0, 0.0],
        "bulge 必须逐顶点输出（长度 = 顶点数）"
    );
}

#[test]
fn open_lwpolyline_omits_bulges_when_all_zero() {
    let drawing = parse(OPEN_POLYLINE);
    let polyline = find(&drawing, "polyline");
    assert_eq!(polyline["closed"], false);
    assert!(
        polyline.get("bulges").is_none(),
        "全 0 的 bulge 不应写字段: {polyline}"
    );
}

#[test]
fn face3d_lists_four_vertices_in_real_z() {
    let drawing = parse(FIXTURE);
    let face = find(&drawing, "face3d");

    assert_eq!(face["raw_type"], "3DFACE");
    assert!(
        face.get("points").is_none(),
        "面没有二维 points，只有 points3d"
    );
    let points3d = floats(&face["points3d"]);
    assert_eq!(points3d.len(), 12, "四边形 4 个顶点");
    let zs: Vec<f64> = points3d.chunks(3).map(|chunk| chunk[2]).collect();
    assert_eq!(zs, vec![1.0, 2.0, 3.0, 4.0]);
}

#[test]
fn hatch_exposes_every_boundary_loop_without_repeating_first_point() {
    let drawing = parse(FIXTURE);
    let hatch = find(&drawing, "hatch");

    assert_eq!(hatch["raw_type"], "HATCH");
    assert!(
        hatch.get("arcApprox").is_none(),
        "纯直线边界不该标 arcApprox: {hatch}"
    );
    let loops = hatch["loops"].as_array().expect("loops 应为数组");
    assert_eq!(loops.len(), 2, "外环 + island 都要输出");

    for ring in loops {
        let points = ring.as_array().unwrap();
        assert_eq!(points.len(), 4, "矩形环 4 个点，首尾不重复");
        let first = points.first().unwrap();
        let last = points.last().unwrap();
        assert_ne!(first, last, "首尾不能重复");
        for point in points {
            let z = point[2].as_f64().unwrap();
            assert!(near(z, 1.25), "环上的 z 应等于 HATCH elevation");
        }
    }

    let outer = loops[0].as_array().unwrap();
    assert!(near(outer[0][0].as_f64().unwrap(), 0.0));
    assert!(near(outer[2][0].as_f64().unwrap(), 10.0));
}

#[test]
fn hatch_arc_edges_are_chorded_and_flagged() {
    let drawing = parse(ARC_HATCH);
    let hatch = find(&drawing, "hatch");

    assert_eq!(
        hatch["arcApprox"], true,
        "含圆弧边界的 HATCH 必须标记 arcApprox"
    );
    let loops = hatch["loops"].as_array().unwrap();
    assert_eq!(loops.len(), 1);

    let ring: Vec<[f64; 2]> = loops[0]
        .as_array()
        .unwrap()
        .iter()
        .map(|point| [point[0].as_f64().unwrap(), point[1].as_f64().unwrap()])
        .collect();
    assert!(ring.len() > 4, "半圆弧应按弦切分成多个点: {}", ring.len());
    assert!(
        ring.iter()
            .any(|point| near(point[0], 0.0) && near(point[1], 5.0)),
        "半圆顶点 (0,5) 应落在离散结果里: {ring:?}"
    );
    assert!(
        !near(ring[0][0], ring[ring.len() - 1][0]) || !near(ring[0][1], ring[ring.len() - 1][1]),
        "首尾不重复"
    );
}

#[test]
fn hatch_without_boundary_stays_other_and_counted_as_skipped() {
    let drawing = parse(EMPTY_HATCH);
    let entities = drawing["entities"].as_array().unwrap();
    assert_eq!(entities.len(), 1);
    assert_eq!(entities[0]["kind"], "other");
    assert_eq!(entities[0]["raw_type"], "HATCH");
    assert_eq!(drawing["skipped"], 1, "拿不到边界必须如实计入 skipped");
    assert!(entities[0].get("loops").is_none(), "不能造几何");
}

#[test]
fn circle_and_arc_expose_elevation_and_extrusion() {
    let drawing = parse(CIRCLE_ARC);
    let entities = drawing["entities"].as_array().unwrap();
    assert_eq!(entities.len(), 3);

    let circle = &entities[0];
    assert_eq!(circle["kind"], "circle");
    assert_eq!(
        floats(&circle["points"]),
        vec![6.0, 0.0, 0.3],
        "circle 的 points 布局不变"
    );
    assert_eq!(circle["elevation"], 2.0);
    assert!(
        circle.get("normal").is_none(),
        "缺省法向 (0,0,1) 不写: {circle}"
    );

    let arc = &entities[1];
    assert_eq!(arc["kind"], "arc");
    assert_eq!(floats(&arc["points"])[0..3], [1.0, 1.0, 0.5]);
    assert_eq!(arc["elevation"], 1.5);
    assert!(arc.get("normal").is_none());

    let flipped = &entities[2];
    assert_eq!(flipped["kind"], "arc");
    let normal = floats(&flipped["normal"]);
    assert_eq!(normal, vec![0.0, 0.0, -1.0], "extrusion 应原样输出");
}

#[test]
fn heavy_polyline_2d_and_3d_map_to_polyline_and_polyline3d() {
    let drawing = parse(HEAVY_POLYLINES);
    let entities = drawing["entities"].as_array().unwrap();
    assert_eq!(entities.len(), 2, "两个 POLYLINE 都应有 kind，不再是 other");
    assert_eq!(drawing["skipped"], 0);

    let flat = &entities[0];
    assert_eq!(flat["kind"], "polyline", "2D 重多段线仍是 polyline");
    assert_eq!(flat["raw_type"], "POLYLINE");
    assert_eq!(flat["closed"], true);
    assert_eq!(flat["elevation"], 2.0);
    assert_eq!(floats(&flat["points"]), vec![0.0, 0.0, 1.0, 1.0]);
    let flat3d = floats(&flat["points3d"]);
    assert_eq!(flat3d.len(), 6);
    for z in flat3d.chunks(3).map(|chunk| chunk[2]) {
        assert!(near(z, 2.0), "2D 多段线的 z 应取 elevation");
    }

    let spatial = &entities[1];
    assert_eq!(spatial["kind"], "polyline3d");
    assert_eq!(spatial["closed"], true);
    assert_eq!(
        floats(&spatial["points3d"]),
        vec![1.0, 2.0, 3.0, 4.0, 5.0, 6.0],
        "3D 多段线保留每个顶点的真实 z"
    );
    assert!(spatial.get("points").is_none(), "polyline3d 只有 points3d");
}

#[test]
fn bbox_includes_hatch_and_face3d_geometry() {
    let drawing = parse(FIXTURE);
    let bbox = floats(&drawing["bbox"]);
    assert_eq!(bbox.len(), 4);
    assert!(near(bbox[0], 0.0), "minX");
    assert!(near(bbox[1], 0.0), "minY");
    assert!(near(bbox[2], 10.0), "maxX 含 HATCH / 3DFACE");
    assert!(near(bbox[3], 6.5), "maxY 来自文字插入点");
}

#[test]
fn roundtrip_preserves_new_kinds_and_optional_fields() {
    use draft_io::write_dxf_json;

    let first = read_drawing_json(FIXTURE.as_bytes(), "dxf").expect("首次读取失败");
    let written = write_dxf_json(&first).expect("写出失败");
    let second = read_drawing_json(&written, "dxf").expect("回读失败");

    let a: serde_json::Value = serde_json::from_str(&first).unwrap();
    let b: serde_json::Value = serde_json::from_str(&second).unwrap();

    let kinds_a: Vec<&str> = a["entities"]
        .as_array()
        .unwrap()
        .iter()
        .map(|entity| entity["kind"].as_str().unwrap())
        .collect();
    let kinds_b: Vec<&str> = b["entities"]
        .as_array()
        .unwrap()
        .iter()
        .map(|entity| entity["kind"].as_str().unwrap())
        .collect();
    assert_eq!(kinds_a, kinds_b, "往返后 kind 与顺序应一致");
    assert_eq!(b["skipped"], 0);
    assert_eq!(b["insunits"], 6, "$INSUNITS 应写回并回读");

    let line_a = find(&a, "line");
    let line_b = find(&b, "line");
    assert_eq!(floats(&line_a["points3d"]), floats(&line_b["points3d"]));

    let poly_a = find(&a, "polyline");
    let poly_b = find(&b, "polyline");
    assert_eq!(poly_a["closed"], poly_b["closed"]);
    assert!(near(
        poly_a["elevation"].as_f64().unwrap(),
        poly_b["elevation"].as_f64().unwrap()
    ));
    assert_eq!(floats(&poly_a["bulges"]), floats(&poly_b["bulges"]));

    let face_a = find(&a, "face3d");
    let face_b = find(&b, "face3d");
    assert_eq!(floats(&face_a["points3d"]), floats(&face_b["points3d"]));

    let hatch_a = find(&a, "hatch");
    let hatch_b = find(&b, "hatch");
    assert_eq!(
        loops_of(&hatch_a["loops"]),
        loops_of(&hatch_b["loops"]),
        "往返后边界环（含 islands 与 z）应一致"
    );
}

#[test]
fn roundtrip_preserves_polyline3d_and_real_z() {
    use draft_io::write_dxf_json;

    let first = read_drawing_json(HEAVY_POLYLINES.as_bytes(), "dxf").expect("首次读取失败");
    let written = write_dxf_json(&first).expect("写出 3D 多段线失败");
    let second = read_drawing_json(&written, "dxf").expect("回读失败");

    let b: serde_json::Value = serde_json::from_str(&second).unwrap();
    let spatial = b["entities"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entity| entity["kind"] == "polyline3d")
        .expect("往返后 polyline3d 应仍在");
    assert_eq!(spatial["closed"], true);
    assert_eq!(
        floats(&spatial["points3d"]),
        vec![1.0, 2.0, 3.0, 4.0, 5.0, 6.0]
    );
}
