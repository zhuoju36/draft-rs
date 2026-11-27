#!/usr/bin/env node
// wasm（nodejs 目标）冒烟：读带 HATCH / 3DFACE 的夹具 → 写出 → 读回。
//
// 运行：
//   PATH="$HOME/.cargo/bin:$PATH" wasm-pack build --target nodejs --release \
//     --out-dir pkg --out-name draft_io
//   node scripts/wasm-smoke.mjs
//
// 环境变量：
//   DRAFT_IO_MODULE   wasm 产物路径（默认 <repo>/pkg/draft_io.js）
//   DRAFT_IO_FIXTURE  夹具路径（默认 crates/draft-io/tests/fixtures/hatch-face3d.dxf）

import assert from 'node:assert/strict'
import { readFileSync, statSync } from 'node:fs'
import { createRequire } from 'node:module'
import { dirname, resolve } from 'node:path'
import { fileURLToPath } from 'node:url'

const require = createRequire(import.meta.url)
const here = dirname(fileURLToPath(import.meta.url))
const root = resolve(here, '..')
const modulePath = process.env.DRAFT_IO_MODULE ?? resolve(root, 'pkg/draft_io.js')
const fixturePath =
  process.env.DRAFT_IO_FIXTURE ??
  resolve(root, 'crates/draft-io/tests/fixtures/hatch-face3d.dxf')

const io = require(modulePath)
assert.equal(typeof io.read_drawing, 'function', 'pkg 产物缺少 read_drawing')
assert.equal(typeof io.write_dxf, 'function', 'pkg 产物缺少 write_dxf')

const near = (left, right, eps = 1e-9) => Math.abs(left - right) <= eps
const kindsOf = (drawing) => drawing.entities.map((entity) => entity.kind)
const find = (drawing, kind) => {
  const entity = drawing.entities.find((item) => item.kind === kind)
  assert.ok(entity, `缺少 kind=${kind} 的图元`)
  return entity
}

// ── 1. 读夹具 ─────────────────────────────────────────────
const source = readFileSync(fixturePath)
const drawing = JSON.parse(io.read_drawing(source, 'dxf'))

assert.equal(drawing.format, 'dxf')
assert.equal(drawing.skipped, 0, '夹具里所有图元都应被处理')
assert.equal(drawing.insunits, 6, '$INSUNITS 应输出')

assert.deepEqual(
  kindsOf(drawing),
  ['line', 'point', 'polyline', 'face3d', 'hatch', 'text'],
  '图元种类与顺序',
)

const line = find(drawing, 'line')
assert.deepEqual(line.points, [0, 0, 10, 0], '既有 points 布局不能变')
assert.deepEqual(line.points3d, [0, 0, 5, 10, 0, 5], 'line 应带真实 Z')

const polyline = find(drawing, 'polyline')
assert.equal(polyline.closed, true)
assert.equal(polyline.elevation, 3.5)
assert.deepEqual(polyline.bulges, [0.5, 0, 0, 0])
for (let i = 2; i < polyline.points3d.length; i += 3) {
  assert.ok(near(polyline.points3d[i], 3.5), 'LWPOLYLINE 顶点 z 应等于 elevation')
}

const face = find(drawing, 'face3d')
assert.equal(face.raw_type, '3DFACE')
assert.equal(face.points3d.length, 12, '3DFACE 应有 4 个三维顶点')
assert.equal(face.points, undefined, '3DFACE 没有二维 points')

const hatch = find(drawing, 'hatch')
assert.equal(hatch.raw_type, 'HATCH')
assert.equal(hatch.arcApprox, undefined, '纯直线边界不应标 arcApprox')
assert.equal(hatch.loops.length, 2, '外环 + island 都要输出')
for (const ring of hatch.loops) {
  assert.equal(ring.length, 4)
  assert.notDeepEqual(ring[0], ring[ring.length - 1], '环首尾不重复')
  for (const point of ring) assert.equal(point.length, 3, '环上的点应为 [x,y,z]')
  assert.ok(near(ring[0][2], 1.25), '环上 z 应等于 HATCH elevation')
}

// ── 2. 写出再读回 ─────────────────────────────────────────
const written = io.write_dxf(JSON.stringify(drawing))
assert.ok(written instanceof Uint8Array && written.length > 0, '写出应返回非空字节')
const reloaded = JSON.parse(io.read_drawing(written, 'dxf'))

assert.deepEqual(kindsOf(reloaded), kindsOf(drawing), '往返后 kind 与顺序应一致')
assert.equal(reloaded.skipped, 0)
assert.equal(reloaded.insunits, 6, '$INSUNITS 应写回并回读')

assert.deepEqual(find(reloaded, 'line').points3d, line.points3d, 'line 的 Z 应往返保持')
assert.deepEqual(
  find(reloaded, 'face3d').points3d,
  face.points3d,
  '3DFACE 顶点应往返保持',
)

const reloadedPolyline = find(reloaded, 'polyline')
assert.equal(reloadedPolyline.closed, true)
assert.equal(reloadedPolyline.elevation, 3.5)
assert.deepEqual(reloadedPolyline.bulges, polyline.bulges)

const reloadedHatch = find(reloaded, 'hatch')
assert.deepEqual(reloadedHatch.loops, hatch.loops, 'HATCH 边界环应往返保持')

// ── 3. 报告 ───────────────────────────────────────────────
const wasmPath = resolve(modulePath, '..', 'draft_io_bg.wasm')
const wasmSize = statSync(wasmPath).size
console.log('[wasm-smoke] ok')
console.log(`  module: ${modulePath}`)
console.log(`  wasm:   ${(wasmSize / 1024 / 1024).toFixed(2)} MB (${wasmSize} bytes)`)
console.log(
  `  entities: ${drawing.entities.length}，hatch loops: ${hatch.loops.length}，` +
    `3DFACE 顶点: ${face.points3d.length / 3}，insunits: ${drawing.insunits}`,
)
