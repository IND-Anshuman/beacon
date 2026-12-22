//! WebAssembly bindings to beacon's engine: JSON extraction, repair, partial
//! parsing, tool-call parsing and the JSON / tool-call streams. This is the
//! slim `beacon-stream` npm package, built from `beacon-core` with only the
//! `engine` feature (no regex, no Unicode tables).
//!
//! Structured results are returned as beacon's canonical JSON text, so output
//! is byte-identical to the Python package; the hand-written facade in the npm
//! package parses them into typed objects. Errors are thrown as JS `Error`s
//! whose `code` property carries beacon's stable error code.

use beacon_core::error::{BlockError, ErrorKind};
use beacon_core::extract_json::{self, Kind, Select};
use beacon_core::json;
use beacon_core::parse_tool_call::{self, ToolCall};
use beacon_core::partial;
use beacon_core::provider_stream;
use beacon_core::repair;
use beacon_core::value::Value;
use wasm_bindgen::prelude::*;

// ------------------------------------------------------------------ helpers

/// Builds a JS `Error` carrying beacon's stable error `code`.
fn to_err(e: BlockError) -> JsValue {
    let err = js_sys::Error::new(&e.message);
    err.set_name("BeaconError");
    let _ = js_sys::Reflect::set(&err, &JsValue::from_str("code"), &JsValue::from_str(e.code));
    err.into()
}

fn obj(pairs: Vec<(&str, Value)>) -> Value {
    Value::Object(pairs.into_iter().map(|(k, v)| (k.to_string(), v)).collect())
}

fn s(v: &str) -> Value {
    Value::Str(v.to_string())
}

fn n(x: i64) -> Value {
    Value::Int(x)
}

// ------------------------------------------------------------------ extract / repair / partial

#[wasm_bindgen(js_name = extractJson)]
pub fn extract_json(text: &str, select: &str, kind: &str, required: bool) -> Result<String, JsValue> {
    let sel = Select::parse(select).map_err(to_err)?;
    let k = Kind::parse(kind).map_err(to_err)?;
    let found = if required {
        Some(extract_json::extract_required(text, sel, k).map_err(to_err)?)
    } else {
        extract_json::extract(text, sel, k).map_err(to_err)?
    };
    Ok(match found {
        Some(e) => e.value.to_json(),
        None => "null".to_string(),
    })
}

#[wasm_bindgen(js_name = extractJsonDetailed)]
pub fn extract_json_detailed(text: &str, select: &str, kind: &str) -> Result<String, JsValue> {
    let sel = Select::parse(select).map_err(to_err)?;
    let k = Kind::parse(kind).map_err(to_err)?;
    let e = extract_json::extract_required(text, sel, k).map_err(to_err)?;
    Ok(obj(vec![
        ("value", e.value),
        ("start", n(e.start as i64)),
        ("end", n(e.end as i64)),
        ("source", s(e.source.as_str())),
        ("candidates", n(e.candidates as i64)),
    ])
    .to_json())
}

#[wasm_bindgen(js_name = repairJson)]
pub fn repair_json(text: &str) -> Result<String, JsValue> {
    let out = repair::repair(text).map_err(to_err)?;
    let repairs = Value::Array(
        out.repairs
            .iter()
            .map(|r| obj(vec![("kind", s(r.kind)), ("at", n(r.at as i64)), ("detail", s(&r.detail))]))
            .collect(),
    );
    Ok(obj(vec![("value", out.value), ("repairs", repairs), ("incomplete", Value::Bool(out.incomplete))]).to_json())
}

#[wasm_bindgen(js_name = parsePartial)]
pub fn parse_partial(text: &str) -> String {
    let out = partial::parse_partial(text);
    obj(vec![
        ("value", out.value),
        ("complete", Value::Bool(out.complete)),
        ("consumed", n(out.consumed as i64)),
        ("in_progress", Value::Array(out.in_progress.into_iter().map(Value::Str).collect())),
    ])
    .to_json()
}

// ------------------------------------------------------------------ tool calls

fn call_value(c: ToolCall, include_format: bool) -> Value {
    let mut pairs = vec![("name", s(&c.name)), ("arguments", Value::Object(c.arguments))];
    if include_format {
        pairs.push(("format", s(c.format)));
    }
    obj(pairs)
}

#[wasm_bindgen(js_name = parseToolCall)]
pub fn parse_tool_call(text: &str, include_format: bool) -> Result<String, JsValue> {
    let c = parse_tool_call::parse_one(text).map_err(to_err)?;
    Ok(call_value(c, include_format).to_json())
}

#[wasm_bindgen(js_name = parseToolCalls)]
pub fn parse_tool_calls(text: &str, include_format: bool) -> Result<String, JsValue> {
    let calls = parse_tool_call::parse_all(text).map_err(to_err)?;
    Ok(Value::Array(calls.into_iter().map(|c| call_value(c, include_format)).collect()).to_json())
}

// ------------------------------------------------------------------ streaming

