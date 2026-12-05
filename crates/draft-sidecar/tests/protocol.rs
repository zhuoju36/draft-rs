//! sidecar 协议 v1 的集成测试：直接跑 release/debug 二进制，断言 NDJSON。
//!
//! 重点是**口径一致**：sidecar 的实体行（去掉 `type`/`handle`）必须与
//! `draft-io::read_drawing_json` 的实体逐字段相同——否则 bio 的两个后端
//! 对同一张图会给出不同的 DraftDocument。

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};

use draft_io::{read_drawing_json, write_dxf_json};
use serde_json::{json, Value};

/// 二进制路径（cargo 会为集成测试注入）。
const BIN: &str = env!("CARGO_BIN_EXE_draft-sidecar");

fn fixture() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../draft-io/tests/fixtures/hatch-face3d.dxf")
}

/// 唯一的临时文件路径（并发测试之间不能互相覆盖）。
fn temp_path(extension: &str) -> PathBuf {
    static COUNTER: AtomicUsize = AtomicUsize::new(0);
    let unique = COUNTER.fetch_add(1, Ordering::Relaxed);
    std::env::temp_dir().join(format!(
        "draft-sidecar-test-{}-{unique}.{extension}",
        std::process::id()
    ))
}

fn write_temp(bytes: &[u8], extension: &str) -> PathBuf {
    let path = temp_path(extension);
    std::fs::write(&path, bytes).expect("写临时文件失败");
    path
}

fn run(args: &[&str]) -> Output {
    Command::new(BIN)
        .args(args)
        .output()
        .expect("启动 draft-sidecar 失败")
}

