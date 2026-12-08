//! 列式二进制编码（parcel）：JSON 之外的第二条通道。
//!
//! 为什么需要它：8,000 个图元的 JSON 是 0.64 MB、解析约 38 ms，
//! 其中大部分时间花在"把十进制文本转回 f64"上。列式编码直接传
//! `f64` 的字节，跨语言只付一次内存拷贝。
//!
//! 格式（小端）：
//!
//! ```text
//! 输入 entities：
//!   "DGP1" u32 entity_count u32 layer_count
//!   ids[u32; n] kinds[u8; n] layer_index[u32; n] point_offsets[u32; n+1]
//!   coords[f64; total]
//!   layer_table: (u16 len + utf8 bytes) * layer_count
//!
//! 输出 break：
//!   "DGR1" u32 intersections u32 skipped u32 split_count u32 layer_count
//!   splits: (source_id u32, piece_count u32) * split_count
//!   pieces: (kind u8, layer_index u32, point_start u32, point_count u32) * total
//!   coords[f64; total]
//!   layer_table: (u16 len + utf8 bytes) * layer_count
//! ```
//!
//! 图元种类用固定的 u8 编码；图层用字符串表去重。

use std::collections::HashMap;

use crate::geom::entity::EntityIn;
use crate::json::{BreakOutput, PieceOut, SplitOut, SplitOutput};

const INPUT_MAGIC: &[u8; 4] = b"DGP1";
const OUTPUT_MAGIC: &[u8; 4] = b"DGR1";
const SPLITS_MAGIC: &[u8; 4] = b"DGS1";
const KIND_LINE: u8 = 0;
const KIND_CIRCLE: u8 = 1;
const KIND_ARC: u8 = 2;
const KIND_POLYLINE: u8 = 3;
const KIND_POINT: u8 = 4;
const KIND_TEXT: u8 = 5;
const KIND_OTHER: u8 = 6;

fn kind_code(kind: &str) -> u8 {
    match kind {
        "line" => KIND_LINE,
        "circle" => KIND_CIRCLE,
        "arc" => KIND_ARC,
        "polyline" => KIND_POLYLINE,
        "point" => KIND_POINT,
        "text" => KIND_TEXT,
        _ => KIND_OTHER,
    }
}

fn kind_name(code: u8) -> &'static str {
    match code {
        KIND_LINE => "line",
        KIND_CIRCLE => "circle",
        KIND_ARC => "arc",
        KIND_POLYLINE => "polyline",
        KIND_POINT => "point",
        KIND_TEXT => "text",
        _ => "other",
    }
}

struct Reader<'a> {
    bytes: &'a [u8],
    position: usize,
}

impl<'a> Reader<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, position: 0 }
    }

    fn take(&mut self, count: usize) -> Result<&'a [u8], String> {
        if self.position + count > self.bytes.len() {
            return Err("parcel 数据不完整".to_string());
        }
        let slice = &self.bytes[self.position..self.position + count];
        self.position += count;
        Ok(slice)
    }

    fn u8(&mut self) -> Result<u8, String> {
        Ok(self.take(1)?[0])
    }

    fn u16(&mut self) -> Result<u16, String> {
        let bytes = self.take(2)?;
        Ok(u16::from_le_bytes([bytes[0], bytes[1]]))
    }

    fn u32(&mut self) -> Result<u32, String> {
        let bytes = self.take(4)?;
        Ok(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
    }

    fn f64(&mut self) -> Result<f64, String> {
        let bytes = self.take(8)?;
        Ok(f64::from_le_bytes([
            bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
        ]))
    }

    fn string(&mut self) -> Result<String, String> {
        let length = self.u16()? as usize;
        let bytes = self.take(length)?;
        String::from_utf8(bytes.to_vec()).map_err(|_| "parcel 里的字符串不是 UTF-8".to_string())
    }
}

struct Writer {
    bytes: Vec<u8>,
}

impl Writer {
    fn new() -> Self {
        Self { bytes: Vec::new() }
    }

    fn u8(&mut self, value: u8) {
        self.bytes.push(value);
    }

    fn u16(&mut self, value: u16) {
        self.bytes.extend_from_slice(&value.to_le_bytes());
    }

    fn u32(&mut self, value: u32) {
        self.bytes.extend_from_slice(&value.to_le_bytes());
    }

