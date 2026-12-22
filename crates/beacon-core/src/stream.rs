//! Incremental streaming engines: JSON, redaction and tool calls over a stream
//! of text chunks.
//!
//! Each engine is fed chunks as they arrive and does work proportional to the
//! new input, not to everything buffered so far. All three are deterministic
//! and keep the batch blocks as their definition:
//!
//! * [`JsonStream`]: after every chunk, `complete`/`consumed` equal
//!   [`parse_partial`] of the whole buffer, and the committed top-level items are
//!   exactly the items of that snapshot under the commit rule below. This is
//!   **chunk-boundary invariant**: the same bytes, split any way, commit the same
//!   items (except for an object with a duplicate key, whose member commits
//!   with its value as of the next member's start). A byte-level scanner tracks only structure (no values are built
//!   while scanning). A committed item is parsed once from its byte span. The
//!   best-value-so far is produced on demand by [`JsonStream::value_at`].
//! * [`RedactStream`]: the concatenation of everything it returns equals
//!   [`crate::redact::redact`] of the whole text, for any chunking, provided no
//!   sensitive match is longer than `max_secret_len` code points. Each step
//!   rescans only a bounded window, so cost is linear in the input.
//! * [`ToolCallStream`]: for `hermes`, `bracket` (JSON form) and `xml_invoke`
//!   it scans each byte once with a cursor and hands only a completed call's
//!   span to the format's parser, so total work is linear in the input. Every
//!   other format, and text that mixes formats, re-reads the buffer with
//!   [`crate::parse_tool_call::parse_all`] when a chunk contains a delimiter
//!   that can close a call (`)`, `}`, `]` or `>`), and always at close. Calls
//!   are emitted in text order, never half-formed, and equal `parse_all` of the
//!   whole text for any chunking.
//!
//! Commit rule (JSON): an element of a top-level array (or `(key, value)` member
//! of a top-level object) is committed once a following element has started or
//! the container is complete; at close, the remaining items flush. A top-level
//! scalar commits only at close, and only if it parsed completely.

#[cfg(feature = "engine")]
use std::collections::HashMap;

use crate::error::BlockError;
#[cfg(feature = "engine")]
use crate::parse_tool_call::{self, BlockKind, ToolCall};
#[cfg(feature = "engine")]
use crate::partial::{MAX_DEPTH, Partial, parse_partial};
#[cfg(feature = "blocks")]
use crate::redact::{CompiledSpec, IncrementalFinder, Spec, check_replacement, render_replacement};
#[cfg(feature = "engine")]
use crate::value::Value;

fn closed_err(what: &str) -> BlockError {
    BlockError::invalid_argument("stream.closed", format!("cannot feed a closed {what}"))
}

// ===================================================================== JSON

/// One committed top-level item.
#[cfg(feature = "engine")]
#[derive(Debug, Clone, PartialEq)]
pub enum Committed {
    /// An element of a top-level array, or a top-level scalar.
    Item(Value),
    /// A `(key, value)` member of a top-level object.
    Member(String, Value),
}

/// The state after one [`JsonStream::feed`] or [`JsonStream::close`].
#[cfg(feature = "engine")]
#[derive(Debug, Clone, PartialEq)]
pub struct JsonUpdate {
    /// Whether the buffer is one complete JSON value (as [`parse_partial`]).
    pub complete: bool,
    /// Code points consumed into the value so far (as [`parse_partial`]).
    pub consumed: usize,
    /// Items that settled in this update, in order, each exactly once.
    pub committed: Vec<Committed>,
    /// Bytes buffered at this update: [`JsonStream::value_at`] of this length
    /// is the value at this update.
    pub buffered: usize,
}

#[cfg(feature = "engine")]
impl Committed {
    /// The canonical JSON form the bindings share: an item is its value, a
    /// member is the pair `[key, value]`.
    pub fn into_value(self) -> Value {
        match self {
            Committed::Item(v) => v,
            Committed::Member(k, v) => Value::Array(vec![Value::Str(k), v]),
        }
    }
}

#[cfg(feature = "engine")]
impl JsonUpdate {
    /// The canonical JSON form the bindings share:
    /// `{"complete", "consumed", "committed", "buffered"}`.
    pub fn into_value(self) -> Value {
        let int = |n: usize| Value::Int(i64::try_from(n).unwrap_or(i64::MAX));
        Value::Object(vec![
            ("complete".to_string(), Value::Bool(self.complete)),
            ("consumed".to_string(), int(self.consumed)),
            ("committed".to_string(), Value::Array(self.committed.into_iter().map(Committed::into_value).collect())),
            ("buffered".to_string(), int(self.buffered)),
        ])
    }
}

#[cfg(feature = "engine")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Array,
    Object,
}

/// Where a container frame is in its loop. Mirrors the control flow of the
/// recursive parser in [`crate::partial`] exactly.
#[cfg(feature = "engine")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    /// Top of the array loop (after `[` or `,`): a value or `]`.
    ArrStart,
    /// An element is being parsed (a leaf token or a nested frame).
    ArrValue,
    /// After an element: `,` or `]`.
    ArrAfter,
    /// Top of the object loop (after `{` or `,`): a key or `}`.
    ObjStart,
    /// The key string is being scanned.
    ObjKey,
    /// After the key: `:`.
    ObjAfterKey,
    /// After `:`: the value.
    ObjBeforeValue,
    /// The value is being parsed.
    ObjValue,
    /// After a member: `,` or `}`.
    ObjAfter,
}

/// A scalar token still being scanned.
#[cfg(feature = "engine")]
#[derive(Debug, Clone, Copy)]
enum Leaf {
    /// A string; `start` is the opening quote, `escape` is set when the last
    /// scanned byte was a backslash.
    Str {
        start: usize,
        escape: bool,
    },
    Num {
        start: usize,
    },
    Lit {
        start: usize,
        word: &'static str,
    },
}

#[cfg(feature = "engine")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    /// Only whitespace so far.
    Start,
    /// The top-level value is in progress.
    Value,
    /// The top-level value ended at `done_end`.
    Done,
    /// The text does not start with a JSON value: the value is `null` forever.
    NoValue,
    /// Nesting exceeded [`MAX_DEPTH`]: everything after is swallowed.
    Abyss,
}

/// Incremental [`parse_partial`] with committed top-level items.
#[cfg(feature = "engine")]
#[derive(Debug, Clone)]
pub struct JsonStream {
    buf: String,
    chars: usize,
    pos: usize,
    phase: Phase,
    stack: Vec<(Kind, State)>,
    leaf: Option<Leaf>,
    /// Kind of the top-level container, if the value is one.
    root_kind: Option<Kind>,
    /// Byte offset where the current top-level child value starts.
    child_start: usize,
    /// Finished top-level array elements, as byte spans.
    items: Vec<(usize, usize)>,
    /// Finished top-level object members: key and value span (last value wins
    /// for a repeated key, as in [`parse_partial`]).
    entries: Vec<(String, usize, usize)>,
    index: HashMap<String, usize>,
    /// Decoded key of the top-level member in progress.
    pending_key: Option<String>,
    done_end: usize,
    done_end_chars: usize,
    trailing_ws: bool,
    closed: bool,
    emitted: usize,
}

#[cfg(feature = "engine")]
impl Default for JsonStream {
    fn default() -> Self {
        Self::new()
    }
}

/// What the in-progress part of the value would contribute if the input ended
/// now: whether it yields a value, where parsing stopped, and whether it was
/// cut off.
#[cfg(feature = "engine")]
struct Tail {
    yields: bool,
    end: usize,
    truncated: bool,
}

