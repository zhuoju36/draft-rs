//! `draft-sidecar` —— DWG / DXF 的原生解析进程，按行输出 NDJSON。
//!
//! 存在理由（用户裁决 + 实测）：
//!
//!  * 桌面端可以起原生进程，不必把 acadrust 塞进 wasm；
//!  * 218MB / 356 万图元的真实 DWG 在 wasm 里 >60s 后 `unreachable`，
//!    原生 acadrust 0.6.9 约 20s 能解析完；
//!  * 整份 JSON 字符串在 356 万图元时会再占几百 MB～GB 级内存，
//!    逐行 NDJSON 让下游（bio）边读边组装。
//!
//! 协议见 `README.md`（v1）：
//!
//! ```text
//! {"type":"header","protocol":1,"format":"dwg","version":"AC1032","units":6,
//!  "layers":[{"name":"0","color":"#ffffff","aci":7,"visible":true,"locked":false}],
//!  "counts":{"entities":3559845,"blocks":123,"xrefs":0}}
//! {"type":"entity","handle":26,"kind":"line","raw_type":"LINE","layer":"0",...}
//! {"type":"block","name":"B1","basePoint":[0,0,0],"entities":[...]}
//! {"type":"xref","name":"X1","path":"x.dwg","insertPoint":[0,0,0],"unloaded":false}
//! {"type":"layout","name":"Layout1","tabOrder":0,...}
//! {"type":"group","name":"GRP_A","handles":[26,31],"unnamed":false}
//! {"type":"warning","code":"truncated","message":"…"}
//! {"type":"done","entities":200000,"blockEntities":0,"blockEntitiesSkipped":0,
//!  "blockNames":[{"name":"B1","entityCount":12,"referenced":true,"emitted":false}],
//!  "groups":0,"elapsedMs":31234,"truncated":true,...}
//! ```
//!
//! 实体行字段与 `draft-io` 现有扁平 JSON **逐字段一致**（`points` / `points3d` /
//! `text` / `loops` …），只多一个 `handle`：两个后端必须能产出同一份 DraftDocument，
//! 字段名不一致就是漂移。

use std::any::Any;
use std::collections::HashSet;
use std::io::{self, BufWriter, Read, Write};
use std::panic::AssertUnwindSafe;
use std::time::Instant;

use draft_io::{
    BlockCatalogEntry, BlockJson, BlockMode, DrawingSink, EntityJson, GroupHandlesJson, GroupJson,
    HeaderJson, LayoutJson, StreamOptions, StreamSummary, WarningJson, XrefJson,
};
use serde::Serialize;

/// 协议版本。后端按它做兼容性检查（不匹配 → 明确报错，不猜）。
const PROTOCOL_VERSION: u32 = 1;

/// NDJSON 输出缓冲（1MB）：356 万行时按行 flush 会把 syscall 打爆。
const OUTPUT_BUFFER: usize = 1024 * 1024;

// ───────────────────────────── 命令行 ─────────────────────────────

#[derive(Debug)]
struct Args {
    /// 输入文件；`None` 表示从 stdin 读（`-` 也映射到这里）。
    path: Option<String>,
    format: String,
    max_entities: Option<usize>,
    layers: Option<Vec<String>>,
    /// 旧的 `--no-blocks`（等价于 `--blocks-mode none`）。
    no_blocks: bool,
    /// `--blocks-mode all|top-level|none`（默认 all）。
    blocks_mode: BlockMode,
    /// `--block-names a,b`（大小写不敏感；`None` = 全部）。
    block_names: Option<Vec<String>>,
    /// 是否输出命名编组（2D-B 起默认开；`--no-groups` 关）。
    groups: bool,
    stats: bool,
}

