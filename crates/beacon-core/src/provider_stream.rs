//! Provider streaming tool-call accumulators.
//!
//! Model APIs stream tool calls as many small events: a call starts, its
//! argument JSON arrives in string fragments, and the call ends. A
//! [`ToolCallAccumulator`] takes those events one at a time (as parsed JSON
//! values, exactly as the provider sent them) and returns each tool call once it
//! is complete, with its arguments parsed into a JSON object.
//!
//! Supported providers, chosen explicitly with [`Provider::parse`]:
//!
//! * `openai`: Chat Completions chunks. Fragments arrive in
//!   `choices[].delta.tool_calls[]` with `index`, an optional `id`, and
//!   `function.name` / `function.arguments` pieces. A call completes when a
//!   call with a higher `index` starts in the same choice, when the choice has a
//!   `finish_reason`, or at [`ToolCallAccumulator::finish`].
//! * `openai_responses`: Responses API events. `response.output_item.added`
//!   (an item of type `function_call`) starts a call,
//!   `response.function_call_arguments.delta` appends to it (found by `item_id`,
//!   else `output_index`), and `response.function_call_arguments.done` (or
//!   `response.output_item.done`) completes it. When the completing event
//!   carries the whole `arguments` string, that string is used.
//! * `anthropic`: Messages events. `content_block_start` with a `tool_use`
//!   block starts a call, `content_block_delta` with an `input_json_delta`
//!   appends its `partial_json`, and `content_block_stop` completes it.
//! * `gemini`: `candidates[].content.parts[].functionCall` parts (or
//!   `function_call`, as the google-genai SDK's `model_dump()` spells it). Each
//!   part holds a whole call (`name`, `args`), so it completes on the push that
//!   carries it. Calls may arrive across several chunks; every part is a new
//!   call, numbered in arrival order (parts are not deduplicated).
//!
//! Events that are not about tool calls (text deltas, pings, usage, ...) are
//! ignored. Argument fragments are appended to a buffer and parsed once, when
//! the call completes, with the strict parser in [`crate::json`], so the total
//! work is linear in the bytes received. [`ToolCallAccumulator::partial`]
//! reads the in-progress calls with [`crate::partial::parse_partial`] only when
//! the caller asks.
//!
//! Splitting the same argument string into any fragments yields the same
//! completed calls. An empty argument string (no fragments, or only
//! whitespace) means "no arguments": the call's arguments are `{}` (for
//! Anthropic, the block's initial `input`). Any other argument text must be one
//! JSON object; if it is not, completing the call fails with
//! `tool_call.invalid_arguments` (a `Malformed` error positioned in the
//! argument text) and that call is dropped. A call with no name fails with
//! `tool_call.invalid_name`. An event whose tool-call fields have the wrong
//! type, or that refers to a call that was never started, fails with
//! `tool_call.invalid_event`.
//!
//! When [`ToolCallAccumulator::push`] or [`ToolCallAccumulator::finish`]
//! fails, calls that completed before the failure are kept and returned by the
//! next successful `push` or `finish`, so no valid call is lost.

use std::collections::HashMap;

use crate::error::{BlockError, ErrorKind};
use crate::json::{self, is_json_ws};
use crate::partial::parse_partial;
use crate::value::Value;

/// Provider names accepted by [`Provider::parse`], in documentation order.
pub const PROVIDERS: [&str; 4] = ["openai", "openai_responses", "anthropic", "gemini"];

/// Which provider's streaming event format a [`ToolCallAccumulator`] reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Provider {
    /// OpenAI Chat Completions (`chat.completion.chunk`).
    OpenAi,
    /// OpenAI Responses API (`response.*` events).
    OpenAiResponses,
    /// Anthropic Messages (`content_block_*` events).
    Anthropic,
    /// Google Gemini (`candidates[].content.parts[]`).
    Gemini,
}

impl Provider {
    /// Parses a provider name (one of [`PROVIDERS`]).
    pub fn parse(name: &str) -> Result<Provider, BlockError> {
        match name {
            "openai" => Ok(Provider::OpenAi),
            "openai_responses" => Ok(Provider::OpenAiResponses),
            "anthropic" => Ok(Provider::Anthropic),
            "gemini" => Ok(Provider::Gemini),
            other => Err(BlockError::invalid_argument(
                "tool_call.invalid_provider",
                format!("unknown provider {other:?}; expected one of {}", PROVIDERS.join(", ")),
            )),
        }
    }