/// Whether scanning the number at `start` reaches the end of the buffer (so
/// more input could still change it). Mirrors `Partial::parse_number`.
#[cfg(feature = "engine")]
fn number_pending(b: &[u8], start: usize) -> bool {
    let digits = |i: &mut usize| {
        while matches!(b.get(*i), Some(b'0'..=b'9')) {
            *i += 1;
        }
    };
    let mut i = start;
    if b.get(i) == Some(&b'-') {
        i += 1;
    }
    match b.get(i) {
        None => return true,
        Some(b'0') => i += 1,
        Some(b'1'..=b'9') => digits(&mut i),
        Some(_) => return false,
    }
    match b.get(i) {
        None => return true,
        Some(b'.') => {
            i += 1;
            match b.get(i) {
                None => return true,
                Some(b'0'..=b'9') => digits(&mut i),
                Some(_) => return false,
            }
        }
        Some(_) => {}
    }
    match b.get(i) {
        None => true,
        Some(b'e' | b'E') => {
            i += 1;
            if matches!(b.get(i), Some(b'+' | b'-')) {
                i += 1;
            }
            match b.get(i) {
                None => true,
                Some(b'0'..=b'9') => {
                    digits(&mut i);
                    i >= b.len()
                }
                Some(_) => false,
            }
        }
        Some(_) => false,
    }
}

#[cfg(feature = "engine")]
impl JsonStream {
    pub fn new() -> Self {
        JsonStream {
            buf: String::new(),
            chars: 0,
            pos: 0,
            phase: Phase::Start,
            stack: Vec::new(),
            leaf: None,
            root_kind: None,
            child_start: 0,
            items: Vec::new(),
            entries: Vec::new(),
            index: HashMap::new(),
            pending_key: None,
            done_end: 0,
            done_end_chars: 0,
            trailing_ws: true,
            closed: false,
            emitted: 0,
        }
    }

    /// Appends `chunk` and returns the update. Errors once closed.
    pub fn feed(&mut self, chunk: &str) -> Result<JsonUpdate, BlockError> {
        if self.closed {
            return Err(closed_err("stream"));
        }
        self.buf.push_str(chunk);
        self.chars += chunk.chars().count();
        self.advance();
        Ok(self.update(false))
    }

    /// Marks the stream ended and flushes the remaining items. Idempotent.
    pub fn close(&mut self) -> JsonUpdate {
        self.closed = true;
        self.update(true)
    }

    pub fn is_closed(&self) -> bool {
        self.closed
    }

    /// The whole buffer.
    pub fn buffer(&self) -> &str {
        &self.buf
    }

    /// Code points buffered.
    pub fn buffered_chars(&self) -> usize {
        self.chars
    }

    /// Top-level items emitted so far (the commit cursor).
    pub fn emitted(&self) -> usize {
        self.emitted
    }

    /// The best value of the first `len` buffered bytes: [`parse_partial`] of
    /// that prefix. `len` is a [`JsonUpdate::buffered`]; out-of-range or
    /// non-boundary lengths are clamped to the buffer.
    pub fn value_at(&self, len: usize) -> Value {
        let prefix = self.buf.get(..len).unwrap_or(&self.buf);
        parse_partial(prefix).value
    }

    // ----------------------------------------------------------- scanning

    fn bytes(&self) -> &[u8] {
        self.buf.as_bytes()
    }

    fn peek(&self) -> Option<u8> {
        self.bytes().get(self.pos).copied()
    }

    fn skip_ws(&mut self) {
        while matches!(self.peek(), Some(b' ' | b'\t' | b'\n' | b'\r')) {
            self.pos += 1;
        }
    }

    fn chars_upto(&self, byte: usize) -> usize {
        self.chars - self.buf.get(byte..).map_or(0, |s| s.chars().count())
    }

    fn set_state(&mut self, state: State) {
        if let Some(top) = self.stack.last_mut() {
            top.1 = state;
        }
    }

    fn advance(&mut self) {
        loop {
            let progressed = match self.phase {
                Phase::Start => {
                    self.skip_ws();
                    if self.peek().is_none() {
                        return;
                    }
                    self.phase = Phase::Value;
                    self.begin_value();
                    true
                }
                Phase::Value => self.step(),
                Phase::Done => {
                    if self.trailing_ws {
                        self.skip_ws();
                        if self.peek().is_some() {
                            self.trailing_ws = false;
                        }
                    }
                    self.pos = self.buf.len();
                    return;
                }
                Phase::NoValue | Phase::Abyss => {
                    self.pos = self.buf.len();
                    return;
                }
            };
            if !progressed {
                return;
            }
        }
    }

    /// One step of the frame / leaf machine; false when it needs more input.
    fn step(&mut self) -> bool {
        if let Some(leaf) = self.leaf {
            return self.step_leaf(leaf);
        }
        let Some(&(_, state)) = self.stack.last() else {
            return false;
        };
        self.skip_ws();
        let Some(b) = self.peek() else {
            return false;
        };
        match state {
            State::ArrStart => {
                if b == b']' {
                    self.pos += 1;
                    self.frame_return();
                } else {
                    self.set_state(State::ArrValue);
                    self.begin_child();
                }
            }
            State::ArrAfter => match b {
                b',' => {
                    self.pos += 1;
                    self.set_state(State::ArrStart);
                }
                b']' => {
                    self.pos += 1;
                    self.frame_return();
                }
                _ => self.frame_return(),
            },
            State::ObjStart => match b {
                b'}' => {
                    self.pos += 1;
                    self.frame_return();
                }
                b'"' => {
                    self.set_state(State::ObjKey);
                    self.leaf = Some(Leaf::Str { start: self.pos, escape: false });
                    self.pos += 1;
                }
                _ => self.frame_return(),
            },
            State::ObjAfterKey => {
                if b == b':' {
                    self.pos += 1;
                    self.set_state(State::ObjBeforeValue);
                } else {
                    self.frame_return();
                }
            }
            State::ObjBeforeValue => {
                self.set_state(State::ObjValue);
                self.begin_child();
            }
            State::ObjAfter => match b {
                b',' => {
                    self.pos += 1;
                    self.set_state(State::ObjStart);
                }
                b'}' => {
                    self.pos += 1;
                    self.frame_return();
                }
                _ => self.frame_return(),
            },
            // A child is in progress: it is a leaf (handled above) or a deeper
            // frame (on top of this one), so these states are never on top.
            State::ArrValue | State::ObjKey | State::ObjValue => return false,
        }
        true
    }

    fn begin_child(&mut self) {
        if self.stack.len() == 1 {
            self.child_start = self.pos;
        }
        self.begin_value();
    }

    /// Starts a value at `pos` (a byte is present).
    fn begin_value(&mut self) {
        let Some(b) = self.peek() else {
            return;
        };
        let start = self.pos;
        match b {
            b'{' | b'[' => {
                if self.stack.len() + 1 > MAX_DEPTH {
                    self.phase = Phase::Abyss;
                    self.pos = self.buf.len();
                    return;
                }
                let (kind, state) =
                    if b == b'[' { (Kind::Array, State::ArrStart) } else { (Kind::Object, State::ObjStart) };
                if self.stack.is_empty() {
                    self.root_kind = Some(kind);
                }
                self.stack.push((kind, state));
                self.pos += 1;
            }
            b'"' => {
                self.leaf = Some(Leaf::Str { start, escape: false });
                self.pos += 1;
            }
            b't' => self.leaf = Some(Leaf::Lit { start, word: "true" }),
            b'f' => self.leaf = Some(Leaf::Lit { start, word: "false" }),
            b'n' => self.leaf = Some(Leaf::Lit { start, word: "null" }),
            b'-' | b'0'..=b'9' => self.leaf = Some(Leaf::Num { start }),
            _ => self.child_none(),
        }
    }