    fn f64(&mut self, value: f64) {
        self.bytes.extend_from_slice(&value.to_le_bytes());
    }

    fn string(&mut self, value: &str) {
        let bytes = value.as_bytes();
        self.u16(bytes.len() as u16);
        self.bytes.extend_from_slice(bytes);
    }
}

fn collect_layers<'a>(
    layers: impl Iterator<Item = &'a str>,
) -> (Vec<&'a str>, HashMap<&'a str, u32>) {
    let mut table: Vec<&'a str> = Vec::new();
    let mut index: HashMap<&'a str, u32> = HashMap::new();
    for layer in layers {
        if !index.contains_key(layer) {
            let position = table.len() as u32;
            table.push(layer);
            index.insert(layer, position);
        }
    }
    (table, index)
}

/// 编码一批图元（测试、服务端工具用；浏览器侧有自己的实现）。
pub fn encode_entities(entities: &[EntityIn]) -> Vec<u8> {
    let (layers, layer_index) = collect_layers(entities.iter().map(|entity| entity.layer.as_str()));

    let mut writer = Writer::new();
    writer.bytes.extend_from_slice(INPUT_MAGIC);
    writer.u32(entities.len() as u32);
    writer.u32(layers.len() as u32);

    for entity in entities {
        writer.u32(entity.id);
    }
    for entity in entities {
        writer.u8(kind_code(&entity.kind));
    }
    for entity in entities {
        writer.u32(*layer_index.get(entity.layer.as_str()).unwrap_or(&0));
    }

    let mut total_coords = 0u32;
    writer.u32(0);
    for entity in entities {
        total_coords += entity.points.len() as u32;
        writer.u32(total_coords);
    }
    for entity in entities {
        for value in &entity.points {
            writer.f64(*value);
        }
    }
    for layer in &layers {
        writer.string(layer);
    }

    writer.bytes
}

/// 解码一批图元。
pub fn decode_entities(bytes: &[u8]) -> Result<Vec<EntityIn>, String> {
    let mut reader = Reader::new(bytes);
    let magic = reader.take(4)?;
    if magic != INPUT_MAGIC {
        return Err("不是 DGP1 格式的图元数据".to_string());
    }
    let count = reader.u32()? as usize;
    let layer_count = reader.u32()? as usize;

    let mut ids = Vec::with_capacity(count);
    for _ in 0..count {
        ids.push(reader.u32()?);
    }
    let mut kinds = Vec::with_capacity(count);
    for _ in 0..count {
        kinds.push(reader.u8()?);
    }
    let mut layer_indices = Vec::with_capacity(count);
    for _ in 0..count {
        layer_indices.push(reader.u32()? as usize);
    }
    let mut offsets = Vec::with_capacity(count + 1);
    for _ in 0..count + 1 {
        offsets.push(reader.u32()? as usize);
    }
    let total_coords = *offsets.last().unwrap_or(&0);
    let mut coords = Vec::with_capacity(total_coords);
    for _ in 0..total_coords {
        coords.push(reader.f64()?);
    }
    let mut layers = Vec::with_capacity(layer_count);
    for _ in 0..layer_count {
        layers.push(reader.string()?);
    }

    let mut entities = Vec::with_capacity(count);
    for index in 0..count {
        let start = offsets[index];
        let end = offsets[index + 1];
        entities.push(EntityIn {
            id: ids[index],
            kind: kind_name(kinds[index]).to_string(),
            layer: layers
                .get(layer_indices[index])
                .cloned()
                .unwrap_or_else(|| "0".to_string()),
            points: coords[start..end].to_vec(),
        });
    }
    Ok(entities)
}