impl Args {
    fn stream_options(&self) -> StreamOptions {
        // `--no-blocks` 是旧参数，语义等价于 `--blocks-mode none`；两者同时
        // 出现时以 `--no-blocks` 为准（它更"激进"，不会让用户以为块还在）。
        let block_mode = if self.no_blocks {
            BlockMode::None
        } else {
            self.blocks_mode
        };
        StreamOptions {
            max_entities: self.max_entities,
            layers: self
                .layers
                .as_ref()
                .map(|layers| layers.iter().cloned().collect::<HashSet<_>>()),
            no_blocks: false,
            block_mode,
            block_names: self.block_names.as_ref().map(|names| {
                names
                    .iter()
                    .map(|name| name.to_lowercase())
                    .collect::<HashSet<_>>()
            }),
            // sidecar 的其它默认口径（要句柄 / 编组句柄形式 / 块名清单）见
            // StreamOptions::sidecar。
            no_groups: !self.groups,
            ..StreamOptions::sidecar()
        }
    }
}

fn usage() -> &'static str {
    "\
draft-sidecar —— DWG / DXF 原生解析，流式 NDJSON

用法：
  draft-sidecar <文件> [选项]
  draft-sidecar -      [选项]        # 从 stdin 读字节

选项：
  --max-entities <N>   最多输出 N 个顶层图元；All 模式下预算同时约束块内图元
                       （TopLevel/None 模式下块内图元不展开，预算只算顶层）
  --layers <a,b>       只输出指定图层（大小写敏感、逗号分隔）
  --blocks-mode <all|top-level|none>
                       块定义输出模式；默认 all
                         all       输出块定义与块内图元（历史行为）
                         top-level 只输出顶层图元（含 INSERT），块内图元不展开；
                                   done.blockNames 给出块名清单，块可按需拉取
                         none      完全不输出块定义（更激进）
  --block-names <a,b>  只输出指定块定义（大小写不敏感、逗号分隔）
  --groups             输出命名编组（2D-B 起默认开；group 行成员是实体句柄）
  --no-groups          不输出命名编组
  --no-blocks          旧参数，等价于 --blocks-mode none
  --format <auto|dwg|dxf>  强制输入格式（默认 auto：按文件头判断）
  --stats              结束后把统计（耗时 / 峰值 RSS / 输出字节）写到 stderr
  -h, --help           显示本帮助
  -V, --version        显示版本

输出：stdout 每行一个 JSON（NDJSON），最后一行是 {\"type\":\"done\",...}。
错误：stderr 一行可读中文 + 非 0 退出码（2=参数错误，1=解析/IO，3=内核 panic）。
"
}

/// 把参数拆成 `--flag` 与可选的 `=value`（`--flag value` 由循环取下一个）。
fn split_flag(raw: &str) -> (String, Option<String>) {
    match raw.split_once('=') {
        Some((flag, value)) if flag.starts_with("--") => {
            (flag.to_string(), Some(value.to_string()))
        }
        _ => (raw.to_string(), None),
    }
}