    fn step_leaf(&mut self, leaf: Leaf) -> bool {
        let len = self.buf.len();
        match leaf {
            Leaf::Str { start, escape } => {
                let mut i = self.pos;
                let mut escape = escape;
                loop {
                    if escape {
                        if i >= len {
                            break;
                        }
                        i += 1;
                        escape = false;
                    }
                    let found =
                        self.bytes().get(i..).and_then(|rest| rest.iter().position(|&c| c == b'"' || c == b'\\'));
                    match found {
                        None => {
                            i = len;
                            break;
                        }
                        Some(off) => {
                            let j = i + off;
                            if self.bytes()[j] == b'"' {
                                self.pos = j + 1;
                                self.leaf = None;
                                self.string_done(start);
                                return true;
                            }
                            i = j + 1;
                            escape = true;
                        }
                    }
                }
                self.pos = i;
                self.leaf = Some(Leaf::Str { start, escape });
                false
            }
            Leaf::Num { start } => {
                if number_pending(self.bytes(), start) {
                    self.pos = len;
                    return false;
                }
                let mut p = Partial::new(&self.buf);
                p.pos = start;
                let value = p.parse_number();
                let end = p.pos;
                self.pos = end;
                self.leaf = None;
                if value.is_some() {
                    self.child_done();
                } else {
                    self.child_none();
                }
                true
            }
            Leaf::Lit { start, word } => {
                let rest = self.bytes().get(start..).unwrap_or(&[]);
                if rest.len() < word.len() && word.as_bytes().starts_with(rest) {
                    self.pos = len;
                    return false; // a prefix of the literal: wait for more
                }
                let matched = rest.get(..word.len()) == Some(word.as_bytes());
                self.leaf = None;
                if matched {
                    self.pos = start + word.len();
                    self.child_done();
                } else {
                    self.pos = start;
                    self.child_none();
                }
                true
            }
        }
    }

    fn string_done(&mut self, start: usize) {
        if let Some(&(Kind::Object, State::ObjKey)) = self.stack.last() {
            if self.stack.len() == 1 {
                let mut p = Partial::new(&self.buf);
                p.pos = start;
                self.pending_key = Some(p.parse_string());
            }
            self.set_state(State::ObjAfterKey);
        } else {
            self.child_done();
        }
    }

    /// A value finished at `pos`: hand it to the enclosing frame, or finish the
    /// top-level value.
    fn child_done(&mut self) {
        let is_root = self.stack.len() == 1;
        let (start, end) = (self.child_start, self.pos);
        match self.stack.last().map(|f| f.1) {
            None => self.finish_root(),
            Some(State::ArrValue) => {
                if is_root {
                    self.items.push((start, end));
                }
                self.set_state(State::ArrAfter);
            }
            Some(State::ObjValue) => {
                let key = if is_root { self.pending_key.take() } else { None };
                if let Some(key) = key {
                    match self.index.get(&key) {
                        Some(&i) => {
                            if let Some(slot) = self.entries.get_mut(i) {
                                slot.1 = start;
                                slot.2 = end;
                            }
                        }
                        None => {
                            self.index.insert(key.clone(), self.entries.len());
                            self.entries.push((key, start, end));
                        }
                    }
                }
                self.set_state(State::ObjAfter);
            }
            Some(_) => {}
        }
    }

    /// The value attempt at `pos` is not a value (decided, input present): the
    /// enclosing frame stops here, or there is no top-level value at all.
    fn child_none(&mut self) {
        if self.stack.is_empty() {
            self.phase = Phase::NoValue;
            self.pos = self.buf.len();
        } else {
            self.frame_return();
        }
    }

    /// The top frame returns its value at `pos` (closed, or stopped at a byte
    /// it does not accept).
    fn frame_return(&mut self) {
        self.stack.pop();
        if self.stack.is_empty() {
            self.finish_root();
        } else {
            self.child_done();
        }
    }

    fn finish_root(&mut self) {
        self.phase = Phase::Done;
        self.done_end = self.pos;
        self.done_end_chars = self.chars_upto(self.pos);
        self.trailing_ws = true;
    }

    // ----------------------------------------------------------- snapshot

    /// What the in-progress tail contributes if the input ended now.
    fn tail(&self) -> Tail {
        let len = self.buf.len();
        match self.leaf {
            Some(Leaf::Str { .. }) => Tail { yields: true, end: len, truncated: true },
            Some(Leaf::Lit { .. }) => Tail { yields: false, end: len, truncated: true },
            Some(Leaf::Num { start }) => {
                let mut p = Partial::new(&self.buf);
                p.pos = start;
                let value = p.parse_number();
                Tail { yields: value.is_some(), end: p.pos, truncated: p.truncated }
            }
            None => Tail { yields: false, end: len, truncated: true },
        }
    }

    /// `(complete, consumed, len)` of [`parse_partial`] of the buffer, where
    /// `len` is the top-level container's length (`None` for a non-container).
    fn summary(&self) -> (bool, usize, Option<usize>) {
        let root_len = |child_yields: bool, state: Option<State>| -> Option<usize> {
            match self.root_kind? {
                Kind::Array => Some(self.items.len() + usize::from(child_yields)),
                Kind::Object => {
                    let adds = child_yields
                        && state == Some(State::ObjValue)
                        && self.pending_key.as_ref().is_some_and(|k| !self.index.contains_key(k));
                    Some(self.entries.len() + usize::from(adds))
                }
            }
        };
        match self.phase {
            Phase::Start | Phase::NoValue => (false, 0, None),
            Phase::Done => {
                let len = match self.root_kind {
                    Some(Kind::Array) => Some(self.items.len()),
                    Some(Kind::Object) => Some(self.entries.len()),
                    None => None,
                };
                (self.trailing_ws, self.done_end_chars, len)
            }
            Phase::Abyss => {
                let state = self.stack.first().map(|f| f.1);
                (false, self.chars, root_len(true, state))
            }
            Phase::Value => {
                let tail = self.tail();
                if self.stack.is_empty() {
                    // a top-level scalar in progress
                    if !tail.yields {
                        return (false, 0, None);
                    }
                    let rest_ws = self
                        .bytes()
                        .get(tail.end..)
                        .is_some_and(|r| r.iter().all(|c| matches!(c, b' ' | b'\t' | b'\n' | b'\r')));
                    return (!tail.truncated && rest_ws, self.chars_upto(tail.end), None);
                }
                let root_state = self.stack.first().map(|f| f.1);
                let child_yields = if self.stack.len() > 1 {
                    true
                } else {
                    self.leaf.is_some() && root_state != Some(State::ObjKey) && tail.yields
                };
                (false, self.chars_upto(tail.end), root_len(child_yields, root_state))
            }
        }
    }

    fn update(&mut self, closed: bool) -> JsonUpdate {
        let (complete, consumed, len) = self.summary();
        let count = match len {
            Some(n) => {
                if complete || closed {
                    n
                } else {
                    n.saturating_sub(1)
                }
            }
            None => usize::from(closed && complete),
        };
        let committed = if count > self.emitted { self.items_range(self.emitted, count, len) } else { Vec::new() };
        // The cursor never moves back: trailing garbage after a complete value
        // makes it incomplete again (count drops by one), and that last item
        // must not be emitted a second time at close.
        self.emitted = self.emitted.max(count);
        JsonUpdate { complete, consumed, committed, buffered: self.buf.len() }
    }