fn stdout_lines(output: &Output) -> Vec<Value> {
    assert!(
        output.status.success(),
        "sidecar 失败: {:?}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| serde_json::from_str::<Value>(line).expect("每行都应是合法 JSON"))
        .collect()
}

fn kind_of(line: &Value) -> &str {
    line["type"].as_str().expect("每行都要有 type")
}

/// 去掉 sidecar 专属的 `type` / `handle`，得到与 draft-io 完全同形的实体。
fn entity_without_sidecar_fields(line: &Value) -> Value {
    let mut entity = line.clone();
    let object = entity.as_object_mut().expect("实体行应为对象");
    object.remove("type");
    object.remove("handle");
    entity
}

fn parse_fixture_document() -> Value {
    let bytes = std::fs::read(fixture()).expect("读夹具失败");
    let text = read_drawing_json(&bytes, "dxf").expect("draft-io 解析夹具失败");
    serde_json::from_str(&text).expect("draft-io 输出应为合法 JSON")
}

#[test]
fn header_entities_and_done_match_draft_io() {
    let lines = stdout_lines(&run(&[fixture().to_str().unwrap()]));
    let document = parse_fixture_document();

    // 第一行必须是 header（协议版本 + 文件事实）
    assert_eq!(kind_of(&lines[0]), "header");
    assert_eq!(lines[0]["protocol"], 1);
    assert_eq!(lines[0]["format"], "dxf");
    assert_eq!(lines[0]["version"], "AC1015");
    assert_eq!(lines[0]["units"], 6);
    assert_eq!(lines[0]["counts"]["entities"], 6);
    assert_eq!(lines[0]["counts"]["blocks"], 0);
    assert_eq!(lines[0]["counts"]["xrefs"], 0);
    assert_eq!(lines[0]["layers"].as_array().unwrap().len(), 4);

    // 实体行：字段口径与 draft-io 完全一致（只多 type/handle）
    let sidecar_entities: Vec<Value> = lines
        .iter()
        .filter(|line| kind_of(line) == "entity")
        .map(entity_without_sidecar_fields)
        .collect();
    let document_entities = document["entities"].as_array().unwrap();
    assert_eq!(
        sidecar_entities, *document_entities,
        "sidecar 与 draft-io 的图元必须逐字段一致"
    );

    // 每个图元都带数字句柄
    assert!(lines
        .iter()
        .filter(|line| kind_of(line) == "entity")
        .all(|line| line["handle"].is_u64()));

    // 结束行：实际输出条数 / 文件总数 / 包围盒
    let done = lines.last().expect("应有 done 行");
    assert_eq!(kind_of(done), "done");
    assert_eq!(done["entities"], 6);
    assert_eq!(done["totalEntities"], 6);
    assert_eq!(done["truncated"], false);
    assert_eq!(done["skipped"], 0);
    assert_eq!(done["layers"], 4);
    assert_eq!(done["bbox"], document["bbox"]);
    assert!(done["elapsedMs"].is_u64());
}

#[test]
fn max_entities_truncates_and_warns() {
    let lines = stdout_lines(&run(&[fixture().to_str().unwrap(), "--max-entities", "2"]));

    let entities: Vec<&Value> = lines
        .iter()
        .filter(|line| kind_of(line) == "entity")
        .collect();
    assert_eq!(entities.len(), 2, "上限 2 只能输出 2 个图元");

    let warning = lines
        .iter()
        .find(|line| kind_of(line) == "warning")
        .expect("截断必须输出 warning");
    assert_eq!(warning["code"], "truncated");
    assert_eq!(warning["detail"], 4, "6 个图元里剩下 4 个没输出");

    let done = lines.last().unwrap();
    assert_eq!(done["truncated"], true);
    assert_eq!(done["entities"], 2);
    assert_eq!(done["totalEntities"], 6);
}

#[test]
fn layers_filter_projects_header_and_entities() {
    let lines = stdout_lines(&run(&[fixture().to_str().unwrap(), "--layers", "面,梁"]));

    let header = &lines[0];
    let names: Vec<&str> = header["layers"]
        .as_array()
        .unwrap()
        .iter()
        .map(|layer| layer["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        names,
        vec!["梁", "面"],
        "头部只列被选中的图层，保持文件顺序"
    );

    let entities: Vec<&Value> = lines
        .iter()
        .filter(|line| kind_of(line) == "entity")
        .collect();
    assert!(!entities.is_empty());
    assert!(entities
        .iter()
        .all(|line| line["layer"] == "梁" || line["layer"] == "面"));

    // 未知图层名不能静默：给 warning，且没有任何图元
    let unknown = stdout_lines(&run(&[
        fixture().to_str().unwrap(),
        "--layers",
        "并不存在的图层",
    ]));
    assert_eq!(unknown[0]["layers"].as_array().unwrap().len(), 0);
    let warning = unknown
        .iter()
        .find(|line| kind_of(line) == "warning")
        .expect("未知图层名应有 warning");
    assert_eq!(warning["code"], "unknown-layer");
    assert_eq!(unknown.last().unwrap()["entities"], 0);
    assert!(unknown.last().unwrap()["bbox"].is_null());
}

/// 用 draft-io 的写入口造一份带块 / 布局 / 外部参照的 DXF。
fn sample_with_blocks() -> Vec<u8> {
    let payload = json!({
        "layers": ["0", "梁"],
        "entities": [
            { "kind": "insert", "layer": "0", "blockName": "GIRDER",
              "points": [1000.0, 2000.0], "points3d": [1000.0, 2000.0, 0.0] },
            { "kind": "line", "layer": "梁", "points": [0.0, 0.0, 10.0, 0.0] }
        ],
        "blocks": [
            { "name": "GIRDER", "basePoint": [1.0, 2.0, 0.0], "description": "梁截面",
              "entities": [
                { "kind": "line", "layer": "梁", "points": [0.0, 0.0, 100.0, 0.0] },
                { "kind": "circle", "layer": "0", "points": [50.0, 20.0, 10.0] }
              ] }
        ],
        "layouts": [
            { "name": "Sheet2", "tabOrder": 2, "paperWidth": 420.0, "paperHeight": 297.0 }
        ],
        "xrefs": [
            { "name": "XREF_PLAN", "path": "plan.dxf", "insertPoint": [0.0, 0.0, 0.0] }
        ]
    });
    write_dxf_json(&payload.to_string()).expect("造 DXF 失败")
}

#[test]
fn blocks_xrefs_and_layouts_are_streamed() {
    let path = write_temp(&sample_with_blocks(), "dxf");
    let lines = stdout_lines(&run(&[path.to_str().unwrap()]));
    let document = parse_fixture_from_path(&path);
    std::fs::remove_file(&path).ok();

    let block = lines
        .iter()
        .find(|line| kind_of(line) == "block")
        .expect("应有 block 行");
    assert_eq!(block["name"], "GIRDER");
    assert_eq!(block["basePoint"], json!([1.0, 2.0, 0.0]));
    assert_eq!(block["description"], "梁截面");
    let expected_block = document["blocks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|candidate| candidate["name"] == "GIRDER")
        .expect("draft-io 应读出 GIRDER");
    let block_entities: Vec<Value> = block["entities"]
        .as_array()
        .unwrap()
        .iter()
        .map(entity_without_sidecar_fields)
        .collect();
    assert_eq!(
        block_entities,
        *expected_block["entities"].as_array().unwrap()
    );

    let xref = lines
        .iter()
        .find(|line| kind_of(line) == "xref")
        .expect("应有 xref 行");
    assert_eq!(xref["name"], "XREF_PLAN");
    assert_eq!(xref["path"], "plan.dxf");
    assert_eq!(xref["insertPoint"], json!([0.0, 0.0, 0.0]));

    let layout = lines
        .iter()
        .find(|line| kind_of(line) == "layout")
        .expect("应有 layout 行");
    assert_eq!(layout["name"], "Sheet2");
    assert_eq!(layout["tabOrder"], 2);
    assert_eq!(layout["paperWidth"], 420.0);

    // 块 / xref 的元数据计数进 done，块内图元不计入顶层 entities
    let done = lines.last().unwrap();
    assert_eq!(done["blocks"], 1);
    assert_eq!(done["xrefs"], 1);
    // 顶层：INSERT（引用普通块 GIRDER）+ 一条 line；xref 的 INSERT 已被 xref 行表达
    assert_eq!(done["entities"], 2);
}

fn parse_fixture_from_path(path: &Path) -> Value {
    let bytes = std::fs::read(path).expect("读临时 DXF 失败");
    let text = read_drawing_json(&bytes, "dxf").expect("draft-io 解析失败");
    serde_json::from_str(&text).unwrap()
}

#[test]
fn no_blocks_omits_block_lines() {
    let path = write_temp(&sample_with_blocks(), "dxf");
    let lines = stdout_lines(&run(&[path.to_str().unwrap(), "--no-blocks"]));
    std::fs::remove_file(&path).ok();

    assert!(lines.iter().all(|line| kind_of(line) != "block"));
    // xref 仍然输出（--no-blocks 只管块定义）
    assert!(lines.iter().any(|line| kind_of(line) == "xref"));
    assert_eq!(lines.last().unwrap()["blocks"], 0);
}

#[test]
fn max_entities_counts_block_entities_and_drops_partial_block() {
    let path = write_temp(&sample_with_blocks(), "dxf");
    // 顶层 2 个（INSERT + line），块内还有 2 个；上限 3 装不下整块 → 整块丢弃。
    let lines = stdout_lines(&run(&[path.to_str().unwrap(), "--max-entities", "3"]));
    std::fs::remove_file(&path).ok();

    let done = lines.last().unwrap();
    assert_eq!(done["entities"], 2, "顶层先占预算");
    assert_eq!(done["blockEntities"], 0, "装不下的块整块丢弃");
    assert_eq!(done["emittedEntities"], 2);
    assert_eq!(done["blocks"], 0);
    assert_eq!(done["truncated"], true);
    assert!(lines.iter().all(|line| kind_of(line) != "block"));

    let warning = lines
        .iter()
        .find(|line| kind_of(line) == "warning")
        .expect("截断必须有 warning");
    assert_eq!(warning["code"], "truncated");
    assert!(
        warning["detail"].as_u64().unwrap() > 0,
        "应报告还有多少图元未输出"
    );
}

#[test]
fn max_entities_allows_whole_blocks() {
    let path = write_temp(&sample_with_blocks(), "dxf");
    // 顶层 2 + 整块 2 = 4，刚好装下。
    let lines = stdout_lines(&run(&[path.to_str().unwrap(), "--max-entities", "4"]));
    std::fs::remove_file(&path).ok();

    let done = lines.last().unwrap();
    assert_eq!(done["entities"], 2);
    assert_eq!(done["blockEntities"], 2);
    assert_eq!(done["emittedEntities"], 4);
    assert_eq!(done["blocks"], 1);
    assert_eq!(done["truncated"], false);
    assert!(lines.iter().any(|line| kind_of(line) == "block"));
}

#[test]
fn stdin_input_works() {
    let bytes = std::fs::read(fixture()).unwrap();
    let mut child = Command::new(BIN)
        .arg("-")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("启动 sidecar 失败");
    child
        .stdin
        .take()
        .unwrap()
        .write_all(&bytes)
        .expect("写 stdin 失败");
    let output = child.wait_with_output().expect("等待 sidecar 失败");
    let lines = stdout_lines(&output);
    assert_eq!(lines[0]["counts"]["entities"], 6);
    assert_eq!(lines.last().unwrap()["entities"], 6);
}

#[test]
fn stats_goes_to_stderr_only() {
    let output = run(&[fixture().to_str().unwrap(), "--stats"]);
    let lines = stdout_lines(&output);
    assert_eq!(kind_of(lines.last().unwrap()), "done");
    assert!(lines.iter().all(|line| kind_of(line) != "stats"));

    let stderr = String::from_utf8_lossy(&output.stderr);
    let stats: Value = serde_json::from_str(stderr.trim()).expect("stderr 最后一行应是 stats JSON");
    assert_eq!(stats["type"], "stats");
    assert!(stats["outputBytes"].as_u64().unwrap() > 0);
    assert!(stats["peakRssBytes"].as_u64().unwrap() > 0);
}

#[test]
fn non_cad_input_fails_with_readable_error() {
    let path = write_temp(b"this is definitely not a cad file\n", "txt");
    let output = run(&[path.to_str().unwrap()]);
    std::fs::remove_file(&path).ok();

    assert_eq!(output.status.code(), Some(1), "非 CAD 文件必须非 0 退出");
    assert!(output.stdout.is_empty(), "失败时不应往 stdout 写半份数据");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("不是可识别的 CAD 文件"),
        "错误应是人话: {stderr}"
    );
}

#[test]
fn kernel_panic_is_caught_and_reported() {
    let output = Command::new(BIN)
        .arg(fixture().to_str().unwrap())
        .env("DRAFT_SIDECAR_FORCE_PANIC", "1")
        .output()
        .expect("启动 sidecar 失败");

    assert_eq!(output.status.code(), Some(3), "内核 panic 必须转成退出码 3");
    assert!(output.stdout.is_empty(), "panic 时不应写出半份 NDJSON");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("已兜住"),
        "stderr 应说明 panic 被兜住: {stderr}"
    );
    assert!(
        stderr.contains("FORCE_PANIC"),
        "stderr 应带上 panic 信息: {stderr}"
    );
}

#[test]
fn bad_arguments_exit_with_code_two() {
    let output = run(&["--nope"]);
    assert_eq!(output.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&output.stderr).contains("未知参数"));
}

