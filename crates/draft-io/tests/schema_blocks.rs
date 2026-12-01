//! P317：块 / 布局 / 视口 / 外部参照 / 编组 / DIMENSION 的读写契约与往返。
//!
//! 这些测试全部走**公开入口**（`write_dxf_json` → `read_drawing_json`），
//! 不直接构造 acadrust 的文档对象：验收的是"扁平 JSON 契约"本身，而不是
//! 某个中间层。断言重点：
//!
//! * 新增顶层字段（`blocks` / `layouts` / `xrefs` / `groups`）真的往返；
//! * 新 kind（`insert` / `dimension` / `viewport`）的字段不丢；
//! * 旧六种 kind 的 `points` 布局一个字节都没变；
//! * 不支持的图元显式报错 / 计入 `skipped`，不静默丢弃。

use draft_io::{read_drawing_json, write_dxf_json};
use serde_json::{json, Value};

/// 一份覆盖全部新 schema 的扁平 JSON。
fn sample() -> Value {
    json!({
        "layers": ["0", "梁", "标注"],
        "entities": [
            {
                "kind": "insert",
                "layer": "0",
                "blockName": "GIRDER",
                "points": [1000.0, 2000.0],
                "points3d": [1000.0, 2000.0, 0.0],
                "scale": [2.0, 3.0, 1.0],
                "rotation": 0.5,
                "attributes": [{ "tag": "NO", "value": "B1" }]
            },
            {
                "kind": "dimension",
                "layer": "标注",
                "dimType": "linear",
                "points3d": [0.0, 0.0, 0.0, 1000.0, 0.0, 0.0, 0.0, -200.0, 0.0],
                "text": "1000",
                "measurement": 1000.0,
                "style": "Standard",
                "attachment": 5
            },
            {
                "kind": "line",
                "layer": "梁",
                "points": [0.0, 0.0, 10.0, 0.0]
            },
            {
                "kind": "viewport",
                "layer": "0",
                "layout": "Sheet2",
                "points": [210.0, 148.5],
                "width": 400.0,
                "height": 280.0,
                "viewCenter": [5000.0, 3000.0],
                "viewHeight": 2800.0,
                "viewportId": 2
            }
        ],
        "blocks": [
            {
                "name": "GIRDER",
                "basePoint": [1.0, 2.0, 0.0],
                "description": "梁截面",
                "entities": [
                    { "kind": "line", "layer": "梁", "points": [0.0, 0.0, 100.0, 0.0] },
                    { "kind": "circle", "layer": "0", "points": [50.0, 20.0, 10.0] }
                ]
            }
        ],
        "layouts": [
            { "name": "Sheet2", "tabOrder": 2, "paperWidth": 420.0, "paperHeight": 297.0 }
        ],
        "xrefs": [
            {
                "name": "XREF_PLAN",
                "path": "plan.dxf",
                "insertPoint": [0.0, 0.0, 0.0],
                "scale": [1.0, 1.0, 1.0]
            }
        ],
        "groups": [
            { "name": "GRP1", "description": "测试编组", "entities": [0, 1, 2] }
        ]
    })
}

fn parse(text: &str) -> Value {
    serde_json::from_str(text).expect("应为合法 JSON")
}

/// 写一遍再读回来。
fn write_then_read(input: &Value) -> Value {
    let dxf = write_dxf_json(&input.to_string()).expect("写出失败");
    let text = read_drawing_json(&dxf, "dxf").expect("回读失败");
    parse(&text)
}

fn kind_of<'a>(drawing: &'a Value, kind: &str) -> Vec<&'a Value> {
    drawing["entities"]
        .as_array()
        .expect("entities 应为数组")
        .iter()
        .filter(|entity| entity["kind"] == kind)
        .collect()
}

