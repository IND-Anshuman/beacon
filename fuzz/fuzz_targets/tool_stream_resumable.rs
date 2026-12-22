//! ToolCallStream (resumable scan): equals the re-parse-everything stream after every chunk, and parse_tool_calls of the whole text for single-format input. See `src/lib.rs`.
#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    beacon_fuzz::check_tool_stream_resumable(data);
});
