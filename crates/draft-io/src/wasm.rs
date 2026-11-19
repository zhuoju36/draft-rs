//! wasm 绑定：只做参数转换，不含逻辑。

use wasm_bindgen::prelude::*;

use crate::read::read_drawing_json;
use crate::write::write_dxf_json;

/// wasm：读图纸，返回扁平 JSON。
#[wasm_bindgen]
pub fn read_drawing(bytes: &[u8], format: &str) -> Result<String, JsError> {
    read_drawing_json(bytes, format).map_err(|error| JsError::new(&error))
}

/// wasm：把扁平 JSON 写成 DXF 字节。
#[wasm_bindgen]
pub fn write_dxf(json: &str) -> Result<Vec<u8>, JsError> {
    write_dxf_json(json).map_err(|error| JsError::new(&error))
}

/// 内核版本（供 provenance 使用）。
#[wasm_bindgen]
pub fn version() -> String {
    env!("CARGO_PKG_VERSION").to_string()
}
