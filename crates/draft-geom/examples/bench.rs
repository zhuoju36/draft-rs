//! 性能基准（原生，不经过 wasm）。
//!
//! 用 `cargo run --release --example bench` 跑。分成三段计时：
//! JSON 解析、几何运算、结果序列化——重构前先知道钱花在哪。
//!
//! 场景刻意简单（平行线 / 网格），因为要看的是**规模**带来的退化，
//! 不是某个具体图形的偶然性。

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

use serde_json::json;

/// 分配计数：看"每对图元一次 Vec 分配"这类问题最直接的证据。
struct CountingAllocator;

static ALLOCATIONS: AtomicU64 = AtomicU64::new(0);

unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        ALLOCATIONS.fetch_add(1, Ordering::Relaxed);
        System.alloc(layout)
    }
    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        System.dealloc(pointer, layout)
    }
    unsafe fn realloc(&self, pointer: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        ALLOCATIONS.fetch_add(1, Ordering::Relaxed);
        System.realloc(pointer, layout, new_size)
    }
}

#[global_allocator]
static ALLOCATOR: CountingAllocator = CountingAllocator;

fn time<R>(body: impl FnOnce() -> R) -> (R, f64) {
    let started = Instant::now();
    let value = body();
    (value, started.elapsed().as_secs_f64() * 1000.0)
}

/// 执行并给出（耗时 ms，分配次数）。
fn timed<R>(body: impl FnOnce() -> R) -> (R, f64, u64) {
    let before = ALLOCATIONS.load(Ordering::Relaxed);
    let (value, elapsed) = time(body);
    (value, elapsed, ALLOCATIONS.load(Ordering::Relaxed) - before)
}

fn parallel_scene(count: usize) -> Vec<serde_json::Value> {
    (0..count)
        .map(|index| {
            json!({
                "id": index + 1,
                "kind": "line",
                "layer": "梁",
                "points": [0.0, index as f64 * 100.0, 10000.0, index as f64 * 100.0],
            })
        })
        .collect()
}

fn grid_scene(rows: usize, cols: usize) -> Vec<serde_json::Value> {
    let mut entities = Vec::with_capacity(rows + cols);
    for row in 0..rows {
        entities.push(json!({
            "id": row + 1, "kind": "line", "layer": "梁",
            "points": [0.0, row as f64 * 100.0, 10000.0, row as f64 * 100.0],
        }));
    }
    for col in 0..cols {
        entities.push(json!({
            "id": rows + col + 1, "kind": "line", "layer": "梁",
            "points": [col as f64 * 100.0, 0.0, col as f64 * 100.0, 10000.0],
        }));
    }
    entities
}

fn bench_intersections(label: &str, entities: &[serde_json::Value]) {
    let input = json!({ "entities": entities }).to_string();
    let (_, parse_ms, _) = timed(|| serde_json::from_str::<serde_json::Value>(&input).unwrap());
    let (output, run_ms, allocations) = timed(|| draft_geom::intersections_json(&input).unwrap());
    let (_, serialize_ms, _) = timed(|| serde_json::to_string(&output).unwrap());
    println!(
        "{label:<22} 图元 {:>5}  输入 {:>5.2}MB  解析 {parse_ms:>7.2}ms  运算 {run_ms:>7.2}ms（{:>8} 次分配）  序列化 {serialize_ms:>6.2}ms  输出 {:>5.2}MB",
        entities.len(),
        input.len() as f64 / 1e6,
        allocations,
        output.len() as f64 / 1e6,
    );
}

fn bench_batch(
    label: &str,
    operation: fn(&str) -> Result<String, String>,
    entities: &[serde_json::Value],
) {
    let input = json!({ "targets": entities, "boundaries": entities }).to_string();
    let (_, parse_ms, _) = timed(|| serde_json::from_str::<serde_json::Value>(&input).unwrap());
    let (output, run_ms, allocations) = timed(|| operation(&input).unwrap());
    let (_, serialize_ms, _) = timed(|| serde_json::to_string(&output).unwrap());
    println!(
        "{label:<22} 图元 {:>5}  解析 {parse_ms:>7.2}ms  运算 {run_ms:>7.2}ms（{:>8} 次分配）  序列化 {serialize_ms:>6.2}ms",
        entities.len(),
        allocations,
    );
}

fn main() {
    // 预热（避免把首次分配算进第一组）
    let _ = draft_geom::intersections_json(r#"{"entities":[]}"#);

    println!("── 求交：平行线（无交点，纯剪枝成本） ──");
    for count in [1000usize, 2000, 4000, 8000] {
        bench_intersections(&format!("平行 {count}"), &parallel_scene(count));
    }

    println!("\n── 求交：网格（交点很多，含输出成本） ──");
    for size in [100usize, 200, 400] {
        bench_intersections(&format!("网格 {size}x{size}"), &grid_scene(size, size));
    }

    println!("\n── 求交+切分：组合命令 vs 两步（含一次完整序列化/反序列化） ──");
    for size in [100usize, 200, 400] {
        let entities = grid_scene(size, size);
        let input = json!({ "entities": entities }).to_string();

        let (combined, combined_ms, _) =
            timed(|| draft_geom::break_at_intersections_json(&input).unwrap());

        // 两步：求交 → 序列化 → 解析交点 → 切分
        let (_, two_step_ms, _) = timed(|| {
            let hits = draft_geom::intersections_json(&input).unwrap();
            let parsed: serde_json::Value = serde_json::from_str(&hits).unwrap();
            let points: Vec<serde_json::Value> = parsed["points"]
                .as_array()
                .unwrap()
                .iter()
                .map(|point| json!([point["x"], point["y"]]))
                .collect();
            draft_geom::split_at_points_json(
                &json!({ "entities": entities, "points": points }).to_string(),
            )
            .unwrap()
        });

        println!(
            "{:<22} 图元 {:>5}  组合 {combined_ms:>7.2}ms  两步 {two_step_ms:>7.2}ms  输出 {:>5.2}MB",
            format!("求交+切分 {size}x{size}"),
            entities.len(),
            combined.len() as f64 / 1e6,
        );
    }

    println!("\n── 批量修剪：targets = boundaries = N ──");
    for count in [200usize, 500, 1000] {
        bench_batch(
            &format!("修剪 {count}"),
            draft_geom::trim_outer_json,
            &parallel_scene(count),
        );
    }

    println!("\n── 批量延伸：targets = boundaries = N ──");
    for count in [200usize, 500, 1000] {
        bench_batch(
            &format!("延伸 {count}"),
            draft_geom::extend_ends_json,
            &parallel_scene(count),
        );
    }
}
