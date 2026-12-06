//! 样式表（DIMSTYLE / TEXTSTYLE）读写与往返。
//!
//! 验收重点：
//!  1. 旧图（没有样式表）读出内置 `Standard`，当前样式也回退 `Standard`；
//!  2. 写→读往返保留自定义样式（含中文名）、当前样式与图元的样式引用；
//!  3. 图元引用不存在的样式时**报错**，不落一张指向空样式的图纸。

use draft_io::{read_drawing_json, write_dxf_json};
use serde_json::Value;

fn parse(json: &str) -> Value {
    serde_json::from_str(json).expect("应为合法 JSON")
}

/// 最小旧图：只有一条线，没有 TABLES 段里的样式表。
const OLD_DXF: &str = "\
0\nSECTION\n2\nTABLES\n0\nTABLE\n2\nLAYER\n70\n1\n\
0\nLAYER\n2\n0\n70\n0\n62\n7\n6\nCONTINUOUS\n\
0\nENDTAB\n0\nENDSEC\n\
0\nSECTION\n2\nENTITIES\n\
0\nLINE\n8\n0\n10\n0.0\n20\n0.0\n30\n0.0\n11\n10.0\n21\n0.0\n31\n0.0\n\
0\nENDSEC\n0\nEOF\n";

#[test]
fn old_dxf_without_style_tables_falls_back_to_standard() {
    let json = read_drawing_json(OLD_DXF.as_bytes(), "dxf").expect("旧图应能读取");
    let value = parse(&json);

    let dims = value["dimStyles"].as_array().expect("dimStyles 应是数组");
    let texts = value["textStyles"].as_array().expect("textStyles 应是数组");

    let dim_names: Vec<&str> = dims.iter().filter_map(|s| s["name"].as_str()).collect();
    let text_names: Vec<&str> = texts.iter().filter_map(|s| s["name"].as_str()).collect();
    assert!(dim_names.contains(&"Standard"), "缺省标注样式应是 Standard");
    assert!(
        text_names.contains(&"Standard"),
        "缺省文字样式应是 Standard"
    );
    assert_eq!(value["dimStyleCurrent"], "Standard");
    assert_eq!(value["textStyleCurrent"], "Standard");

    // 内置 Standard 的字段必须齐全（不是空对象），否则 UI 会显示 undefined。
    let standard = dims
        .iter()
        .find(|s| s["name"] == "Standard")
        .expect("应有 Standard");
    assert!(standard["textHeight"].as_f64().unwrap() > 0.0);
    assert!(standard["arrowSize"].as_f64().unwrap() > 0.0);
    assert_eq!(standard["textStyle"], "Standard");
    let standard_text = texts
        .iter()
        .find(|s| s["name"] == "Standard")
        .expect("应有 Standard");
    assert_eq!(standard_text["widthFactor"].as_f64().unwrap(), 1.0);
}

