//! Invariant checks for the beacon-core fuzz targets in `fuzz_targets/`.
//!
//! Every `check_*` function takes the raw fuzzer input. It panics (a crash
//! that libFuzzer reports) only when beacon-core panics itself or breaks a
//! documented property:
//!
//! * no panic for any input, in every target;
//! * `stream_json`: for a random chunking, every update agrees with
//!   `parse_partial` of the text so far, the closed stream agrees with
//!   `parse_partial` of the whole text, and the committed items are that
//!   value's items;
//! * `stream_tool_calls`: for text in one tool-call format that parses
//!   cleanly, any chunking emits exactly `parse_tool_calls` of the whole text;
//! * `tool_stream_resumable`: for any text and chunking, `ToolCallStream`
//!   emits the same calls after every chunk as the re-parse-everything stream,
//!   and for single-format text exactly `parse_tool_calls` of the whole text,
//!   also one character at a time;
//! * `repair`: `repair_json(valid_json)` reports zero repairs and an equal
//!   value. This is the 2.2 safe-repair property, run as a smoke check only:
//!   a failure is logged to stderr and never crashes (not fixed in 2.1).
//!
//! The streaming targets use the first 8 input bytes to seed the chunking, so
//! libFuzzer mutates the chunk boundaries along with the text.

use std::sync::atomic::{AtomicUsize, Ordering};

use beacon_core::extract_json::{Kind, Select, extract};
use beacon_core::json::{parse_document, parse_value_at};
use beacon_core::parse_tool_call::{ToolCall, parse_all, parse_one};
use beacon_core::partial::parse_partial;
use beacon_core::repair::repair;
use beacon_core::stream::{Committed, JsonStream, ToolCallStream};
use beacon_core::validate_schema::{CompiledSchema, Dialect, Options, validate, validate_with};
use beacon_core::value::Value;

// ------------------------------------------------------------------ input

/// The input as text (invalid UTF-8 replaced).
fn text(data: &[u8]) -> String {
    String::from_utf8_lossy(data).into_owned()
}

/// The first 8 bytes seed the chunking; the rest is the text.
fn seeded(data: &[u8]) -> (u64, String) {
    let n = data.len().min(8);
    let mut seed = [0u8; 8];
    seed[..n].copy_from_slice(&data[..n]);
    (u64::from_le_bytes(seed), text(&data[n..]))
}

/// xorshift64: deterministic chunk sizes from a seed.
struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        Rng(seed | 1) // the state must be non-zero
    }

    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % n as u64) as usize
    }
}

/// Splits `text` into chunks of 1 to 16 bytes, each moved forward to the next
/// char boundary.
pub fn chunk(text: &str, seed: u64) -> Vec<&str> {
    let mut rng = Rng::new(seed);
    let mut out = Vec::new();
    let mut rest = text;
    while !rest.is_empty() {
        let mut cut = (1 + rng.below(16)).min(rest.len());
        while !rest.is_char_boundary(cut) {
            cut += 1;
        }
        let (head, tail) = rest.split_at(cut);
        out.push(head);
        rest = tail;
    }
    out
}

// ------------------------------------------------------------------ batch targets

pub fn check_json(data: &[u8]) {
    let t = text(data);
    let _ = parse_document(&t);
    if let Some(i) = t.find(['{', '[']) {
        let _ = parse_value_at(&t, i);
    }
}

pub fn check_partial(data: &[u8]) {
    let _ = parse_partial(&text(data));
}

pub fn check_extract_json(data: &[u8]) {
    let t = text(data);
    for select in [Select::First, Select::Last, Select::Largest, Select::Only] {
        for kind in [Kind::Auto, Kind::Any, Kind::Object, Kind::Array] {
            let _ = extract(&t, select, kind);
        }
    }
}

pub fn check_parse_tool_calls(data: &[u8]) {
    let t = text(data);
    let _ = parse_all(&t);
    let _ = parse_one(&t);
}

