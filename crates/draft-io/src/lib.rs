//! 图纸读写：DXF / DWG → 扁平的图元数据。
//!
//! 职责边界（见 bio 的 `docs/cad-base-plugin.md`）：
//!
//!  * **只做读写与遍历**，不做编辑、不做捕捉、不做拓扑；
//!  * 输出的数据是**扁平的**（类型标记 + 图层 + 坐标数组），
//!    刻意不暴露 acadrust 的实体类型——bio 的 `ctx.draft` 契约不得依赖第三方类型。
//!
//! 模块划分：`read`（解析 + 压平 + 包围盒）、`stream`（流式遍历，
//! 原生 sidecar 用）、`write`（扁平 JSON → DXF）、`wasm`（绑定）。
//! 压平输出里的 `layer` / `text` **借用**解析结果，不为每个图元克隆字符串。
//!
//! 为什么用 JSON 字符串而不是 TypedArray：
//! 最小实现阶段，图元种类多、字段差异大，JSON 的接线成本远低于逐类型手写绑定。
//! 等契约稳定、性能成为瓶颈时再换成扁平数组（届时接口形状不变，只换编码）。
//!
//! 大图纸（>100MB / 数百万图元）在原生环境走 [`read_drawing_stream`]：
//! 不组装整份 JSON，按行输出 NDJSON（见 `crates/draft-sidecar`）。

mod read;
mod stream;
mod wasm;
mod write;

pub use read::{
    read_drawing_json, read_drawing_stream, BlockJson, CountsJson, DrawingJson, EntityJson,
    GroupHandlesJson, GroupJson, HeaderJson, HeaderLayerJson, LayerColorJson, LayoutJson,
    WarningJson, XrefJson,
};
pub use stream::{BlockCatalogEntry, BlockMode, DrawingSink, StreamOptions, StreamSummary};
pub use wasm::*;
pub use write::write_dxf_json;