fn parse_args<I: IntoIterator<Item = String>>(argv: I) -> Result<Args, String> {
    let mut path: Option<String> = None;
    let mut format = String::from("auto");
    let mut max_entities: Option<usize> = None;
    let mut layers: Option<Vec<String>> = None;
    let mut no_blocks = false;
    let mut blocks_mode = BlockMode::All;
    let mut block_names: Option<Vec<String>> = None;
    let mut groups = true;
    let mut stats = false;
    let mut positional_only = false;

    let mut iter = argv.into_iter();
    while let Some(raw) = iter.next() {
        if !positional_only {
            let (flag, inline_value) = split_flag(&raw);
            let mut take_value = |name: &str| -> Result<String, String> {
                if let Some(value) = inline_value.clone() {
                    return Ok(value);
                }
                iter.next()
                    .ok_or_else(|| format!("参数 {name} 需要一个值（见 --help）"))
            };
            match flag.as_str() {
                "--help" | "-h" => {
                    print!("{}", usage());
                    std::process::exit(0);
                }
                "--version" | "-V" => {
                    println!("draft-sidecar {}", env!("CARGO_PKG_VERSION"));
                    std::process::exit(0);
                }
                "--max-entities" => {
                    let value = take_value("--max-entities")?;
                    let parsed = value
                        .parse::<usize>()
                        .map_err(|_| format!("--max-entities 需要非负整数，收到 {value:?}"))?;
                    max_entities = Some(parsed);
                }
                "--layers" => {
                    let value = take_value("--layers")?;
                    let names: Vec<String> = value
                        .split(',')
                        .map(str::trim)
                        .filter(|name| !name.is_empty())
                        .map(str::to_string)
                        .collect();
                    if names.is_empty() {
                        return Err("--layers 需要至少一个图层名（逗号分隔）".to_string());
                    }
                    layers = Some(names);
                }
                "--format" => {
                    let value = take_value("--format")?;
                    if !matches!(value.as_str(), "auto" | "dwg" | "dxf") {
                        return Err(format!("--format 只支持 auto / dwg / dxf，收到 {value:?}"));
                    }
                    format = value;
                }
                "--blocks-mode" => {
                    let value = take_value("--blocks-mode")?;
                    blocks_mode = BlockMode::parse(&value)?;
                }
                "--block-names" => {
                    let value = take_value("--block-names")?;
                    let names: Vec<String> = value
                        .split(',')
                        .map(str::trim)
                        .filter(|name| !name.is_empty())
                        .map(str::to_string)
                        .collect();
                    if names.is_empty() {
                        return Err("--block-names 需要至少一个块名（逗号分隔）".to_string());
                    }
                    block_names = Some(names);
                }
                "--groups" => groups = true,
                "--no-groups" => groups = false,
                "--no-blocks" => no_blocks = true,
                "--stats" => stats = true,
                "--" => positional_only = true,
                other if other.starts_with('-') && other != "-" => {
                    return Err(format!("未知参数 {other:?}（见 --help）"));
                }
                _ => {
                    if path.is_some() {
                        return Err(format!("只接受一个输入文件，多余的位置参数 {raw:?}"));
                    }
                    path = if raw == "-" { None } else { Some(raw) };
                }
            }
            continue;
        }
        if path.is_some() {
            return Err(format!("只接受一个输入文件，多余的位置参数 {raw:?}"));
        }
        path = if raw == "-" { None } else { Some(raw) };
    }

    Ok(Args {
        path,
        format,
        max_entities,
        layers,
        no_blocks,
        blocks_mode,
        block_names,
        groups,
        stats,
    })
}

// ───────────────────────────── 输出行 ─────────────────────────────

/// 首行：协议版本 + 头部（图层 / 计数 / 单位 / 版本）。
#[derive(Serialize)]
struct HeaderLine<'a, 'b> {
    #[serde(rename = "type")]
    typ: &'static str,
    protocol: u32,
    #[serde(flatten)]
    header: &'a HeaderJson<'b>,
}

#[derive(Serialize)]
struct EntityLine<'a, 'b> {
    #[serde(rename = "type")]
    typ: &'static str,
    /// 实体字段与 draft-io 的扁平 JSON 完全一致；只多一个 `handle`。
    #[serde(flatten)]
    entity: &'a EntityJson<'b>,
}

#[derive(Serialize)]
struct BlockLine<'a, 'b> {
    #[serde(rename = "type")]
    typ: &'static str,
    #[serde(flatten)]
    block: &'a BlockJson<'b>,
}

#[derive(Serialize)]
struct XrefLine<'a, 'b> {
    #[serde(rename = "type")]
    typ: &'static str,
    #[serde(flatten)]
    xref: &'a XrefJson<'b>,
}

#[derive(Serialize)]
struct LayoutLine<'a, 'b> {
    #[serde(rename = "type")]
    typ: &'static str,
    #[serde(flatten)]
    layout: &'a LayoutJson<'b>,
}

/// 命名编组行（2D-B）：成员是**实体句柄**，消费方按 entity 行的 handle 映射。
#[derive(Serialize)]
struct GroupLine<'a, 'b> {
    #[serde(rename = "type")]
    typ: &'static str,
    #[serde(flatten)]
    group: &'a GroupHandlesJson<'b>,
}

