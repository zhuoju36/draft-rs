//! 图纸几何：批量求交、按点切分、批量修剪、批量延伸。
//!
//! 分层（见 `docs/performance-refactor.md`）：
//!
//! ```text
//! wasm.rs      #[wasm_bindgen] 导出（只做参数转换）
//! json.rs      JSON 编解码：唯一的编码边界
//! geom/        纯几何：Vec2 / Prim / 求交 / 切分 / 修剪 / 延伸
//! ```
//!
//! 两条硬约束：
//!
//!  * 输出是 bio 自己的扁平表示，不暴露第三方类型；
//!  * 图元没有专业语义——线、弧、圆、多段线，仅此而已。
//!
//! 批量语义与交互式单点操作分工不同：批量**切分不删材料**、
//! 修剪只保留最外侧两个交点之间的一段、延伸把两端推到最近的边界。

mod constants;
mod geom;
mod json;
mod parcel;
mod scene;
mod wasm;

pub use geom::entity::EntityIn;
pub use json::break_entities;
pub use json::{
    break_at_intersections_json, extend_ends_json, intersections_json, split_at_points_json,
    trim_outer_json,
};
pub use parcel::{
    decode_break, decode_entities, decode_splits, encode_break, encode_entities, encode_splits,
};
pub use scene::{
    break_at_intersections as scene_break_at_intersections, create as scene_create,
    drop as scene_drop, extend_ends as scene_extend_ends, trim_outer as scene_trim_outer,
};
pub use wasm::*;