/// 编码求交+切分的结果。
pub fn encode_break(output: &BreakOutput) -> Vec<u8> {
    let (layers, layer_index) = collect_layers(
        output
            .splits
            .iter()
            .flat_map(|split| split.pieces.iter())
            .map(|piece| piece.layer.as_str()),
    );

    let mut coords: Vec<f64> = Vec::new();
    let mut records: Vec<(u32, u32, u32, u32)> = Vec::new();
    for split in &output.splits {
        for piece in &split.pieces {
            let start = coords.len() as u32;
            coords.extend_from_slice(&piece.points);
            records.push((
                kind_code(&piece.kind) as u32,
                *layer_index.get(piece.layer.as_str()).unwrap_or(&0),
                start,
                piece.points.len() as u32,
            ));
        }
    }

    let mut writer = Writer::new();
    writer.bytes.extend_from_slice(OUTPUT_MAGIC);
    writer.u32(output.intersections as u32);
    writer.u32(output.skipped as u32);
    writer.u32(output.splits.len() as u32);
    writer.u32(layers.len() as u32);

    for split in &output.splits {
        writer.u32(split.source_id);
        writer.u32(split.pieces.len() as u32);
    }
    let mut index = 0usize;
    for split in &output.splits {
        for piece in &split.pieces {
            let (kind, layer, start, count) = records[index];
            index += 1;
            writer.u8(kind as u8);
            writer.u32(layer);
            writer.u32(start);
            writer.u32(count);
            writer.u32(piece.id.unwrap_or(0));
        }
    }
    for value in &coords {
        writer.f64(*value);
    }
    for layer in &layers {
        writer.string(layer);
    }
    writer.bytes
}

/// 解码求交+切分的结果（测试用；浏览器侧有等价实现）。
pub fn decode_break(bytes: &[u8]) -> Result<BreakOutput, String> {
    let mut reader = Reader::new(bytes);
    let magic = reader.take(4)?;
    if magic != OUTPUT_MAGIC {
        return Err("不是 DGR1 格式的切分结果".to_string());
    }
    let intersections = reader.u32()? as usize;
    let skipped = reader.u32()? as usize;
    let split_count = reader.u32()? as usize;
    let layer_count = reader.u32()? as usize;

    let mut headers = Vec::with_capacity(split_count);
    let mut total_pieces = 0usize;
    for _ in 0..split_count {
        let source_id = reader.u32()?;
        let piece_count = reader.u32()? as usize;
        total_pieces += piece_count;
        headers.push((source_id, piece_count));
    }

    let mut records = Vec::with_capacity(total_pieces);
    for _ in 0..total_pieces {
        let kind = reader.u8()?;
        let layer = reader.u32()? as usize;
        let start = reader.u32()? as usize;
        let count = reader.u32()? as usize;
        let id = reader.u32()?;
        records.push((kind, layer, start, count, id));
    }

    let max_coord = records
        .iter()
        .map(|(_, _, start, count, _)| start + count)
        .max()
        .unwrap_or(0);
    let mut coords = Vec::with_capacity(max_coord);
    for _ in 0..max_coord {
        coords.push(reader.f64()?);
    }

    let mut layers = Vec::with_capacity(layer_count);
    for _ in 0..layer_count {
        layers.push(reader.string()?);
    }

    let mut splits = Vec::with_capacity(split_count);
    let mut cursor = 0usize;
    for (source_id, piece_count) in headers {
        let mut pieces = Vec::with_capacity(piece_count);
        for _ in 0..piece_count {
            let (kind, layer, start, count, id) = records[cursor];
            cursor += 1;
            pieces.push(PieceOut {
                kind: kind_name(kind).to_string(),
                layer: layers
                    .get(layer)
                    .cloned()
                    .unwrap_or_else(|| "0".to_string()),
                points: coords[start..start + count].to_vec(),
                id: (id != 0).then_some(id),
            });
        }
        splits.push(SplitOut { source_id, pieces });
    }

    Ok(BreakOutput {
        splits,
        skipped,
        intersections,
    })
}