#[derive(Serialize)]
struct WarningLine<'a> {
    #[serde(rename = "type")]
    typ: &'static str,
    #[serde(flatten)]
    warning: &'a WarningJson,
}

/// 结束行：本次输出的**实际**条数 + 耗时（`elapsedMs` 含读取/解析/写出）。
#[derive(Serialize)]
struct DoneLine<'a> {
    #[serde(rename = "type")]
    typ: &'static str,
    /// 本次输出的顶层图元数（不是文件总数；文件总数在 `totalEntities`）
    entities: usize,
    /// 本次输出的块内图元数（All 模式下 `--max-entities` 的预算同时约束它）
    #[serde(rename = "blockEntities")]
    block_entities: usize,
    /// 本次**没有**输出的块内图元数（top-level / none / 块名过滤 / 截断）
    #[serde(rename = "blockEntitiesSkipped")]
    block_entities_skipped: usize,
    /// 本次实际输出的图元总数 = entities + blockEntities
    #[serde(rename = "emittedEntities")]
    emitted_entities: usize,
    #[serde(rename = "elapsedMs")]
    elapsed_ms: u128,
    #[serde(rename = "parseMs")]
    parse_ms: u128,
    #[serde(rename = "totalEntities")]
    total_entities: usize,
    skipped: usize,
    truncated: bool,
    blocks: usize,
    /// 块名清单（名字 / 图元数 / 是否被引用 / 是否已输出）。
    ///
    /// `top-level` / `none` 不输出块定义，但清单照常给——客户端据此列出
    /// "N 个块未加载"并按需拉取，不会静默丢块。
    #[serde(rename = "blockNames")]
    block_names: &'a [BlockCatalogEntry],
    xrefs: usize,
    layers: usize,
    /// 本次输出的命名编组数（只有能解析成 GROUP 对象的字典项）
    groups: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    bbox: Option<[f64; 4]>,
}

/// `--stats` 写到 stderr 的机器可读统计（不影响 stdout 的 NDJSON）。
#[derive(Serialize)]
struct StatsLine {
    #[serde(rename = "type")]
    typ: &'static str,
    #[serde(rename = "readMs")]
    read_ms: u128,
    #[serde(rename = "parseMs")]
    parse_ms: u128,
    #[serde(rename = "totalMs")]
    total_ms: u128,
    #[serde(rename = "outputBytes")]
    output_bytes: u64,
    #[serde(rename = "peakRssBytes")]
    peak_rss_bytes: Option<u64>,
    entities: usize,
    #[serde(rename = "blockEntities")]
    block_entities: usize,
    #[serde(rename = "blockEntitiesSkipped")]
    block_entities_skipped: usize,
    #[serde(rename = "emittedEntities")]
    emitted_entities: usize,
    #[serde(rename = "totalEntities")]
    total_entities: usize,
    skipped: usize,
    truncated: bool,
    blocks: usize,
    xrefs: usize,
    layers: usize,
    groups: usize,
}

// ───────────────────────────── 计数写 ─────────────────────────────

/// 包一层统计写出字节数（`--stats` 的 outputBytes，不额外遍历输出）。
struct CountingWriter<W> {
    inner: W,
    bytes: u64,
}

impl<W> CountingWriter<W> {
    fn new(inner: W) -> Self {
        Self { inner, bytes: 0 }
    }
}

impl<W: Write> Write for CountingWriter<W> {
    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        let written = self.inner.write(buffer)?;
        self.bytes += written as u64;
        Ok(written)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

type Output = CountingWriter<BufWriter<io::StdoutLock<'static>>>;

// ───────────────────────────── NDJSON sink ─────────────────────────────

/// 把 draft-io 的流事件写成 NDJSON 行。
struct NdjsonSink<'w> {
    out: &'w mut Output,
}

impl<'w> NdjsonSink<'w> {
    fn write_line<T: Serialize>(&mut self, line: &T) -> Result<(), String> {
        serde_json::to_writer(&mut *self.out, line)
            .map_err(|error| format!("写出 NDJSON 失败: {error}"))?;
        self.out
            .write_all(b"\n")
            .map_err(|error| format!("写出 NDJSON 失败: {error}"))
    }
}

