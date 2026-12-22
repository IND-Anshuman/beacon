//! ToolCallStream: no panic for any input; single-format text emits exactly parse_tool_calls of the whole text. See `src/lib.rs`.
#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    beacon_fuzz::check_stream_tool_calls(data);
});