    /// Top-level items `a..b` of the current snapshot. Finished items are
    /// parsed from their spans; anything involving the in-progress tail (or a
    /// repeated key it overrides) is read from a full snapshot.
    fn items_range(&self, a: usize, b: usize, len: Option<usize>) -> Vec<Committed> {
        let span = |s: usize, e: usize| parse_partial(self.buf.get(s..e).unwrap_or("")).value;
        let from_spans = match (len, self.root_kind) {
            (None, _) | (_, None) => false,
            (Some(_), Some(Kind::Array)) => b <= self.items.len(),
            (Some(_), Some(Kind::Object)) => {
                let overridden = self.phase == Phase::Value
                    && self.stack.first().map(|f| f.1) == Some(State::ObjValue)
                    && self.pending_key.as_ref().and_then(|k| self.index.get(k)).is_some_and(|&k| a <= k && k < b);
                b <= self.entries.len() && !overridden
            }
        };
        if from_spans {
            return match self.root_kind {
                Some(Kind::Array) => {
                    self.items.get(a..b).unwrap_or(&[]).iter().map(|&(s, e)| Committed::Item(span(s, e))).collect()
                }
                _ => self
                    .entries
                    .get(a..b)
                    .unwrap_or(&[])
                    .iter()
                    .map(|(k, s, e)| Committed::Member(k.clone(), span(*s, *e)))
                    .collect(),
            };
        }
        match parse_partial(&self.buf).value {
            Value::Array(items) => items.into_iter().skip(a).take(b - a).map(Committed::Item).collect(),
            Value::Object(entries) => {
                entries.into_iter().skip(a).take(b - a).map(|(k, v)| Committed::Member(k, v)).collect()
            }
            scalar => vec![Committed::Item(scalar)],
        }
    }
}

// ===================================================================== redaction

/// Streaming redaction: returns text that is safe to emit, never splitting a
/// sensitive match across what it returns.
///
/// Text is finalized in steps. Once `2 * max_secret_len` code points are
/// unfinalized, the cut moves to `max_secret_len` code points before the end
/// (or past the end of a match straddling that point) and the text up to the
/// cut is redacted and returned; [`Self::close`] flushes the rest.
///
/// Each detector keeps its own position in a single left-to-right scan, and a
/// match is merged only once every detector has scanned past its start, so the
/// result is exactly [`crate::redact::redact`] of the whole text whenever no
/// candidate match is longer than `max_secret_len` code points. Each step scans
/// O(`max_secret_len`) new text per detector: the stream is linear.
#[cfg(feature = "blocks")]
pub struct RedactStream {
    finder: IncrementalFinder,
    replacement: String,
    hold: usize,
    batch: usize,
    /// Retained text (a suffix of the stream; old text is compacted away).
    text: String,
    chars: usize,
    /// Finalized boundary (byte offset into `text`; code points overall).
    cut: usize,
    cut_chars: usize,
    closed: bool,
}

#[cfg(feature = "blocks")]
impl RedactStream {
    pub fn new(spec: &Spec<'_>, replacement: &str, max_secret_len: usize) -> Result<Self, BlockError> {
        if max_secret_len == 0 {
            return Err(BlockError::invalid_argument("stream.invalid_max_secret_len", "max_secret_len must be >= 1"));
        }
        check_replacement(replacement)?;
        Ok(RedactStream {
            finder: IncrementalFinder::new(CompiledSpec::compile(spec)?),
            replacement: replacement.to_string(),
            hold: max_secret_len,
            batch: max_secret_len,
            text: String::new(),
            chars: 0,
            cut: 0,
            cut_chars: 0,
            closed: false,
        })
    }

    /// Appends `chunk`; returns the newly finalized, redacted text (often empty).
    pub fn feed(&mut self, chunk: &str) -> Result<String, BlockError> {
        if self.closed {
            return Err(closed_err("StreamRedactor"));
        }
        self.text.push_str(chunk);
        self.chars += chunk.chars().count();
        if self.chars - self.cut_chars >= self.hold.saturating_add(self.batch) {
            return Ok(self.flush(false));
        }
        Ok(String::new())
    }

    /// Redacts and returns the remaining text. Idempotent.
    pub fn close(&mut self) -> String {
        let out = self.flush(true);
        self.closed = true;
        out
    }

    pub fn is_closed(&self) -> bool {
        self.closed
    }

    /// Code points received so far.
    pub fn buffered_chars(&self) -> usize {
        self.chars
    }

    /// Code points finalized (returned, redacted) so far.
    pub fn finalized_chars(&self) -> usize {
        self.cut_chars
    }

    /// Byte offset of the char boundary `n` code points before `byte`.
    fn back(&self, byte: usize, n: usize) -> usize {
        let head = self.text.get(..byte).unwrap_or("");
        if n == 0 {
            return head.len();
        }
        head.char_indices().rev().nth(n - 1).map_or(0, |(i, _)| i)
    }

    fn flush(&mut self, last: bool) -> String {
        let len = self.text.len();
        let target = if last { len } else { self.back(len, self.hold) };
        if target <= self.cut {
            return String::new();
        }
        self.finder.advance(&self.text, target, last);
        // never finalize past a scan that is still waiting on more text
        let mut cut = if last { target } else { target.min(self.finder.frontier()) };
        if cut <= self.cut {
            return String::new();
        }
        if !last {
            for m in &self.finder.kept {
                if m.start < cut && cut < m.end {
                    cut = m.end;
                    break;
                }
                if m.start >= cut {
                    break;
                }
            }
        }
        let done = self.finder.kept.iter().take_while(|m| m.end <= cut).count();
        let mut out = String::with_capacity(cut - self.cut);
        let mut cursor = self.cut;
        for m in self.finder.kept.drain(..done) {
            if m.start < cursor {
                continue; // already finalized (cannot happen: the cut never splits a match)
            }
            out.push_str(&self.text[cursor..m.start]);
            render_replacement(&self.replacement, &m.label, &self.text[m.start..m.end], &mut out);
            cursor = m.end;
        }
        out.push_str(&self.text[cursor..cut]);
        self.cut_chars += self.text[self.cut..cut].chars().count();
        self.cut = cut;
        self.compact();
        out
    }

    /// Drops text no future step can look at (keeping one code point of
    /// context before it), once that is at least half the buffer.
    fn compact(&mut self) {
        let keep_from = self.back(self.cut.min(self.finder.horizon()), 1);
        if keep_from > 0 && keep_from * 2 >= self.text.len() {
            self.text.drain(..keep_from);
            self.cut -= keep_from;
            self.finder.shift(keep_from);
        }
    }
}

// ===================================================================== tool calls

/// Streaming tool-call detection over [`parse_tool_call::parse_all`].
///
/// Block formats with explicit delimiters (`hermes`, `bracket` in its JSON
/// form, `xml_invoke`) are scanned once, with a cursor: only bytes not yet
/// seen are examined, and a block is handed to its format's parser when its
/// closing delimiter arrives (a `hermes`/`bracket` call whose JSON is already
/// complete is handed over then, as soon as its last `}`/`]` arrives, just as
/// the whole-buffer parse would report it). Total work is linear in the input.
///
/// Everything else (raw JSON, Python-style calls, `llama`, `mistral`, the
/// model-template formats, and any text where the fast path cannot be proven
/// equal to the whole-buffer parse) uses the older path: re-parse the whole
/// buffer when a chunk contains a delimiter that can close a call.
#[cfg(feature = "engine")]
#[derive(Debug, Clone)]
pub struct ToolCallStream {
    buf: String,
    chars: usize,
    emitted: usize,
    closed: bool,
    mode: Mode,
    /// Scan position: every byte before it has been examined.
    cursor: usize,
    open: Option<OpenBlock>,
    /// Calls of closed blocks, held while a later block is incomplete (the
    /// whole-buffer parse reports nothing until every block parses).
    pending: Vec<ToolCall>,
}

