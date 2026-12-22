//! beacon-core: deterministic, tested building blocks for AI pipelines.
//!
//! Every block in this crate is pure: the same input produces byte-identical
//! output on every machine, forever. There is no clock, RNG, locale, env,
//! network, or model call anywhere in the core. Error `code`s and messages are
//! part of the public contract and are stable across releases.
//!
//! Language bindings (the PyO3 extension `beacon._beacon_native`, the wasm
//! playground bridge, and the npm package) are thin wrappers over these
//! modules and add no behaviour of their own.

/// The Unicode version of the bundled normalization tables, as
/// `(major, minor, patch)`. Exposed so bindings report the same version that
/// the `normalize` block's tables were built against.
#[cfg(feature = "blocks")]
pub fn unicode_version() -> (u8, u8, u8) {
    unicode_normalization::UNICODE_VERSION
}

#[cfg(feature = "blocks")]
pub mod citations;
// Vendored code keeps upstream formatting so it diffs cleanly against regress.
#[cfg(feature = "ecma-regex")]
#[rustfmt::skip]
mod ecma_regex;
pub mod error;
#[cfg(feature = "engine")]
pub mod extract_json;
#[cfg(feature = "blocks")]
pub mod hash;
#[cfg(feature = "blocks")]
pub mod injection;
pub mod json;
#[cfg(feature = "blocks")]
pub mod normalize;
#[cfg(feature = "engine")]
pub mod parse_tool_call;
#[cfg(feature = "engine")]
pub mod partial;
#[cfg(feature = "engine")]
pub mod provider_stream;
#[cfg(feature = "blocks")]
pub mod redact;
#[cfg(feature = "engine")]
pub mod repair;
#[cfg(feature = "blocks")]
pub mod retry;
#[cfg(feature = "blocks")]
mod schema_formats;
#[cfg(any(feature = "engine", feature = "blocks"))]
pub mod stream;
#[cfg(feature = "blocks")]
pub mod template;
#[cfg(feature = "blocks")]
pub mod validate_schema;
pub mod value;
