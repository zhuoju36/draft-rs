//! 往返测试：DXF → 扁平 JSON → DXF → 扁平 JSON。
//!
//! 这是"存回 DXF"这个能力的核心验收：**读进来什么，写出去还应该是什么**。
//! 只比数量不够——坐标也必须一致。

use draft_io::{read_drawing_json, write_dxf_json};

const SAMPLE: &str = "\
0\nSECTION\n2\nTABLES\n0\nTABLE\n2\nLAYER\n70\n2\n\
0\nLAYER\n2\n梁\n70\n0\n62\n7\n6\nCONTINUOUS\n\
0\nLAYER\n2\n柱\n70\n0\n62\n1\n6\nCONTINUOUS\n\
0\nENDTAB\n0\nENDSEC\n\
0\nSECTION\n2\nENTITIES\n\
0\nLINE\n8\n梁\n10\n0.0\n20\n4.0\n30\n0.0\n11\n6.0\n21\n4.0\n31\n0.0\n\
0\nLINE\n8\n梁\n10\n0.0\n20\n0.0\n30\n0.0\n11\n0.0\n21\n4.0\n31\n0.0\n\
0\nCIRCLE\n8\n柱\n10\n6.0\n20\n0.0\n30\n0.0\n40\n0.3\n\
0\nARC\n8\n柱\n10\n1.0\n20\n1.0\n30\n0.0\n40\n0.5\n50\n0.0\n51\n1.5707963267948966\n\
0\nTEXT\n8\n梁\n10\n3.0\n20\n4.2\n30\n0.0\n40\n0.25\n1\nB1 300x600\n\
0\nENDSEC\n0\nEOF\n";

fn parse(json: &str) -> serde_json::Value {
    serde_json::from_str(json).expect("应为合法 JSON")
}

#[test]
fn roundtrip_preserves_entity_count_and_kinds() {
    let first = read_drawing_json(SAMPLE.as_bytes(), "dxf").expect("首次读取失败");
    let written = write_dxf_json(&first).expect("写出失败");
    let second = read_drawing_json(&written, "dxf").expect("回读失败");

    let a = parse(&first);
    let b = parse(&second);

    let kinds_a: Vec<&str> = a["entities"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["kind"].as_str().unwrap())
        .collect();
    let kinds_b: Vec<&str> = b["entities"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["kind"].as_str().unwrap())
        .collect();

    assert_eq!(kinds_a, kinds_b, "往返后图元种类与顺序应一致");
    assert_eq!(b["skipped"], 0, "往返后不应出现未处理图元");
}

#[test]
fn roundtrip_preserves_geometry() {
    let first = read_drawing_json(SAMPLE.as_bytes(), "dxf").expect("首次读取失败");
    let written = write_dxf_json(&first).expect("写出失败");
    let second = read_drawing_json(&written, "dxf").expect("回读失败");

    let a = parse(&first);
    let b = parse(&second);

    let lines_a: Vec<&Vec<serde_json::Value>> = a["entities"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["kind"] == "line")
        .map(|e| e["points"].as_array().unwrap())
        .collect();
    let lines_b: Vec<&Vec<serde_json::Value>> = b["entities"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["kind"] == "line")
        .map(|e| e["points"].as_array().unwrap())
        .collect();

    assert_eq!(lines_a.len(), lines_b.len());
    for (index, (left, right)) in lines_a.iter().zip(lines_b.iter()).enumerate() {
        for (i, (x, y)) in left.iter().zip(right.iter()).enumerate() {
            let dx = x.as_f64().unwrap();
            let dy = y.as_f64().unwrap();
            assert!(
                (dx - dy).abs() < 1e-9,
                "第 {index} 条线第 {i} 个分量往返后变了: {dx} != {dy}"
            );
        }
    }
}

#[test]
fn roundtrip_preserves_text_content() {
    let first = read_drawing_json(SAMPLE.as_bytes(), "dxf").expect("首次读取失败");
    let written = write_dxf_json(&first).expect("写出失败");
    let second = read_drawing_json(&written, "dxf").expect("回读失败");

    let b = parse(&second);
    let text = b["entities"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["kind"] == "text")
        .expect("往返后文字应仍在");
    assert_eq!(text["text"], "B1 300x600");
}

#[test]
fn roundtrip_preserves_layer_names_including_chinese() {
    let first = read_drawing_json(SAMPLE.as_bytes(), "dxf").expect("首次读取失败");
    let written = write_dxf_json(&first).expect("写出失败");
    let second = read_drawing_json(&written, "dxf").expect("回读失败");

    let b = parse(&second);
    let layers: Vec<&str> = b["layers"]
        .as_array()
        .unwrap()
        .iter()
        .map(|l| l.as_str().unwrap())
        .collect();
    assert!(layers.contains(&"梁"), "中文图层名应保留: {layers:?}");
    assert!(layers.contains(&"柱"), "中文图层名应保留: {layers:?}");
}

#[test]
fn rejects_unsupported_kind_instead_of_dropping_it() {
    // 静默丢弃图元比报错危险得多：用户会以为保存成功，实际少了东西
    let json = r#"{"layers":["0"],"entities":[{"kind":"other","layer":"0","points":[]}]}"#;
    let error = write_dxf_json(json).expect_err("不支持的图元类型应报错");
    assert!(
        error.contains("不支持写出"),
        "错误信息应说明不支持: {error}"
    );
}

#[test]
fn rejects_entity_with_missing_coordinates() {
    let json = r#"{"layers":["0"],"entities":[{"kind":"line","layer":"0","points":[0.0,0.0]}]}"#;
    let error = write_dxf_json(json).expect_err("坐标不足应报错");
    assert!(error.contains("坐标不足"), "错误信息应说明原因: {error}");
}