    /// The provider's name, as accepted by [`Provider::parse`].
    pub fn name(self) -> &'static str {
        match self {
            Provider::OpenAi => "openai",
            Provider::OpenAiResponses => "openai_responses",
            Provider::Anthropic => "anthropic",
            Provider::Gemini => "gemini",
        }
    }
}

/// A tool call whose arguments are complete and parsed.
#[derive(Debug, Clone, PartialEq)]
pub struct CompletedCall {
    /// The provider's call id (`id`, `call_id`), or `None` if it sent none.
    pub id: Option<String>,
    pub name: String,
    /// The arguments object, keys in the order they were sent.
    pub arguments: Vec<(String, Value)>,
    /// The provider's position for the call: the `tool_calls[].index`
    /// (OpenAI), `output_index` (Responses), content block `index`
    /// (Anthropic), or the call's arrival number (Gemini).
    pub index: usize,
}

/// A tool call as seen by [`ToolCallAccumulator::partial`].
#[derive(Debug, Clone, PartialEq)]
pub struct PartialCall {
    pub id: Option<String>,
    /// The name so far (OpenAI may stream it in pieces).
    pub name: String,
    /// The final arguments for a complete call; otherwise
    /// [`parse_partial`] of the argument text so far (`{}` while it is empty).
    pub arguments: Value,
    pub index: usize,
    /// Whether the call has completed (and was returned by `push`/`finish`).
    pub complete: bool,
}

fn int(n: usize) -> Value {
    Value::Int(i64::try_from(n).unwrap_or(i64::MAX))
}

fn opt_str(s: Option<String>) -> Value {
    s.map_or(Value::Null, Value::Str)
}

impl CompletedCall {
    /// The canonical JSON form the bindings share:
    /// `{"id", "name", "arguments", "index"}` (`id` is `null` when absent).
    pub fn into_value(self) -> Value {
        Value::Object(vec![
            ("id".to_string(), opt_str(self.id)),
            ("name".to_string(), Value::Str(self.name)),
            ("arguments".to_string(), Value::Object(self.arguments)),
            ("index".to_string(), int(self.index)),
        ])
    }
}

impl PartialCall {
    /// The canonical JSON form the bindings share:
    /// `{"id", "name", "arguments", "index", "complete"}`.
    pub fn into_value(self) -> Value {
        Value::Object(vec![
            ("id".to_string(), opt_str(self.id)),
            ("name".to_string(), Value::Str(self.name)),
            ("arguments".to_string(), self.arguments),
            ("index".to_string(), int(self.index)),
            ("complete".to_string(), Value::Bool(self.complete)),
        ])
    }
}

// ------------------------------------------------------------------ state

#[derive(Debug, Clone)]
enum SlotState {
    Open,
    Done(Vec<(String, Value)>),
    Failed,
}

#[derive(Debug, Clone)]
struct Slot {
    id: Option<String>,
    name: String,
    /// Argument text received so far.
    args: String,
    /// Anthropic's `input` from `content_block_start`, used when no
    /// fragments arrive.
    initial: Option<Vec<(String, Value)>>,
    index: usize,
    state: SlotState,
}

impl Slot {
    fn new(id: Option<String>, name: String, index: usize) -> Slot {
        Slot { id, name, args: String::new(), initial: None, index, state: SlotState::Open }
    }

    fn is_open(&self) -> bool {
        matches!(self.state, SlotState::Open)
    }
}

fn invalid_event(message: impl Into<String>) -> BlockError {
    BlockError::new(ErrorKind::Malformed, "tool_call.invalid_event", message)
}

fn closed_err() -> BlockError {
    BlockError::invalid_argument("stream.closed", "cannot push to a finished ToolCallAccumulator")
}

/// `event[key]` as a string; `None` when absent or `null`.
fn get_str<'a>(v: &'a Value, key: &str) -> Result<Option<&'a str>, BlockError> {
    match v.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Str(s)) => Ok(Some(s)),
        Some(other) => Err(invalid_event(format!("field {key:?} must be a string, got {}", other.type_name()))),
    }
}

/// A non-empty id string, or `None`.
fn get_id(v: &Value, key: &str) -> Result<Option<String>, BlockError> {
    Ok(get_str(v, key)?.filter(|s| !s.is_empty()).map(str::to_string))
}

