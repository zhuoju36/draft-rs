//! 流式遍历：解析结果按事件交给调用方，不组装整份 JSON。
//!
//! 存在理由：218MB / 356 万图元的 DWG 一旦先组装成整份 JSON 字符串，
//! 峰值内存会在解析结果（约 4GB）之上再翻一倍。原生 sidecar 按行输出
//! NDJSON 才能把内存压在解析结果本身。
//!
//! 关键约束：`read_drawing_json` 也走**同一条遍历**（用一个收集器实现
//! [`DrawingSink`]），所以 sidecar 与 wasm 后端的压平口径只有一份实现，
//! 不会出现"两个后端对同一张图给出不同图元"的漂移。

use std::collections::HashSet;

use serde::Serialize;

use crate::read::{
    BlockJson, EntityJson, GroupHandlesJson, GroupJson, HeaderJson, LayoutJson, WarningJson,
    XrefJson,
};

/// 块定义的输出模式（2D-B）。
///
/// * [`BlockMode::All`]：输出块定义与块内图元（历史行为）。
/// * [`BlockMode::TopLevel`]：只输出顶层图元（含 INSERT），**不展开块内图元**；
///   块名清单与每个块的图元数仍写进 `done.blockNames`，客户端按需
///   `--block-names` 拉取定义（大图首屏的关键）。
/// * [`BlockMode::None`]：块定义完全不输出（等价于旧 `--no-blocks`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum BlockMode {
    /// 输出块定义与块内图元（默认，保持旧输出）。
    #[default]
    All,
    /// 只输出顶层图元；块内图元不展开，块名清单照常报告。
    TopLevel,
    /// 不输出块定义（更激进；旧 `--no-blocks` 的语义）。
    None,
}

impl BlockMode {
    /// 从命令行字符串解析；不认识返回 `Err(原文)`。
    pub fn parse(value: &str) -> Result<Self, String> {
        match value {
            "all" => Ok(Self::All),
            "top-level" => Ok(Self::TopLevel),
            "none" => Ok(Self::None),
            other => Err(format!(
                "--blocks-mode 只支持 all / top-level / none，收到 {other:?}"
            )),
        }
    }

    /// 稳定的输出名（`done` / 错误提示里用）。
    pub fn as_str(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::TopLevel => "top-level",
            Self::None => "none",
        }
    }
}

/// 流式遍历选项。
///
/// 默认值（`Default`）与 `read_drawing_json` 的历史行为完全一致：
/// 不截断、不按图层过滤、输出块 / 布局 / 编组、不带句柄、编组成员是下标。
#[derive(Debug, Clone, Default)]
pub struct StreamOptions {
    /// 最多输出多少个**顶层**图元（模型空间 + 图纸空间）。`None` 不限。
    /// `BlockMode::All` 时该预算同时约束块内图元（见下）。
    ///
    /// 达到上限后停止扫描并输出一条 `warning`，`done.truncated = true`。
    /// `BlockMode::All` 时预算**同时约束块内图元**（真实图纸里 3.56M 图元有
    /// 3.54M 在块定义里，只数顶层等于没截断）；`TopLevel` / `None` 时块内
    /// 图元根本不输出，预算只算顶层。
    pub max_entities: Option<usize>,
    /// 只输出这些图层的图元（大小写敏感、精确匹配）。`None` 不限。
    ///
    /// 顶层图元与块定义内部的图元都按同一条件过滤；头部 `layers` 也只列
    /// 被选中的图层。不在文件图层表里的名字会得到 `unknown-layer` warning。
    pub layers: Option<HashSet<String>>,
    /// **已废弃**：旧的"不要块定义"开关。为兼容既有调用方保留，语义等价于
    /// `block_mode = BlockMode::None`；两者同时出现时以 `no_blocks` 为准。
    pub no_blocks: bool,
    /// 块定义输出模式（默认 `All`）。
    pub block_mode: BlockMode,
    /// 只输出这些块定义（**大小写不敏感**，DXF 块名即不区分大小写）。
    /// `None` = 全部；空集合 = 一个都不输出（与 `None` 语义不同）。
    pub block_names: Option<HashSet<String>>,
    /// 不输出图纸空间布局。
    pub no_layouts: bool,
    /// 不输出命名编组。
    ///
    /// 2D-B 起 sidecar **默认输出编组**（协议加法：新增 `group` 行）；只有
    /// 不需要时用 `--no-groups` 关掉。以前默认关是性能考虑——现在只有文件
    /// 真的存在 ACAD_GROUP 字典时才建"已输出图元句柄集合"，没有编组的图
    /// 完全不付这笔开销。
    pub no_groups: bool,
    /// 编组行输出**成员句柄**（`handles`）而不是顶层下标（`entities`）。
    ///
    /// sidecar 用句柄：它的实体行本来就带 `handle`，消费方（bio）按
    /// handle→实体下标自行映射；`read_drawing_json` 保持下标（旧 JSON 逐字段
    /// 不变）。
    pub group_handles: bool,
    /// 是否把块名清单（名字 / 图元数 / 是否被引用 / 是否已输出）收进
    /// [`StreamSummary::block_catalog`]。
    ///
    /// 只有 sidecar 需要（`done.blockNames`）；`read_drawing_json` 关着，
    /// 避免为旧 wasm 路径多扫一遍全部 INSERT。
    pub collect_block_catalog: bool,
    /// 图元行是否带 `handle` 字段。sidecar 要（排查/对齐用），
    /// `read_drawing_json` 不要（保持既有 JSON 逐字段不变）。
    pub include_handles: bool,
}

