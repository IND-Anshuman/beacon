//! `ToolCallStream` is resumable and linear-time, and unchanged in output.
//!
//! * Oracle: for any chunking, the calls emitted over the whole stream equal
//!   `parse_all` of the whole text (when it parses).
//! * Reference: the previous algorithm (re-parse the whole buffer after each
//!   chunk that contains a closing delimiter) gives the same calls after every
//!   chunk, not only in total.
//! * Timing: 1 MB of dense text streams in about linear time.

#![cfg(all(feature = "engine", feature = "blocks"))]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::time::{Duration, Instant};

use beacon_core::parse_tool_call::{ToolCall, parse_all};
use beacon_core::stream::ToolCallStream;
use proptest::prelude::*;

/// The previous `ToolCallStream`: the definition of its output. The one\n/// deliberate difference: a `glm` call is held until its `</tool_call>` (the\n/// previous stream emitted a prefix of it, which broke the whole-text oracle).
struct Reference {
    buf: String,
    emitted: usize,
}

impl Reference {
    fn new() -> Self {
        Reference { buf: String::new(), emitted: 0 }
    }

    fn feed(&mut self, chunk: &str) -> Vec<ToolCall> {
        self.buf.push_str(chunk);
        if chunk.bytes().any(|b| matches!(b, b')' | b'}' | b']' | b'>')) { self.flush(false) } else { Vec::new() }
    }

    fn close(&mut self) -> Vec<ToolCall> {
        self.flush(true)
    }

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

/// Splits `text` at `cuts` (each rounded down to a char boundary).
fn split<'t>(text: &'t str, cuts: &[usize]) -> Vec<&'t str> {
    let mut points: Vec<usize> = cuts
        .iter()
        .map(|c| {
            let mut p = c % (text.len() + 1);
            while !text.is_char_boundary(p) {
                p -= 1;
            }
            p
        })
        .collect();
    points.push(0);
    points.push(text.len());
    points.sort_unstable();
    points.dedup();
    points.windows(2).map(|w| &text[w[0]..w[1]]).collect()
}

/// Feeds `chunks` to both streams; they must agree after every chunk and at
/// close. Returns everything the new stream emitted.
fn run(chunks: &[&str]) -> Vec<ToolCall> {
    let mut new = ToolCallStream::new();
    let mut old = Reference::new();
    let mut all = Vec::new();
    for (i, c) in chunks.iter().enumerate() {
        let got = new.feed(c).unwrap();
        assert_eq!(got, old.feed(c), "chunk {i} ({c:?}) of {chunks:?}");
        all.extend(got);
    }
    let got = new.close();
    assert_eq!(got, old.close(), "close of {chunks:?}");
    all.extend(got);
    all
}

fn corpus_tool_texts() -> Vec<String> {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../tests/conformance/corpus.json");
    let corpus: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    let texts: Vec<String> = corpus["cases"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|c| c["fn"] == "parseToolCalls")
        .map(|c| c["args"][0].as_str().unwrap().to_string())
        .collect();
    assert!(texts.len() >= 10, "corpus has {} tool-call cases", texts.len());
    texts
}

