//! 空间索引：把 `O(n²)` 的包围盒两两比较降到接近线性。
//!
//! 用**扫描**而不是网格：CAD 图元常常是"长而细"的（一条通长的轴线、
//! 一行标高相同的平行线），按格子划分反而会让长线占满所有格子。
//! 扫描只需要按一个轴排序，退化情形（该轴上完全重叠）才回落到平方级。
//!
//! 扫描轴的选择：取两个方向上包围盒跨度总和较小的那个横向。
//! 平行线的 y 跨度是 0、x 跨度很大 → 沿 y 扫描，几乎无重叠。

use crate::constants::POINT_EPS;
use crate::geom::vec::BBox;

pub struct Sweep {
    /// 按扫描轴起点排序的下标（索引到 `boxes`）
    order: Vec<usize>,
    boxes: Vec<BBox>,
    /// true = 沿 y 轴扫描，false = 沿 x 轴扫描
    sweep_y: bool,
}

impl Sweep {
    pub fn build(boxes: &[BBox]) -> Self {
        let span_x: f64 = boxes.iter().map(|b| b.max_x - b.min_x).sum();
        let span_y: f64 = boxes.iter().map(|b| b.max_y - b.min_y).sum();
        let sweep_y = span_y <= span_x;

        let mut order: Vec<usize> = (0..boxes.len()).collect();
        order.sort_by(|left, right| {
            let value = |index: usize| {
                if sweep_y {
                    boxes[index].min_y
                } else {
                    boxes[index].min_x
                }
            };
            value(*left).total_cmp(&value(*right))
        });

        Self {
            order,
            boxes: boxes.to_vec(),
            sweep_y,
        }
    }

    fn start(&self, index: usize) -> f64 {
        if self.sweep_y {
            self.boxes[index].min_y
        } else {
            self.boxes[index].min_x
        }
    }

    fn end(&self, index: usize) -> f64 {
        if self.sweep_y {
            self.boxes[index].max_y
        } else {
            self.boxes[index].max_x
        }
    }

    /// 另一个轴上是否重叠（扫描轴上已由调用方保证）。
    fn cross_overlap(&self, left: usize, right: usize) -> bool {
        if self.sweep_y {
            self.boxes[left].min_x <= self.boxes[right].max_x + POINT_EPS
                && self.boxes[right].min_x <= self.boxes[left].max_x + POINT_EPS
        } else {
            self.boxes[left].min_y <= self.boxes[right].max_y + POINT_EPS
                && self.boxes[right].min_y <= self.boxes[left].max_y + POINT_EPS
        }
    }

    /// 所有可能相交的图元对（`left < right`，不重复）。
    ///
    /// 只做包围盒判定；精确求交由调用方完成。
    pub fn pairs(&self) -> Vec<(usize, usize)> {
        let mut out = Vec::new();
        for position in 0..self.order.len() {
            let left = self.order[position];
            let limit = self.end(left) + POINT_EPS;
            for later in (position + 1)..self.order.len() {
                let right = self.order[later];
                // order 按起点排序：一旦起点超过当前包围盒的终点，后面都不可能相交
                if self.start(right) > limit {
                    break;
                }
                if self.cross_overlap(left, right) {
                    out.push((left.min(right), left.max(right)));
                }
            }
        }
        out
    }

    /// 与给定包围盒可能相交的图元下标。
    ///
    /// 用二分定位扫描轴上的上界，再回看所有起点不超过它的图元；
    /// 逐个查询会比一次性 `pairs()` 多扫一些，但省掉了精确求交与分配。
    pub fn query(&self, target: BBox) -> Vec<usize> {
        let target_start = if self.sweep_y {
            target.min_y
        } else {
            target.min_x
        };
        let target_end = if self.sweep_y {
            target.max_y
        } else {
            target.max_x
        } + POINT_EPS;

        // 二分：第一个起点 > target_end 的位置
        let mut low = 0usize;
        let mut high = self.order.len();
        while low < high {
            let middle = (low + high) / 2;
            if self.start(self.order[middle]) <= target_end {
                low = middle + 1;
            } else {
                high = middle;
            }
        }

        let mut out = Vec::new();
        for position in 0..low {
            let index = self.order[position];
            if self.end(index) + POINT_EPS < target_start {
                continue;
            }
            let overlaps = if self.sweep_y {
                self.boxes[index].min_x <= target.max_x + POINT_EPS
                    && target.min_x <= self.boxes[index].max_x + POINT_EPS
            } else {
                self.boxes[index].min_y <= target.max_y + POINT_EPS
                    && target.min_y <= self.boxes[index].max_y + POINT_EPS
            };
            if overlaps {
                out.push(index);
            }
        }
        out
    }
}

