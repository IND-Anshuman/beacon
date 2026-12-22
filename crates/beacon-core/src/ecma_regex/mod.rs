//! ECMA-262 regular expressions for `dialect="2020-12"` JSON Schema patterns.
//!
//! A vendored, trimmed copy of the `regress` crate 0.12.0 (MIT OR Apache-2.0,
//! upstream sha aae35dee1596cc9a9caaad2425b088081c09e5d5) with a deterministic
//! backtrack budget added to the classical backtracking executor. See
//! `README.md` in this directory for the exact list of modifications.
//!
//! The code keeps upstream's style and formatting (`#[rustfmt::skip]` in
//! lib.rs). The lints allowed below are exactly the ones upstream code does not
//! satisfy under beacon's workspace lints. `unsafe_code` stays forbidden:
//! every upstream unsafe fast path was removed.

// Upstream: clippy's manual_range_contains suggestion produces worse codegen.
#![allow(clippy::manual_range_contains)]
// Upstream asserts internal invariants with unwrap/expect/panic! (meant to be
// unreachable); beacon's workspace denies them.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

pub use crate::ecma_regex::api::*;

#[macro_use]
mod util;

mod api;
mod bytesearch;
mod charclasses;
mod classicalbacktrack;
mod codepointset;
mod cursor;
mod emit;
mod exec;
mod indexing;
mod insn;
mod ir;
mod literal;
mod matchers;
mod optimizer;
mod parse;
mod position;
mod scm;
mod startpredicate;
mod types;
mod unicode;
mod unicodetables;

#[cfg(test)]
mod beacon_tests;

