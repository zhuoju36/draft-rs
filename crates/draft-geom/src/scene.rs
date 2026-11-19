//! 场景会话：图元留在 wasm 内存里，后续调用只传句柄。
//!
//! 为什么需要：批量操作每次都要把整批图元编码一遍。对同一张图纸连续操作时，
//! 这笔成本可以省掉——`scene_create` 解码一次，之后 `scene_*` 只传一个 u32。
//!
//! 生命周期由调用方管理：用完 `scene_drop`。句柄 0 永远无效。
//!
//! wasm 单线程，因此用 `thread_local + RefCell` 就够，不需要锁。

use std::cell::RefCell;
use std::collections::HashMap;

use crate::constants::POINT_EPS;
use crate::geom::entity::{prepare_selected, EntityIn};
use crate::json::{break_entities, extend_ends_prepared, trim_outer_prepared};
use crate::parcel::{decode_entities, encode_break, encode_splits};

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

    fn get(&self, handle: u32) -> Result<&Vec<EntityIn>, String> {
        self.scenes
            .get(&handle)
            .ok_or_else(|| format!("场景句柄 {handle} 不存在（可能已被释放）"))
    }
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

/// 在场景上求交 + 切分。
pub fn break_at_intersections(handle: u32) -> Result<Vec<u8>, String> {
    SCENES.with(|scenes| {
        let scenes = scenes.borrow();
        let entities = scenes.get(handle)?;
        Ok(encode_break(&break_entities(entities)))
    })
}

/// 在场景上批量修剪（targets / boundaries 由 id 指定）。
pub fn trim_outer(
    handle: u32,
    target_ids: &[u32],
    boundary_ids: &[u32],
) -> Result<Vec<u8>, String> {
    SCENES.with(|scenes| {
        let scenes = scenes.borrow();
        let entities = scenes.get(handle)?;
        let (targets, skipped) = prepare_selected(entities, target_ids);
        let (boundaries, _) = prepare_selected(entities, boundary_ids);
        Ok(encode_splits(&trim_outer_prepared(
            &targets,
            &boundaries,
            POINT_EPS,
            skipped,
        )))
    })
}

/// 在场景上批量延伸（targets / boundaries 由 id 指定）。
pub fn extend_ends(
    handle: u32,
    target_ids: &[u32],
    boundary_ids: &[u32],
) -> Result<Vec<u8>, String> {
    SCENES.with(|scenes| {
        let scenes = scenes.borrow();
        let entities = scenes.get(handle)?;
        let (targets, skipped) = prepare_selected(entities, target_ids);
        let (boundaries, _) = prepare_selected(entities, boundary_ids);
        Ok(encode_splits(&extend_ends_prepared(
            &targets,
            &boundaries,
            skipped,
        )))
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
    fn scene_break_matches_stateless() {
        let entities = sample();
        let handle = create(&encode_entities(&entities)).unwrap();
        let from_scene = break_at_intersections(handle).unwrap();
        let stateless = encode_break(&break_entities(&entities));
        assert_eq!(from_scene, stateless);
        assert!(drop(handle));
    }

    #[test]
    fn scene_trim_and_extend_by_ids() {
        // 修剪：目标线两端各被一条边界切开
        let trim_scene = vec![
            EntityIn { id: 1, kind: "line".to_string(), layer: "梁".to_string(), points: vec![0.0, 0.0, 10.0, 0.0] },
            EntityIn { id: 2, kind: "line".to_string(), layer: "梁".to_string(), points: vec![2.0, -5.0, 2.0, 5.0] },
            EntityIn { id: 3, kind: "line".to_string(), layer: "梁".to_string(), points: vec![8.0, -5.0, 8.0, 5.0] },
        ];
        let handle = create(&encode_entities(&trim_scene)).unwrap();
        let trimmed = trim_outer(handle, &[1], &[2, 3]).unwrap();
        let decoded = crate::parcel::decode_splits(&trimmed).unwrap();
        assert_eq!(decoded.splits.len(), 1);
        assert_eq!(decoded.splits[0].pieces[0].points, vec![2.0, 0.0, 8.0, 0.0]);
        assert!(drop(handle));

        // 延伸：目标线两端都在两条边界之间
        let extend_scene = vec![
            EntityIn { id: 1, kind: "line".to_string(), layer: "梁".to_string(), points: vec![3.0, 0.0, 7.0, 0.0] },
            EntityIn { id: 2, kind: "line".to_string(), layer: "梁".to_string(), points: vec![0.0, -5.0, 0.0, 5.0] },
            EntityIn { id: 3, kind: "line".to_string(), layer: "梁".to_string(), points: vec![10.0, -5.0, 10.0, 5.0] },
        ];
        let handle = create(&encode_entities(&extend_scene)).unwrap();
        let extended = extend_ends(handle, &[1], &[2, 3]).unwrap();
        let decoded = crate::parcel::decode_splits(&extended).unwrap();
        assert_eq!(decoded.splits.len(), 1);
        assert_eq!(decoded.splits[0].pieces[0].points, vec![0.0, 0.0, 10.0, 0.0]);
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
