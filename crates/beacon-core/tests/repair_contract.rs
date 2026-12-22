//! Safe-repair contract (see the `repair` rustdoc): valid JSON is untouched,
//! repair is idempotent and deterministic, every change is listed, and the work
//! is linear in the input size.
#![cfg(feature = "engine")]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use beacon_core::json::{parse_document, parse_value_at};
use beacon_core::repair::{Repaired, repair};
use beacon_core::value::Value;
use proptest::prelude::*;
use std::time::Instant;

fn arb_json() -> impl Strategy<Value = serde_json::Value> {
    let leaf = prop_oneof![
        Just(serde_json::Value::Null),
        any::<bool>().prop_map(serde_json::Value::Bool),
        any::<i64>().prop_map(|i| serde_json::Value::Number(i.into())),
        any::<u64>().prop_map(|i| serde_json::Value::Number(i.into())),
        any::<f64>().prop_filter_map("finite", |f| serde_json::Number::from_f64(f).map(serde_json::Value::Number)),
        any::<String>().prop_map(serde_json::Value::String),
    ];
    leaf.prop_recursive(5, 64, 6, |inner| {
        prop_oneof![
            prop::collection::vec(inner.clone(), 0..6).prop_map(serde_json::Value::Array),
            prop::collection::vec((any::<String>(), inner), 0..6)
                .prop_map(|kv| serde_json::Value::Object(kv.into_iter().collect())),
        ]
    })
}

/// The repaired text, as defined by the contract.
fn text_of(r: &Repaired) -> String {
    r.value.to_json()
}

fn check_idempotent(input: &str) {
    let Ok(first) = repair(input) else { return };
    let text = text_of(&first);
    let second = repair(&text).unwrap_or_else(|e| panic!("repaired text {text:?} (from {input:?}) fails: {e:?}"));
    assert!(second.repairs.is_empty(), "second pass of {input:?} reported {:?}", second.repairs);
    assert!(!second.incomplete, "second pass of {input:?} is incomplete");
    assert_eq!(text_of(&second), text, "not idempotent for {input:?}");
    assert_eq!(second.value, first.value);
}

fn check_deterministic(input: &str) {
    assert_eq!(repair(input), repair(input));
}

/// Contract (d), checkable form: if nothing was reported, the first value of
/// the input is strict JSON and equals the result.
fn check_listed(input: &str) {
    let Ok(r) = repair(input) else { return };
    if r.repairs.is_empty() {
        assert!(!r.incomplete, "incomplete without a repair for {input:?}");
        let start = input.len() - input.trim_start_matches([' ', '\t', '\n', '\r']).len();
        let (strict, _) = parse_value_at(input, start)
            .unwrap_or_else(|e| panic!("unreported change: {input:?} is not strict JSON ({e:?})"));
        assert_eq!(strict, r.value, "unreported change in {input:?}");
    }
}

fn mangle(text: &str, ops: &[(usize, u8, usize)]) -> String {
    const INSERTS: [&str; 12] = [",", ":", "\\", "'", "/", ".", " ", "\"", "\\u", "//", "/*", "\u{201C}"];
    let mut chars: Vec<char> = text.chars().collect();
    for &(at, op, pick) in ops {
        if chars.is_empty() {
            break;
        }
        let i = at % chars.len();
        match op % 3 {
            0 => {
                chars.remove(i);
            }
            1 => {
                let ins: Vec<char> = INSERTS[pick % INSERTS.len()].chars().collect();
                chars.splice(i..i, ins);
            }
            _ => chars.truncate(i),
        }
    }
    chars.into_iter().collect()
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 512, ..ProptestConfig::default() })]

    // (a) valid JSON in: equal value out, no repairs.
    #[test]
    fn valid_json_is_untouched(v in arb_json(), pretty in any::<bool>()) {
        let text = if pretty { serde_json::to_string_pretty(&v) } else { serde_json::to_string(&v) }.unwrap();
        let want = parse_document(&text).unwrap();
        let got = repair(&text).unwrap();
        prop_assert!(got.repairs.is_empty(), "{:?}", got.repairs);
        prop_assert!(!got.incomplete);
        prop_assert_eq!(&got.value, &want);
        prop_assert_eq!(got.value.to_json(), want.to_json());
    }

    // (b) idempotent, on arbitrary text.
    #[test]
    fn idempotent_on_arbitrary_strings(s in any::<String>()) {
        check_idempotent(&s);
        check_listed(&s);
    }

    // (b), (c), (d) on prefixes and mangled copies of valid JSON.
    #[test]
    fn idempotent_on_truncated_and_mangled_json(
        v in arb_json(),
        pretty in any::<bool>(),
        ops in prop::collection::vec((any::<usize>(), any::<u8>(), any::<usize>()), 0..4),
    ) {
        let text = if pretty { serde_json::to_string_pretty(&v) } else { serde_json::to_string(&v) }.unwrap();
        let mangled = mangle(&text, &ops);
        check_idempotent(&mangled);
        check_deterministic(&mangled);
        check_listed(&mangled);
    }
}

#[test]
fn near_json_cases_hold_the_contract() {
    for s in [
        "{a: 1, 'b': [True, None, NaN,], // c\n}",
        "[1 2 3]",
        r#"{"a" 1 "b" 2}"#,
        r#"["\q", "\u12", "\ud800\u0041", "\udc00"]"#,
        "[1., -2.e3, 007]",
        "{\"a\": 1, \"a\": 2",
        "\u{FEFF}[1,",
        "{\"k\": \"tab\there\"",
        "[1e400]",
        "-",
    ] {
        check_idempotent(s);
        check_deterministic(s);
        check_listed(s);
    }
}

#[test]
fn deep_nesting_holds_the_contract() {
    let s = "[".repeat(600);
    check_idempotent(&s);
    check_listed(&s);
}

/// Linear-time regression: this input used to take ~17 s per MB.
#[test]
fn repair_is_linear_in_input_size() {
    // Many objects, each with an unquoted key, a trailing comma and a
    // multi-byte character, so offsets must be tracked across code points.
    let mut many = String::from("[");
    let mut i = 0;
    while many.len() < 1_000_000 {
        many.push_str(&format!("{{k{i}: \"é\",}},"));
        i += 1;
    }
    many.push(']');

    // One huge object with distinct unquoted keys (duplicate-key bookkeeping).
    let mut wide = String::from("{");
    let mut j = 0;
    while wide.len() < 1_000_000 {
        wide.push_str(&format!("key{j}: {j}, "));
        j += 1;
    }
    wide.push('}');

    let start = Instant::now();
    let a = repair(&many).unwrap();
    let b = repair(&wide).unwrap();
    let elapsed = start.elapsed();

    // Per object: an unquoted key and a trailing comma; plus the comma before `]`.
    assert_eq!(a.repairs.len(), 2 * i + 1);
    assert_eq!(b.repairs.iter().filter(|r| r.kind == "unquoted_keys").count(), j);
    assert!(matches!(&a.value, Value::Array(items) if items.len() == i));
    assert!(elapsed.as_secs_f64() < 2.0, "repairing ~2 MB took {elapsed:?}; repair() is no longer linear");
}