/// 编码切分结果（修剪/延伸的会话输出）。
///
/// 与 `encode_break` 的差别是没有 `intersections` 字段——
/// 修剪与延伸不产生交点计数。
pub fn encode_splits(output: &SplitOutput) -> Vec<u8> {
    let (layers, layer_index) = collect_layers(
        output
            .splits
            .iter()
            .flat_map(|split| split.pieces.iter())
            .map(|piece| piece.layer.as_str()),
    );

    let mut coords: Vec<f64> = Vec::new();
    let mut records: Vec<(u32, u32, u32, u32)> = Vec::new();
    for split in &output.splits {
        for piece in &split.pieces {
            let start = coords.len() as u32;
            coords.extend_from_slice(&piece.points);
            records.push((
                kind_code(&piece.kind) as u32,
                *layer_index.get(piece.layer.as_str()).unwrap_or(&0),
                start,
                piece.points.len() as u32,
            ));
        }
    }

    let mut writer = Writer::new();
    writer.bytes.extend_from_slice(SPLITS_MAGIC);
    writer.u32(output.skipped as u32);
    writer.u32(output.splits.len() as u32);
    writer.u32(layers.len() as u32);

    for split in &output.splits {
        writer.u32(split.source_id);
        writer.u32(split.pieces.len() as u32);
    }
    let mut index = 0usize;
    for split in &output.splits {
        for piece in &split.pieces {
            let (kind, layer, start, count) = records[index];
            index += 1;
            writer.u8(kind as u8);
            writer.u32(layer);
            writer.u32(start);
            writer.u32(count);
            writer.u32(piece.id.unwrap_or(0));
        }
    }
    for value in &coords {
        writer.f64(*value);
    }
    for layer in &layers {
        writer.string(layer);
    }
    writer.bytes
}

/// 解码切分结果。
pub fn decode_splits(bytes: &[u8]) -> Result<SplitOutput, String> {
    let mut reader = Reader::new(bytes);
    let magic = reader.take(4)?;
    if magic != SPLITS_MAGIC {
        return Err("不是 DGS1 格式的切分结果".to_string());
    }
    let skipped = reader.u32()? as usize;
    let split_count = reader.u32()? as usize;
    let layer_count = reader.u32()? as usize;

    let mut headers = Vec::with_capacity(split_count);
    let mut total_pieces = 0usize;
    for _ in 0..split_count {
        let source_id = reader.u32()?;
        let piece_count = reader.u32()? as usize;
        total_pieces += piece_count;
        headers.push((source_id, piece_count));
    }

    let mut records = Vec::with_capacity(total_pieces);
    for _ in 0..total_pieces {
        let kind = reader.u8()?;
        let layer = reader.u32()? as usize;
        let start = reader.u32()? as usize;
        let count = reader.u32()? as usize;
        let id = reader.u32()?;
        records.push((kind, layer, start, count, id));
    }

    let max_coord = records
        .iter()
        .map(|(_, _, start, count, _)| start + count)
        .max()
        .unwrap_or(0);
    let mut coords = Vec::with_capacity(max_coord);
    for _ in 0..max_coord {
        coords.push(reader.f64()?);
    }

    let mut layers = Vec::with_capacity(layer_count);
    for _ in 0..layer_count {
        layers.push(reader.string()?);
    }

    let mut splits = Vec::with_capacity(split_count);
    let mut cursor = 0usize;
    for (source_id, piece_count) in headers {
        let mut pieces = Vec::with_capacity(piece_count);
        for _ in 0..piece_count {
            let (kind, layer, start, count, id) = records[cursor];
            cursor += 1;
            pieces.push(PieceOut {
                kind: kind_name(kind).to_string(),
                layer: layers
                    .get(layer)
                    .cloned()
                    .unwrap_or_else(|| "0".to_string()),
                points: coords[start..start + count].to_vec(),
                id: (id != 0).then_some(id),
            });
        }
        splits.push(SplitOut { source_id, pieces });
    }

    Ok(SplitOutput { splits, skipped })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entity(id: u32, kind: &str, layer: &str, points: Vec<f64>) -> EntityIn {
        EntityIn {
            id,
            kind: kind.to_string(),
            layer: layer.to_string(),
            points,
        }
    }

    #[test]
    fn entity_parcel_roundtrip() {
        let entities = vec![
            entity(1, "line", "梁", vec![0.0, 0.0, 10.0, 0.0]),
            entity(2, "circle", "柱", vec![5.0, 5.0, 2.5]),
            entity(3, "text", "标注", vec![1.0, 2.0]),
        ];
        let bytes = encode_entities(&entities);
        let decoded = decode_entities(&bytes).unwrap();
        assert_eq!(decoded.len(), entities.len());
        for (left, right) in decoded.iter().zip(entities.iter()) {
            assert_eq!(
                (left.id, &left.kind, &left.layer),
                (right.id, &right.kind, &right.layer)
            );
            assert_eq!(left.points, right.points);
        }
    }

    #[test]
    fn rejects_wrong_magic() {
        assert!(decode_entities(b"XXXX").is_err());
        assert!(decode_break(b"XXXX").is_err());
    }
}