#[cfg(feature = "engine")]
impl Default for ToolCallStream {
    fn default() -> Self {
        Self::new()
    }
}

/// How the stream finds calls.
#[cfg(feature = "engine")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    /// No tagged marker seen yet and nothing emitted: whole-buffer parse per
    /// closing chunk while the cursor looks for the first marker.
    Plain,
    /// Inside the linear scan.
    Tagged,
    /// Whole-buffer parse per closing chunk, for the rest of the stream.
    Fallback,
}

#[cfg(feature = "engine")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Marker {
    Block(BlockKind),
    /// A format the scan does not handle (or one that changes how the whole
    /// buffer is read): use the whole-buffer parse.
    Other,
}

#[cfg(feature = "engine")]
const MARKERS: [(&str, Marker); 8] = [
    ("<tool_call>", Marker::Block(BlockKind::Hermes)),
    ("[TOOL_CALL]", Marker::Block(BlockKind::Bracket)),
    ("<invoke", Marker::Block(BlockKind::Invoke)),
    ("[TOOL_CALLS]", Marker::Other),
    ("<|python_tag|>", Marker::Other),
    ("to=functions.", Marker::Other),
    ("<｜tool▁call▁begin｜>", Marker::Other),
    ("<|tool_call_begin|>", Marker::Other),
];

#[cfg(feature = "engine")]
enum Probe {
    /// The open block's closing delimiter, of this many bytes.
    Close(usize),
    Marker(Marker, usize),
    /// The buffer ends inside something that may become a delimiter.
    Wait,
    No,
}

/// Whether a delimiter or marker can start at this byte.
#[cfg(feature = "engine")]
fn starts_delimiter(b: u8) -> bool {
    matches!(b, b'<' | b'[' | b't' | 0xEF)
}

/// Classifies the text starting at a candidate byte.
#[cfg(feature = "engine")]
fn probe(rest: &[u8], close: Option<&str>) -> Probe {
    let mut wait = false;
    if let Some(c) = close.map(str::as_bytes) {
        if rest.starts_with(c) {
            return Probe::Close(c.len());
        }
        wait |= rest.len() < c.len() && c.starts_with(rest);
    }
    for (pat, marker) in MARKERS {
        let pat = pat.as_bytes();
        if rest.starts_with(pat) {
            if marker != Marker::Block(BlockKind::Invoke) {
                return Probe::Marker(marker, pat.len());
            }
            // `<invoke` only opens a call before whitespace or `>`.
            match rest.get(pat.len()) {
                None => wait = true,
                Some(b' ' | b'\t' | b'\n' | b'\r' | b'>') => return Probe::Marker(marker, pat.len()),
                Some(_) => {}
            }
        } else {
            wait |= rest.len() < pat.len() && pat.starts_with(rest);
        }
    }
    if wait { Probe::Wait } else { Probe::No }
}

/// A tagged block whose closing delimiter has not arrived.
#[cfg(feature = "engine")]
#[derive(Debug, Clone)]
struct OpenBlock {
    kind: BlockKind,
    /// Offset of the opening delimiter.
    start: usize,
    content_start: usize,
    /// `xml_invoke` only: still inside the `<invoke ...>` start tag.
    in_tag: bool,
    /// JSON blocks: tracks the content's top-level value.
    lead_seen: bool,
    depth: usize,
    in_str: bool,
    escaped: bool,
    value_done: bool,
    /// The complete value has been tried against the parser.
    attempted: bool,
    /// Calls already emitted from this block, before its closing delimiter.
    early: usize,
}

#[cfg(feature = "engine")]
impl OpenBlock {
    fn new(kind: BlockKind, start: usize, content_start: usize) -> Self {
        OpenBlock {
            kind,
            start,
            content_start,
            in_tag: kind == BlockKind::Invoke,
            lead_seen: false,
            depth: 0,
            in_str: false,
            escaped: false,
            value_done: false,
            attempted: false,
            early: 0,
        }
    }

    fn close(&self) -> Option<&'static str> {
        match self.kind {
            BlockKind::Hermes => Some("</tool_call>"),
            BlockKind::Bracket => Some("[/TOOL_CALL]"),
            BlockKind::Invoke if self.in_tag => None,
            BlockKind::Invoke => Some("</invoke>"),
        }
    }

    /// Tracks the top-level JSON value of the content. `false` if the
    /// content does not start with `{` or `[` (not the JSON form).
    fn track(&mut self, b: u8) -> bool {
        if self.value_done {
            return true;
        }
        if !self.lead_seen {
            match b {
                b' ' | b'\t' | b'\n' | b'\r' => {}
                b'{' | b'[' => {
                    self.lead_seen = true;
                    self.depth = 1;
                }
                _ => return false,
            }
            return true;
        }
        if self.in_str {
            if self.escaped {
                self.escaped = false;
            } else if b == b'\\' {
                self.escaped = true;
            } else if b == b'"' {
                self.in_str = false;
            }
            return true;
        }
        match b {
            b'"' => self.in_str = true,
            b'{' | b'[' => self.depth += 1,
            b'}' | b']' => {
                self.depth = self.depth.saturating_sub(1);
                self.value_done = self.depth == 0;
            }
            _ => {}
        }
        true
    }
}

#[cfg(feature = "engine")]
fn may_close_a_call(chunk: &str) -> bool {
    chunk.bytes().any(|b| matches!(b, b')' | b'}' | b']' | b'>'))
}

#[cfg(feature = "engine")]
impl ToolCallStream {
    pub fn new() -> Self {
        ToolCallStream {
            buf: String::new(),
            chars: 0,
            emitted: 0,
            closed: false,
            mode: Mode::Plain,
            cursor: 0,
            open: None,
            pending: Vec::new(),
        }
    }

    /// Appends `chunk`; returns the tool calls that are newly complete.
    pub fn feed(&mut self, chunk: &str) -> Result<Vec<ToolCall>, BlockError> {
        if self.closed {
            return Err(closed_err("StreamToolCalls"));
        }
        self.buf.push_str(chunk);
        self.chars += chunk.chars().count();
        let mut out = Vec::new();
        if self.mode == Mode::Plain {
            self.find_first_marker();
        }
        if self.mode == Mode::Tagged {
            self.scan(&mut out);
        }
        if self.mode != Mode::Tagged && may_close_a_call(chunk) {
            let new = self.flush(false);
            if self.mode == Mode::Plain && !new.is_empty() {
                // Calls found without any marker: later markers would change
                // what the whole buffer means, so stay on the whole-buffer parse.
                self.mode = Mode::Fallback;
            }
            out.extend(new);
        }
        Ok(out)
    }

    /// Re-reads the whole buffer and returns any calls not yet emitted.
    /// Idempotent.
    pub fn close(&mut self) -> Vec<ToolCall> {
        let out = self.flush(true);
        self.closed = true;
        out
    }

    pub fn is_closed(&self) -> bool {
        self.closed
    }

    pub fn buffered_chars(&self) -> usize {
        self.chars
    }

    pub fn emitted(&self) -> usize {
        self.emitted
    }