#[test]
fn unknown_format_exits_non_zero() {
    let output = run(&[fixture().to_str().unwrap(), "--format", "step"]);
    assert_eq!(output.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&output.stderr).contains("--format"));
}

// ───────────────────────── 2D-B：编组 / 块模式 ─────────────────────────

/// 用 draft-io 的写入口造一份带命名编组的 DXF（编组成员是顶层图元下标）。
fn sample_with_groups() -> Vec<u8> {
    let payload = json!({
        "layers": ["0", "梁"],
        "entities": [
            { "kind": "line", "layer": "梁", "points": [0.0, 0.0, 100.0, 0.0] },
            { "kind": "circle", "layer": "0", "points": [50.0, 50.0, 10.0] },
            { "kind": "text", "layer": "梁", "points": [10.0, 10.0], "text": "G" }
        ],
        "groups": [
            { "name": "GRP_A", "description": "测试编组", "entities": [0, 2] }
        ]
    });
    write_dxf_json(&payload.to_string()).expect("造带编组的 DXF 失败")
}

/// 两个块定义 + 两个顶层 INSERT：用于 `--block-names` 过滤。
fn sample_with_two_blocks() -> Vec<u8> {
    let payload = json!({
        "layers": ["0", "梁"],
        "entities": [
            { "kind": "insert", "layer": "0", "blockName": "GIRDER",
              "points": [0.0, 0.0], "points3d": [0.0, 0.0, 0.0] },
            { "kind": "insert", "layer": "0", "blockName": "PLATE",
              "points": [100.0, 0.0], "points3d": [100.0, 0.0, 0.0] },
            { "kind": "line", "layer": "梁", "points": [0.0, 0.0, 200.0, 0.0] }
        ],
        "blocks": [
            { "name": "GIRDER", "basePoint": [0.0, 0.0, 0.0], "entities": [
                { "kind": "line", "layer": "梁", "points": [0.0, 0.0, 100.0, 0.0] },
                { "kind": "circle", "layer": "0", "points": [50.0, 20.0, 10.0] }
            ] },
            { "name": "PLATE", "basePoint": [0.0, 0.0, 0.0], "entities": [
                { "kind": "line", "layer": "梁", "points": [0.0, 0.0, 10.0, 10.0] }
            ] }
        ]
    });
    write_dxf_json(&payload.to_string()).expect("造双块 DXF 失败")
}

