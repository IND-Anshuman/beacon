#![allow(clippy::expect_used, clippy::unwrap_used)]
//! Blocks throughput at 1 KB, 100 KB and 1 MB: `redact` (default policy),
//! one-shot `validate` and `CompiledSchema::validate` (default options).
//!
//! Inputs: `python benches/make_fixtures.py` (see that file for their shape).

mod common;

use std::hint::black_box;

use beacon_core::json::parse_document;
use beacon_core::redact::{Spec, policy_labels, redact};
use beacon_core::validate_schema::{CompiledSchema, validate};
use common::{SIZES, configure, load};
use criterion::{BenchmarkId, Criterion, criterion_group, criterion_main};

const REPLACEMENT: &str = "[REDACTED:{label}]";

fn redaction(c: &mut Criterion) {
    let spec = Spec { labels: policy_labels("default").expect("policy").to_vec(), custom: &[], terms: &[] };
    let mut g = c.benchmark_group("redact");
    for size in SIZES {
        let text = load(&format!("redact_{size}.txt"));
        assert!(redact(&text, &spec, REPLACEMENT).expect("redact").contains("[REDACTED:"));
        configure(&mut g, size, &text);
        g.bench_with_input(BenchmarkId::from_parameter(size), text.as_str(), |b, t| {
            b.iter(|| redact(black_box(t), &spec, REPLACEMENT))
        });
    }
    g.finish();
}

fn validation(c: &mut Criterion) {
    let schema = parse_document(&load("schema.json")).expect("schema fixture");
    let compiled = CompiledSchema::new(schema.clone()).expect("compile");
    let instances: Vec<(&str, String)> = SIZES.iter().map(|&s| (s, load(&format!("records_{s}.json")))).collect();

    let mut g = c.benchmark_group("validate");
    for (size, text) in &instances {
        let instance = parse_document(text).expect("records fixture");
        assert!(validate(&instance, &schema).expect("validate").is_empty());
        configure(&mut g, size, text);
        g.bench_with_input(BenchmarkId::from_parameter(size), &instance, |b, i| {
            b.iter(|| validate(black_box(i), black_box(&schema)))
        });
    }
    g.finish();

    let mut g = c.benchmark_group("compiled_schema_validate");
    for (size, text) in &instances {
        let instance = parse_document(text).expect("records fixture");
        assert!(compiled.validate(&instance).expect("validate").is_empty());
        configure(&mut g, size, text);
        g.bench_with_input(BenchmarkId::from_parameter(size), &instance, |b, i| {
            b.iter(|| compiled.validate(black_box(i)))
        });
    }
    g.finish();
}

criterion_group!(benches, redaction, validation);
criterion_main!(benches);
