#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]
//! Engine throughput at 1 KB, 100 KB and 1 MB: `extract_json`, `repair_json`,
//! `parse_partial`, `parse_tool_calls`, `stream_json` (fed in 16-byte chunks)
//! and `stream_tool_calls` (1 KiB chunks; see `common::TOOL_CALL_CHUNK`).
//! Default options only.
//!
//! Inputs: `python benches/make_fixtures.py` (see that file for their shape).

mod common;

use std::hint::black_box;

use beacon_core::extract_json::{Kind, Select, extract_required};
use beacon_core::parse_tool_call::parse_all;
use beacon_core::partial::parse_partial;
use beacon_core::repair::repair;
use beacon_core::stream::{JsonStream, ToolCallStream};
use beacon_core::value::Value;
use common::{JSON_CHUNK, SIZES, TOOL_CALL_CHUNK, chunks, configure, load};
use criterion::{BenchmarkId, Criterion, criterion_group, criterion_main};

fn extract_json(c: &mut Criterion) {
    let mut g = c.benchmark_group("extract_json");
    for size in SIZES {
        let text = load(&format!("extract_{size}.txt"));
        let e = extract_required(&text, Select::First, Kind::Auto).expect("fixture has JSON");
        assert!(matches!(e.value, Value::Object(_)));
        configure(&mut g, size, &text);
        g.bench_with_input(BenchmarkId::from_parameter(size), text.as_str(), |b, t| {
            b.iter(|| extract_required(black_box(t), Select::First, Kind::Auto))
        });
    }
    g.finish();
}

fn repair_json(c: &mut Criterion) {
    let mut g = c.benchmark_group("repair_json");
    for size in SIZES {
        let text = load(&format!("repair_{size}.txt"));
        let r = repair(&text).expect("fixture repairs");
        assert!(!r.repairs.is_empty() && !r.incomplete);
        configure(&mut g, size, &text);
        g.bench_with_input(BenchmarkId::from_parameter(size), text.as_str(), |b, t| b.iter(|| repair(black_box(t))));
    }
    g.finish();
}

fn partial(c: &mut Criterion) {
    let mut g = c.benchmark_group("parse_partial");
    for size in SIZES {
        let text = load(&format!("partial_{size}.txt"));
        let p = parse_partial(&text);
        assert!(!p.complete && matches!(p.value, Value::Array(_)));
        configure(&mut g, size, &text);
        g.bench_with_input(BenchmarkId::from_parameter(size), text.as_str(), |b, t| {
            b.iter(|| parse_partial(black_box(t)))
        });
    }
    g.finish();
}

fn tool_calls(c: &mut Criterion) {
    let mut g = c.benchmark_group("parse_tool_calls");
    for size in SIZES {
        let text = load(&format!("tool_calls_{size}.txt"));
        assert!(!parse_all(&text).expect("fixture has calls").is_empty());
        configure(&mut g, size, &text);
        g.bench_with_input(BenchmarkId::from_parameter(size), text.as_str(), |b, t| b.iter(|| parse_all(black_box(t))));
    }
    g.finish();
}

/// Feeds every chunk and closes; returns the number of committed items.
fn run_json_stream(chunks: &[&str]) -> usize {
    let mut s = JsonStream::new();
    let mut n = 0;
    for c in chunks {
        n += s.feed(c).expect("open stream").committed.len();
    }
    n + s.close().committed.len()
}

fn stream_json(c: &mut Criterion) {
    let mut g = c.benchmark_group("stream_json");
    for size in SIZES {
        let text = load(&format!("records_{size}.json"));
        let Value::Array(items) = parse_partial(&text).value else { panic!("records fixture is an array") };
        let parts = chunks(&text, JSON_CHUNK);
        assert_eq!(run_json_stream(&parts), items.len());
        configure(&mut g, size, &text);
        g.bench_with_input(BenchmarkId::from_parameter(size), &parts, |b, p| b.iter(|| run_json_stream(black_box(p))));
    }
    g.finish();
}

/// Feeds every chunk and closes; returns the number of emitted calls.
fn run_tool_call_stream(chunks: &[&str]) -> usize {
    let mut s = ToolCallStream::new();
    let mut n = 0;
    for c in chunks {
        n += s.feed(c).expect("open stream").len();
    }
    n + s.close().len()
}

fn stream_tool_calls(c: &mut Criterion) {
    let mut g = c.benchmark_group("stream_tool_calls");
    for size in SIZES {
        let text = load(&format!("tool_calls_{size}.txt"));
        let parts = chunks(&text, TOOL_CALL_CHUNK);
        assert_eq!(run_tool_call_stream(&parts), parse_all(&text).expect("fixture has calls").len());
        configure(&mut g, size, &text);
        g.bench_with_input(BenchmarkId::from_parameter(size), &parts, |b, p| {
            b.iter(|| run_tool_call_stream(black_box(p)))
        });
    }
    g.finish();
}

criterion_group!(benches, extract_json, repair_json, partial, tool_calls, stream_json, stream_tool_calls);
criterion_main!(benches);