/// 顶层实体行的句柄（按输出顺序）。
fn entity_handles(lines: &[Value]) -> Vec<u64> {
    lines
        .iter()
        .filter(|line| kind_of(line) == "entity")
        .map(|line| line["handle"].as_u64().expect("实体行应带数字 handle"))
        .collect()
}

#[test]
fn groups_are_streamed_with_entity_handles_by_default() {
    let path = write_temp(&sample_with_groups(), "dxf");
    let lines = stdout_lines(&run(&[path.to_str().unwrap()]));

    let handles = entity_handles(&lines);
    assert_eq!(handles.len(), 3, "顶层应有 3 个图元");

    let group = lines
        .iter()
        .find(|line| kind_of(line) == "group")
        .expect("2D-B 起 sidecar 默认输出 group 行");
    assert_eq!(group["name"], "GRP_A");
    assert_eq!(group["description"], "测试编组");
    // 成员是句柄，不是下标；顺序与文件一致（第 0、2 个顶层图元）。
    assert_eq!(
        group["handles"],
        json!([handles[0], handles[2]]),
        "编组成员应是实体句柄"
    );
    assert_eq!(group["entities"], Value::Null, "句柄形式不应出现下标字段");

    let done = lines.last().unwrap();
    assert_eq!(done["groups"], 1, "done.groups 应计入编组");

    // --no-groups：旧口径仍可用（协议加法式，默认开可关）。
    let without = stdout_lines(&run(&[path.to_str().unwrap(), "--no-groups"]));
    assert!(without.iter().all(|line| kind_of(line) != "group"));
    assert_eq!(without.last().unwrap()["groups"], 0);
    std::fs::remove_file(&path).ok();
}