/// Incremental JSON over a stream of chunks. `feed`/`close` return the update
/// as canonical JSON text `{complete, consumed, committed, buffered}` (a
/// committed object member is `[key, value]`); `valueAt(buffered)` is the best
/// value at that update. Wrapped by `StreamParser` in the npm facade.
#[wasm_bindgen(js_name = JsonStream)]
pub struct JsonStreamHandle {
    inner: beacon_core::stream::JsonStream,
}

#[wasm_bindgen(js_class = JsonStream)]
impl JsonStreamHandle {
    #[wasm_bindgen(constructor)]
    #[allow(clippy::new_without_default)]
    pub fn new() -> JsonStreamHandle {
        JsonStreamHandle { inner: beacon_core::stream::JsonStream::new() }
    }

    pub fn feed(&mut self, chunk: &str) -> Result<String, JsValue> {
        Ok(self.inner.feed(chunk).map_err(to_err)?.into_value().to_json())
    }

    pub fn close(&mut self) -> String {
        self.inner.close().into_value().to_json()
    }

    #[wasm_bindgen(js_name = valueAt)]
    pub fn value_at(&self, buffered: usize) -> String {
        self.inner.value_at(buffered).to_json()
    }

    #[wasm_bindgen(getter)]
    pub fn closed(&self) -> bool {
        self.inner.is_closed()
    }

    #[wasm_bindgen(getter, js_name = bufferedChars)]
    pub fn buffered_chars(&self) -> usize {
        self.inner.buffered_chars()
    }

    #[wasm_bindgen(getter)]
    pub fn emitted(&self) -> usize {
        self.inner.emitted()
    }
}

/// Streaming tool-call detection: `feed`/`close` return the newly complete
/// calls as canonical JSON text. Wrapped by `StreamToolCalls` in the facade.
#[wasm_bindgen(js_name = ToolCallStream)]
pub struct ToolCallStreamHandle {
    inner: beacon_core::stream::ToolCallStream,
    include_format: bool,
}

impl ToolCallStreamHandle {
    fn calls_json(&self, calls: Vec<ToolCall>) -> String {
        Value::Array(calls.into_iter().map(|c| call_value(c, self.include_format)).collect()).to_json()
    }
}

#[wasm_bindgen(js_class = ToolCallStream)]
impl ToolCallStreamHandle {
    #[wasm_bindgen(constructor)]
    pub fn new(include_format: bool) -> ToolCallStreamHandle {
        ToolCallStreamHandle { inner: beacon_core::stream::ToolCallStream::new(), include_format }
    }

    pub fn feed(&mut self, chunk: &str) -> Result<String, JsValue> {
        let calls = self.inner.feed(chunk).map_err(to_err)?;
        Ok(self.calls_json(calls))
    }

    pub fn close(&mut self) -> String {
        let calls = self.inner.close();
        self.calls_json(calls)
    }

    #[wasm_bindgen(getter)]
    pub fn closed(&self) -> bool {
        self.inner.is_closed()
    }

    #[wasm_bindgen(getter, js_name = bufferedChars)]
    pub fn buffered_chars(&self) -> usize {
        self.inner.buffered_chars()
    }

    #[wasm_bindgen(getter)]
    pub fn emitted(&self) -> usize {
        self.inner.emitted()
    }
}

/// Provider streaming tool-call accumulator. `push(eventJson)` takes one
/// provider event as JSON text and returns the calls it completed, `finish()`
/// the rest, and `partial()` every call so far, all as canonical JSON text.
/// Wrapped by `ToolCallAccumulator` in the npm facade.
#[wasm_bindgen(js_name = ToolCallAccumulator)]
pub struct ToolCallAccumulatorHandle {
    inner: provider_stream::ToolCallAccumulator,
}

fn completed_json(calls: Vec<provider_stream::CompletedCall>) -> String {
    Value::Array(calls.into_iter().map(provider_stream::CompletedCall::into_value).collect()).to_json()
}

#[wasm_bindgen(js_class = ToolCallAccumulator)]
impl ToolCallAccumulatorHandle {
    #[wasm_bindgen(constructor)]
    pub fn new(provider: &str) -> Result<ToolCallAccumulatorHandle, JsValue> {
        let inner = provider_stream::ToolCallAccumulator::for_provider(provider).map_err(to_err)?;
        Ok(ToolCallAccumulatorHandle { inner })
    }

    /// One provider event as JSON text -> the calls it completed.
    pub fn push(&mut self, event_json: &str) -> Result<String, JsValue> {
        let event = json::parse_document(event_json).map_err(|e| {
            to_err(BlockError::at(ErrorKind::Malformed, e.code, format!("event: {}", e.message), event_json, e.byte))
        })?;
        Ok(completed_json(self.inner.push(&event).map_err(to_err)?))
    }

    pub fn finish(&mut self) -> Result<String, JsValue> {
        Ok(completed_json(self.inner.finish().map_err(to_err)?))
    }

    pub fn partial(&self) -> String {
        Value::Array(self.inner.partial().into_iter().map(provider_stream::PartialCall::into_value).collect()).to_json()
    }

    #[wasm_bindgen(getter)]
    pub fn provider(&self) -> String {
        self.inner.provider().name().to_string()
    }

    #[wasm_bindgen(getter)]
    pub fn finished(&self) -> bool {
        self.inner.is_finished()
    }
}