    fn flush(&mut self, last: bool) -> Vec<ToolCall> {
        // parse_all is all-or-nothing: an error means the buffer ends in an
        // incomplete or malformed call, so hold until it completes.
        let Ok(mut calls) = parse_tool_call::parse_all(&self.buf) else {
            return Vec::new();
        };
        // A `glm` call collects arguments until its `</tool_call>`: until
        // then the call in hand is only a prefix of the final one.
        if !last && calls.last().is_some_and(|c| c.format == "glm") && self.in_open_tool_call() {
            calls.pop();
        }
        let count = calls.len();
        let new = calls.into_iter().skip(self.emitted).collect();
        self.emitted = self.emitted.max(count); // never re-emit a call
        new
    }

    /// Plain mode: advances the cursor to the first tagged marker. A marker
    /// the scan handles starts it; any other marker selects the fallback.
    fn find_first_marker(&mut self) {
        let bytes = self.buf.as_bytes();
        let mut p = self.cursor;
        while let Some(rel) = bytes[p..].iter().position(|&b| starts_delimiter(b)) {
            p += rel;
            match probe(&bytes[p..], None) {
                Probe::Wait => {
                    // A marker may still be arriving.
                    self.cursor = p;
                    return;
                }
                Probe::No | Probe::Close(_) => p += 1,
                Probe::Marker(Marker::Other, _) => {
                    self.mode = Mode::Fallback;
                    return;
                }
                Probe::Marker(Marker::Block(kind), len) => {
                    self.mode = Mode::Tagged;
                    self.open = Some(OpenBlock::new(kind, p, p + len));
                    self.cursor = p + len;
                    return;
                }
            }
        }
        self.cursor = bytes.len();
    }

    /// Tagged mode: examines bytes from the cursor, handing each completed
    /// block to its parser. Leaves the mode as `Fallback` if anything is not
    /// provably what the whole-buffer parse would see.
    fn scan(&mut self, out: &mut Vec<ToolCall>) {
        let len = self.buf.len();
        let mut p = self.cursor;
        let mut open = self.open.take();
        while p < len {
            let bytes = self.buf.as_bytes();
            let Some(block) = open.as_mut() else {
                let Some(rel) = bytes[p..].iter().position(|&b| starts_delimiter(b)) else {
                    p = len;
                    break;
                };
                p += rel;
                match probe(&bytes[p..], None) {
                    Probe::Wait => break,
                    Probe::No | Probe::Close(_) => p += 1,
                    Probe::Marker(Marker::Other, _) => {
                        self.mode = Mode::Fallback;
                        break;
                    }
                    Probe::Marker(Marker::Block(kind), n) => {
                        open = Some(OpenBlock::new(kind, p, p + n));
                        p += n;
                    }
                }
                continue;
            };
            let b = bytes[p];
            if starts_delimiter(b) {
                match probe(&bytes[p..], block.close()) {
                    Probe::Wait => break,
                    Probe::Marker(..) => {
                        self.mode = Mode::Fallback;
                        break;
                    }
                    Probe::Close(n) => {
                        let end = p + n;
                        let parsed = parse_tool_call::parse_block(
                            block.kind,
                            &self.buf[..end],
                            block.start,
                            block.content_start,
                            p,
                        );
                        match parsed {
                            Ok(calls) => self.pending.extend(calls.into_iter().skip(block.early)),
                            Err(_) => {
                                self.mode = Mode::Fallback;
                                break;
                            }
                        }
                        open = None;
                        p = end;
                        continue;
                    }
                    Probe::No => {}
                }
            }
            if block.in_tag {
                if b == b'>' {
                    block.in_tag = false;
                    block.content_start = p + 1;
                }
            } else if block.kind != BlockKind::Invoke && !block.track(b) {
                self.mode = Mode::Fallback;
                break;
            }
            p += 1;
        }
        self.cursor = p;
        if self.mode == Mode::Tagged {
            // The whole-buffer parse reports calls only when every block
            // parses. An unclosed block parses as far as the end of the text,
            // so one whose JSON value is complete counts as a call already
            // (tried once, over the block).
            let mut resolved = open.is_none();
            if let Some(block) = open.as_mut().filter(|b| b.value_done && !b.attempted) {
                block.attempted = true;
                let parsed = parse_tool_call::parse_block(block.kind, &self.buf, block.start, block.content_start, len);
                if let Ok(calls) = parsed {
                    block.early = calls.len();
                    self.pending.extend(calls);
                    resolved = true;
                }
            }
            if resolved {
                self.emitted += self.pending.len();
                out.append(&mut self.pending);
            }
        }
        self.open = open;
    }