/// `event[key]` as a non-negative index; `None` when absent or `null`.
fn get_index(v: &Value, key: &str) -> Result<Option<usize>, BlockError> {
    match v.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Int(i)) => usize::try_from(*i)
            .map(Some)
            .map_err(|_| invalid_event(format!("field {key:?} must be a non-negative integer, got {i}"))),
        Some(other) => {
            Err(invalid_event(format!("field {key:?} must be a non-negative integer, got {}", other.type_name())))
        }
    }
}

/// `event[key]` as an array; empty when absent or `null`.
fn get_array<'a>(v: &'a Value, key: &str) -> Result<&'a [Value], BlockError> {
    match v.get(key) {
        None | Some(Value::Null) => Ok(&[]),
        Some(Value::Array(items)) => Ok(items),
        Some(other) => Err(invalid_event(format!("field {key:?} must be an array, got {}", other.type_name()))),
    }
}

/// `event[key]` as an object value; `None` when absent or `null`.
fn get_object<'a>(v: &'a Value, key: &str) -> Result<Option<&'a Value>, BlockError> {
    match v.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(obj @ Value::Object(_)) => Ok(Some(obj)),
        Some(other) => Err(invalid_event(format!("field {key:?} must be an object, got {}", other.type_name()))),
    }
}

fn require_index(v: &Value, key: &str, event: &str) -> Result<usize, BlockError> {
    get_index(v, key)?.ok_or_else(|| invalid_event(format!("{event} event has no {key:?}")))
}

/// Incrementally assembles tool calls from a provider's streaming events.
#[derive(Debug, Clone)]
pub struct ToolCallAccumulator {
    provider: Provider,
    /// Every call started, in arrival order.
    slots: Vec<Slot>,
    /// Anthropic: block index -> slot. Responses: output index -> slot.
    by_index: HashMap<usize, usize>,
    /// Responses: item id -> slot.
    by_item: HashMap<String, usize>,
    /// OpenAI: choice -> open slots, and calls started per choice.
    chat_open: HashMap<usize, Vec<usize>>,
    chat_started: HashMap<usize, usize>,
    /// Calls completed before a failure, returned by the next success.
    carry: Vec<CompletedCall>,
    finished: bool,
}

impl ToolCallAccumulator {
    pub fn new(provider: Provider) -> ToolCallAccumulator {
        ToolCallAccumulator {
            provider,
            slots: Vec::new(),
            by_index: HashMap::new(),
            by_item: HashMap::new(),
            chat_open: HashMap::new(),
            chat_started: HashMap::new(),
            carry: Vec::new(),
            finished: false,
        }
    }

    /// An accumulator for the provider named `name` (see [`PROVIDERS`]).
    /// Unknown names fail with `tool_call.invalid_provider`.
    pub fn for_provider(name: &str) -> Result<ToolCallAccumulator, BlockError> {
        Ok(ToolCallAccumulator::new(Provider::parse(name)?))
    }

    pub fn provider(&self) -> Provider {
        self.provider
    }

    /// Whether [`Self::finish`] has been called.
    pub fn is_finished(&self) -> bool {
        self.finished
    }

    /// Reads one event; returns the calls it completed, in order. Fails with
    /// `stream.closed` after [`Self::finish`].
    pub fn push(&mut self, event: &Value) -> Result<Vec<CompletedCall>, BlockError> {
        if self.finished {
            return Err(closed_err());
        }
        if !matches!(event, Value::Object(_)) {
            return Err(invalid_event(format!("a provider event must be a JSON object, got {}", event.type_name())));
        }
        let mut out = std::mem::take(&mut self.carry);
        let result = match self.provider {
            Provider::OpenAi => self.push_chat(event, &mut out),
            Provider::OpenAiResponses => self.push_responses(event, &mut out),
            Provider::Anthropic => self.push_anthropic(event, &mut out),
            Provider::Gemini => self.push_gemini(event, &mut out),
        };
        self.settle(result, out)
    }

    /// Ends the stream: completes every call still open, in arrival order.
    /// If a call fails, its error is returned and the calls after it stay
    /// open: call `finish` again to complete them. Once nothing is open it
    /// returns `[]`.
    pub fn finish(&mut self) -> Result<Vec<CompletedCall>, BlockError> {
        self.finished = true;
        let mut out = std::mem::take(&mut self.carry);
        let mut result = Ok(());
        for i in 0..self.slots.len() {
            if self.slots[i].is_open() {
                if let Err(e) = self.complete(i, None, &mut out) {
                    result = Err(e);
                    break;
                }
            }
        }
        self.settle(result, out)
    }

