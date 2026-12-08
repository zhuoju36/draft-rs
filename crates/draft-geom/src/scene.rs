//! 场景会话：图元留在 wasm 内存里，后续调用只传句柄。
//!
//! 为什么需要：批量操作每次都要把整批图元编码一遍。对同一张图纸连续操作时，
//! 这笔成本可以省掉——`scene_create` 解码一次，之后 `scene_*` 只传一个 u32。
//!
//! 生命周期由调用方管理：用完 `scene_drop`。句柄 0 永远无效。
//!
//! wasm 单线程，因此用 `thread_local + RefCell` 就够，不需要锁。

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU32, Ordering};

use crate::constants::POINT_EPS;
use crate::geom::entity::{prepare_selected, EntityIn};
use crate::json::{break_entities, extend_ends_prepared, trim_outer_prepared, SplitOut};
use crate::parcel::{decode_entities, encode_break, encode_splits};

/// 服务端分配的图元 id 从高位起，与客户端自己的 nextId（从小到大）不相交。
const SERVER_ID_BASE: u32 = 1_000_000_000;
static NEXT_ID: AtomicU32 = AtomicU32::new(SERVER_ID_BASE);

fn next_server_id() -> u32 {
    NEXT_ID.fetch_add(1, Ordering::Relaxed)
}

/// 把操作结果应用回场景，并给每段分配**与服务端一致的 id**。
///
/// 客户端会采用这些 id 应用同样的替换，于是两边的图元集合保持一致——
/// 场景因此在编辑后依然有效，下一次操作不必重新上传图元。
fn apply_and_assign(entities: &mut Vec<EntityIn>, splits: &mut [SplitOut]) {
    let removed: HashSet<u32> = splits.iter().map(|split| split.source_id).collect();
    entities.retain(|entity| !removed.contains(&entity.id));
    for split in splits.iter_mut() {
        for (index, piece) in split.pieces.iter_mut().enumerate() {
            // 第一段沿用原 id：修剪/打断之后它仍然是"同一个对象"，
            // 客户端的选择集不会丢。其余段用服务端 id 空间分配。
            let id = if index == 0 {
                split.source_id
            } else {
                next_server_id()
            };
            piece.id = Some(id);
            entities.push(EntityIn {
                id,
                kind: piece.kind.clone(),
                layer: piece.layer.clone(),
                points: piece.points.clone(),
            });
        }
    }
}

#[derive(Default)]
struct Scenes {
    next: u32,
    scenes: HashMap<u32, Vec<EntityIn>>,
}

impl Scenes {
    fn insert(&mut self, entities: Vec<EntityIn>) -> u32 {
        // 上限保护：客户端忘记释放时不至于无限占内存（淘汰最老的）
        const MAX_SCENES: usize = 32;
        if self.scenes.len() >= MAX_SCENES {
            if let Some(oldest) = self.scenes.keys().min().copied() {
                self.scenes.remove(&oldest);
            }
        }
        self.next = self.next.wrapping_add(1).max(1);
        let handle = self.next;
        self.scenes.insert(handle, entities);
        handle
    }

    /// 只读取场景；句柄不存在时报「可能已被释放」。
    ///
    /// 生产路径的 `scene_*` 入口都是写操作、走 [`Scenes::get_mut`]；只读用途
    /// 目前只有测试侧的 [`entity_count`]，所以这里与它一起 `#[cfg(test)]`。
    /// 两个访问器共用 [`handle_missing`]，不要在调用点内联错误消息。
    #[cfg(test)]
    fn get(&self, handle: u32) -> Result<&Vec<EntityIn>, String> {
        self.scenes
            .get(&handle)
            .ok_or_else(|| handle_missing(handle))
    }

    /// 可变版本（场景操作要写回结果）。
    fn get_mut(&mut self, handle: u32) -> Result<&mut Vec<EntityIn>, String> {
        self.scenes
            .get_mut(&handle)
            .ok_or_else(|| handle_missing(handle))
    }
}

