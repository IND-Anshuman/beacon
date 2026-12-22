//! parse_tool_calls / parse_tool_call: no panic for any input. See `src/lib.rs`.
#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| beacon_fuzz::check_parse_tool_calls(data));
