//! Provider streaming tool-call accumulators: recorded event sequences per
//! provider (`tests/fixtures/provider_streams/*.jsonl`, one event per line) and
//! a property test that splitting the arguments into any fragments yields the
//! same completed calls.
#![cfg(feature = "engine")]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use beacon_core::json::parse_document;
use beacon_core::provider_stream::{CompletedCall, Provider, ToolCallAccumulator};
use beacon_core::value::Value;
use proptest::prelude::*;

const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../tests/fixtures/provider_streams");

fn events(name: &str) -> Vec<Value> {
    let path = format!("{FIXTURES}/{name}.jsonl");
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {path}: {e}"));
    text.lines().filter(|l| !l.trim().is_empty()).map(|l| parse_document(l).unwrap()).collect()
}

/// Feeds every event; returns what each push completed, then what finish did.
fn run(provider: &str, events: &[Value]) -> (Vec<Vec<CompletedCall>>, Vec<CompletedCall>, ToolCallAccumulator) {
    let mut acc = ToolCallAccumulator::for_provider(provider).unwrap();
    let steps = events.iter().map(|e| acc.push(e).unwrap()).collect();
    let rest = acc.finish().unwrap();
    (steps, rest, acc)
}

fn json(text: &str) -> Vec<(String, Value)> {
    match parse_document(text).unwrap() {
        Value::Object(entries) => entries,
        other => panic!("not an object: {other:?}"),
    }
}

fn call(id: Option<&str>, name: &str, args: &str, index: usize) -> CompletedCall {
    CompletedCall { id: id.map(str::to_string), name: name.to_string(), arguments: json(args), index }
}

/// Indices of the steps that completed something, with what they completed.
fn completions(steps: &[Vec<CompletedCall>]) -> Vec<(usize, Vec<CompletedCall>)> {
    steps.iter().enumerate().filter(|(_, s)| !s.is_empty()).map(|(i, s)| (i, s.clone())).collect()
}