/// `<schema>\n<instance>`, each read with `parse_partial` so any bytes give a
/// value. The compiled and one-shot paths must agree.
pub fn check_validate_schema(data: &[u8]) {
    let t = text(data);
    let (schema, instance) = t.split_once('\n').unwrap_or((&t, ""));
    let schema = parse_partial(schema).value;
    let instance = parse_partial(instance).value;
    let one_shot = validate(&instance, &schema);
    match CompiledSchema::new(schema) {
        Ok(compiled) => assert_eq!(compiled.validate(&instance), one_shot, "compiled vs one-shot validate"),
        Err(e) => assert_eq!(Err(e), one_shot, "compile error vs one-shot validate"),
    }
}

/// `<pattern>\n<instance>`: the instance string is validated against
/// `{"pattern": <pattern>}` under `dialect="2020-12"`, which runs the vendored
/// ECMA-262 engine. Invalid patterns, over-long patterns and
/// `schema.pattern_limit` are errors, which are fine; only a panic (or a hang,
/// which libFuzzer reports as a timeout) is a finding.
pub fn check_ecma_regex(data: &[u8]) {
    let t = text(data);
    let (pattern, instance) = t.split_once('\n').unwrap_or((&t, ""));
    let schema = Value::Object(vec![("pattern".to_string(), Value::Str(pattern.to_string()))]);
    let options = Options { dialect: Dialect::Draft2020_12, assert_formats: false };
    let _ = validate_with(&Value::Str(instance.to_string()), &schema, options);
}
// ------------------------------------------------------------------ repair

/// How many safe-repair smoke failures to print per process (libFuzzer runs
/// millions of inputs; the first few are enough to file a 2.2 issue).
const SMOKE_LOG_LIMIT: usize = 20;
static SMOKE_FAILURES: AtomicUsize = AtomicUsize::new(0);

/// Total safe-repair smoke failures seen by this process.
pub fn safe_repair_failures() -> usize {
    SMOKE_FAILURES.load(Ordering::Relaxed)
}

/// The 2.2 safe-repair property on `valid` (strict JSON parsing to `want`):
/// zero repairs and an equal value. Logged, never asserted, in 2.1.
fn safe_repair_smoke(valid: &str, want: &Value) {
    let got = repair(valid);
    let ok = matches!(&got, Ok(r) if r.repairs.is_empty() && r.value == *want);
    if !ok && SMOKE_FAILURES.fetch_add(1, Ordering::Relaxed) < SMOKE_LOG_LIMIT {
        eprintln!(
            "safe-repair smoke (2.2 property; logged, not fixed in 2.1): repair_json({valid:?}) = {got:?}; \
             want zero repairs and value {want:?}"
        );
    }
}

pub fn check_repair(data: &[u8]) {
    let t = text(data);
    let _ = repair(&t);
    if let Ok(want) = parse_document(&t) {
        safe_repair_smoke(&t, &want);
    }
    // Random bytes are rarely valid JSON: also try the canonical JSON of
    // whatever value the text starts with.
    let valid = parse_partial(&t).value.to_json();
    if let Ok(want) = parse_document(&valid) {
        safe_repair_smoke(&valid, &want);
    }
}

/// The 2.2 repair contract on arbitrary input: the repaired text repairs to
/// itself with no repairs (idempotent), the result is deterministic, and an
/// input that reported no repairs has a strict-JSON first value equal to the
/// result (every change is listed).
pub fn check_repair_contract(data: &[u8]) {
    let t = text(data);
    let Ok(first) = repair(&t) else { return };
    assert!(repair(&t) == Ok(first.clone()), "repair is not deterministic for {t:?}");
    let fixed = first.value.to_json();
    match repair(&fixed) {
        Ok(second) => {
            assert!(second.repairs.is_empty(), "second pass of {t:?} reported {:?}", second.repairs);
            assert!(!second.incomplete, "second pass of {t:?} is incomplete");
            assert_eq!(second.value.to_json(), fixed, "not idempotent for {t:?}");
        }
        Err(e) => panic!("repaired text {fixed:?} (from {t:?}) does not repair: {e:?}"),
    }
    if first.repairs.is_empty() {
        assert!(!first.incomplete, "incomplete without a repair for {t:?}");
        let start = t.len() - t.trim_start_matches([' ', '\t', '\n', '\r']).len();
        match parse_value_at(&t, start) {
            Ok((strict, _)) => assert_eq!(strict, first.value, "unreported change in {t:?}"),
            Err(e) => panic!("unreported change: {t:?} is not strict JSON ({e:?})"),
        }
    }
}
// ------------------------------------------------------------------ stream_json