#[test]
fn group_handles_are_filtered_by_truncation() {
    let path = write_temp(&sample_with_groups(), "dxf");
    // 只输出 1 个顶层图元：GRP_A 的第 0 个成员还在，第 2 个不在。
    let lines = stdout_lines(&run(&[path.to_str().unwrap(), "--max-entities", "1"]));
    std::fs::remove_file(&path).ok();
    let handles = entity_handles(&lines);
    assert_eq!(handles.len(), 1);
    let group = lines
        .iter()
        .find(|line| kind_of(line) == "group")
        .expect("编组本身仍应输出");
    assert_eq!(group["handles"], json!([handles[0]]));
}

#[test]
fn top_level_mode_skips_block_entities_and_reports_catalog() {
    let path = write_temp(&sample_with_blocks(), "dxf");
    let lines = stdout_lines(&run(&[
        path.to_str().unwrap(),
        "--blocks-mode",
        "top-level",
    ]));
    let document = parse_fixture_from_path(&path);
    std::fs::remove_file(&path).ok();

    // 不输出块定义，但块名清单照常报告（客户端据此列"未加载的块"）。
    assert!(
        lines.iter().all(|line| kind_of(line) != "block"),
        "top-level 不应输出块行"
    );
    let done = lines.last().unwrap();
    assert_eq!(done["entities"], 2, "顶层 INSERT + line");
    assert_eq!(done["blockEntities"], 0);
    assert_eq!(
        done["blockEntitiesSkipped"], 2,
        "GIRDER 的 2 个块内图元未展开"
    );
    assert_eq!(done["emittedEntities"], 2);
    assert_eq!(done["blocks"], 0);
    assert_eq!(done["truncated"], false);
    let catalog = done["blockNames"]
        .as_array()
        .expect("done.blockNames 应是数组");
    let girder = catalog
        .iter()
        .find(|entry| entry["name"] == "GIRDER")
        .expect("清单应含 GIRDER");
    assert_eq!(girder["entityCount"], 2);
    assert_eq!(girder["referenced"], true);
    assert_eq!(girder["emitted"], false);
    // 与 draft-io 的顶层图元口径一致。
    assert_eq!(
        done["entities"].as_u64().unwrap() as usize,
        document["entities"].as_array().unwrap().len()
    );
}