impl<'a, 'w> DrawingSink<'a> for NdjsonSink<'w> {
    fn header(&mut self, header: HeaderJson<'a>) -> Result<(), String> {
        let line = HeaderLine {
            typ: "header",
            protocol: PROTOCOL_VERSION,
            header: &header,
        };
        self.write_line(&line)
    }

    fn entity(&mut self, entity: EntityJson<'a>) -> Result<(), String> {
        let line = EntityLine {
            typ: "entity",
            entity: &entity,
        };
        self.write_line(&line)
    }

    fn block(&mut self, block: BlockJson<'a>) -> Result<(), String> {
        let line = BlockLine {
            typ: "block",
            block: &block,
        };
        self.write_line(&line)
    }

    fn xref(&mut self, xref: XrefJson<'a>) -> Result<(), String> {
        let line = XrefLine {
            typ: "xref",
            xref: &xref,
        };
        self.write_line(&line)
    }

    fn layout(&mut self, layout: LayoutJson<'a>) -> Result<(), String> {
        let line = LayoutLine {
            typ: "layout",
            layout: &layout,
        };
        self.write_line(&line)
    }

    fn group(&mut self, _group: GroupJson<'a>) -> Result<(), String> {
        // sidecar 用 group_handles（句柄形式）；下标形式不会走到这里。
        // 真收到也不输出，避免同一份文件出现两种成员口径。
        Ok(())
    }

    fn group_handles(&mut self, group: GroupHandlesJson<'a>) -> Result<(), String> {
        // 协议加法式新增的行类型：旧消费方按 `type` 不认识就忽略，不会炸。
        let line = GroupLine {
            typ: "group",
            group: &group,
        };
        self.write_line(&line)
    }

    fn warning(&mut self, warning: WarningJson) -> Result<(), String> {
        let line = WarningLine {
            typ: "warning",
            warning: &warning,
        };
        self.write_line(&line)
    }
}

// ───────────────────────────── 失败 ─────────────────────────────

/// 带退出码的失败。
struct Failure {
    message: String,
    exit_code: i32,
}

impl Failure {
    fn usage(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            exit_code: 2,
        }
    }

    fn runtime(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            exit_code: 1,
        }
    }

    fn panic(message: impl Into<String>) -> Self {
        Self {
            message: format!("acadrust 内核 panic（已兜住）：{}", message.into()),
            exit_code: 3,
        }
    }
}

/// 从 `catch_unwind` 的 payload 里取可读信息（&str / String / 其它）。
fn panic_message(payload: &(dyn Any + Send)) -> String {
    if let Some(message) = payload.downcast_ref::<&str>() {
        (*message).to_string()
    } else if let Some(message) = payload.downcast_ref::<String>() {
        message.clone()
    } else {
        "未知 panic payload".to_string()
    }
}

/// Linux 峰值 RSS（`VmHWM`，单位 kB → 字节）。非 Linux 返回 None。
fn peak_rss_bytes() -> Option<u64> {
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    for line in status.lines() {
        if let Some(rest) = line.strip_prefix("VmHWM:") {
            let kb = rest.split_whitespace().next()?.parse::<u64>().ok()?;
            return Some(kb * 1024);
        }
    }
    None
}

// ───────────────────────────── 主流程 ─────────────────────────────

