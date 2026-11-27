//! 纯几何：不依赖 serde、不依赖 wasm。
//!
//! 边界很清楚——这一层只认 `Vec2` / `Prim` / `EntityIn`，
//! JSON 与绑定都在外面（`crate::json` / `crate::wasm`）。

pub mod entity;
pub mod extend;
pub mod index;
pub mod intersect;
pub mod split;
pub mod trim;
pub mod vec;