/// 写→读往返：样式表 + 当前样式 + 图元的样式引用。
#[test]
fn roundtrip_preserves_custom_styles_and_current() {
    let input = serde_json::json!({
        "layers": ["标注"],
        "entities": [
            {
                "kind": "text",
                "layer": "标注",
                "points": [0.0, 0.0],
                "text": "你好",
                "style": "中文文字",
                "textHeight": 300.0,
                "widthFactor": 0.8,
                "oblique": 0.2617993877991494
            },
            {
                "kind": "dimension",
                "layer": "标注",
                "dimType": "linear",
                "points3d": [0.0, 0.0, 0.0, 100.0, 0.0, 0.0, 0.0, 50.0, 0.0],
                "text": "100",
                "measurement": 100.0,
                "style": "标注样式一"
            }
        ],
        "dimStyles": [
            {
                "name": "Standard",
                "textHeight": 2.5,
                "arrowSize": 2.5,
                "extensionOffset": 0.625,
                "extensionExtend": 1.25,
                "dimLineGap": 0.625,
                "precision": 2,
                "scale": 1.0,
                "textStyle": "Standard"
            },
            {
                "name": "标注样式一",
                "textHeight": 30.0,
                "arrowSize": 20.0,
                "extensionOffset": 5.0,
                "extensionExtend": 10.0,
                "dimLineGap": 3.0,
                "precision": 3,
                "scale": 2.0,
                "textStyle": "中文文字",
                "color": "#ff0000"
            }
        ],
        "textStyles": [
            {"name": "Standard", "fontFamily": "txt", "height": 0.0, "widthFactor": 1.0, "oblique": 0.0},
            {
                "name": "中文文字",
                "fontFamily": "simsun.ttf",
                "bigFont": "bigfont.shx",
                "height": 0.0,
                "widthFactor": 0.8,
                "oblique": 0.2617993877991494
            }
        ],
        "dimStyleCurrent": "标注样式一",
        "textStyleCurrent": "中文文字"
    });

    let written = write_dxf_json(&input.to_string()).expect("写出失败");
    let readback = read_drawing_json(&written, "dxf").expect("回读失败");
    let value = parse(&readback);

    assert_eq!(value["dimStyleCurrent"], "标注样式一");
    assert_eq!(value["textStyleCurrent"], "中文文字");

    let dims = value["dimStyles"].as_array().unwrap();
    let custom = dims
        .iter()
        .find(|s| s["name"] == "标注样式一")
        .expect("回读应有自定义标注样式");
    assert_eq!(custom["textHeight"].as_f64().unwrap(), 30.0);
    assert_eq!(custom["arrowSize"].as_f64().unwrap(), 20.0);
    assert_eq!(custom["extensionOffset"].as_f64().unwrap(), 5.0);
    assert_eq!(custom["extensionExtend"].as_f64().unwrap(), 10.0);
    assert_eq!(custom["dimLineGap"].as_f64().unwrap(), 3.0);
    assert_eq!(custom["precision"].as_i64().unwrap(), 3);
    assert_eq!(custom["scale"].as_f64().unwrap(), 2.0);
    assert_eq!(custom["textStyle"], "中文文字");
    // DIMSTYLE 只有索引色：红色写回 #ff0000。
    assert_eq!(custom["color"], "#ff0000");

    let texts = value["textStyles"].as_array().unwrap();
    let text_style = texts
        .iter()
        .find(|s| s["name"] == "中文文字")
        .expect("回读应有自定义文字样式");
    assert_eq!(text_style["fontFamily"], "simsun.ttf");
    assert_eq!(text_style["bigFont"], "bigfont.shx");
    assert_eq!(text_style["widthFactor"].as_f64().unwrap(), 0.8);
    assert!(
        (text_style["oblique"].as_f64().unwrap() - 0.2617993877991494).abs() < 1e-9,
        "倾斜角应以弧度往返"
    );

    // 图元的样式引用与文字自身的排版字段都应保留。
    let entities = value["entities"].as_array().unwrap();
    let text = entities
        .iter()
        .find(|entity| entity["kind"] == "text")
        .expect("应有文字图元");
    assert_eq!(text["style"], "中文文字");
    assert_eq!(text["textHeight"].as_f64().unwrap(), 300.0);
    assert_eq!(text["widthFactor"].as_f64().unwrap(), 0.8);
    let dimension = entities
        .iter()
        .find(|entity| entity["kind"] == "dimension")
        .expect("应有标注图元");
    assert_eq!(dimension["style"], "标注样式一");
}

#[test]
fn write_rejects_missing_style_reference() {
    let input = serde_json::json!({
        "layers": ["0"],
        "entities": [
            {"kind": "text", "layer": "0", "points": [0.0, 0.0], "text": "x", "style": "不存在的样式"}
        ],
        "textStyles": [{"name": "Standard"}],
        "dimStyles": [{"name": "Standard"}]
    });
    let error = write_dxf_json(&input.to_string()).expect_err("悬空样式引用必须报错");
    assert!(
        error.contains("不存在的样式") && error.contains("不存在的样式"),
        "错误信息应指出悬空引用，实际：{error}"
    );
}

#[test]
fn write_rejects_unknown_current_style() {
    let input = serde_json::json!({
        "layers": ["0"],
        "entities": [
            {"kind": "line", "layer": "0", "points": [0.0, 0.0, 1.0, 1.0]}
        ],
        "textStyles": [{"name": "Standard"}],
        "dimStyles": [{"name": "Standard"}],
        "dimStyleCurrent": "并不存在"
    });
    let error = write_dxf_json(&input.to_string()).expect_err("当前样式不在表里必须报错");
    assert!(
        error.contains("当前标注样式"),
        "错误信息应指出当前样式，实际：{error}"
    );
}