fn run() -> Result<(), Failure> {
    let args = parse_args(std::env::args().skip(1)).map_err(Failure::usage)?;
    let started = Instant::now();

    // 文件读取与解析分开计时：218MB 图纸的 I/O 也要如实报告。
    let bytes = match &args.path {
        Some(path) => std::fs::read(path)
            .map_err(|error| Failure::runtime(format!("读不了输入文件 {path:?}: {error}")))?,
        None => {
            let mut buffer = Vec::new();
            io::stdin()
                .read_to_end(&mut buffer)
                .map_err(|error| Failure::runtime(format!("读 stdin 失败: {error}")))?;
            buffer
        }
    };
    if bytes.is_empty() {
        return Err(Failure::runtime("输入为空：没有可解析的内容"));
    }
    let read_ms = started.elapsed().as_millis();

    let options = args.stream_options();
    let stdout = io::stdout();
    let mut out: Output =
        CountingWriter::new(BufWriter::with_capacity(OUTPUT_BUFFER, stdout.lock()));

    // acadrust 仍可能 panic（损坏文件 / 未覆盖的分支）：兜住它，转成可读
    // 错误 + 退出码 3，而不是让进程直接崩掉。release 的 panic 策略是
    // unwind（见 workspace Cargo.toml；wasm 目标会自动退化为 abort）。
    let streamed: Result<StreamSummary, String> = {
        let mut sink = NdjsonSink { out: &mut out };
        match std::panic::catch_unwind(AssertUnwindSafe(|| {
            // 测试钩子：验证"内核 panic → 可读 stderr + 退出码 3"这条兜底路径
            // 真的生效（生产不会设置这个环境变量）。
            if std::env::var_os("DRAFT_SIDECAR_FORCE_PANIC").is_some() {
                panic!("DRAFT_SIDECAR_FORCE_PANIC：测试用 panic");
            }
            draft_io::read_drawing_stream(&bytes, &args.format, &options, &mut sink)
        })) {
            Ok(result) => result,
            Err(payload) => Err(format!("__PANIC__{}", panic_message(payload.as_ref()))),
        }
    };

    let summary = match streamed {
        Ok(summary) => summary,
        Err(message) => {
            if let Some(panic) = message.strip_prefix("__PANIC__") {
                return Err(Failure::panic(panic));
            }
            return Err(Failure::runtime(message));
        }
    };

    let elapsed_before_done = started.elapsed();
    let done = DoneLine {
        typ: "done",
        entities: summary.entities,
        block_entities: summary.block_entities,
        block_entities_skipped: summary.block_entities_skipped,
        emitted_entities: summary.entities + summary.block_entities,
        elapsed_ms: elapsed_before_done.as_millis(),
        parse_ms: summary.parse_ms,
        total_entities: summary.total_entities,
        skipped: summary.skipped,
        truncated: summary.truncated,
        blocks: summary.blocks,
        block_names: &summary.block_catalog,
        xrefs: summary.xrefs,
        layers: summary.layers,
        groups: summary.groups,
        bbox: summary.bbox,
    };
    serde_json::to_writer(&mut out, &done)
        .map_err(|error| Failure::runtime(format!("写出 done 行失败: {error}")))?;
    out.write_all(b"\n")
        .map_err(|error| Failure::runtime(format!("写出 done 行失败: {error}")))?;
    out.flush()
        .map_err(|error| Failure::runtime(format!("刷新 stdout 失败: {error}")))?;
    let output_bytes = out.bytes;
    let total_ms = started.elapsed().as_millis();

    if args.stats {
        let stats = StatsLine {
            typ: "stats",
            read_ms,
            parse_ms: summary.parse_ms,
            total_ms,
            output_bytes,
            peak_rss_bytes: peak_rss_bytes(),
            entities: summary.entities,
            block_entities: summary.block_entities,
            block_entities_skipped: summary.block_entities_skipped,
            emitted_entities: summary.entities + summary.block_entities,
            total_entities: summary.total_entities,
            skipped: summary.skipped,
            truncated: summary.truncated,
            blocks: summary.blocks,
            xrefs: summary.xrefs,
            layers: summary.layers,
            groups: summary.groups,
        };
        eprintln!(
            "{}",
            serde_json::to_string(&stats).unwrap_or_else(|_| "{\"type\":\"stats\"}".to_string())
        );
    }

    Ok(())
}

fn main() {
    match run() {
        Ok(()) => {}
        Err(failure) => {
            eprintln!("draft-sidecar: {}", failure.message);
            std::process::exit(failure.exit_code);
        }
    }
}