    /// Every call seen so far, in arrival order: complete calls with their
    /// final arguments and in-progress calls with [`parse_partial`] of their
    /// argument text. Calls that failed are left out.
    pub fn partial(&self) -> Vec<PartialCall> {
        self.slots
            .iter()
            .filter_map(|s| {
                let (arguments, complete) = match &s.state {
                    SlotState::Failed => return None,
                    SlotState::Done(args) => (Value::Object(args.clone()), true),
                    SlotState::Open => {
                        let value = if is_blank(&s.args) {
                            Value::Object(s.initial.clone().unwrap_or_default())
                        } else {
                            parse_partial(&s.args).value
                        };
                        (value, false)
                    }
                };
                Some(PartialCall { id: s.id.clone(), name: s.name.clone(), arguments, index: s.index, complete })
            })
            .collect()
    }

    fn settle(
        &mut self,
        result: Result<(), BlockError>,
        out: Vec<CompletedCall>,
    ) -> Result<Vec<CompletedCall>, BlockError> {
        match result {
            Ok(()) => Ok(out),
            Err(e) => {
                self.carry = out;
                Err(e)
            }
        }
    }

    fn start(&mut self, slot: Slot) -> usize {
        self.slots.push(slot);
        self.slots.len() - 1
    }

    /// Completes slot `i`. `full` replaces the accumulated argument text when
    /// the provider sends the whole string at the end.
    fn complete(&mut self, i: usize, full: Option<&str>, out: &mut Vec<CompletedCall>) -> Result<(), BlockError> {
        let Some(slot) = self.slots.get_mut(i) else {
            return Ok(());
        };
        if !slot.is_open() {
            return Ok(());
        }
        let text = match full {
            Some(t) => t.to_string(),
            None => std::mem::take(&mut slot.args),
        };
        slot.args = String::new();
        let parsed = finalize(slot, &text);
        match parsed {
            Ok(arguments) => {
                slot.state = SlotState::Done(arguments.clone());
                out.push(CompletedCall { id: slot.id.clone(), name: slot.name.clone(), arguments, index: slot.index });
                Ok(())
            }
            Err(e) => {
                slot.state = SlotState::Failed;
                Err(e)
            }
        }
    }

    // ------------------------------------------------------------- openai

    fn push_chat(&mut self, event: &Value, out: &mut Vec<CompletedCall>) -> Result<(), BlockError> {
        for (pos, choice) in get_array(event, "choices")?.iter().enumerate() {
            let c = get_index(choice, "index")?.unwrap_or(pos);
            if let Some(delta) = get_object(choice, "delta")? {
                for tc in get_array(delta, "tool_calls")? {
                    self.chat_fragment(c, tc, out)?;
                }
            }
            if get_str(choice, "finish_reason")?.is_some() {
                let mut open = self.chat_open.remove(&c).unwrap_or_default();
                open.sort_by_key(|&s| (self.slots[s].index, s));
                for i in open {
                    self.complete(i, None, out)?;
                }
            }
        }
        Ok(())
    }

    fn chat_fragment(&mut self, choice: usize, tc: &Value, out: &mut Vec<CompletedCall>) -> Result<(), BlockError> {
        if !matches!(tc, Value::Object(_)) {
            return Err(invalid_event(format!("a tool_calls entry must be an object, got {}", tc.type_name())));
        }
        let index = get_index(tc, "index")?;
        let id = get_id(tc, "id")?;
        let func = get_object(tc, "function")?;
        let name = match func {
            Some(f) => get_str(f, "name")?,
            None => None,
        };
        let args = match func {
            Some(f) => get_str(f, "arguments")?,
            None => None,
        };
        let open = self.chat_open.get(&choice).cloned().unwrap_or_default();
        let target = match (index, &id) {
            (Some(n), _) => open.iter().copied().find(|&s| self.slots[s].index == n),
            (None, Some(id)) => open.iter().copied().find(|&s| self.slots[s].id.as_deref() == Some(id)),
            (None, None) => open.last().copied(),
        };
        // The same index with a different id is a new call (some servers
        // reuse index 0 for every call).
        let replaces = target.is_some_and(|s| id.is_some() && self.slots[s].id.is_some() && self.slots[s].id != id);
        let (slot, mut done) = match target {
            Some(s) if !replaces => (s, Vec::new()),
            _ => {
                let started = self.chat_started.entry(choice).or_insert(0);
                let n = index.unwrap_or(*started);
                *started += 1;
                // A call with a higher index (or a replacement) completes
                // the earlier ones.
                let done: Vec<usize> =
                    open.iter().copied().filter(|&s| self.slots[s].index < n || Some(s) == target).collect();
                let mut list: Vec<usize> = open.iter().copied().filter(|s| !done.contains(s)).collect();
                let s = self.start(Slot::new(None, String::new(), n));
                list.push(s);
                self.chat_open.insert(choice, list);
                (s, done)
            }
        };
        let entry = &mut self.slots[slot];
        if entry.id.is_none() {
            entry.id = id;
        }
        if let Some(name) = name {
            entry.name.push_str(name);
        }
        if let Some(args) = args {
            entry.args.push_str(args);
        }
        // Completed after the new call is recorded, so a failure here never
        // loses this fragment.
        done.sort_by_key(|&s| (self.slots[s].index, s));
        for s in done {
            self.complete(s, None, out)?;
        }
        Ok(())
    }

