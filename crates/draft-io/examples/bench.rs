//! draft-io 基准：解析与写出。
//!
//! `cargo run -p draft-io --release --example bench`
//!
//! 用合成的 DXF 文本（N 条 LINE）测两件事：
//!  * `read_drawing_json`：acadrust 解析 + 我们的扁平化 + JSON 序列化
//!  * `write_dxf_json`：扁平 JSON → DXF
//!
//! 注意：acadrust 的解析成本占大头，这里主要看**我们这层封装**有没有明显浪费。

use std::time::Instant;

fn line_entity(index: usize) -> String {
    let y = index as f64 * 100.0;
    format!(
        "0\nLINE\n8\n梁\n10\n0.0\n20\n{y}\n30\n0.0\n11\n10000.0\n21\n{y}\n31\n0.0\n"
    )
}

fn synthetic_dxf(count: usize) -> String {
    let mut text = String::from(
        "0\nSECTION\n2\nTABLES\n0\nTABLE\n2\nLAYER\n70\n1\n\
         0\nLAYER\n2\n梁\n70\n0\n62\n7\n6\nCONTINUOUS\n\
         0\nENDTAB\n0\nENDSEC\n\
         0\nSECTION\n2\nENTITIES\n",
    );
    for index in 0..count {
        text.push_str(&line_entity(index));
    }
    text.push_str("0\nENDSEC\n0\nEOF\n");
    text
}

fn main() {
    // 预热
    let _ = draft_io::read_drawing_json(synthetic_dxf(10).as_bytes(), "dxf");

    for count in [1000usize, 5000, 10000] {
        let dxf = synthetic_dxf(count);
        let started = Instant::now();
        let json = draft_io::read_drawing_json(dxf.as_bytes(), "dxf").unwrap();
        let read_ms = started.elapsed().as_secs_f64() * 1000.0;

        let started = Instant::now();
        let bytes = draft_io::write_dxf_json(&json).unwrap();
        let write_ms = started.elapsed().as_secs_f64() * 1000.0;

        println!(
            "{count:>6} 图元  输入 {:>6.2}MB  读 {read_ms:>8.2}ms  写 {write_ms:>8.2}ms  输出 JSON {:>6.2}MB  DXF {:>6.2}MB",
            dxf.len() as f64 / 1e6,
            json.len() as f64 / 1e6,
            bytes.len() as f64 / 1e6,
        );
    }
}
