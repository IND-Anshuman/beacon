//! Shared helpers for the sized benches: fixture loading, the three input
//! sizes and chunking. The fixtures are written by
//! `python benches/make_fixtures.py` (deterministic, not committed).
#![allow(dead_code, clippy::panic)]

use std::path::PathBuf;

use criterion::measurement::WallTime;
use criterion::{BenchmarkGroup, Throughput};

/// Fixture size labels, smallest first: at most 1 KiB, 100 KiB and 1 MiB.
pub const SIZES: [&str; 3] = ["1KB", "100KB", "1MB"];

/// Chunk size for `stream_json`.
pub const JSON_CHUNK: usize = 16;

/// Chunk size for `stream_tool_calls`. `ToolCallStream` re-reads the whole
/// buffer whenever a chunk holds a closing delimiter, so its cost grows with
/// (input / chunk) x input: at 16-byte chunks 100 KB takes about 1.5 s per
/// run and 1 MB would take minutes. With 1 KiB chunks the 1 MB run takes
/// about 6 s (and 100 KB about 50 ms).
pub const TOOL_CALL_CHUNK: usize = 1024;

fn dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../benches/fixtures")
}

/// Reads `benches/fixtures/<name>`.
pub fn load(name: &str) -> String {
    let path = dir().join(name);
    std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("cannot read {}: {e}; run `python benches/make_fixtures.py` first", path.display()))
}

/// Splits `text` into chunks of `size` bytes, each moved forward to the next
/// char boundary (the fixtures are ASCII, so every chunk is exactly `size`).
pub fn chunks(text: &str, size: usize) -> Vec<&str> {
    let mut out = Vec::with_capacity(text.len() / size + 1);
    let mut rest = text;
    while !rest.is_empty() {
        let mut cut = size.min(rest.len());
        while !rest.is_char_boundary(cut) {
            cut += 1;
        }
        let (head, tail) = rest.split_at(cut);
        out.push(head);
        rest = tail;
    }
    out
}

/// Byte throughput for `text`, and the minimum sample count for the 1 MB
/// inputs so a full run stays in minutes.
pub fn configure(g: &mut BenchmarkGroup<'_, WallTime>, size: &str, text: &str) {
    g.throughput(Throughput::Bytes(text.len() as u64));
    g.sample_size(if size == "1MB" { 10 } else { 50 });
}
