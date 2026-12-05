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