    // ------------------------------------------------------------- responses

    fn find_response_slot(&self, event: &Value) -> Result<Option<usize>, BlockError> {
        match get_id(event, "item_id")? {
            Some(item) => Ok(self.by_item.get(&item).copied()),
            None => Ok(get_index(event, "output_index")?.and_then(|n| self.by_index.get(&n).copied())),
        }
    }

    fn push_responses(&mut self, event: &Value, out: &mut Vec<CompletedCall>) -> Result<(), BlockError> {
        let kind = get_str(event, "type")?.unwrap_or("");
        match kind {
            "response.output_item.added" | "response.output_item.done" => {
                let Some(item) = get_object(event, "item")? else {
                    return Ok(());
                };
                if get_str(item, "type")? != Some("function_call") {
                    return Ok(());
                }
                let item_id = get_id(item, "id")?;
                let output_index = get_index(event, "output_index")?;
                // Item ids are unique; the output index is the fallback when
                // there is none (it restarts in every response).
                let existing = match &item_id {
                    Some(id) => self.by_item.get(id).copied(),
                    None => output_index.and_then(|n| self.by_index.get(&n).copied()),
                };
                let done = kind == "response.output_item.done";
                let s = match existing {
                    Some(s) if done => s,
                    Some(s) if self.slots[s].is_open() => {
                        return Err(invalid_event("response.output_item.added repeats an item already started"));
                    }
                    _ => {
                        let index = output_index.unwrap_or(self.slots.len());
                        let id = get_id(item, "call_id")?.or_else(|| item_id.clone());
                        let name = get_str(item, "name")?.unwrap_or("").to_string();
                        let mut slot = Slot::new(id, name, index);
                        if !done {
                            slot.args.push_str(get_str(item, "arguments")?.unwrap_or(""));
                        }
                        let s = self.start(slot);
                        if let Some(item_id) = item_id {
                            self.by_item.insert(item_id, s);
                        }
                        self.by_index.insert(index, s);
                        s
                    }
                };
                if done {
                    let full = get_str(item, "arguments")?;
                    self.complete(s, full, out)?;
                }
                Ok(())
            }
            "response.function_call_arguments.delta" => {
                let delta = get_str(event, "delta")?.unwrap_or("");
                let s = self.find_response_slot(event)?.ok_or_else(|| {
                    invalid_event("response.function_call_arguments.delta refers to a function call that was not added")
                })?;
                let slot = &mut self.slots[s];
                if !slot.is_open() {
                    return Err(invalid_event(
                        "response.function_call_arguments.delta arrived after its function call completed",
                    ));
                }
                slot.args.push_str(delta);
                Ok(())
            }
            "response.function_call_arguments.done" => {
                let full = get_str(event, "arguments")?;
                let s = self.find_response_slot(event)?.ok_or_else(|| {
                    invalid_event("response.function_call_arguments.done refers to a function call that was not added")
                })?;
                if let Some(name) = get_str(event, "name")? {
                    let slot = &mut self.slots[s];
                    if slot.name.is_empty() {
                        slot.name = name.to_string();
                    }
                }
                self.complete(s, full, out)
            }
            _ => Ok(()),
        }
    }

    // ------------------------------------------------------------- anthropic

