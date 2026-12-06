//! TEXT 对齐 / MTEXT 多行：读、写、往返。
//!
//! 验收重点：
//!  1. TEXT 的 72（水平）/ 73（垂直）/ 11-21-31（对齐点）真正进入扁平契约，
//!     没有对齐点时对齐点等于插入点；
//!  2. MTEXT 不再落进 `other`：`\P` 转成换行、空行保留、中文原样；
//!     位置/字高/参考宽度/旋转/附着/行距/方向/样式都可读；
//!  3. 写→读往返字段一致（对齐、旋转、倾斜、宽高比、多行文本、附着、行距）。

use draft_io::{read_drawing_json, write_dxf_json};
use serde_json::Value;

fn parse(json: &str) -> Value {
    serde_json::from_str(json).expect("应为合法 JSON")
}

const LAYER_TABLE: &str = "\
0\nSECTION\n2\nTABLES\n0\nTABLE\n2\nLAYER\n70\n2\n\
0\nLAYER\n2\n0\n70\n0\n62\n7\n6\nCONTINUOUS\n\
0\nLAYER\n2\n标注\n70\n0\n62\n7\n6\nCONTINUOUS\n\
0\nENDTAB\n0\nENDSEC\n";

/// 一条 TEXT（可带 / 不带对齐点）。
fn text_entity(
    value: &str,
    x: f64,
    y: f64,
    halign: i16,
    valign: i16,
    align: Option<(f64, f64)>,
) -> String {
    let mut text = format!(
        "0\nTEXT\n8\n标注\n10\n{x}\n20\n{y}\n30\n0.0\n40\n2.5\n41\n0.8\n50\n30.0\n51\n15.0\n7\nStandard\n1\n{value}\n72\n{halign}\n73\n{valign}\n"
    );
    if let Some((ax, ay)) = align {
        text.push_str(&format!("11\n{ax}\n21\n{ay}\n31\n0.0\n"));
    }
    text
}

fn entities_dxf(entities: &str) -> String {
    format!("{LAYER_TABLE}0\nSECTION\n2\nENTITIES\n{entities}0\nENDSEC\n0\nEOF\n")
}

fn entities(value: &Value) -> Vec<&Value> {
    value["entities"]
        .as_array()
        .expect("entities 应是数组")
        .iter()
        .collect()
}

#[test]
fn text_nine_alignment_combinations_are_flattened() {
    // 3 种水平（左/中/右）× 3 种垂直（基线/底/中）= 9 种常见组合。
    let mut body = String::new();
    let mut expected = Vec::new();
    for (index, halign) in [0i16, 1, 2].iter().enumerate() {
        for (row, valign) in [0i16, 1, 2].iter().enumerate() {
            let x = index as f64 * 10.0;
            let y = row as f64 * 5.0;
            let ax = x + 1.5;
            let ay = y + 0.5;
            body.push_str(&text_entity(
                &format!("组合-{halign}-{valign}"),
                x,
                y,
                *halign,
                *valign,
                Some((ax, ay)),
            ));
            expected.push((*halign, *valign, ax, ay, x, y));
        }
    }
    let json = read_drawing_json(entities_dxf(&body).as_bytes(), "dxf").expect("读取失败");
    let value = parse(&json);
    let texts = entities(&value);
    assert_eq!(texts.len(), 9, "9 条 TEXT 都应保留");

    for (entity, (halign, valign, ax, ay, x, y)) in texts.iter().zip(expected.iter()) {
        assert_eq!(entity["kind"], "text");
        assert_eq!(entity["raw_type"], "TEXT");
        assert_eq!(entity["halign"].as_i64().unwrap(), i64::from(*halign));
        assert_eq!(entity["valign"].as_i64().unwrap(), i64::from(*valign));
        let points = entity["points"].as_array().unwrap();
        assert!((points[0].as_f64().unwrap() - x).abs() < 1e-9);
        assert!((points[1].as_f64().unwrap() - y).abs() < 1e-9);
        // 对齐点单独给出（不是插入点），渲染方据此定位。
        let alignment = entity["alignmentPoint"]
            .as_array()
            .expect("应有 alignmentPoint");
        assert!((alignment[0].as_f64().unwrap() - ax).abs() < 1e-9);
        assert!((alignment[1].as_f64().unwrap() - ay).abs() < 1e-9);
        assert!((entity["textHeight"].as_f64().unwrap() - 2.5).abs() < 1e-9);
        assert!((entity["widthFactor"].as_f64().unwrap() - 0.8).abs() < 1e-9);
        assert!((entity["rotation"].as_f64().unwrap() - 30.0f64.to_radians()).abs() < 1e-9);
        assert!((entity["oblique"].as_f64().unwrap() - 15.0f64.to_radians()).abs() < 1e-9);
        assert_eq!(entity["style"], "Standard");
    }
}