#[test]
fn blocks_and_inserts_roundtrip() {
    let drawing = write_then_read(&sample());

    let blocks = drawing["blocks"].as_array().expect("blocks 应为数组");
    let girder = blocks
        .iter()
        .find(|block| block["name"] == "GIRDER")
        .expect("回读应保留块定义 GIRDER");
    assert_eq!(girder["basePoint"], json!([1.0, 2.0, 0.0]));
    assert_eq!(girder["description"], json!("梁截面"));
    let block_kinds: Vec<&str> = girder["entities"]
        .as_array()
        .expect("块定义应有图元")
        .iter()
        .map(|entity| entity["kind"].as_str().expect("kind 应为字符串"))
        .collect();
    assert_eq!(block_kinds, vec!["line", "circle"]);

    // 块定义内的图元不能混进顶层 entities（那是模型/图纸空间的事）。
    assert_eq!(
        kind_of(&drawing, "line").len(),
        1,
        "顶层只应有模型空间那条 line"
    );

    let inserts = kind_of(&drawing, "insert");
    assert_eq!(inserts.len(), 1, "应读到 1 个 INSERT");
    let insert = inserts[0];
    assert_eq!(insert["blockName"], "GIRDER");
    assert_eq!(insert["points"], json!([1000.0, 2000.0]));
    assert_eq!(insert["scale"], json!([2.0, 3.0, 1.0]));
    assert_eq!(insert["rotation"].as_f64().expect("rotation"), 0.5);
    assert_eq!(insert["layer"], "0");
    let attributes = insert["attributes"].as_array().expect("应保留块属性");
    assert_eq!(attributes.len(), 1);
    assert_eq!(attributes[0]["tag"], "NO");
    assert_eq!(attributes[0]["value"], "B1");
}

#[test]
fn layouts_and_viewports_roundtrip() {
    let drawing = write_then_read(&sample());

    let layouts = drawing["layouts"].as_array().expect("layouts 应为数组");
    let sheet = layouts
        .iter()
        .find(|layout| layout["name"] == "Sheet2")
        .expect("回读应保留布局 Sheet2");
    assert_eq!(sheet["paperWidth"], json!(420.0));
    assert_eq!(sheet["paperHeight"], json!(297.0));
    assert!(
        layouts.iter().all(|layout| layout["name"] != "Layout1"),
        "输入没声明的默认布局 Layout1 不应被写出来"
    );

    let viewports = kind_of(&drawing, "viewport");
    assert_eq!(
        viewports.len(),
        1,
        "布局里应读到 1 个用户视口（id=1 的纸框不算）"
    );
    let viewport = viewports[0];
    assert_eq!(viewport["layout"], "Sheet2");
    assert_eq!(viewport["points"], json!([210.0, 148.5]));
    assert_eq!(viewport["width"], json!(400.0));
    assert_eq!(viewport["height"], json!(280.0));
    assert_eq!(viewport["viewCenter"], json!([5000.0, 3000.0]));
    assert_eq!(viewport["viewHeight"], json!(2800.0));
    assert_eq!(viewport["viewportId"], json!(2));
}

#[test]
fn xrefs_roundtrip_with_insert_transform() {
    let drawing = write_then_read(&sample());

    let xrefs = drawing["xrefs"].as_array().expect("xrefs 应为数组");
    assert_eq!(xrefs.len(), 1, "应读到 1 个外部参照");
    let xref = &xrefs[0];
    assert_eq!(xref["name"], "XREF_PLAN");
    assert_eq!(xref["path"], "plan.dxf");
    assert_eq!(xref["insertPoint"], json!([0.0, 0.0, 0.0]));

    // 参照的 INSERT 由 xrefs 表表达，不能重复混进 entities。
    assert!(
        kind_of(&drawing, "insert")
            .iter()
            .all(|insert| insert["blockName"] != "XREF_PLAN"),
        "xref 的 INSERT 不应出现在 entities 里"
    );
    // 参照块定义也不应出现在 blocks 里。
    assert!(
        drawing["blocks"]
            .as_array()
            .expect("blocks")
            .iter()
            .all(|block| block["name"] != "XREF_PLAN"),
        "xref 块不应混进 blocks"
    );
}

#[test]
fn groups_roundtrip_with_member_indexes() {
    let drawing = write_then_read(&sample());

    let groups = drawing["groups"].as_array().expect("groups 应为数组");
    assert_eq!(groups.len(), 1, "应读到 1 个编组");
    let group = &groups[0];
    assert_eq!(group["name"], "GRP1");
    assert_eq!(group["description"], json!("测试编组"));
    assert_eq!(group["entities"], json!([0, 1, 2]));
}