fn item_keys(items: &[Committed]) -> Vec<Option<&str>> {
    items
        .iter()
        .map(|c| match c {
            Committed::Member(k, _) => Some(k.as_str()),
            Committed::Item(_) => None,
        })
        .collect()
}

pub fn check_stream_json(data: &[u8]) {
    let (seed, t) = seeded(data);
    let mut s = JsonStream::new();
    let mut fed = 0;
    let mut committed = Vec::new();
    for c in chunk(&t, seed) {
        let u = s.feed(c);
        assert!(u.is_ok(), "feed on an open stream failed: {u:?}");
        let Ok(u) = u else { return };
        fed += c.len();
        let want = parse_partial(&t[..fed]);
        assert_eq!((u.complete, u.consumed), (want.complete, want.consumed), "update after {fed} bytes");
        assert_eq!(s.value_at(u.buffered), want.value, "value after {fed} bytes");
        committed.extend(u.committed);
    }
    let u = s.close();
    let whole = parse_partial(&t);
    assert_eq!((u.complete, u.consumed), (whole.complete, whole.consumed), "close");
    assert_eq!(s.value_at(u.buffered), whole.value, "value at close");
    committed.extend(u.committed);
    match whole.value {
        Value::Array(items) => {
            assert_eq!(committed, items.into_iter().map(Committed::Item).collect::<Vec<_>>(), "array items");
        }
        // Keys only: a member whose key repeats later commits with its value
        // as of the next member's start (the documented exception).
        Value::Object(entries) => {
            let want: Vec<Option<&str>> = entries.iter().map(|(k, _)| Some(k.as_str())).collect();
            assert_eq!(item_keys(&committed), want, "object members");
        }
        scalar if whole.complete => assert_eq!(committed, vec![Committed::Item(scalar)], "scalar"),
        _ => assert!(committed.is_empty(), "an incomplete scalar commits nothing"),
    }
    assert!(s.close().committed.is_empty(), "close is idempotent");
    assert!(s.feed("x").is_err(), "feed after close errors");
}

// ------------------------------------------------------------------ stream_tool_calls

/// Reads structure choices from the input bytes (0 once exhausted).
struct Choices<'a> {
    data: &'a [u8],
    pos: usize,
}

impl Choices<'_> {
    fn pick<'s>(&mut self, items: &[&'s str]) -> &'s str {
        let b = self.data.get(self.pos).copied().unwrap_or(0);
        self.pos += 1;
        items[usize::from(b) % items.len()]
    }

    fn below(&mut self, n: u8) -> usize {
        let b = self.data.get(self.pos).copied().unwrap_or(0);
        self.pos += 1;
        usize::from(b % n)
    }
}

const FORMATS: [&str; 13] = [
    "hermes",
    "bracket",
    "bracket_kv",
    "mistral",
    "llama",
    "xml_invoke",
    "json",
    "python",
    "harmony",
    "deepseek",
    "kimi",
    "glm",
    "qwen_xml",
];
const NAMES: [&str; 5] = ["search", "get_weather", "lookup.order", "send_email", "f"];
const KEYS: [&str; 5] = ["query", "limit", "units", "x", "tags"];
const WORDS: [&str; 8] = ["let", "me", "check", "that", "then", "call", "ok", "the"];
const JSON_VALUES: [&str; 10] = ["1", "-2", "3.5", "true", "false", "null", "\"abc\"", "\"\"", "[1, 2]", "{\"k\": 1}"];
const PY_VALUES: [&str; 10] = ["1", "-2", "3.5", "True", "False", "None", "\"abc\"", "'abc'", "[1, 2]", "{\"k\": 1}"];
const XML_VALUES: [&str; 6] = ["1", "abc", "hello world", "true", "[1, 2]", "{\"k\": 1}"];