    fn push_anthropic(&mut self, event: &Value, out: &mut Vec<CompletedCall>) -> Result<(), BlockError> {
        match get_str(event, "type")?.unwrap_or("") {
            "content_block_start" => {
                let Some(block) = get_object(event, "content_block")? else {
                    return Ok(());
                };
                if get_str(block, "type")? != Some("tool_use") {
                    return Ok(());
                }
                let index = require_index(event, "index", "content_block_start")?;
                if self.by_index.get(&index).is_some_and(|&s| self.slots[s].is_open()) {
                    return Err(invalid_event(format!("content block {index} started twice")));
                }
                let id = get_id(block, "id")?;
                let name = get_str(block, "name")?.unwrap_or("").to_string();
                let mut slot = Slot::new(id, name, index);
                match get_object(block, "input")? {
                    Some(Value::Object(entries)) => slot.initial = Some(entries.clone()),
                    _ => slot.initial = None,
                }
                let s = self.start(slot);
                self.by_index.insert(index, s);
                Ok(())
            }
            "content_block_delta" => {
                let Some(delta) = get_object(event, "delta")? else {
                    return Ok(());
                };
                if get_str(delta, "type")? != Some("input_json_delta") {
                    return Ok(());
                }
                let index = require_index(event, "index", "content_block_delta")?;
                let fragment = get_str(delta, "partial_json")?.unwrap_or("");
                let s = self.by_index.get(&index).copied().filter(|&s| self.slots[s].is_open()).ok_or_else(|| {
                    invalid_event(format!(
                        "input_json_delta for content block {index}, which is not an open tool_use block"
                    ))
                })?;
                self.slots[s].args.push_str(fragment);
                Ok(())
            }
            "content_block_stop" => {
                let index = require_index(event, "index", "content_block_stop")?;
                match self.by_index.get(&index).copied() {
                    Some(s) => self.complete(s, None, out),
                    None => Ok(()), // a text or thinking block
                }
            }
            _ => Ok(()),
        }
    }

    // ------------------------------------------------------------- gemini

    fn push_gemini(&mut self, event: &Value, out: &mut Vec<CompletedCall>) -> Result<(), BlockError> {
        for candidate in get_array(event, "candidates")? {
            let Some(content) = get_object(candidate, "content")? else {
                continue;
            };
            for part in get_array(content, "parts")? {
                // `function_call` is the google-genai SDK's `model_dump()` spelling.
                let call = match get_object(part, "functionCall")? {
                    Some(call) => call,
                    None => match get_object(part, "function_call")? {
                        Some(call) => call,
                        None => continue,
                    },
                };
                let id = get_id(call, "id")?;
                let name = get_str(call, "name")?.unwrap_or("").to_string();
                let index = self.slots.len();
                let mut slot = Slot::new(id, name, index);
                let s = match call.get("args") {
                    None | Some(Value::Null) => self.start(slot),
                    Some(Value::Object(entries)) => {
                        slot.initial = Some(entries.clone());
                        self.start(slot)
                    }
                    Some(other) => {
                        slot.state = SlotState::Failed;
                        let what = other.type_name();
                        let name = slot.name.clone();
                        self.start(slot);
                        return Err(BlockError::new(
                            ErrorKind::Malformed,
                            "tool_call.invalid_arguments",
                            format!("tool call {name:?} (index {index}): arguments must be a JSON object, got {what}"),
                        ));
                    }
                };
                self.complete(s, None, out)?;
            }
        }
        Ok(())
    }
}

fn is_blank(text: &str) -> bool {
    text.bytes().all(is_json_ws)
}

