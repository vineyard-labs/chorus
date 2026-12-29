// D-541. One build for local checks, CI and packaging on Windows and Linux.
import { execFileSync } from 'node:child_process'
import { cpSync, mkdtempSync, renameSync, rmSync, statSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { fileURLToPath } from 'node:url'

const root = fileURLToPath(new URL('../', import.meta.url))
const debug = process.argv.includes('--debug')
const profile = debug ? 'debug' : 'wasm'
const target = process.env.CARGO_TARGET_DIR || 'target'
const input = join(target, 'wasm32-unknown-unknown', profile, 'chorus_wasm.wasm')
const pkg = join(root, 'web/src/lib/core/pkg')
const wasm = 'chorus_wasm_bg.wasm'
const options = { cwd: root, stdio: 'inherit' }

// Keep names until Binaryen can group similar functions for gzip.
execFileSync('cargo', [
  'build', '-p', 'chorus-wasm', '--target', 'wasm32-unknown-unknown',
  ...(debug ? [] : ['--profile', profile]),
], { ...options, env: { ...process.env, CARGO_PROFILE_WASM_STRIP: 'none' } })

// Stage the matching JS and types alongside the binary until optimization succeeds.
const stage = mkdtempSync(join(tmpdir(), 'chorus-bindgen-'))
try {
  // Sorting by Rust's mangled names groups more similar bodies in gzip's window.
  // Keep readable names in debug builds, where they survive into the browser.
  execFileSync('wasm-bindgen', [
    input, '--out-dir', stage, '--target', 'web', ...(debug ? [] : ['--no-demangle']),
  ], options)
  if (!debug) {
    const optimized = join(stage, 'optimized.wasm')
    execFileSync(process.execPath, [
      'web/node_modules/binaryen/bin/wasm-opt', join(stage, wasm),
      '--enable-bulk-memory', '--enable-nontrapping-float-to-int', '--enable-sign-ext',
      '--enable-multivalue', '--enable-reference-types',
      // Merging identical callees can make their callers identical on the next pass.
      ...Array(5).fill('--duplicate-function-elimination'), '--remove-unused-module-elements',
      '--reorder-locals', '--reorder-functions-by-name', '--strip-debug', '--strip-producers',
      '-o', optimized,
    ], options)
    renameSync(optimized, join(stage, wasm))
  }
  cpSync(stage, pkg, { recursive: true })
  console.log('wasm:', statSync(join(pkg, wasm)).size, 'bytes')
} finally {
  rmSync(stage, { recursive: true, force: true })
}