#[test]
fn text_aligned_middle_fit_and_top_vertical_are_flattened() {
    let mut body = String::new();
    for (index, (halign, valign)) in [(3i16, 0i16), (4, 2), (5, 3)].iter().enumerate() {
        body.push_str(&text_entity(
            &format!("特殊对齐-{halign}"),
            index as f64,
            0.0,
            *halign,
            *valign,
            Some((index as f64 + 4.0, 1.0)),
        ));
    }
    let json = read_drawing_json(entities_dxf(&body).as_bytes(), "dxf").expect("读取失败");
    let value = parse(&json);
    let texts = entities(&value);
    assert_eq!(texts.len(), 3);
    let codes: Vec<(i64, i64)> = texts
        .iter()
        .map(|entity| {
            (
                entity["halign"].as_i64().unwrap(),
                entity["valign"].as_i64().unwrap(),
            )
        })
        .collect();
    assert_eq!(codes, vec![(3, 0), (4, 2), (5, 3)]);
}

#[test]
fn text_without_alignment_point_uses_insertion_point() {
    let dxf = entities_dxf(&text_entity("无对齐点", 3.0, 4.0, 0, 0, None));
    let json = read_drawing_json(dxf.as_bytes(), "dxf").expect("读取失败");
    let value = parse(&json);
    let text = entities(&value)
        .into_iter()
        .find(|entity| entity["kind"] == "text")
        .expect("应有 TEXT");
    let alignment = text["alignmentPoint"]
        .as_array()
        .expect("应有 alignmentPoint");
    assert!((alignment[0].as_f64().unwrap() - 3.0).abs() < 1e-9);
    assert!((alignment[1].as_f64().unwrap() - 4.0).abs() < 1e-9);
    // 缺省对齐仍如实输出 0 / 0，调用方不必推断缺省值。
    assert_eq!(text["halign"].as_i64().unwrap(), 0);
    assert_eq!(text["valign"].as_i64().unwrap(), 0);
}

/// MTEXT 的 1/3 组码拼接（3 在前、1 在后）与 `\P` 段落标记。
#[test]
fn mtext_multiline_paragraph_and_chinese_are_flattened() {
    let body = "\
0\nMTEXT\n8\n标注\n10\n10.0\n20\n20.0\n30\n0.0\n40\n2.5\n41\n50.0\n71\n5\n72\n1\n\
3\n（长文本续块）\n\
1\n第一段\\P第二段\\P\\P第四段\n\
7\nStandard\n50\n30.0\n44\n1.5\n";
    let dxf = entities_dxf(body);
    let json = read_drawing_json(dxf.as_bytes(), "dxf").expect("读取失败");
    let value = parse(&json);
    let all = entities(&value);
    assert_eq!(all.len(), 1, "MTEXT 应是可识别的图元，不再落进 other");
    let mtext = all[0];
    assert_eq!(mtext["kind"], "mtext");
    assert_eq!(mtext["raw_type"], "MTEXT");
    assert_eq!(mtext["text"], "（长文本续块）第一段\n第二段\n\n第四段");
    let points = mtext["points"].as_array().unwrap();
    assert!((points[0].as_f64().unwrap() - 10.0).abs() < 1e-9);
    assert!((points[1].as_f64().unwrap() - 20.0).abs() < 1e-9);
    assert!((mtext["textHeight"].as_f64().unwrap() - 2.5).abs() < 1e-9);
    assert!((mtext["width"].as_f64().unwrap() - 50.0).abs() < 1e-9);
    assert_eq!(mtext["attachment"].as_i64().unwrap(), 5);
    assert_eq!(mtext["style"], "Standard");
    assert_eq!(mtext["direction"].as_i64().unwrap(), 1);
    assert!((mtext["lineSpacing"].as_f64().unwrap() - 1.5).abs() < 1e-9);
    assert!((mtext["rotation"].as_f64().unwrap() - 30.0f64.to_radians()).abs() < 1e-9);
    // 单倍行距不写字段（缺省即 1），旧调用方不受影响。
    assert!(value["skipped"].as_i64().unwrap() == 0);
}

#[test]
fn mtext_attachment_codes_roundtrip_one_to_nine() {
    let mut inputs = Vec::new();
    for attachment in 1..=9 {
        inputs.push(serde_json::json!({
            "kind": "mtext",
            "layer": "标注",
            "points": [attachment as f64 * 10.0, 0.0],
            "text": format!("附着-{attachment}"),
            "textHeight": 2.5,
            "width": 40.0,
            "attachment": attachment,
            "style": "Standard"
        }));
    }
    let input = serde_json::json!({ "layers": ["标注"], "entities": inputs });
    let written = write_dxf_json(&input.to_string()).expect("写出失败");
    let json = read_drawing_json(&written, "dxf").expect("回读失败");
    let value = parse(&json);
    let all = entities(&value);
    assert_eq!(all.len(), 9);
    for (index, mtext) in all.iter().enumerate() {
        assert_eq!(mtext["kind"], "mtext");
        assert_eq!(mtext["attachment"].as_i64().unwrap(), index as i64 + 1);
        assert_eq!(mtext["text"], format!("附着-{}", index + 1));
    }
}

