#!/usr/bin/env node
/**
 * 将 pkg/（draft_io Node.js CJS）、pkg-geom/（draft_geom Node.js CJS）
 * 以及可选的 pkg-web-io/、pkg-web-geom/（Browser ESM）
 * 组装为可直接发布到 npm 的 @building-in-one/draft-wasm 包目录（dist/npm）。
 */

import { cpSync, existsSync, mkdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs'
import { join, resolve } from 'node:path'
import { fileURLToPath } from 'node:url'

const repoRoot = resolve(fileURLToPath(new URL('.', import.meta.url)), '..')
const args = process.argv.slice(2)

function getFlag(flag) {
  const idx = args.indexOf(flag)
  return idx !== -1 && args[idx + 1] ? args[idx + 1] : undefined
}

function readWorkspaceVersion() {
  const toml = readFileSync(join(repoRoot, 'Cargo.toml'), 'utf8')
  const match = /\[workspace\.package\][\s\S]*?^version\s*=\s*"([^"]+)"/m.exec(toml)
  if (!match) {
    throw new Error('Could not read workspace.package.version from Cargo.toml')
  }
  return match[1]
}

const rawVersion = getFlag('--version') || readWorkspaceVersion()
const version = rawVersion.replace(/^v/, '')

const ioNodeDir = join(repoRoot, 'pkg')
const geomNodeDir = join(repoRoot, 'pkg-geom')
const ioWebDir = join(repoRoot, 'pkg-web-io')
const geomWebDir = join(repoRoot, 'pkg-web-geom')
const outDir = join(repoRoot, 'dist/npm')

if (!existsSync(join(ioNodeDir, 'draft_io.js'))) {
  throw new Error(`Missing draft-io Node.js WASM build at ${ioNodeDir}/draft_io.js`)
}
if (!existsSync(join(geomNodeDir, 'draft_geom.js'))) {
  throw new Error(`Missing draft-geom Node.js WASM build at ${geomNodeDir}/draft_geom.js`)
}

rmSync(outDir, { recursive: true, force: true })
mkdirSync(join(outDir, 'pkg'), { recursive: true })
mkdirSync(join(outDir, 'pkg-geom'), { recursive: true })

for (const file of ['draft_io.js', 'draft_io.d.ts', 'draft_io_bg.wasm', 'draft_io_bg.wasm.d.ts', 'VERSION.json']) {
  const src = join(ioNodeDir, file)
  if (existsSync(src)) cpSync(src, join(outDir, 'pkg', file))
}
for (const file of ['draft_geom.js', 'draft_geom.d.ts', 'draft_geom_bg.wasm', 'draft_geom_bg.wasm.d.ts', 'VERSION.json']) {
  const src = join(geomNodeDir, file)
  if (existsSync(src)) cpSync(src, join(outDir, 'pkg-geom', file))
}

const hasWeb =
  existsSync(join(ioWebDir, 'draft_io.js')) && existsSync(join(geomWebDir, 'draft_geom.js'))
if (hasWeb) {
  mkdirSync(join(outDir, 'web/io'), { recursive: true })
  mkdirSync(join(outDir, 'web/geom'), { recursive: true })
  for (const file of ['draft_io.js', 'draft_io.d.ts', 'draft_io_bg.wasm', 'draft_io_bg.wasm.d.ts']) {
    const src = join(ioWebDir, file)
    if (existsSync(src)) cpSync(src, join(outDir, 'web/io', file))
  }
  for (const file of ['draft_geom.js', 'draft_geom.d.ts', 'draft_geom_bg.wasm', 'draft_geom_bg.wasm.d.ts']) {
    const src = join(geomWebDir, file)
    if (existsSync(src)) cpSync(src, join(outDir, 'web/geom', file))
  }
  writeFileSync(join(outDir, 'web/package.json'), JSON.stringify({ type: 'module' }, null, 2) + '\n')
}

for (const file of ['LICENSE', 'NOTICE', 'README.md']) {
  const src = join(repoRoot, file)
  if (existsSync(src)) cpSync(src, join(outDir, file))
}

const exportsMap = {
  './io': {
    types: './pkg/draft_io.d.ts',
    default: './pkg/draft_io.js',
  },
  './geom': {
    types: './pkg-geom/draft_geom.d.ts',
    default: './pkg-geom/draft_geom.js',
  },
}
if (hasWeb) {
  exportsMap['./io/web'] = {
    types: './web/io/draft_io.d.ts',
    default: './web/io/draft_io.js',
  }
  exportsMap['./geom/web'] = {
    types: './web/geom/draft_geom.d.ts',
    default: './web/geom/draft_geom.js',
  }
}

const pkgJson = {
  name: '@building-in-one/draft-wasm',
  version,
  description: 'Prebuilt WebAssembly 2D DXF/DWG I/O and geometry kernels (draft-rs) for BiO',
  license: 'MIT OR Apache-2.0',
  publishConfig: {
    access: 'public',
  },
  repository: {
    type: 'git',
    url: 'git+https://github.com/zhuoju36/draft-rs.git',
  },
  homepage: 'https://github.com/zhuoju36/draft-rs#readme',
  bugs: {
    url: 'https://github.com/zhuoju36/draft-rs/issues',
  },
  exports: exportsMap,
  files: [
    'pkg',
    'pkg-geom',
    ...(hasWeb ? ['web'] : []),
    'NOTICE',
    'README.md',
  ],
  keywords: ['bio', 'building-in-one', 'dxf', 'dwg', 'cad', '2d-geometry', 'wasm', 'rust'],
}

writeFileSync(join(outDir, 'package.json'), JSON.stringify(pkgJson, null, 2) + '\n')
console.log(`Prepared ${pkgJson.name}@${pkgJson.version} in ${outDir} (web=${hasWeb})`)
