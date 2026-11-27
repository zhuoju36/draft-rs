//! wasm 绑定：只做参数转换，不含逻辑。

use wasm_bindgen::prelude::*;

use crate::json::{
    break_at_intersections_json, break_entities, extend_ends_json, intersections_json,
    split_at_points_json, trim_outer_json,
};
use crate::parcel::{decode_entities, encode_break};


// ───────────────────────────── wasm 入口 ─────────────────────────────

/// wasm：批量求交。
#[wasm_bindgen]
pub fn intersections(json: &str) -> Result<String, JsError> {
    intersections_json(json).map_err(|error| JsError::new(&error))
}

/// wasm：按点批量切分。
#[wasm_bindgen]
pub fn split_at_points(json: &str) -> Result<String, JsError> {
    split_at_points_json(json).map_err(|error| JsError::new(&error))
}

/// wasm：批量修剪（剪掉两端伸出边界的部分）。
#[wasm_bindgen]
pub fn trim_outer(json: &str) -> Result<String, JsError> {
    trim_outer_json(json).map_err(|error| JsError::new(&error))
}

/// wasm：批量延伸（两端延伸到最近的边界）。
#[wasm_bindgen]
pub fn extend_ends(json: &str) -> Result<String, JsError> {
    extend_ends_json(json).map_err(|error| JsError::new(&error))
}

/// wasm：求交并切分（一次调用）。
#[wasm_bindgen]
pub fn break_at_intersections(json: &str) -> Result<String, JsError> {
    break_at_intersections_json(json).map_err(|error| JsError::new(&error))
}

/// wasm：求交并切分（列式二进制进出，省掉 JSON 解析）。
#[wasm_bindgen]
pub fn break_at_intersections_bytes(bytes: &[u8]) -> Result<Vec<u8>, JsError> {
    let entities = decode_entities(bytes).map_err(|error| JsError::new(&error))?;
    Ok(encode_break(&break_entities(&entities)))
}

// ── 场景会话：图元留在 wasm 内存里，后续调用只传句柄 ──

/// wasm：建立场景（parcel 图元），返回句柄。
#[wasm_bindgen]
pub fn scene_create(bytes: &[u8]) -> Result<u32, JsError> {
    crate::scene::create(bytes).map_err(|error| JsError::new(&error))
}

/// wasm：释放场景。
#[wasm_bindgen]
pub fn scene_drop(handle: u32) -> bool {
    crate::scene::drop(handle)
}

/// wasm：在场景上求交 + 切分（返回 DGR1）。
#[wasm_bindgen]
pub fn scene_break_at_intersections(handle: u32) -> Result<Vec<u8>, JsError> {
    crate::scene::break_at_intersections(handle).map_err(|error| JsError::new(&error))
}

/// wasm：在场景上批量修剪（返回 DGS1）。
#[wasm_bindgen]
pub fn scene_trim_outer(
    handle: u32,
    target_ids: &[u32],
    boundary_ids: &[u32],
) -> Result<Vec<u8>, JsError> {
    crate::scene::trim_outer(handle, target_ids, boundary_ids)
        .map_err(|error| JsError::new(&error))
}

/// wasm：在场景上批量延伸（返回 DGS1）。
#[wasm_bindgen]
pub fn scene_extend_ends(
    handle: u32,
    target_ids: &[u32],
    boundary_ids: &[u32],
) -> Result<Vec<u8>, JsError> {
    crate::scene::extend_ends(handle, target_ids, boundary_ids)
        .map_err(|error| JsError::new(&error))
}

/// 内核版本（供 provenance 使用）。
#[wasm_bindgen]
pub fn version() -> String {
    env!("CARGO_PKG_VERSION").to_string()
}