const PIECES: &[&str] = &[
    r#"<tool_call>{"name": "search", "arguments": {"q": "rust"}}</tool_call>"#,
    r#"<tool_call>{"name": "f", "arguments": {"s": "a>b}c]d)e", "n": [1, {"k": null}]}}</tool_call>"#,
    "<tool_call>\n{\"name\": \"g\", \"arguments\": {}}\n</tool_call>",
    r#"<tool_call>{"name": "h", "arguments": {"s": "to=functions.x <tool_call> t"}}</tool_call>"#,
    r#"<tool_call>[{"name": "a", "arguments": {}}, {"name": "b", "arguments": {"x": 1}}]</tool_call>"#,
    r#"<tool_call>{"name": "u", "arguments": {}}"#,
    r#"<tool_call>{"name": "bad", "arguments": "{"}</tool_call>"#,
    r#"<tool_call>{"name": "x""#,
    r#"[TOOL_CALL]{"name": "b1", "arguments": {"q": 1}}[/TOOL_CALL]"#,
    r#"[TOOL_CALL]name=kv;args={"q": 1}[/TOOL_CALL]"#,
    r#"<invoke name="inv"><parameter name="q">rust &amp; go</parameter><parameter name="n">5</parameter></invoke>"#,
    r#"<invoke name="empty"></invoke>"#,
    "<invoke name=\"unterminated\"><parameter name=\"q\">x",
    "<tool_call>glm_fn\n<arg_key>city</arg_key>\n<arg_value>Paris</arg_value>\n</tool_call>",
    "<tool_call>\n<function=qw>\n<parameter=a>\n1\n</parameter>\n</function>\n</tool_call>",
    r#"search(query="rust", limit=5)"#,
    r#"{"name": "j", "arguments": {"x": 1}}"#,
    r#"[TOOL_CALLS][{"name": "m", "arguments": {}}]"#,
    r#"<|python_tag|>{"name": "l", "parameters": {"a": 1}}<|eom_id|>"#,
    "<|start|>assistant<|channel|>commentary to=functions.hm <|constrain|>json<|message|>{\"a\": 1}<|call|>",
    "<|tool_call_begin|>functions.k:0<|tool_call_argument_begin|>{\"a\": 1}<|tool_call_end|>",
    "<tool_ca",
    "<invoke",
    "[TOOL_CALL]",
    "```json\n{\"name\": \"fenced\", \"arguments\": {}}\n```",
];

const SEPS: &[&str] = &["", " ", "\n", "Let me check. ", "ok (done) ", "t", " to="];

fn texts() -> impl Strategy<Value = String> {
    prop::collection::vec((0..SEPS.len(), 0..PIECES.len()), 1..6)
        .prop_map(|v| v.into_iter().map(|(s, p)| format!("{}{}", SEPS[s], PIECES[p])).collect::<String>())
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(600))]

    /// Marker-heavy token soup: markers, closers and call fragments in any
    /// order, including broken ones. Output must equal the previous stream's.
    #[test]
    fn token_soup_any_chunking(
        tokens in prop::collection::vec(0..SOUP.len(), 1..16),
        cuts in prop::collection::vec(any::<usize>(), 0..24),
    ) {
        let text: String = tokens.iter().map(|&i| SOUP[i]).collect();
        run(&split(&text, &cuts));
    }
}

const SOUP: &[&str] = &[
    "<tool_call>",
    "</tool_call>",
    "[TOOL_CALL]",
    "[/TOOL_CALL]",
    "<invoke name=\"a\">",
    "<invoke",
    "</invoke>",
    "<parameter name=\"p\">",
    "</parameter>",
    "{",
    "}",
    "[",
    "]",
    "\"",
    "\\",
    "(",
    ")",
    "<",
    ">",
    "t",
    "to=functions.f",
    "<|message|>",
    "<|call|>",
    "[TOOL_CALLS]",
    "<|python_tag|>",
    " ",
    "\n",
    "x=1",
    "f(",
    "\"name\": \"f\", ",
    "\"arguments\": ",
    "{\"name\": \"f\", \"arguments\": {}}",
    "<tool_call>{\"name\": \"g\", \"arguments\": {\"a\": 1}}",
    "<function=f>",
    "</function>",
    "<parameter=a>",
    "<arg_key>k</arg_key>",
    "<arg_value>v</arg_value>",
    "é",
    "```",
];

