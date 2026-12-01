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

// ── 3. P317：块 / 布局 / 视口 / 外部参照 / 编组 / DIMENSION ──
const p317 = {
  layers: ['0', '梁', '标注'],
  entities: [
    {
      kind: 'insert',
      layer: '0',
      blockName: 'GIRDER',
      points: [1000, 2000],
      scale: [2, 3, 1],
      rotation: 0.5,
      attributes: [{ tag: 'NO', value: 'B1' }],
    },
    {
      kind: 'dimension',
      layer: '标注',
      dimType: 'linear',
      points3d: [0, 0, 0, 1000, 0, 0, 0, -200, 0],
      text: '1000',
      measurement: 1000,
      style: 'Standard',
    },
    {
      kind: 'viewport',
      layer: '0',
      layout: 'Sheet2',
      points: [210, 148.5],
      width: 400,
      height: 280,
      viewCenter: [5000, 3000],
      viewHeight: 2800,
      viewportId: 2,
    },
  ],
  blocks: [
    {
      name: 'GIRDER',
      basePoint: [1, 2, 0],
      description: '梁截面',
      entities: [
        { kind: 'line', layer: '梁', points: [0, 0, 100, 0] },
        { kind: 'circle', layer: '0', points: [50, 20, 10] },
      ],
    },
  ],
  layouts: [{ name: 'Sheet2', tabOrder: 2, paperWidth: 420, paperHeight: 297 }],
  xrefs: [{ name: 'XREF_PLAN', path: 'plan.dxf', insertPoint: [0, 0, 0] }],
  groups: [{ name: 'GRP1', description: '测试编组', entities: [0, 1, 2] }],
}
const p317Bytes = io.write_dxf(JSON.stringify(p317))
assert.ok(p317Bytes instanceof Uint8Array && p317Bytes.length > 0, 'P317 写出应返回非空字节')
const p317Back = JSON.parse(io.read_drawing(p317Bytes, 'dxf'))

assert.equal(p317Back.blocks?.length, 1, '块定义应往返')
assert.equal(p317Back.blocks[0].name, 'GIRDER')
assert.equal(p317Back.blocks[0].entities.length, 2, '块定义内部图元应保留')
assert.equal(p317Back.entities.length, 3, '块定义图元不能混进顶层 entities')
assert.equal(
  p317Back.entities.filter((entity) => entity.kind === 'insert').length,
  1,
  'INSERT 应往返',
)
assert.deepEqual(
  p317Back.entities.find((entity) => entity.kind === 'insert').attributes,
  [{ tag: 'NO', value: 'B1' }],
  '块属性应往返',
)
assert.equal(p317Back.entities.find((entity) => entity.kind === 'dimension').dimType, 'linear')
assert.equal(p317Back.entities.find((entity) => entity.kind === 'dimension').text, '1000')
assert.equal(p317Back.layouts?.length, 1, '布局应往返')
assert.equal(p317Back.layouts[0].name, 'Sheet2')
assert.equal(p317Back.layouts[0].paperWidth, 420)
const p317Viewport = p317Back.entities.find((entity) => entity.kind === 'viewport')
assert.equal(p317Viewport.layout, 'Sheet2', '视口应属于 Sheet2')
assert.equal(p317Viewport.viewHeight, 2800)
assert.equal(p317Back.xrefs?.length, 1, '外部参照应往返')
assert.equal(p317Back.xrefs[0].path, 'plan.dxf')
assert.equal(p317Back.groups?.length, 1, '编组应往返')
assert.equal(p317Back.groups[0].name, 'GRP1')
assert.deepEqual(p317Back.groups[0].entities, [0, 1, 2], '编组成员下标应往返')

// 再写一遍再读：契约必须稳定
const p317Again = JSON.parse(io.read_drawing(io.write_dxf(JSON.stringify(p317Back)), 'dxf'))
assert.deepEqual(p317Again.entities, p317Back.entities, 'P317 二次往返的图元应稳定')
assert.deepEqual(p317Again.blocks, p317Back.blocks, 'P317 二次往返的块应稳定')
assert.deepEqual(p317Again.groups, p317Back.groups, 'P317 二次往返的编组应稳定')
assert.deepEqual(p317Again.layouts, p317Back.layouts, 'P317 二次往返的布局应稳定')
assert.deepEqual(p317Again.xrefs, p317Back.xrefs, 'P317 二次往返的参照应稳定')

// 不支持的 kind 必须报错，不能静默丢
let rejected = false
try {
  io.write_dxf(JSON.stringify({ entities: [{ kind: 'spline', layer: '0', points: [] }] }))
} catch {
  rejected = true
}
assert.ok(rejected, '不支持的 kind 必须写出报错')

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
console.log(
  `  P317: blocks=${p317Back.blocks.length}，layouts=${p317Back.layouts.length}，` +
    `xrefs=${p317Back.xrefs.length}，groups=${p317Back.groups.length}`,
)