    /// Whether the buffer ends inside a `<tool_call>` block that has no
    /// `</tool_call>` yet.
    fn in_open_tool_call(&self) -> bool {
        match (self.buf.rfind("<tool_call>"), self.buf.rfind("</tool_call>")) {
            (Some(open), Some(close)) => open > close,
            (open, _) => open.is_some(),
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use super::*;
    #[cfg(feature = "engine")]
    use crate::partial::PartialResult;

    /// The definition: re-parse the whole buffer after every chunk.
    #[cfg(feature = "engine")]
    struct Reference {
        buf: String,
        emitted: usize,
    }

    #[cfg(feature = "engine")]
    impl Reference {
        fn step(&mut self, closed: bool) -> (PartialResult, Vec<Committed>) {
            let r = parse_partial(&self.buf);
            let count = match &r.value {
                Value::Array(v) => {
                    if r.complete || closed {
                        v.len()
                    } else {
                        v.len().saturating_sub(1)
                    }
                }
                Value::Object(e) => {
                    if r.complete || closed {
                        e.len()
                    } else {
                        e.len().saturating_sub(1)
                    }
                }
                _ => usize::from(closed && r.complete),
            };
            let items: Vec<Committed> = if count > self.emitted {
                match &r.value {
                    Value::Array(v) => v[self.emitted..count].iter().cloned().map(Committed::Item).collect(),
                    Value::Object(e) => {
                        e[self.emitted..count].iter().map(|(k, v)| Committed::Member(k.clone(), v.clone())).collect()
                    }
                    s => vec![Committed::Item(s.clone())],
                }
            } else {
                Vec::new()
            };
            self.emitted = self.emitted.max(count);
            (r, items)
        }
    }

    /// Feeds `chunks` to both and asserts every update matches.
    #[cfg(feature = "engine")]
    fn check(chunks: &[&str]) {
        let mut s = JsonStream::new();
        let mut r = Reference { buf: String::new(), emitted: 0 };
        for (i, c) in chunks.iter().enumerate() {
            let u = s.feed(c).unwrap();
            r.buf.push_str(c);
            let (want, items) = r.step(false);
            assert_eq!(
                (u.complete, u.consumed),
                (want.complete, want.consumed),
                "complete/consumed after chunk {i} of {chunks:?}"
            );
            assert_eq!(u.committed, items, "committed after chunk {i} of {chunks:?}");
            assert_eq!(s.value_at(u.buffered), want.value);
        }
        for _ in 0..2 {
            let u = s.close();
            let (want, items) = r.step(true);
            assert_eq!((u.complete, u.consumed), (want.complete, want.consumed), "close of {chunks:?}");
            assert_eq!(u.committed, items, "close committed of {chunks:?}");
        }
    }

    /// Every split point, and one char per chunk.
    #[cfg(feature = "engine")]
    fn check_all_splits(text: &str) {
        check(&[text]);
        let chars: Vec<String> = text.chars().map(String::from).collect();
        check(&chars.iter().map(String::as_str).collect::<Vec<_>>());
        for (i, _) in text.char_indices().skip(1) {
            check(&[&text[..i], &text[i..]]);
        }
    }

    #[cfg(feature = "engine")]
    const KNOWN: &[&str] = &[
        "",
        "   ",
        "[1, 2, 3]",
        "[1, 2, 3] ",
        "[1, 2, 3] x",
        r#"{"a": 1, "b": [true, null, "x"], "n": -2.5e3}"#,
        r#"{"a": 1, "b": 2, "a": 3}"#,
        r#"{"a": 1, "b": 2, "a": "xyz"}"#,
        r#"{"a": 1, "b": 2, "a": [1, 2]}"#,
        "[1, 2.",
        "[1, 2.5e",
        "[1, -",
        "[1, -x",
        "[tr",
        "[true, fal",
        "[truex]",
        "[1e999, 2]",
        "[[1e999, 2], 3]",
        "[[1, x], 2]",
        "nul",
        "null",
        "nullx",
        "12",
        "12 ",
        "12x",
        "-",
        "-0.5e-3",
        "0123",
        r#""hello""#,
        r#""he\"llo\\" "#,
        r#""\u12" "#,
        r#""\ud83d\ude00 ok""#,
        r#""\ud83d\u" x"#,
        r#""\ud83d" "#,
        r#"["a\"b", "c\\", "\u00e9"]"#,
        r#"{"k\u00e9y": 1, "k\u00e9y": 2}"#,
        "[1,]",
        r#"{"a":1,}"#,
        r#"{"a" 1}"#,
        r#"{"a": }"#,
        r#"{1: 2}"#,
        "}",
        "]",
        ":",
        "not json",
        "123456789012345678901234567890",
        "[123456789012345678901234567890, 1]",
        "[\"é\", \"🥂\", 3]",
        "  {\"a\": 1}  \n ",
        r#"{"items": [1, 2.5, -3, "a\n", true, null], "nested": {"x": [false]}}"#,
    ];

    #[cfg(feature = "engine")]
    #[test]
    fn known_cases() {
        for text in KNOWN {
            check_all_splits(text);
        }
    }

    #[cfg(feature = "engine")]
    fn committed_all(chunks: &[&str]) -> Vec<Committed> {
        let mut s = JsonStream::new();
        let mut out = Vec::new();
        for c in chunks {
            out.extend(s.feed(c).unwrap().committed);
        }
        out.extend(s.close().committed);
        out.extend(s.close().committed);
        out
    }

    /// Independent of the reference: any split commits the same items, each
    /// exactly once. (Objects with duplicate keys are the documented
    /// exception: a member commits with its value when the next began.)
    #[cfg(feature = "engine")]
    #[test]
    fn every_split_commits_each_item_once() {
        let duplicate_keys = |t: &str| t.starts_with(r#"{"a": 1, "b": 2, "a""#) || t.starts_with(r#"{"k\u00e9y""#);
        for text in KNOWN.iter().filter(|t| !duplicate_keys(t)) {
            let whole = committed_all(&[text]);
            let chars: Vec<String> = text.chars().map(String::from).collect();
            assert_eq!(committed_all(&chars.iter().map(String::as_str).collect::<Vec<_>>()), whole, "{text:?}");
            for (i, _) in text.char_indices().skip(1) {
                assert_eq!(committed_all(&[&text[..i], &text[i..]]), whole, "{text:?} split at {i}");
            }
        }
        // the regression: a complete array followed by garbage
        assert_eq!(
            committed_all(&["[1, 2]", " x"]),
            vec![Committed::Item(Value::Int(1)), Committed::Item(Value::Int(2))]
        );
    }

    #[cfg(feature = "engine")]
    #[test]
    fn deep_nesting_is_bounded() {
        let deep = "[".repeat(600) + "1" + &"]".repeat(600);
        check(&[&deep]);
        let chunks: Vec<String> = deep.chars().map(String::from).collect();
        check(&chunks.iter().map(String::as_str).collect::<Vec<_>>());
        let ok = "[".repeat(512) + &"]".repeat(512);
        check(&[&ok]);
    }

    /// xorshift: deterministic pseudo-random input for differential fuzzing.
    #[cfg(any(feature = "engine", feature = "blocks"))]
    struct Rng(u64);

    #[cfg(any(feature = "engine", feature = "blocks"))]
    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0
        }
        fn below(&mut self, n: usize) -> usize {
            (self.next() % n as u64) as usize
        }
    }

    #[cfg(feature = "engine")]
    fn gen_value(rng: &mut Rng, depth: usize, out: &mut String) {
        const ATOMS: [&str; 18] = [
            "0",
            "-1",
            "12.5",
            "1e3",
            "-0.0",
            "1e999",
            "true",
            "false",
            "null",
            "\"\"",
            "\"ab\"",
            "\"a\\\"b\"",
            "\"\\u00e9\"",
            "\"\\ud83d\\ude00\"",
            "\"é🥂\"",
            "123456789012345678901234567890",
            "\"\\\\\"",
            "\"\\n\"",
        ];
        let choice = if depth > 3 { 0 } else { rng.below(4) };
        match choice {
            0 | 1 => out.push_str(ATOMS[rng.below(ATOMS.len())]),
            2 => {
                out.push('[');
                for i in 0..rng.below(4) {
                    if i > 0 {
                        out.push_str(if rng.below(3) == 0 { " , " } else { "," });
                    }
                    gen_value(rng, depth + 1, out);
                }
                out.push(']');
            }
            _ => {
                out.push('{');
                for i in 0..rng.below(4) {
                    if i > 0 {
                        out.push(',');
                    }
                    out.push_str(["\"a\"", "\"b\"", "\"a\"", "\"k\\u00e9\""][rng.below(4)]);
                    out.push_str(if rng.below(2) == 0 { ":" } else { " : " });
                    gen_value(rng, depth + 1, out);
                }
                out.push('}');
            }
        }
    }

    #[cfg(feature = "engine")]
    fn mutate(rng: &mut Rng, text: &str) -> String {
        let mut chars: Vec<char> = text.chars().collect();
        for _ in 0..rng.below(3) {
            if chars.is_empty() {
                break;
            }
            let i = rng.below(chars.len());
            const JUNK: [char; 10] = ['x', ',', ']', '}', '"', '\\', '-', '.', ' ', 'e'];
            match rng.below(3) {
                0 => chars[i] = JUNK[rng.below(JUNK.len())],
                1 => {
                    chars.remove(i);
                }
                _ => chars.insert(i, JUNK[rng.below(JUNK.len())]),
            }
        }
        chars.into_iter().collect()
    }

    #[cfg(feature = "engine")]
    #[test]
    fn differential_fuzz_against_reparse() {
        let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
        for _ in 0..3000 {
            let mut text = String::new();
            if rng.below(5) == 0 {
                text.push_str("  ");
            }
            gen_value(&mut rng, 0, &mut text);
            if rng.below(4) == 0 {
                text.push_str([" ", "\n", " x", "]"][rng.below(4)]);
            }
            let text = if rng.below(2) == 0 { mutate(&mut rng, &text) } else { text };
            // random chunking on char boundaries
            let mut chunks = Vec::new();
            let mut rest = text.as_str();
            while !rest.is_empty() {
                let n = 1 + rng.below(6);
                let cut = rest.char_indices().nth(n).map_or(rest.len(), |(i, _)| i);
                chunks.push(&rest[..cut]);
                rest = &rest[cut..];
            }
            check(&chunks);
        }
    }

    #[cfg(feature = "engine")]
    #[test]
    fn feeding_after_close_errors() {
        let mut s = JsonStream::new();
        s.close();
        assert_eq!(s.feed("x").unwrap_err().code, "stream.closed");
    }

    #[cfg(feature = "engine")]
    #[test]
    fn long_streams_are_linear() {
        // 20k elements fed 8 bytes at a time: must finish quickly (the
        // quadratic re-parse took minutes at this size).
        let mut text = String::from("[");
        for i in 0..20_000 {
            if i > 0 {
                text.push(',');
            }
            text.push_str(&format!("{{\"id\": {i}, \"name\": \"item {i}\"}}"));
        }
        text.push(']');
        let mut s = JsonStream::new();
        let mut n = 0;
        for chunk in text.as_bytes().chunks(8) {
            let chunk = std::str::from_utf8(chunk).unwrap();
            n += s.feed(chunk).unwrap().committed.len();
        }
        n += s.close().committed.len();
        assert_eq!(n, 20_000);
    }

    // ------------------------------------------------------------- redaction

    #[cfg(feature = "blocks")]
    fn spec() -> Spec<'static> {
        Spec { labels: crate::redact::policy_labels("default").unwrap().to_vec(), custom: &[], terms: &[] }
    }

