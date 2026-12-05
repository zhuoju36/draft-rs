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

use crate::read::{
    BlockJson, EntityJson, GroupJson, HeaderJson, LayoutJson, WarningJson, XrefJson,
};

/// 流式遍历选项。
///
/// 默认值（`Default`）与 `read_drawing_json` 的历史行为完全一致：
/// 不截断、不按图层过滤、输出块 / 布局 / 编组、不带句柄。
#[derive(Debug, Clone, Default)]
pub struct StreamOptions {
    /// 最多输出多少个**顶层**图元（模型空间 + 图纸空间）。`None` 不限。
    ///
    /// 达到上限后停止扫描并输出一条 `warning`，`done.truncated = true`。
    /// 块定义内部的图元不受这个上限约束（它们是块的内容，不是模型空间的
    /// 绘制对象）；要减少块内容用 `no_blocks`。
    pub max_entities: Option<usize>,
    /// 只输出这些图层的图元（大小写敏感、精确匹配）。`None` 不限。
    ///
    /// 顶层图元与块定义内部的图元都按同一条件过滤；头部 `layers` 也只列
    /// 被选中的图层。不在文件图层表里的名字会得到 `unknown-layer` warning。
    pub layers: Option<HashSet<String>>,
    /// 不输出块定义（顶部 `blocks` 与块内图元都不出现，包围盒也不含它们）。
    pub no_blocks: bool,
    /// 不输出图纸空间布局。
    pub no_layouts: bool,
    /// 不输出命名编组。sidecar 协议 v1 不传编组，传 `true` 省掉 356 万条
    /// 句柄→下标的内存映射。
    pub no_groups: bool,
    /// 图元行是否带 `handle` 字段。sidecar 要（排查/对齐用），
    /// `read_drawing_json` 不要（保持既有 JSON 逐字段不变）。
    pub include_handles: bool,
}

impl StreamOptions {
    /// sidecar 的默认口径：要句柄、不要编组（协议 v1 不传）。
    pub fn sidecar() -> Self {
        Self {
            include_handles: true,
            no_groups: true,
            ..Self::default()
        }
    }
}

/// 流式遍历的接收方。
///
/// 事件顺序固定：`header` → 顶层 `entity`* → `block`* → `xref`* →
/// `layout`* → `group`* → `warning`*。图元 / 块里的字符串**借用**解析结果，
/// 事件被消费后立即失效；要保留必须自己复制（sidecar 直接序列化，不保留）。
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
    /// 本次输出到 `block` 事件里的块内图元数（`max_entities` 也约束它）
    pub block_entities: usize,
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
    /// 二维包围盒 `[minx, miny, maxx, maxy]`；无图元时 `None`
    pub bbox: Option<[f64; 4]>,
    /// 纯解析耗时（毫秒，不含扁平化与写出）
    pub parse_ms: u128,
}