/// 句柄不存在时的统一错误消息。
fn handle_missing(handle: u32) -> String {
    format!("场景句柄 {handle} 不存在（可能已被释放）")
}

thread_local! {
    static SCENES: RefCell<Scenes> = RefCell::new(Scenes::default());
}

/// 从 parcel 字节建一个场景，返回句柄。
pub fn create(bytes: &[u8]) -> Result<u32, String> {
    let entities = decode_entities(bytes)?;
    Ok(SCENES.with(|scenes| scenes.borrow_mut().insert(entities)))
}

/// 释放场景；返回是否真的存在过。
pub fn drop(handle: u32) -> bool {
    SCENES.with(|scenes| scenes.borrow_mut().scenes.remove(&handle).is_some())
}

/// 在场景上求交 + 切分（结果应用回场景）。
pub fn break_at_intersections(handle: u32) -> Result<Vec<u8>, String> {
    SCENES.with(|scenes| {
        let mut scenes = scenes.borrow_mut();
        let entities = scenes.get_mut(handle)?;
        let mut output = break_entities(entities);
        apply_and_assign(entities, &mut output.splits);
        Ok(encode_break(&output))
    })
}

/// 在场景上批量修剪（targets / boundaries 由 id 指定）。
pub fn trim_outer(
    handle: u32,
    target_ids: &[u32],
    boundary_ids: &[u32],
) -> Result<Vec<u8>, String> {
    SCENES.with(|scenes| {
        let mut scenes = scenes.borrow_mut();
        let entities = scenes.get_mut(handle)?;
        let mut output = {
            let (targets, skipped) = prepare_selected(entities, target_ids);
            let (boundaries, _) = prepare_selected(entities, boundary_ids);
            trim_outer_prepared(&targets, &boundaries, POINT_EPS, skipped)
        };
        apply_and_assign(entities, &mut output.splits);
        Ok(encode_splits(&output))
    })
}

/// 在场景上批量延伸（targets / boundaries 由 id 指定）。
pub fn extend_ends(
    handle: u32,
    target_ids: &[u32],
    boundary_ids: &[u32],
) -> Result<Vec<u8>, String> {
    SCENES.with(|scenes| {
        let mut scenes = scenes.borrow_mut();
        let entities = scenes.get_mut(handle)?;
        let mut output = {
            let (targets, skipped) = prepare_selected(entities, target_ids);
            let (boundaries, _) = prepare_selected(entities, boundary_ids);
            extend_ends_prepared(&targets, &boundaries, skipped)
        };
        apply_and_assign(entities, &mut output.splits);
        Ok(encode_splits(&output))
    })
}