#[test]
fn none_mode_omits_blocks_but_keeps_catalog() {
    let path = write_temp(&sample_with_blocks(), "dxf");
    let lines = stdout_lines(&run(&[path.to_str().unwrap(), "--blocks-mode", "none"]));
    std::fs::remove_file(&path).ok();

    assert!(lines.iter().all(|line| kind_of(line) != "block"));
    let done = lines.last().unwrap();
    assert_eq!(done["blocks"], 0);
    assert_eq!(done["blockEntities"], 0);
    assert_eq!(done["blockEntitiesSkipped"], 2);
    let catalog = done["blockNames"].as_array().unwrap();
    assert_eq!(catalog.len(), 1);
    assert_eq!(catalog[0]["emitted"], false);
    assert_eq!(catalog[0]["referenced"], true);
}

#[test]
fn block_names_filters_definitions_case_insensitively() {
    let path = write_temp(&sample_with_two_blocks(), "dxf");
    let lines = stdout_lines(&run(&[path.to_str().unwrap(), "--block-names", "plate"]));
    std::fs::remove_file(&path).ok();

    let blocks: Vec<&Value> = lines
        .iter()
        .filter(|line| kind_of(line) == "block")
        .collect();
    assert_eq!(blocks.len(), 1, "只应输出 PLATE（大小写不敏感）");
    assert_eq!(blocks[0]["name"], "PLATE");
    let done = lines.last().unwrap();
    assert_eq!(done["blocks"], 1);
    assert_eq!(done["blockEntities"], 1);
    assert_eq!(done["blockEntitiesSkipped"], 2, "GIRDER 的图元未输出");
    let catalog = done["blockNames"].as_array().unwrap();
    assert_eq!(catalog.len(), 2, "清单仍列出全部块定义");
    assert_eq!(
        catalog
            .iter()
            .find(|entry| entry["name"] == "PLATE")
            .unwrap()["emitted"],
        true
    );
    assert_eq!(
        catalog
            .iter()
            .find(|entry| entry["name"] == "GIRDER")
            .unwrap()["emitted"],
        false
    );

    // 一个都不匹配：不静默失败——清单里明确 emitted=false，跳过计数如实报告。
    let path = write_temp(&sample_with_two_blocks(), "dxf");
    let none = stdout_lines(&run(&[path.to_str().unwrap(), "--block-names", "NOPE"]));
    std::fs::remove_file(&path).ok();
    let done = none.last().unwrap();
    assert_eq!(done["blocks"], 0);
    assert_eq!(done["blockEntitiesSkipped"], 3);
    assert!(none.iter().all(|line| kind_of(line) != "block"));
}

#[test]
fn top_level_mode_budget_only_counts_top_entities() {
    let path = write_temp(&sample_with_blocks(), "dxf");
    // 顶层 2 个图元；All 模式下 2 个块内图元也吃预算（上限 2 → 截断），
    // top-level 模式下块内图元不展开，因此上限 2 刚好装下、不算截断。
    let lines = stdout_lines(&run(&[
        path.to_str().unwrap(),
        "--max-entities",
        "2",
        "--blocks-mode",
        "top-level",
    ]));
    std::fs::remove_file(&path).ok();
    let done = lines.last().unwrap();
    assert_eq!(done["entities"], 2);
    assert_eq!(done["blockEntities"], 0);
    assert_eq!(done["truncated"], false);
    assert!(lines.iter().all(|line| kind_of(line) != "warning"));

    let path = write_temp(&sample_with_blocks(), "dxf");
    let all = stdout_lines(&run(&[path.to_str().unwrap(), "--max-entities", "2"]));
    std::fs::remove_file(&path).ok();
    let done = all.last().unwrap();
    assert_eq!(done["truncated"], true, "All 模式整块装不下应截断");
    assert_eq!(done["blocks"], 0);
}