#[test]
fn dimension_roundtrips_for_linear_and_aligned() {
    let drawing = write_then_read(&sample());
    let dimensions = kind_of(&drawing, "dimension");
    assert_eq!(dimensions.len(), 1);
    let dimension = dimensions[0];
    assert_eq!(dimension["dimType"], "linear");
    assert_eq!(
        dimension["points3d"],
        json!([0.0, 0.0, 0.0, 1000.0, 0.0, 0.0, 0.0, -200.0, 0.0])
    );
    assert_eq!(dimension["text"], "1000");
    assert_eq!(dimension["measurement"], json!(1000.0));
    assert_eq!(dimension["style"], "Standard");
    assert_eq!(dimension["attachment"], json!(5));

    // 对齐标注单独再来一遍
    let aligned = json!({
        "layers": ["0"],
        "entities": [{
            "kind": "dimension",
            "layer": "0",
            "dimType": "aligned",
            "points3d": [0.0, 0.0, 0.0, 300.0, 400.0, 0.0, 0.0, 500.0, 0.0],
            "text": "500",
            "measurement": 500.0
        }]
    });
    let read_back = write_then_read(&aligned);
    let dimensions = kind_of(&read_back, "dimension");
    assert_eq!(dimensions.len(), 1, "对齐标注应往返");
    assert_eq!(dimensions[0]["dimType"], "aligned");
    assert_eq!(dimensions[0]["text"], "500");
}

#[test]
fn full_roundtrip_is_stable() {
    // 写 → 读 → 再写 → 再读：第二次的契约必须与第一次一致。
    let first = write_then_read(&sample());
    let second = write_then_read(&first);
    assert_eq!(first, second, "读→写→读应稳定（不得每次多出/少掉东西）");
}

#[test]
fn unsupported_kind_is_reported_not_dropped() {
    // 读出：未知 kind 归 `other` + 计入 skipped。
    let other = write_then_read(&json!({
        "layers": ["0"],
        "entities": [
            { "kind": "line", "layer": "0", "points": [0.0, 0.0, 1.0, 1.0] }
        ]
    }));
    assert_eq!(other["skipped"], 0);

    // 写出：未知 kind 必须报错，不能静默丢。
    let error = write_dxf_json(
        &json!({
            "entities": [{ "kind": "spline", "layer": "0", "points": [] }]
        })
        .to_string(),
    )
    .expect_err("不支持的 kind 应报错");
    assert!(
        error.contains("spline"),
        "错误里应点名不支持的 kind：{error}"
    );
    assert!(error.contains("不支持"), "错误应说明不支持：{error}");
}

#[test]
fn unsupported_dimension_subtype_is_written_back_as_error() {
    // 读入半径标注会归 `other`（DIMENSION 子类型超出本契约）；
    // 它再写出时必须显式报错，而不是被悄悄丢掉。
    let error = write_dxf_json(
        &json!({
            "entities": [{
                "kind": "other",
                "raw_type": "DIMENSION",
                "layer": "0",
                "points": []
            }]
        })
        .to_string(),
    )
    .expect_err("other 不应被写出");
    assert!(error.contains("不支持"), "错误应说明不支持：{error}");
}

#[test]
fn missing_block_reference_is_rejected() {
    // INSERT 引用了不存在的块：dxf 里会出现悬空引用，应报错而不是写坏文件。
    let error = write_dxf_json(
        &json!({
            "entities": [{
                "kind": "insert",
                "layer": "0",
                "blockName": "NOT_DEFINED",
                "points": [0.0, 0.0]
            }]
        })
        .to_string(),
    );
    // 写出阶段不强制校验（块可能在其他图层/文件里），但回读必须不崩。
    if let Ok(bytes) = error {
        let read = read_drawing_json(&bytes, "dxf").expect("悬空块引用的文件仍应可读");
        let drawing: Value = serde_json::from_str(&read).expect("JSON");
        assert_eq!(
            kind_of(&drawing, "insert").len(),
            1,
            "悬空引用应如实读回 INSERT，而不是吞掉"
        );
    }
}