impl StreamOptions {
    /// sidecar 的默认口径：要句柄、要编组（句柄形式）、要块名清单。
    pub fn sidecar() -> Self {
        Self {
            include_handles: true,
            group_handles: true,
            collect_block_catalog: true,
            // 2D-B：sidecar 默认输出编组（--no-groups 可关）。
            no_groups: false,
            ..Self::default()
        }
    }
}

/// 块名清单的一条（sidecar 的 `done.blockNames`）。
///
/// `entityCount` 是块定义里的图元数（文件事实，不受图层过滤影响）；
/// `referenced` 表示有 INSERT（顶层或嵌套）引用了它；`emitted` 表示本次是否
/// 真的输出了 `block` 行（`top-level` / `none` / `--block-names` 过滤时为 false）。
#[derive(Debug, Clone, Serialize)]
pub struct BlockCatalogEntry {
    pub name: String,
    #[serde(rename = "entityCount")]
    pub entity_count: usize,
    pub referenced: bool,
    pub emitted: bool,
}

/// 流式遍历的接收方。
///
/// 事件顺序固定：`header` → 顶层 `entity`* → `block`* → `xref`* →
/// `layout`* → `group`* / `group_handles`* → `warning`*。图元 / 块里的字符串
/// **借用**解析结果，事件被消费后立即失效；要保留必须自己复制（sidecar
/// 直接序列化，不保留）。
///
/// 生命周期参数 `'a` 是解析结果（文档）的生命周期；实现方对任意 `'a`
/// 都必须可用（`read_drawing_stream` 用 HRTB 约束）。
pub trait DrawingSink<'a> {
    fn header(&mut self, header: HeaderJson<'a>) -> Result<(), String>;
    fn entity(&mut self, entity: EntityJson<'a>) -> Result<(), String>;
    fn block(&mut self, block: BlockJson<'a>) -> Result<(), String>;
    fn xref(&mut self, xref: XrefJson<'a>) -> Result<(), String>;
    fn layout(&mut self, layout: LayoutJson<'a>) -> Result<(), String>;
    fn group(&mut self, group: GroupJson<'a>) -> Result<(), String>;
    /// 编组（成员是句柄）。`group_handles = true` 时用这条，`group` 不会触发。
    ///
    /// 默认实现忽略：`read_drawing_json` 只按下标收集，不需要句柄形式。
    fn group_handles(&mut self, group: GroupHandlesJson<'a>) -> Result<(), String> {
        let _ = group;
        Ok(())
    }
    fn warning(&mut self, warning: WarningJson) -> Result<(), String>;
}

/// 一次流式遍历的结果统计。
#[derive(Debug, Default, Clone)]
pub struct StreamSummary {
    /// 实际解析出的格式
    pub format: &'static str,
    /// 文件里的图元总数（不含 BLOCK/ENDBLK 结构标记）
    pub total_entities: usize,
    /// 本次输出到 `entity` 事件的顶层图元数
    pub entities: usize,
    /// 本次输出到 `block` 事件里的块内图元数
    pub block_entities: usize,
    /// 本次**没有**输出的块内图元数（top-level / none / 块名过滤 / 截断）
    pub block_entities_skipped: usize,
    /// 无法处理、归入 `other` 的图元数（如实报告）
    pub skipped: usize,
    /// 是否因 `max_entities` 截断
    pub truncated: bool,
    /// 输出的块定义数
    pub blocks: usize,
    /// 输出的外部参照数
    pub xrefs: usize,
    /// 输出的布局数
    pub layouts: usize,
    /// 输出的编组数
    pub groups: usize,
    /// 头部里的图层数
    pub layers: usize,
    /// 块名清单（`collect_block_catalog = true` 时填充）
    pub block_catalog: Vec<BlockCatalogEntry>,
    /// 二维包围盒 `[minx, miny, maxx, maxy]`；无图元时 `None`
    pub bbox: Option<[f64; 4]>,
    /// 纯解析耗时（毫秒，不含扁平化与写出）
    pub parse_ms: u128,
}
