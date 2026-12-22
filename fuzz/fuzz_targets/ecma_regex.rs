//! ECMA-262 pattern engine (dialect="2020-12"): no panic. See `src/lib.rs`.
#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| beacon_fuzz::check_ecma_regex(data));