#[test]
fn openai_chat_completions() {
    let ev = events("openai");
    let (steps, rest, acc) = run("openai", &ev);
    let weather = call(Some("call_7Rk2pQ"), "get_weather", r#"{"location": "Paris, France", "unit": "celsius"}"#, 0);
    let time = call(Some("call_9Qm4tZ"), "get_local_time", r#"{"timezone": "Europe/Paris"}"#, 1);
    // index 0 completes when index 1 starts; index 1 at finish_reason
    assert_eq!(completions(&steps), vec![(6, vec![weather]), (9, vec![time])]);
    assert!(rest.is_empty());
    assert!(acc.partial().iter().all(|p| p.complete));
}

#[test]
fn openai_chat_completions_flush_at_finish() {
    // A stream cut before finish_reason: the last call flushes at finish().
    let ev = events("openai");
    let (steps, rest, _) = run("openai", &ev[..9]);
    assert_eq!(completions(&steps).len(), 1);
    assert_eq!(rest, vec![call(Some("call_9Qm4tZ"), "get_local_time", r#"{"timezone": "Europe/Paris"}"#, 1)]);
}

#[test]
fn openai_responses() {
    let ev = events("openai_responses");
    let (steps, rest, _) = run("openai_responses", &ev);
    let weather = call(Some("call_Xy12Ab"), "get_weather", r#"{"location": "Paris, France"}"#, 0);
    let email = call(
        Some("call_Pq34Cd"),
        "send_email",
        r#"{"to": ["bob@example.com"], "subject": "Trip", "urgent": false, "copies": 2}"#,
        1,
    );
    // each at its .done event; output_item.done does not re-emit
    assert_eq!(completions(&steps), vec![(6, vec![weather]), (11, vec![email])]);
    assert!(rest.is_empty());
}

#[test]
fn openai_responses_without_done_events() {
    // Only output_item.added + deltas: the calls flush at finish().
    let ev: Vec<Value> = events("openai_responses")
        .into_iter()
        .filter(|e| {
            let t = e.get("type").and_then(Value::as_str).unwrap_or("");
            !t.ends_with(".done")
        })
        .collect();
    let (steps, rest, acc) = run("openai_responses", &ev);
    assert!(completions(&steps).is_empty());
    assert_eq!(rest.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(), ["get_weather", "send_email"]);
    assert_eq!(rest[0].arguments, json(r#"{"location": "Paris, France"}"#));
    assert!(acc.partial().iter().all(|p| p.complete));
}

#[test]
fn anthropic_messages() {
    let ev = events("anthropic");
    let mut acc = ToolCallAccumulator::new(Provider::Anthropic);
    let mut steps = Vec::new();
    for (i, e) in ev.iter().enumerate() {
        steps.push(acc.push(e).unwrap());
        if i == 8 {
            // mid-stream: the open call reads as a partial value
            let p = acc.partial();
            assert_eq!(p.len(), 1);
            assert!(!p[0].complete);
            assert_eq!(
                p[0].arguments,
                Value::Object(vec![
                    ("location".into(), Value::Str("San Francisco, CA".into())),
                    ("unit".into(), Value::Str("fah".into())),
                ])
            );
        }
    }
    let weather = call(
        Some("toolu_01T1x1fJ34qAmk2tNTrN7Up6"),
        "get_weather",
        r#"{"location": "San Francisco, CA", "unit": "fahrenheit"}"#,
        1,
    );
    // a tool with no input: no deltas, arguments are the start block's {}
    let time = call(Some("toolu_01Ab2Cd3Ef4Gh5Ij6Kl7Mn8"), "get_local_time", "{}", 2);
    assert_eq!(completions(&steps), vec![(10, vec![weather]), (12, vec![time])]);
    assert!(acc.finish().unwrap().is_empty());
}

#[test]
fn gemini() {
    let ev = events("gemini");
    let (steps, rest, acc) = run("gemini", &ev);
    assert_eq!(
        completions(&steps),
        vec![
            (1, vec![call(None, "get_weather", r#"{"location": "Paris", "unit": "celsius"}"#, 0)]),
            (
                2,
                vec![
                    call(None, "get_weather", r#"{"location": "Tokyo", "unit": "celsius"}"#, 1),
                    call(None, "get_local_time", "{}", 2),
                ]
            ),
        ]
    );
    assert!(rest.is_empty());
    assert_eq!(acc.partial().len(), 3);
}

#[test]
fn invalid_arguments_split_anywhere_give_the_same_error() {
    let text = r#"{"q": "rust", "n": 3,}"#;
    for cut in 1..text.len() {
        let mut acc = ToolCallAccumulator::new(Provider::Anthropic);
        for e in anthropic_events("f", &[&text[..cut], &text[cut..]]) {
            match acc.push(&e) {
                Ok(_) => {}
                Err(err) => {
                    assert_eq!(err.code, "tool_call.invalid_arguments");
                    assert_eq!(err.position.map(|p| p.offset), Some(21), "cut {cut}");
                }
            }
        }
        assert!(acc.finish().unwrap().is_empty());
    }
}

// ------------------------------------------------------------------ fragment invariance

fn s(v: &str) -> Value {
    Value::Str(v.to_string())
}

fn obj(pairs: Vec<(&str, Value)>) -> Value {
    Value::Object(pairs.into_iter().map(|(k, v)| (k.to_string(), v)).collect())
}

fn int(n: usize) -> Value {
    Value::Int(n as i64)
}

fn openai_events(name: &str, frags: &[&str]) -> Vec<Value> {
    let mut out = vec![obj(vec![(
        "choices",
        Value::Array(vec![obj(vec![
            ("index", int(0)),
            (
                "delta",
                obj(vec![(
                    "tool_calls",
                    Value::Array(vec![obj(vec![
                        ("index", int(0)),
                        ("id", s("call_1")),
                        ("type", s("function")),
                        ("function", obj(vec![("name", s(name)), ("arguments", s(""))])),
                    ])]),
                )]),
            ),
            ("finish_reason", Value::Null),
        ])]),
    )])];
    for f in frags {
        out.push(obj(vec![(
            "choices",
            Value::Array(vec![obj(vec![
                ("index", int(0)),
                (
                    "delta",
                    obj(vec![(
                        "tool_calls",
                        Value::Array(vec![obj(vec![("index", int(0)), ("function", obj(vec![("arguments", s(f))]))])]),
                    )]),
                ),
            ])]),
        )]));
    }
    out.push(obj(vec![(
        "choices",
        Value::Array(vec![obj(vec![("index", int(0)), ("delta", obj(vec![])), ("finish_reason", s("tool_calls"))])]),
    )]));
    out
}

fn responses_events(name: &str, frags: &[&str]) -> Vec<Value> {
    let mut out = vec![obj(vec![
        ("type", s("response.output_item.added")),
        ("output_index", int(0)),
        (
            "item",
            obj(vec![
                ("id", s("fc_1")),
                ("type", s("function_call")),
                ("arguments", s("")),
                ("call_id", s("call_1")),
                ("name", s(name)),
            ]),
        ),
    ])];
    for f in frags {
        out.push(obj(vec![
            ("type", s("response.function_call_arguments.delta")),
            ("item_id", s("fc_1")),
            ("output_index", int(0)),
            ("delta", s(f)),
        ]));
    }
    // a done event without the whole string: the accumulated text is used
    out.push(obj(vec![
        ("type", s("response.function_call_arguments.done")),
        ("item_id", s("fc_1")),
        ("output_index", int(0)),
    ]));
    out
}

fn anthropic_events(name: &str, frags: &[&str]) -> Vec<Value> {
    let mut out = vec![obj(vec![
        ("type", s("content_block_start")),
        ("index", int(0)),
        (
            "content_block",
            obj(vec![("type", s("tool_use")), ("id", s("toolu_1")), ("name", s(name)), ("input", obj(vec![]))]),
        ),
    ])];
    for f in frags {
        out.push(obj(vec![
            ("type", s("content_block_delta")),
            ("index", int(0)),
            ("delta", obj(vec![("type", s("input_json_delta")), ("partial_json", s(f))])),
        ]));
    }
    out.push(obj(vec![("type", s("content_block_stop")), ("index", int(0))]));
    out
}

/// All completed calls (every push, then finish), with ids normalized.
fn collect(provider: &str, events: &[Value]) -> Vec<CompletedCall> {
    let mut acc = ToolCallAccumulator::for_provider(provider).unwrap();
    let mut out = Vec::new();
    for e in events {
        out.extend(acc.push(e).unwrap());
    }
    out.extend(acc.finish().unwrap());
    out
}

fn arb_leaf() -> impl Strategy<Value = Value> {
    prop_oneof![
        Just(Value::Null),
        any::<bool>().prop_map(Value::Bool),
        any::<i64>().prop_map(Value::Int),
        any::<String>().prop_map(Value::Str),
        "[a-z\"\\\\{}\\[\\],: é🌍]{0,12}".prop_map(Value::Str),
    ]
}

fn arb_value() -> impl Strategy<Value = Value> {
    arb_leaf().prop_recursive(3, 24, 4, |inner| {
        prop_oneof![
            prop::collection::vec(inner.clone(), 0..4).prop_map(Value::Array),
            prop::collection::btree_map("[a-z]{1,4}", inner, 0..4).prop_map(|m| Value::Object(m.into_iter().collect())),
        ]
    })
}

fn arb_args() -> impl Strategy<Value = Vec<(String, Value)>> {
    prop::collection::btree_map("[a-z_]{1,6}", arb_value(), 0..5).prop_map(|m| m.into_iter().collect())
}

/// Splits `text` at the given cut points (snapped to char boundaries).
fn split<'a>(text: &'a str, cuts: &[usize]) -> Vec<&'a str> {
    let mut points: Vec<usize> = cuts
        .iter()
        .map(|&c| {
            let mut c = c % (text.len() + 1);
            while !text.is_char_boundary(c) {
                c -= 1;
            }
            c
        })
        .collect();
    points.push(0);
    points.push(text.len());
    points.sort_unstable();
    points.dedup();
    points.windows(2).map(|w| &text[w[0]..w[1]]).collect()
}

type BuildEvents = fn(&str, &[&str]) -> Vec<Value>;

proptest! {
    #![proptest_config(ProptestConfig { cases: 256, ..ProptestConfig::default() })]

    #[test]
    fn any_fragment_split_gives_the_same_calls(args in arb_args(), cuts in prop::collection::vec(any::<usize>(), 0..12)) {
        let text = Value::Object(args.clone()).to_json();
        let frags = split(&text, &cuts);
        prop_assert_eq!(frags.concat(), text.clone());
        let builders: [(&str, BuildEvents); 3] =
            [("openai", openai_events), ("openai_responses", responses_events), ("anthropic", anthropic_events)];
        for (provider, build) in builders {
            let whole = collect(provider, &build("lookup", &[&text]));
            let pieces = collect(provider, &build("lookup", &frags));
            prop_assert_eq!(&pieces, &whole, "{} split {:?}", provider, frags);
            prop_assert_eq!(pieces.len(), 1);
            prop_assert_eq!(&pieces[0].arguments, &args);
        }
    }
}
