//! JsonStream under a random chunking agrees with parse_partial (per update and at close). See `src/lib.rs`.
#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| beacon_fuzz::check_stream_json(data));
