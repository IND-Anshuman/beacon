#![allow(clippy::expect_used, clippy::unwrap_used)]
//! Schema validation: one-shot `validate` (parses regexes every call) against
//! a `CompiledSchema` built once.

use std::hint::black_box;

use beacon_core::json::parse_document;
use beacon_core::validate_schema::{CompiledSchema, validate};
use criterion::{Criterion, criterion_group, criterion_main};

const SCHEMA: &str = r#"{
  "type": "object",
  "properties": {
    "id": {"type": "integer", "minimum": 1},
    "name": {"type": "string", "minLength": 1, "maxLength": 40},
    "email": {"type": "string", "pattern": "^[^@\\s]+@[^@\\s]+\\.[a-z]{2,}$"},
    "code": {"type": "string", "pattern": "^[A-Z]{3}-[0-9]{4}$"},
    "active": {"type": "boolean"},
    "score": {"type": "number", "minimum": 0, "maximum": 100},
    "tags": {"type": "array", "items": {"type": "string"}, "maxItems": 8},
    "role": {"enum": ["admin", "user", "guest"]},
    "note": {"type": ["string", "null"]},
    "address": {
      "type": "object",
      "properties": {"city": {"type": "string"}, "zip": {"type": "string"}},
      "required": ["city"]
    }
  },
  "required": ["id", "name", "email"]
}"#;

const INSTANCE: &str = r#"{
  "id": 7, "name": "Ada Lovelace", "email": "ada@example.com", "code": "ABC-1234",
  "active": true, "score": 91.5, "tags": ["x", "y"], "role": "admin", "note": null,
  "address": {"city": "London", "zip": "N1"}
}"#;

fn bench(c: &mut Criterion) {
    let schema = parse_document(SCHEMA).expect("schema");
    let instance = parse_document(INSTANCE).expect("instance");
    let compiled = CompiledSchema::new(schema.clone()).expect("compile");
    assert!(compiled.validate(&instance).expect("validate").is_empty());

    let mut g = c.benchmark_group("compiled");
    g.bench_function("validate", |b| b.iter(|| compiled.validate(black_box(&instance))));
    g.finish();
    let mut g = c.benchmark_group("oneshot");
    g.bench_function("validate", |b| b.iter(|| validate(black_box(&instance), black_box(&schema))));
    g.finish();
}

criterion_group!(benches, bench);
criterion_main!(benches);
