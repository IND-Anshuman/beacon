// CommonJS entry. Relies on Node >= 20.19 `require(esm)`; the wasm-bindgen glue
// has no top-level await. Call `initSync()` before using any function.
module.exports = require('./index.mjs');