/// A tool-call text in a single format, built from the input bytes: prose
/// words, then 1 to 4 calls, each with up to 3 distinct arguments.
pub fn single_format_text(data: &[u8]) -> String {
    let mut ch = Choices { data, pos: 0 };
    let format = ch.pick(&FORMATS);
    let calls = 1 + ch.below(4);
    let mut out = String::new();
    let mut mistral = Vec::new();
    for _ in 0..calls {
        for _ in 0..ch.below(4) {
            out.push_str(ch.pick(&WORDS));
            out.push(' ');
        }
        if format != "mistral" {
            out.push('\n');
        }
        let name = ch.pick(&NAMES);
        let first = ch.below(KEYS.len() as u8);
        let keys: Vec<&str> = (0..ch.below(4)).map(|i| KEYS[(first + i) % KEYS.len()]).collect();
        let values = match format {
            "python" => &PY_VALUES[..],
            "xml_invoke" | "glm" | "qwen_xml" => &XML_VALUES[..],
            _ => &JSON_VALUES[..],
        };
        let args: Vec<(&str, &str)> = keys.iter().map(|&k| (k, ch.pick(values))).collect();
        let json_args = args.iter().map(|(k, v)| format!("\"{k}\": {v}")).collect::<Vec<_>>().join(", ");
        let call = |args_key: &str| format!("{{\"name\": \"{name}\", \"{args_key}\": {{{json_args}}}}}");
        match format {
            "hermes" => out.push_str(&format!("<tool_call>{}</tool_call>", call("arguments"))),
            "bracket" => out.push_str(&format!("[TOOL_CALL]{}[/TOOL_CALL]", call("arguments"))),
            "bracket_kv" => out.push_str(&format!("[TOOL_CALL]name={name};args={{{json_args}}}[/TOOL_CALL]")),
            "mistral" => mistral.push(call("arguments")),
            "llama" => out.push_str(&format!("<|python_tag|>{}<|eom_id|>", call("parameters"))),
            "xml_invoke" => {
                out.push_str(&format!("<invoke name=\"{name}\">"));
                for (k, v) in &args {
                    out.push_str(&format!("<parameter name=\"{k}\">{v}</parameter>"));
                }
                out.push_str("</invoke>");
            }
            "json" => out.push_str(&call("arguments")),
            "harmony" => out.push_str(&format!(
                "<|channel|>commentary to=functions.{name} <|constrain|>json<|message|>{{{json_args}}}<|call|>"
            )),
            "deepseek" => {
                out.push_str(&format!("<｜tool▁call▁begin｜>{name}<｜tool▁sep｜>{{{json_args}}}<｜tool▁call▁end｜>"));
            }
            "kimi" => out.push_str(&format!(
                "<|tool_call_begin|>functions.{name}:0<|tool_call_argument_begin|>{{{json_args}}}<|tool_call_end|>"
            )),
            "glm" => {
                out.push_str(&format!("<tool_call>{name}"));
                for (k, v) in &args {
                    out.push_str(&format!("\n<arg_key>{k}</arg_key>\n<arg_value>{v}</arg_value>"));
                }
                out.push_str("\n</tool_call>");
            }
            "qwen_xml" => {
                out.push_str(&format!("<tool_call>\n<function={name}>\n"));
                for (k, v) in &args {
                    out.push_str(&format!("<parameter={k}>\n{v}\n</parameter>\n"));
                }
                out.push_str("</function>\n</tool_call>");
            }
            _ => {
                let py_args = args.iter().map(|(k, v)| format!("{k}={v}")).collect::<Vec<_>>().join(", ");
                out.push_str(&format!("{name}({py_args})"));
            }
        }
        if format != "mistral" {
            out.push('\n');
        }
    }
    if format == "mistral" {
        out.push_str(&format!("[TOOL_CALLS][{}]", mistral.join(", ")));
    }
    out
}