#[test]
fn stats_reports_groups_and_skipped_block_entities() {
    let path = write_temp(&sample_with_groups(), "dxf");
    let output = run(&[path.to_str().unwrap(), "--stats"]);
    let lines = stdout_lines(&output);
    std::fs::remove_file(&path).ok();
    assert_eq!(lines.last().unwrap()["groups"], 1);

    let stderr = String::from_utf8_lossy(&output.stderr);
    let stats: Value = serde_json::from_str(stderr.trim()).expect("stderr 最后一行应是 stats JSON");
    assert_eq!(stats["groups"], 1);
    assert_eq!(stats["blockEntitiesSkipped"], 0);

    let path = write_temp(&sample_with_blocks(), "dxf");
    let output = run(&[
        path.to_str().unwrap(),
        "--blocks-mode",
        "top-level",
        "--stats",
    ]);
    std::fs::remove_file(&path).ok();
    let stats: Value =
        serde_json::from_str(String::from_utf8_lossy(&output.stderr).trim()).unwrap();
    assert_eq!(stats["blockEntitiesSkipped"], 2);
}

#[test]
fn all_mode_reports_block_catalog_with_emitted_true() {
    let path = write_temp(&sample_with_blocks(), "dxf");
    let lines = stdout_lines(&run(&[path.to_str().unwrap()]));
    std::fs::remove_file(&path).ok();
    let done = lines.last().unwrap();
    assert_eq!(done["blockEntitiesSkipped"], 0);
    let catalog = done["blockNames"].as_array().unwrap();
    assert_eq!(catalog.len(), 1);
    assert_eq!(catalog[0]["name"], "GIRDER");
    assert_eq!(catalog[0]["entityCount"], 2);
    assert_eq!(catalog[0]["referenced"], true);
    assert_eq!(catalog[0]["emitted"], true);
}

#[test]
fn block_names_requires_a_name() {
    let output = run(&[fixture().to_str().unwrap(), "--block-names", " , "]);
    assert_eq!(output.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&output.stderr).contains("--block-names"));
}

#[test]
fn invalid_blocks_mode_is_rejected() {
    let output = run(&[fixture().to_str().unwrap(), "--blocks-mode", "some"]);
    assert_eq!(output.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&output.stderr).contains("--blocks-mode"));
}

#[test]
fn top_level_bbox_excludes_block_entities() {
    // 块内图元在 x=5000，顶层只有 x∈[0,10]：top-level 的包围盒不能把它算进来。
    let payload = json!({
        "layers": ["0"],
        "entities": [
            { "kind": "line", "layer": "0", "points": [0.0, 0.0, 10.0, 0.0] }
        ],
        "blocks": [
            { "name": "FAR", "basePoint": [0.0, 0.0, 0.0], "entities": [
                { "kind": "line", "layer": "0", "points": [5000.0, 5000.0, 5100.0, 5000.0] }
            ] }
        ]
    });
    let path = write_temp(&write_dxf_json(&payload.to_string()).unwrap(), "dxf");
    let top = stdout_lines(&run(&[
        path.to_str().unwrap(),
        "--blocks-mode",
        "top-level",
    ]));
    let all = stdout_lines(&run(&[path.to_str().unwrap()]));
    std::fs::remove_file(&path).ok();

    let top_bbox = top.last().unwrap()["bbox"].as_array().unwrap();
    assert_eq!(
        top_bbox[2].as_f64().unwrap(),
        10.0,
        "top-level 只覆盖顶层图元"
    );
    let all_bbox = all.last().unwrap()["bbox"].as_array().unwrap();
    assert_eq!(all_bbox[2].as_f64().unwrap(), 5100.0, "All 模式含块内图元");
}

#[test]
fn block_names_outside_all_mode_is_reported_not_silently_ignored() {
    let path = write_temp(&sample_with_two_blocks(), "dxf");
    let lines = stdout_lines(&run(&[
        path.to_str().unwrap(),
        "--blocks-mode",
        "top-level",
        "--block-names",
        "PLATE",
    ]));
    std::fs::remove_file(&path).ok();
    assert!(lines.iter().all(|line| kind_of(line) != "block"));
    let warning = lines
        .iter()
        .find(|line| kind_of(line) == "warning" && line["code"] == "block-names-ignored")
        .expect("忽略 --block-names 必须给 warning");
    assert!(warning["message"]
        .as_str()
        .unwrap()
        .contains("--blocks-mode all"));
}