#[test]
fn text_and_mtext_roundtrip_preserve_layout_fields() {
    let input = serde_json::json!({
        "layers": ["标注"],
        "entities": [
            {
                "kind": "text",
                "layer": "标注",
                "points": [1.0, 2.0],
                "text": "中文对齐",
                "halign": 1,
                "valign": 2,
                "alignmentPoint": [11.0, 12.0, 0.0],
                "rotation": 0.5235987755982988,
                "oblique": 0.2617993877991494,
                "widthFactor": 0.8,
                "textHeight": 3.5,
                "style": "宽体"
            },
            {
                "kind": "mtext",
                "layer": "标注",
                "points": [100.0, 200.0],
                "text": "第一行\n第二行\n\n第四行",
                "textHeight": 2.5,
                "width": 50.0,
                "rotation": 0.5235987755982988,
                "attachment": 5,
                "style": "宽体",
                "lineSpacing": 1.5,
                "direction": 3
            }
        ],
        "textStyles": [
            {
                "name": "Standard",
                "fontFamily": "txt",
                "height": 0.0,
                "widthFactor": 1.0,
                "oblique": 0.0
            },
            {
                "name": "宽体",
                "fontFamily": "simsun.ttf",
                "height": 0.0,
                "widthFactor": 0.8,
                "oblique": 0.0
            }
        ],
        "textStyleCurrent": "宽体"
    });

    let written = write_dxf_json(&input.to_string()).expect("写出失败");
    let json = read_drawing_json(&written, "dxf").expect("回读失败");
    let value = parse(&json);

    let all = entities(&value);
    let text = all
        .iter()
        .find(|entity| entity["kind"] == "text")
        .expect("回读应有 TEXT");
    assert_eq!(text["text"], "中文对齐");
    assert_eq!(text["halign"].as_i64().unwrap(), 1);
    assert_eq!(text["valign"].as_i64().unwrap(), 2);
    let alignment = text["alignmentPoint"].as_array().unwrap();
    assert!((alignment[0].as_f64().unwrap() - 11.0).abs() < 1e-9);
    assert!((alignment[1].as_f64().unwrap() - 12.0).abs() < 1e-9);
    assert!((text["rotation"].as_f64().unwrap() - 0.5235987755982988).abs() < 1e-9);
    assert!((text["oblique"].as_f64().unwrap() - 0.2617993877991494).abs() < 1e-9);
    assert!((text["widthFactor"].as_f64().unwrap() - 0.8).abs() < 1e-9);
    assert!((text["textHeight"].as_f64().unwrap() - 3.5).abs() < 1e-9);
    assert_eq!(text["style"], "宽体");

    let mtext = all
        .iter()
        .find(|entity| entity["kind"] == "mtext")
        .expect("回读应有 MTEXT");
    assert_eq!(mtext["text"], "第一行\n第二行\n\n第四行");
    let points = mtext["points"].as_array().unwrap();
    assert!((points[0].as_f64().unwrap() - 100.0).abs() < 1e-9);
    assert!((points[1].as_f64().unwrap() - 200.0).abs() < 1e-9);
    assert!((mtext["textHeight"].as_f64().unwrap() - 2.5).abs() < 1e-9);
    assert!((mtext["width"].as_f64().unwrap() - 50.0).abs() < 1e-9);
    assert!((mtext["rotation"].as_f64().unwrap() - 0.5235987755982988).abs() < 1e-9);
    assert_eq!(mtext["attachment"].as_i64().unwrap(), 5);
    assert_eq!(mtext["style"], "宽体");
    assert!((mtext["lineSpacing"].as_f64().unwrap() - 1.5).abs() < 1e-9);
    assert_eq!(mtext["direction"].as_i64().unwrap(), 3);
    // MTEXT 的宽高比来自样式（只读派生值）。
    assert!((mtext["widthFactor"].as_f64().unwrap() - 0.8).abs() < 1e-9);
    assert_eq!(value["skipped"].as_i64().unwrap(), 0);
}

#[test]
fn mtext_unknown_style_is_rejected_instead_of_dropped() {
    let input = serde_json::json!({
        "layers": ["标注"],
        "entities": [
            {
                "kind": "mtext",
                "layer": "标注",
                "points": [0.0, 0.0],
                "text": "x",
                "style": "不存在的样式"
            }
        ],
        "textStyles": [{ "name": "Standard" }]
    });
    let error = write_dxf_json(&input.to_string()).expect_err("悬空 MTEXT 样式必须报错");
    assert!(
        error.contains("不存在的样式"),
        "错误信息应指出悬空引用，实际：{error}"
    );
}