fn stream_tool_calls(chunks: &[&str]) -> Vec<ToolCall> {
    let mut s = ToolCallStream::new();
    let mut got = Vec::new();
    for c in chunks {
        let calls = s.feed(c);
        assert!(calls.is_ok(), "feed on an open stream failed: {calls:?}");
        got.extend(calls.unwrap_or_default());
    }
    got.extend(s.close());
    assert!(s.close().is_empty(), "close is idempotent");
    assert!(s.feed("x").is_err(), "feed after close errors");
    got
}

/// Result of [`check_stream_tool_calls`] on the generated text, for drivers
/// that want to count how often the precondition held.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolCallCheck {
    /// The generated text did not parse, so the property does not apply.
    Skipped,
    /// The stream emitted exactly `parse_tool_calls` of the whole text.
    Checked,
}

pub fn check_stream_tool_calls(data: &[u8]) -> ToolCallCheck {
    let (seed, t) = seeded(data);
    // Any text: no panic.
    stream_tool_calls(&chunk(&t, seed));
    // One format, parsing cleanly: any chunking emits exactly the batch result.
    let generated = single_format_text(data.get(8..).unwrap_or_default());
    let Ok(whole) = parse_all(&generated) else { return ToolCallCheck::Skipped };
    let got = stream_tool_calls(&chunk(&generated, seed));
    assert_eq!(got, whole, "stream vs parse_tool_calls of {generated:?}");
    ToolCallCheck::Checked
}

/// The previous `ToolCallStream` algorithm: re-parse the whole buffer after
/// every chunk that contains a closing delimiter. A `glm` call is held until
/// its `</tool_call>`, the one deliberate difference.
struct ReparseStream {
    buf: String,
    emitted: usize,
}

impl ReparseStream {
    fn flush(&mut self, last: bool) -> Vec<ToolCall> {
        let Ok(mut calls) = parse_all(&self.buf) else { return Vec::new() };
        let open = match (self.buf.rfind("<tool_call>"), self.buf.rfind("</tool_call>")) {
            (Some(o), Some(c)) => o > c,
            (o, _) => o.is_some(),
        };
        if !last && open && calls.last().is_some_and(|c| c.format == "glm") {
            calls.pop();
        }
        let count = calls.len();
        let new = calls.into_iter().skip(self.emitted).collect();
        self.emitted = self.emitted.max(count);
        new
    }
}

/// `tool_stream_resumable`: the resumable stream against its two definitions.
///
/// * any text, any chunking: after every chunk (and at close) the calls
///   emitted equal those of the re-parse-everything stream;
/// * single-format text that parses cleanly: any chunking, down to one
///   character at a time, emits exactly `parse_tool_calls` of the whole text.
pub fn check_tool_stream_resumable(data: &[u8]) -> ToolCallCheck {
    let (seed, t) = seeded(data);
    let mut new = ToolCallStream::new();
    let mut old = ReparseStream { buf: String::new(), emitted: 0 };
    for c in chunk(&t, seed) {
        let got = new.feed(c).unwrap_or_default();
        old.buf.push_str(c);
        let want =
            if c.bytes().any(|b| matches!(b, b')' | b'}' | b']' | b'>')) { old.flush(false) } else { Vec::new() };
        assert_eq!(got, want, "chunk {c:?} of {t:?}");
    }
    assert_eq!(new.close(), old.flush(true), "close of {t:?}");

    let generated = single_format_text(data.get(8..).unwrap_or_default());
    let Ok(whole) = parse_all(&generated) else { return ToolCallCheck::Skipped };
    let singles: Vec<String> = generated.chars().map(String::from).collect();
    let singles: Vec<&str> = singles.iter().map(String::as_str).collect();
    assert_eq!(stream_tool_calls(&singles), whole, "char-by-char stream of {generated:?}");
    assert_eq!(stream_tool_calls(&chunk(&generated, seed)), whole, "stream of {generated:?}");
    ToolCallCheck::Checked
}
