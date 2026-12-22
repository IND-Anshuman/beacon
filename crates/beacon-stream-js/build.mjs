// Builds the slim npm package: compiles beacon-stream-js to wasm32, runs
// wasm-bindgen into pkg/ (next to the hand-written facade), then shrinks the
// wasm with `wasm-opt -Oz` when binaryen is installed. Requires the wasm32
// target and wasm-bindgen on PATH (or set WASM_BINDGEN to its path); its version
// must match the `wasm-bindgen` crate version in Cargo.toml.
import { execFileSync, spawnSync } from 'node:child_process';
import { rmSync, statSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';

const crate = dirname(fileURLToPath(import.meta.url));
const wasmBindgen = process.env.WASM_BINDGEN || 'wasm-bindgen';
const pkg = join(crate, 'pkg');

execFileSync('cargo', ['build', '--release', '--target', 'wasm32-unknown-unknown'], { cwd: crate, stdio: 'inherit' });

const wasm = join(crate, 'target', 'wasm32-unknown-unknown', 'release', 'beacon_stream_js.wasm');
execFileSync(
  wasmBindgen,
  ['--target', 'web', '--out-dir', pkg, '--out-name', 'beacon_stream', wasm],
  { cwd: crate, stdio: 'inherit' },
);

// wasm-bindgen drops a `.gitignore` of `*` in the out-dir, which would also hide
// the hand-written package files. Remove it; ignoring is handled by
// crates/beacon-stream-js/.gitignore instead.
rmSync(join(pkg, '.gitignore'), { force: true });

const out = join(pkg, 'beacon_stream_bg.wasm');
const before = statSync(out).size;
const probe = spawnSync('wasm-opt', ['--version'], { stdio: 'ignore' });
if (probe.error || probe.status !== 0) {
  console.log('notice: wasm-opt not found on PATH; skipping -Oz (install binaryen for the release-size build)');
} else {
  execFileSync('wasm-opt', ['-Oz', '--enable-bulk-memory', '--enable-nontrapping-float-to-int', '--enable-sign-ext', '--enable-mutable-globals', '-o', out, out], { stdio: 'inherit' });
  console.log(`wasm-opt -Oz: ${before} -> ${statSync(out).size} bytes`);
}

console.log('built pkg/');