/// 场景里的图元数量（**仅测试用**：`mod scene` 私有且未从 `lib.rs` 导出，
/// 生产构建里不可达。加 `#[cfg(test)]` 让「只给单测用」这件事显式化）。
#[cfg(test)]
pub fn entity_count(handle: u32) -> Option<usize> {
    SCENES.with(|scenes| {
        scenes
            .borrow()
            .get(handle)
            .map(|entities| entities.len())
            .ok()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geom::entity::EntityIn;
    use crate::parcel::encode_entities;

    fn sample() -> Vec<EntityIn> {
        vec![
            EntityIn {
                id: 1,
                kind: "line".to_string(),
                layer: "梁".to_string(),
                points: vec![0.0, 0.0, 10.0, 10.0],
            },
            EntityIn {
                id: 2,
                kind: "line".to_string(),
                layer: "梁".to_string(),
                points: vec![0.0, 10.0, 10.0, 0.0],
            },
        ]
    }

    #[test]
    fn scene_break_assigns_ids_and_updates_scene() {
        let entities = sample();
        let handle = create(&encode_entities(&entities)).unwrap();
        let from_scene = break_at_intersections(handle).unwrap();
        let decoded = crate::parcel::decode_break(&from_scene).unwrap();

        // 每段都带 id；第一段沿用原 id，其余从服务端 id 空间分配
        let mut ids = Vec::new();
        for split in &decoded.splits {
            for (index, piece) in split.pieces.iter().enumerate() {
                let id = piece.id.expect("场景结果必须带 id");
                if index == 0 {
                    assert_eq!(id, split.source_id, "第一段沿用原 id");
                } else {
                    assert!(id >= SERVER_ID_BASE, "其余段用服务端 id");
                }
                ids.push(id);
            }
        }
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), 4, "id 必须唯一");

        // 场景被更新：两条线 → 四段
        assert_eq!(entity_count(handle), Some(4));
        assert!(drop(handle));
    }

    #[test]
    fn scene_survives_operations() {
        // 第一次打断之后场景仍可用（图元已同步），再次打断不会崩
        let handle = create(&encode_entities(&sample())).unwrap();
        let first: crate::json::BreakOutput =
            crate::parcel::decode_break(&break_at_intersections(handle).unwrap()).unwrap();
        assert_eq!(first.intersections, 1);
        let second = break_at_intersections(handle).unwrap();
        let decoded = crate::parcel::decode_break(&second).unwrap();
        // 切点都在已有端点上，不会切出新段
        assert_eq!(decoded.splits.len(), 0);
        assert_eq!(entity_count(handle), Some(4));
        assert!(drop(handle));
    }

    #[test]
    fn scene_trim_and_extend_by_ids() {
        // 修剪：目标线两端各被一条边界切开
        let trim_scene = vec![
            EntityIn {
                id: 1,
                kind: "line".to_string(),
                layer: "梁".to_string(),
                points: vec![0.0, 0.0, 10.0, 0.0],
            },
            EntityIn {
                id: 2,
                kind: "line".to_string(),
                layer: "梁".to_string(),
                points: vec![2.0, -5.0, 2.0, 5.0],
            },
            EntityIn {
                id: 3,
                kind: "line".to_string(),
                layer: "梁".to_string(),
                points: vec![8.0, -5.0, 8.0, 5.0],
            },
        ];
        let handle = create(&encode_entities(&trim_scene)).unwrap();
        let trimmed = trim_outer(handle, &[1], &[2, 3]).unwrap();
        let decoded = crate::parcel::decode_splits(&trimmed).unwrap();
        assert_eq!(decoded.splits.len(), 1);
        assert_eq!(decoded.splits[0].pieces[0].points, vec![2.0, 0.0, 8.0, 0.0]);
        assert!(drop(handle));

        // 延伸：目标线两端都在两条边界之间
        let extend_scene = vec![
            EntityIn {
                id: 1,
                kind: "line".to_string(),
                layer: "梁".to_string(),
                points: vec![3.0, 0.0, 7.0, 0.0],
            },
            EntityIn {
                id: 2,
                kind: "line".to_string(),
                layer: "梁".to_string(),
                points: vec![0.0, -5.0, 0.0, 5.0],
            },
            EntityIn {
                id: 3,
                kind: "line".to_string(),
                layer: "梁".to_string(),
                points: vec![10.0, -5.0, 10.0, 5.0],
            },
        ];
        let handle = create(&encode_entities(&extend_scene)).unwrap();
        let extended = extend_ends(handle, &[1], &[2, 3]).unwrap();
        let decoded = crate::parcel::decode_splits(&extended).unwrap();
        assert_eq!(decoded.splits.len(), 1);
        assert_eq!(
            decoded.splits[0].pieces[0].points,
            vec![0.0, 0.0, 10.0, 0.0]
        );
        assert!(drop(handle));
    }

    #[test]
    fn dropped_or_unknown_handle_errors() {
        assert!(break_at_intersections(9999).is_err());
        let handle = create(&encode_entities(&sample())).unwrap();
        assert!(drop(handle));
        assert!(break_at_intersections(handle).is_err(), "释放后不能再用");
    }
}