proptest! {
    #![proptest_config(ProptestConfig::with_cases(400))]

    #[test]
    fn corpus_inputs_any_chunking(idx in 0usize..1000, cuts in prop::collection::vec(any::<usize>(), 0..24)) {
        let all = corpus_tool_texts();
        let text = &all[idx % all.len()];
        let got = run(&split(text, &cuts));
        if let Ok(whole) = parse_all(text) {
            prop_assert_eq!(got, whole, "{:?}", text);
        }
    }

    #[test]
    fn generated_texts_any_chunking(text in texts(), cuts in prop::collection::vec(any::<usize>(), 0..24)) {
        // Mixed formats and broken calls: output equals the previous stream's.
        run(&split(&text, &cuts));
    }

    #[test]
    fn generated_hermes_calls_equal_whole(
        calls in prop::collection::vec((0..3usize, 0..6usize), 1..8),
        cuts in prop::collection::vec(any::<usize>(), 0..40),
    ) {
        const VALUES: [&str; 6] = [r#""a>b}c""#, "1", "[1, 2]", r#"{"k": "]})"}"#, "null", r#""\"quoted\" >""#];
        const WRAP: [(&str, &str); 3] = [("<tool_call>", "</tool_call>"), ("[TOOL_CALL]", "[/TOOL_CALL]"), ("<tool_call>\n", "\n</tool_call>")];
        let mut text = String::from("Sure. ");
        for (i, (w, v)) in calls.iter().enumerate() {
            let (open, close) = WRAP[*w];
            text.push_str(&format!("{open}{{\"name\": \"f{i}\", \"arguments\": {{\"v\": {}}}}}{close} ", VALUES[*v]));
        }
        let whole = parse_all(&text).unwrap();
        let got = run(&split(&text, &cuts));
        prop_assert_eq!(got, whole);
    }
}

#[test]
fn every_split_of_the_corpus_matches() {
    for text in corpus_tool_texts() {
        let n = text.len().min(300);
        for cut in 0..=n {
            let mut p = cut;
            while !text.is_char_boundary(p) {
                p -= 1;
            }
            let got = run(&[&text[..p], &text[p..]]);
            if let Ok(whole) = parse_all(&text) {
                assert_eq!(got, whole, "{text:?} split at {p}");
            }
        }
        // one char at a time
        let singles: Vec<String> = text.chars().map(String::from).collect();
        let refs: Vec<&str> = singles.iter().map(String::as_str).collect();
        let got = run(&refs);
        if let Ok(whole) = parse_all(&text) {
            assert_eq!(got, whole, "{text:?} char by char");
        }
    }
}

fn dense(unit: &str, bytes: usize) -> (String, usize) {
    let n = bytes / unit.len() + 1;
    (unit.repeat(n), n)
}

fn stream_all(text: &str, chunk: usize) -> (usize, Duration) {
    let start = Instant::now();
    let mut s = ToolCallStream::new();
    let mut count = 0;
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let end = (i + chunk).min(bytes.len());
        count += s.feed(std::str::from_utf8(&bytes[i..end]).unwrap()).unwrap().len();
        i = end;
    }
    count += s.close().len();
    (count, start.elapsed())
}

#[test]
fn dense_input_streams_in_linear_time() {
    let units = [
        (
            r#"<tool_call>{"name": "f", "arguments": {"a": {"b": [1, 2, {"c": "x>y}"}]}}}</tool_call>"#.to_string()
                + "\n",
            1_000_000,
        ),
        (r#"[TOOL_CALL]{"name": "f", "arguments": {"a": [{"b": "}>]"}]}}[/TOOL_CALL] "#.to_string(), 200_000),
        (r#"<invoke name="f"><parameter name="a">{"b": [1, "}>"]}</parameter></invoke> "#.to_string(), 200_000),
    ];
    for (unit, size) in units {
        let (text, n) = dense(&unit, size);
        for chunk in [1, 64] {
            let (count, took) = stream_all(&text, chunk);
            assert_eq!(count, n, "calls streamed in {chunk}-byte chunks of {unit:?}");
            assert!(took < Duration::from_secs(3), "{chunk}-byte chunks of {unit:?} took {took:?}");
        }
    }
}