/// 射线与包围盒是否可能相交（slab 法）。
///
/// 延伸用：射线是无限长的，不能像图元那样按包围盒两两比较，
/// 但可以先判断"射线是否穿过这个盒子"，再决定要不要精确求交。
pub fn ray_intersects_bbox(
    origin: crate::geom::vec::Vec2,
    direction: crate::geom::vec::Vec2,
    bbox: &BBox,
) -> bool {
    let mut t_min = f64::NEG_INFINITY;
    let mut t_max = f64::INFINITY;

    for axis in 0..2 {
        let (o, d, low, high) = if axis == 0 {
            (
                origin.x,
                direction.x,
                bbox.min_x - POINT_EPS,
                bbox.max_x + POINT_EPS,
            )
        } else {
            (
                origin.y,
                direction.y,
                bbox.min_y - POINT_EPS,
                bbox.max_y + POINT_EPS,
            )
        };
        if d.abs() < 1e-12 {
            if o < low || o > high {
                return false;
            }
        } else {
            let first = (low - o) / d;
            let second = (high - o) / d;
            t_min = t_min.max(first.min(second));
            t_max = t_max.min(first.max(second));
        }
    }
    t_max >= 0.0 && t_min <= t_max
}

/// 边界集合的索引：延伸按"射线包围盒"查询候选，而不是遍历所有边界。
pub struct BoundaryIndex {
    sweep: Sweep,
    /// 所有边界包围盒的并集（用来估算射线要扫多远）
    union: BBox,
}

impl BoundaryIndex {
    pub fn build(boxes: &[BBox]) -> Self {
        let union = if let Some(first) = boxes.first() {
            boxes.iter().fold(*first, |accumulated, item| BBox {
                min_x: accumulated.min_x.min(item.min_x),
                min_y: accumulated.min_y.min(item.min_y),
                max_x: accumulated.max_x.max(item.max_x),
                max_y: accumulated.max_y.max(item.max_y),
            })
        } else {
            BBox {
                min_x: 0.0,
                min_y: 0.0,
                max_x: 0.0,
                max_y: 0.0,
            }
        };
        Self {
            sweep: Sweep::build(boxes),
            union,
        }
    }

    /// 射线方向上可能被碰到的边界下标。
    ///
    /// 射线是无限长的，但边界都在 `union` 里：从起点到 union 最远角的距离
    /// 就是"必须扫到多远"。把这段距离做成包围盒再查索引，
    /// 轴线方向的射线盒子退化成一条线，候选立刻就少下来。
    pub fn candidates(
        &self,
        origin: crate::geom::vec::Vec2,
        direction: crate::geom::vec::Vec2,
    ) -> Vec<usize> {
        let length = direction.x.hypot(direction.y);
        if length < 1e-12 {
            return Vec::new();
        }
        let unit_x = direction.x / length;
        let unit_y = direction.y / length;

        let reach_x = (self.union.min_x - origin.x)
            .abs()
            .max((self.union.max_x - origin.x).abs());
        let reach_y = (self.union.min_y - origin.y)
            .abs()
            .max((self.union.max_y - origin.y).abs());
        let reach = reach_x.hypot(reach_y) * 1.5;

        let far = crate::geom::vec::Vec2::new(origin.x + unit_x * reach, origin.y + unit_y * reach);
        let ray_bbox = BBox {
            min_x: origin.x.min(far.x),
            min_y: origin.y.min(far.y),
            max_x: origin.x.max(far.x),
            max_y: origin.y.max(far.y),
        };
        self.sweep.query(ray_bbox)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 简单的确定性伪随机（避免引入 rand 依赖）。
    fn random(seed: &mut u64) -> f64 {
        *seed = seed
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        ((*seed >> 11) as f64) / ((1u64 << 53) as f64)
    }

    fn random_boxes(seed: &mut u64, count: usize) -> Vec<BBox> {
        (0..count)
            .map(|_| {
                let x = random(seed) * 1000.0;
                let y = random(seed) * 1000.0;
                let width = random(seed) * 200.0;
                let height = random(seed) * 200.0;
                BBox {
                    min_x: x,
                    min_y: y,
                    max_x: x + width,
                    max_y: y + height,
                }
            })
            .collect()
    }

    fn brute_force_pairs(boxes: &[BBox]) -> Vec<(usize, usize)> {
        let mut out = Vec::new();
        for left in 0..boxes.len() {
            for right in (left + 1)..boxes.len() {
                if boxes[left].intersects(boxes[right]) {
                    out.push((left, right));
                }
            }
        }
        out
    }

    #[test]
    fn sweep_pairs_match_brute_force() {
        for seed in 1..12u64 {
            let mut state = seed;
            for count in [1usize, 2, 5, 17, 60, 200] {
                let boxes = random_boxes(&mut state, count);
                let mut indexed = Sweep::build(&boxes).pairs();
                let mut brute = brute_force_pairs(&boxes);
                indexed.sort_unstable();
                brute.sort_unstable();
                assert_eq!(indexed, brute, "seed={seed} count={count}");
            }
        }
    }

    #[test]
    fn boundary_query_is_a_superset() {
        for seed in 1..8u64 {
            let mut state = seed;
            let boxes = random_boxes(&mut state, 120);
            let index = BoundaryIndex::build(&boxes);
            for target in &boxes {
                let mut found = index.candidates(
                    crate::geom::vec::Vec2::new(target.min_x, target.min_y),
                    crate::geom::vec::Vec2::new(
                        target.max_x - target.min_x,
                        target.max_y - target.min_y,
                    ),
                );
                found.sort_unstable();
                // 射线盒覆盖了目标对角线，目标自身必在候选里
                assert!(
                    found.contains(&boxes.iter().position(|b| b.min_x == target.min_x).unwrap())
                );
            }
        }
    }
}
