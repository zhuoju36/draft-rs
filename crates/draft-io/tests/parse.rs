//! 原生测试：真实 DXF 的解析结果。
//!
//! 这些测试不经过 wasm，因此 `cargo test` 几秒钟就能跑完，
//! 不必等十几分钟的 wasm 编译。

use draft_io::read_drawing_json;

/// 与 bio 仓库 `packages/bio-draft/test-fixtures/minimal.dxf` 同构的最小 DXF。
const MINIMAL_DXF: &str = "\
0\nSECTION\n2\nTABLES\n0\nTABLE\n2\nLAYER\n70\n2\n\
0\nLAYER\n2\n梁\n70\n0\n62\n7\n6\nCONTINUOUS\n\
0\nLAYER\n2\n柱\n70\n0\n62\n1\n6\nCONTINUOUS\n\
0\nENDTAB\n0\nENDSEC\n\
0\nSECTION\n2\nENTITIES\n\
0\nLINE\n8\n梁\n10\n0.0\n20\n4.0\n30\n0.0\n11\n6.0\n21\n4.0\n31\n0.0\n\
0\nLINE\n8\n梁\n10\n0.0\n20\n0.0\n30\n0.0\n11\n0.0\n21\n4.0\n31\n0.0\n\
0\nCIRCLE\n8\n柱\n10\n6.0\n20\n0.0\n30\n0.0\n40\n0.3\n\
0\nTEXT\n8\n梁\n10\n3.0\n20\n4.2\n30\n0.0\n40\n0.25\n1\nB1 300x600\n\
0\nENDSEC\n0\nEOF\n";

#[test]
fn reads_lines_and_circle() {
    let json = read_drawing_json(MINIMAL_DXF.as_bytes(), "dxf").expect("应能解析");
    let value: serde_json::Value = serde_json::from_str(&json).expect("应产出合法 JSON");

    assert_eq!(value["format"], "dxf");
    assert_eq!(value["skipped"], 0);

    let entities = value["entities"].as_array().expect("entities 应为数组");
    assert_eq!(entities.len(), 4, "两条线 + 一个圆 + 一段文字");

    let kinds: Vec<&str> = entities
        .iter()
        .map(|e| e["kind"].as_str().unwrap())
        .collect();
    assert_eq!(kinds.iter().filter(|k| **k == "line").count(), 2);
    assert_eq!(kinds.iter().filter(|k| **k == "circle").count(), 1);
    assert_eq!(kinds.iter().filter(|k| **k == "text").count(), 1);
}

#[test]
fn keeps_layer_names() {
    let json = read_drawing_json(MINIMAL_DXF.as_bytes(), "dxf").expect("应能解析");
    let value: serde_json::Value = serde_json::from_str(&json).unwrap();
    let layers: Vec<&str> = value["layers"]
        .as_array()
        .unwrap()
        .iter()
        .map(|l| l.as_str().unwrap())
        .collect();
    assert!(layers.contains(&"梁"), "图层表应含中文图层名: {layers:?}");
    assert!(layers.contains(&"柱"));
}

#[test]
fn extracts_geometry_and_text() {
    let json = read_drawing_json(MINIMAL_DXF.as_bytes(), "dxf").expect("应能解析");
    let value: serde_json::Value = serde_json::from_str(&json).unwrap();
    let entities = value["entities"].as_array().unwrap();

    let line = entities.iter().find(|e| e["kind"] == "line").unwrap();
    let points = line["points"].as_array().unwrap();
    assert_eq!(points.len(), 4, "一条线四个坐标分量");
    assert_eq!(points[0].as_f64().unwrap(), 0.0);
    assert_eq!(points[2].as_f64().unwrap(), 6.0);

    let circle = entities.iter().find(|e| e["kind"] == "circle").unwrap();
    let circle_points = circle["points"].as_array().unwrap();
    assert_eq!(circle_points.len(), 3, "[cx, cy, r]");
    assert_eq!(circle_points[2].as_f64().unwrap(), 0.3);

    let text = entities.iter().find(|e| e["kind"] == "text").unwrap();
    assert_eq!(text["text"], "B1 300x600");
}

#[test]
fn reports_bbox() {
    let json = read_drawing_json(MINIMAL_DXF.as_bytes(), "dxf").expect("应能解析");
    let value: serde_json::Value = serde_json::from_str(&json).unwrap();
    let bbox = value["bbox"].as_array().unwrap();
    assert_eq!(bbox[0].as_f64().unwrap(), 0.0, "minX");
    assert_eq!(bbox[1].as_f64().unwrap(), 0.0, "minY");
    assert_eq!(bbox[2].as_f64().unwrap(), 6.0, "maxX");
    assert_eq!(bbox[3].as_f64().unwrap(), 4.2, "maxY 来自文字的插入点");
}

#[test]
fn rejects_empty_input() {
    assert!(read_drawing_json(b"", "dxf").is_err());
}

#[test]
fn rejects_unknown_format() {
    assert!(read_drawing_json(b"whatever", "step").is_err());
}