/// The arguments object of a completing call, from its argument `text`.
fn finalize(slot: &mut Slot, text: &str) -> Result<Vec<(String, Value)>, BlockError> {
    if slot.name.is_empty() {
        return Err(BlockError::new(
            ErrorKind::Malformed,
            "tool_call.invalid_name",
            format!("tool call at index {} has no name", slot.index),
        ));
    }
    let label = format!("tool call {:?} (index {})", slot.name, slot.index);
    if is_blank(text) {
        return Ok(slot.initial.take().unwrap_or_default());
    }
    match json::parse_document(text) {
        Ok(Value::Object(entries)) => Ok(entries),
        Ok(other) => Err(BlockError::new(
            ErrorKind::Malformed,
            "tool_call.invalid_arguments",
            format!("{label}: arguments must be a JSON object, got {}", other.type_name()),
        )),
        Err(e) => Err(BlockError::at(
            ErrorKind::Malformed,
            "tool_call.invalid_arguments",
            format!("{label}: arguments are not valid JSON ({})", e.message),
            text,
            e.byte,
        )),
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use super::*;

    fn ev(text: &str) -> Value {
        json::parse_document(text).unwrap()
    }

    #[test]
    fn provider_names_round_trip() {
        for name in PROVIDERS {
            assert_eq!(Provider::parse(name).unwrap().name(), name);
        }
        let e = Provider::parse("cohere").unwrap_err();
        assert_eq!(e.code, "tool_call.invalid_provider");
        assert_eq!(e.kind, ErrorKind::InvalidArgument);
        assert!(ToolCallAccumulator::for_provider("OpenAI").is_err());
    }

    #[test]
    fn invalid_arguments_is_an_error_not_empty() {
        let mut acc = ToolCallAccumulator::new(Provider::Anthropic);
        acc.push(&ev(r#"{"type": "content_block_start", "index": 0, "content_block": {"type": "tool_use", "id": "t", "name": "f", "input": {}}}"#)).unwrap();
        acc.push(&ev(r#"{"type": "content_block_delta", "index": 0, "delta": {"type": "input_json_delta", "partial_json": "{\"a\": "}}"#)).unwrap();
        let e = acc.push(&ev(r#"{"type": "content_block_stop", "index": 0}"#)).unwrap_err();
        assert_eq!(e.code, "tool_call.invalid_arguments");
        assert_eq!(e.kind, ErrorKind::Malformed);
        assert!(e.position.is_some());
        // the failed call is dropped, not re-emitted and not in partial()
        assert!(acc.finish().unwrap().is_empty());
        assert!(acc.partial().is_empty());
    }

    #[test]
    fn non_object_arguments_are_rejected() {
        let mut acc = ToolCallAccumulator::new(Provider::OpenAi);
        acc.push(&ev(r#"{"choices": [{"index": 0, "delta": {"tool_calls": [{"index": 0, "id": "c", "function": {"name": "f", "arguments": "[1]"}}]}}]}"#)).unwrap();
        assert_eq!(acc.finish().unwrap_err().code, "tool_call.invalid_arguments");
        let mut acc = ToolCallAccumulator::new(Provider::Gemini);
        let e = acc
            .push(&ev(r#"{"candidates": [{"content": {"parts": [{"functionCall": {"name": "f", "args": "x"}}]}}]}"#))
            .unwrap_err();
        assert_eq!(e.code, "tool_call.invalid_arguments");
    }

    #[test]
    fn calls_completed_before_a_failure_are_kept() {
        // index 1 arrives first, so both calls are open when the choice finishes
        let mut acc = ToolCallAccumulator::new(Provider::OpenAi);
        let none = acc.push(&ev(r#"{"choices": [{"index": 0, "delta": {"tool_calls": [{"index": 1, "id": "b", "function": {"name": "g", "arguments": "{bad"}}, {"index": 0, "id": "a", "function": {"name": "f", "arguments": "{}"}}]}}]}"#)).unwrap();
        assert!(none.is_empty());
        let e =
            acc.push(&ev(r#"{"choices": [{"index": 0, "delta": {}, "finish_reason": "tool_calls"}]}"#)).unwrap_err();
        assert_eq!(e.code, "tool_call.invalid_arguments");
        let rest = acc.finish().unwrap();
        assert_eq!(rest.len(), 1, "{rest:?}");
        assert_eq!(rest[0].name, "f");
    }

    #[test]
    fn shape_errors_and_closed() {
        let mut acc = ToolCallAccumulator::new(Provider::Anthropic);
        assert_eq!(acc.push(&Value::Array(vec![])).unwrap_err().code, "tool_call.invalid_event");
        let e = acc
            .push(&ev(r#"{"type": "content_block_delta", "index": 3, "delta": {"type": "input_json_delta", "partial_json": "{}"}}"#))
            .unwrap_err();
        assert_eq!(e.code, "tool_call.invalid_event");
        let e = acc
            .push(&ev(
                r#"{"type": "content_block_start", "index": "1", "content_block": {"type": "tool_use", "name": "f"}}"#,
            ))
            .unwrap_err();
        assert_eq!(e.code, "tool_call.invalid_event");
        // unrelated events are ignored
        assert!(acc.push(&ev(r#"{"type": "ping"}"#)).unwrap().is_empty());
        assert!(acc.finish().unwrap().is_empty());
        assert!(acc.finish().unwrap().is_empty());
        assert_eq!(acc.push(&ev(r#"{"type": "ping"}"#)).unwrap_err().code, "stream.closed");
    }

    #[test]
    fn missing_name_is_an_error() {
        let mut acc = ToolCallAccumulator::new(Provider::OpenAi);
        acc.push(&ev(r#"{"choices": [{"delta": {"tool_calls": [{"index": 0, "function": {"arguments": "{}"}}]}}]}"#))
            .unwrap();
        assert_eq!(acc.finish().unwrap_err().code, "tool_call.invalid_name");
    }

    #[test]
    fn partial_reports_progress() {
        let mut acc = ToolCallAccumulator::new(Provider::OpenAi);
        acc.push(&ev(r#"{"choices": [{"index": 0, "delta": {"tool_calls": [{"index": 0, "id": "c1", "type": "function", "function": {"name": "get_weather", "arguments": ""}}]}}]}"#)).unwrap();
        let p = acc.partial();
        assert_eq!(p.len(), 1);
        assert_eq!(p[0].arguments, Value::Object(vec![]));
        assert!(!p[0].complete);
        acc.push(&ev(r#"{"choices": [{"index": 0, "delta": {"tool_calls": [{"index": 0, "function": {"arguments": "{\"city\": \"Par"}}]}}]}"#)).unwrap();
        let p = acc.partial();
        assert_eq!(p[0].arguments, Value::Object(vec![("city".into(), Value::Str("Par".into()))]));
        acc.push(&ev(r#"{"choices": [{"index": 0, "delta": {"tool_calls": [{"index": 0, "function": {"arguments": "is\"}"}}]}}]}"#)).unwrap();
        let done = acc.finish().unwrap();
        assert_eq!(done.len(), 1);
        assert_eq!(done[0].id.as_deref(), Some("c1"));
        let p = acc.partial();
        assert!(p[0].complete);
    }

    #[test]
    fn chat_without_index_uses_ids() {
        let mut acc = ToolCallAccumulator::new(Provider::OpenAi);
        let a = acc.push(&ev(r#"{"choices": [{"delta": {"tool_calls": [{"id": "a", "function": {"name": "f", "arguments": "{\"x\": 1}"}}]}}]}"#)).unwrap();
        assert!(a.is_empty());
        let b = acc.push(&ev(r#"{"choices": [{"delta": {"tool_calls": [{"id": "b", "function": {"name": "g", "arguments": "{}"}}]}}]}"#)).unwrap();
        assert_eq!(b.len(), 1);
        assert_eq!((b[0].name.as_str(), b[0].index), ("f", 0));
        let c = acc.finish().unwrap();
        assert_eq!((c[0].name.as_str(), c[0].index), ("g", 1));
    }

    #[test]
    fn a_second_message_may_reuse_indices() {
        let mut acc = ToolCallAccumulator::new(Provider::Anthropic);
        for _ in 0..2 {
            acc.push(&ev(r#"{"type": "content_block_start", "index": 0, "content_block": {"type": "tool_use", "id": "t", "name": "f", "input": {}}}"#)).unwrap();
            assert_eq!(acc.push(&ev(r#"{"type": "content_block_stop", "index": 0}"#)).unwrap().len(), 1);
        }
        let mut acc = ToolCallAccumulator::new(Provider::OpenAiResponses);
        for id in ["fc_1", "fc_2"] {
            let added = format!(
                r#"{{"type": "response.output_item.added", "output_index": 0, "item": {{"type": "function_call", "id": "{id}", "call_id": "c", "name": "f", "arguments": ""}}}}"#
            );
            acc.push(&ev(&added)).unwrap();
            let done = format!(
                r#"{{"type": "response.function_call_arguments.done", "item_id": "{id}", "output_index": 0, "arguments": "{{}}"}}"#
            );
            assert_eq!(acc.push(&ev(&done)).unwrap().len(), 1);
        }
    }

    #[test]
    fn gemini_sdk_spelling_is_read() {
        let mut acc = ToolCallAccumulator::new(Provider::Gemini);
        let got = acc
            .push(&ev(r#"{"candidates": [{"content": {"parts": [{"text": "x", "function_call": null}, {"function_call": {"id": "g1", "name": "f", "args": {"a": 1}}}]}}]}"#))
            .unwrap();
        assert_eq!(got.len(), 1);
        assert_eq!((got[0].id.as_deref(), got[0].name.as_str(), got[0].index), (Some("g1"), "f", 0));
    }

    #[test]
    fn canonical_json_shape() {
        let call = CompletedCall { id: None, name: "f".into(), arguments: vec![], index: 2 };
        assert_eq!(call.into_value().to_json(), r#"{"id": null, "name": "f", "arguments": {}, "index": 2}"#);
    }
}