    #[cfg(feature = "blocks")]
    fn stream_redact(chunks: &[&str], max: usize) -> (String, Vec<String>) {
        let spec = spec();
        let mut r = RedactStream::new(&spec, "[REDACTED:{label}]", max).unwrap();
        let mut pieces: Vec<String> = chunks.iter().map(|c| r.feed(c).unwrap()).collect();
        pieces.push(r.close());
        assert_eq!(r.close(), "");
        (pieces.concat(), pieces)
    }

    #[cfg(feature = "blocks")]
    fn chunked<'t>(rng: &mut Rng, text: &'t str, max_chars: usize) -> Vec<&'t str> {
        let mut chunks = Vec::new();
        let mut rest = text;
        while !rest.is_empty() {
            let k = 1 + rng.below(max_chars);
            let cut = rest.char_indices().nth(k).map_or(rest.len(), |(i, _)| i);
            chunks.push(&rest[..cut]);
            rest = &rest[cut..];
        }
        chunks
    }

    #[test]
    #[cfg(feature = "blocks")]
    fn redaction_matches_batch_for_any_split() {
        let words = [
            "hello",
            "the",
            "user",
            "alice@example.com",
            "123-45-6789",
            "x@y.io",
            "call",
            "555-123-4567",
            "4111 1111 1111 1111",
            "10.0.0.1",
            "2001:db8::1",
            "12:30:45",
            "Bearer abcdefghijklmnopqrstuvwxyz",
            "sk-proj-abcdefghijklmnopqrstuvwxyz0123",
            "Falcon",
            "falconry",
            "EMP-123456",
            "zoë@exemple.fr",
            "é",
            "+1 (555) 123-4567",
            "\n",
            "AKIAIOSFODNN7EXAMPLE",
            "123456789",
            "-",
        ];
        let custom = vec![("employee_id".to_string(), r"EMP-\d{6}".to_string())];
        let terms = vec![("project".to_string(), vec!["Falcon".to_string(), String::new()])];
        let mut rng = Rng(42);
        for policy in ["default", "strict"] {
            let labels = crate::redact::policy_labels(policy).unwrap().to_vec();
            let spec = Spec { labels, custom: &custom, terms: &terms };
            for _ in 0..300 {
                let n = 1 + rng.below(80);
                let sep = [" ", "", ", "][rng.below(3)];
                let text: Vec<&str> = (0..n).map(|_| words[rng.below(words.len())]).collect();
                let text = text.join(sep);
                let longest = CompiledSpec::compile(&spec).unwrap().longest_candidate(&text);
                for replacement in ["[REDACTED:{label}]", "<{hash}>"] {
                    let batch = crate::redact::redact(&text, &spec, replacement).unwrap();
                    // exact by contract when every candidate fits in max_secret_len
                    for max in [48, 64, 1024].into_iter().filter(|&m| m >= longest) {
                        let mut r = RedactStream::new(&spec, replacement, max).unwrap();
                        let mut pieces = Vec::new();
                        for c in chunked(&mut rng, &text, 9) {
                            pieces.push(r.feed(c).unwrap());
                        }
                        pieces.push(r.close());
                        assert_eq!(pieces.concat(), batch, "policy={policy} max={max} text={text:?}");
                        if !batch.contains("alice@") {
                            for p in &pieces {
                                assert!(!p.contains("alice@"), "raw secret prefix leaked: {p:?}");
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    #[cfg(feature = "blocks")]
    fn redaction_handles_long_runs_of_overlapping_candidates() {
        // Digit groups where credit-card, SSN and phone candidates overlap in a
        // long chain: a rescanning window would lose the scan's phase here.
        let spec = Spec { labels: crate::redact::policy_labels("strict").unwrap().to_vec(), custom: &[], terms: &[] };
        let mut rng = Rng(7);
        for unit in ["123-45-6789 ", "4111 1111 1111 1111 ", "555 123 4567 ", "1 2 3 4 5 6 7 8 9 0 "] {
            let text = unit.repeat(200);
            let batch = crate::redact::redact(&text, &spec, "#").unwrap();
            let longest = CompiledSpec::compile(&spec).unwrap().longest_candidate(&text);
            assert!(longest <= 48, "unit={unit:?} longest={longest}");
            for max in [48, 200] {
                let mut r = RedactStream::new(&spec, "#", max).unwrap();
                let mut out = String::new();
                for c in chunked(&mut rng, &text, 13) {
                    out.push_str(&r.feed(c).unwrap());
                }
                out.push_str(&r.close());
                assert_eq!(out, batch, "unit={unit:?} max={max}");
            }
        }
    }

    #[test]
    #[cfg(feature = "blocks")]
    fn redactor_rejects_bad_options_eagerly() {
        let spec = spec();
        assert_eq!(RedactStream::new(&spec, "x", 0).err().map(|e| e.code), Some("stream.invalid_max_secret_len"));
        assert!(RedactStream::new(&spec, "{oops}", 10).is_err());
        let mut r = RedactStream::new(&spec, "x", 10).unwrap();
        r.close();
        assert_eq!(r.feed("a").unwrap_err().code, "stream.closed");
    }

    #[test]
    #[cfg(feature = "blocks")]
    fn long_redaction_stream_is_linear() {
        let text = "hello world contact bob@example.com or 555-123-4567. ".repeat(4000); // ~200 KB
        let spec = spec();
        let batch = crate::redact::redact(&text, &spec, "[REDACTED:{label}]").unwrap();
        let chunks: Vec<&str> = text.as_bytes().chunks(16).map(|c| std::str::from_utf8(c).unwrap()).collect();
        let (joined, _) = stream_redact(&chunks, 1024);
        assert_eq!(joined, batch);
    }

    // ------------------------------------------------------------- tool calls

    #[cfg(feature = "engine")]
    #[test]
    fn tool_calls_emit_when_complete() {
        let mut t = ToolCallStream::new();
        assert!(t.feed("search(query=\"ru").unwrap().is_empty());
        let calls = t.feed("st\")").unwrap();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].name, "search");
        assert!(t.close().is_empty());
        assert_eq!(t.feed("x").unwrap_err().code, "stream.closed");
    }

    #[cfg(feature = "engine")]
    #[test]
    fn tool_calls_equal_batch_for_any_split() {
        let text = r#"think <tool_call>{"name": "f", "arguments": {"x": [1, 2]}}</tool_call> then <tool_call>{"name": "g", "arguments": {}}</tool_call>"#;
        let batch = parse_tool_call::parse_all(text).unwrap();
        for size in 1..12 {
            let mut t = ToolCallStream::new();
            let mut got = Vec::new();
            for chunk in text.as_bytes().chunks(size) {
                got.extend(t.feed(std::str::from_utf8(chunk).unwrap()).unwrap());
            }
            got.extend(t.close());
            assert_eq!(got, batch, "chunk size {size}");
        }
    }
}
