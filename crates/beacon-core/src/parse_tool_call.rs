//! Extract tool / function calls from LLM output.
//!
//! Formats are tried in three tiers; the first tier that finds anything wins.\n//! A fourth group (model-template formats) is tried only when all three fail:
//!
//! 1. **Tagged** — explicit markers, in text order:
//!    * `hermes`: `<tool_call>{json}</tool_call>` (Hermes, Qwen, many fine-tunes)
//!    * `bracket`: `[TOOL_CALL]{json}[/TOOL_CALL]` or
//!      `[TOOL_CALL]name=search;args={json}[/TOOL_CALL]`
//!    * `mistral`: `[TOOL_CALLS][{json}, ...]` or `[TOOL_CALLS]name[ARGS]{json}`
//!    * `llama`: `<|python_tag|>{json}` or `<|python_tag|>tool.call(k=v)`
//!    * `xml_invoke`: `<invoke name="x"><parameter name="k">v</parameter></invoke>`
//! 2. **JSON** (`json`) — JSON objects/arrays found the way `extract_json`
//!    finds them, kept only if they have a tool-call shape:
//!    `{"name", "arguments"|"parameters"|"input"|"args"}`,
//!    `{"type": "tool_use", "name", "input"}`, `{"function": {...}}`,
//!    `{"tool_calls": [...]}`, `{"function_call": {...}}` or an array of calls.
//!    `arguments` given as a JSON string (OpenAI) is parsed strictly.
//! 3. **Python call** (`python`) — `name(key=value, ...)` with Python or JSON
//!    literals. Only keyword arguments are supported.
//!
//! 4. **Model templates**, tried in this order only after tiers 1-3 found
//!    nothing or failed:
//!    * `harmony`: gpt-oss `<|channel|>commentary to=functions.NAME <|constrain|>json<|message|>{json}<|call|>`
//!    * `deepseek`: DeepSeek V3 `<｜tool▁call▁begin｜>function<｜tool▁sep｜>NAME` + fenced JSON, and
//!      V3.1/V3.2 `<｜tool▁call▁begin｜>NAME<｜tool▁sep｜>{json}<｜tool▁call▁end｜>`
//!    * `kimi`: `<|tool_call_begin|>functions.NAME:0<|tool_call_argument_begin|>{json}<|tool_call_end|>`
//!    * `glm`: `<tool_call>NAME<arg_key>K</arg_key><arg_value>V</arg_value></tool_call>`
//!    * `qwen_xml`: Qwen3-Coder `<tool_call><function=NAME><parameter=K>V</parameter></function></tool_call>`
//!
//! Inside a tier, malformed input that clearly intended a call raises
//! `MalformedOutputError` with its position — it is never skipped.

use crate::error::{BlockError, ErrorKind, describe_char};
use crate::extract_json::{find_fences, json_like_opener};
use crate::json::{self, is_json_ws};
use crate::value::Value;

pub type Arguments = Vec<(String, Value)>;

#[derive(Debug, Clone, PartialEq)]
pub struct ToolCall {
    pub name: String,
    pub arguments: Arguments,
    pub format: &'static str,
}

const MAX_DEPTH: usize = 128;

fn malformed(code: &'static str, message: impl Into<String>, text: &str, byte: usize) -> BlockError {
    BlockError::at(ErrorKind::Malformed, code, message, text, byte)
}

fn json_err(text: &str, e: &json::JsonError, base: usize) -> BlockError {
    malformed(e.code, e.message.clone(), text, base + e.byte)
}

// ------------------------------------------------------------------ shapes

const ARG_KEYS: [&str; 4] = ["arguments", "parameters", "input", "args"];
const META_KEYS: [&str; 4] = ["id", "type", "call_id", "index"];

/// A shape error: `(code, message)`.
type ShapeError = (&'static str, String);
type ShapeResult = Option<Result<Vec<(String, Arguments)>, ShapeError>>;

fn arguments_from(v: &Value) -> Result<Arguments, ShapeError> {
    match v {
        Value::Object(entries) => Ok(entries.clone()),
        Value::Str(s) => match json::parse_document(s) {
            Ok(Value::Object(entries)) => Ok(entries),
            Ok(other) => Err((
                "tool_call.invalid_arguments",
                format!("tool call arguments must be a JSON object, got {}", other.type_name()),
            )),
            Err(e) => Err((
                "tool_call.invalid_arguments",
                format!("tool call arguments string is not valid JSON ({})", e.message),
            )),
        },
        other => Err((
            "tool_call.invalid_arguments",
            format!("tool call arguments must be a JSON object, got {}", other.type_name()),
        )),
    }
}

fn name_from(v: Option<&Value>) -> Result<String, ShapeError> {
    match v {
        Some(Value::Str(s)) if !s.trim().is_empty() => Ok(s.clone()),
        _ => Err(("tool_call.invalid_name", "tool call name must be a non-empty string".to_string())),
    }
}

/// `None` if the object does not look like a tool call at all.
fn call_from_object(v: &Value) -> Option<Result<(String, Arguments), ShapeError>> {
    let Value::Object(entries) = v else { return None };
    let has = |k: &str| v.get(k).is_some();

    if let Some(f @ Value::Object(_)) = v.get("function") {
        if f.get("name").is_some() && entries.iter().all(|(k, _)| k == "function" || META_KEYS.contains(&k.as_str())) {
            return call_from_object(f);
        }
    }
    if v.get("type").and_then(Value::as_str) == Some("tool_use") && has("name") {
        return Some(name_from(v.get("name")).and_then(|name| {
            let args = match v.get("input") {
                Some(a) => arguments_from(a)?,
                None => Vec::new(),
            };
            Ok((name, args))
        }));
    }
    if !has("name") {
        return None;
    }
    let arg_keys: Vec<&str> = ARG_KEYS.iter().copied().filter(|k| has(k)).collect();
    let only_known =
        entries.iter().all(|(k, _)| k == "name" || ARG_KEYS.contains(&k.as_str()) || META_KEYS.contains(&k.as_str()));
    if arg_keys.is_empty() || !only_known {
        return None;
    }
    if arg_keys.len() > 1 {
        return Some(Err((
            "tool_call.ambiguous_arguments",
            format!("tool call has more than one arguments key: {}", arg_keys.join(", ")),
        )));
    }
    Some(name_from(v.get("name")).and_then(|name| {
        let args = v.get(arg_keys[0]).map(arguments_from).transpose()?.unwrap_or_default();
        Ok((name, args))
    }))
}

fn calls_from_value(v: &Value) -> ShapeResult {
    match v {
        Value::Object(_) => {
            if let Some(Value::Array(items)) = v.get("tool_calls") {
                let mut out = Vec::new();
                for (i, item) in items.iter().enumerate() {
                    match call_from_object(item) {
                        Some(Ok(c)) => out.push(c),
                        Some(Err(e)) => return Some(Err(e)),
                        None => {
                            return Some(Err((
                                "tool_call.unrecognized",
                                format!("item {i} of \"tool_calls\" is not a tool call"),
                            )));
                        }
                    }
                }
                return Some(Ok(out));
            }
            if let Some(f @ Value::Object(_)) = v.get("function_call") {
                return Some(match call_from_object(f) {
                    Some(r) => r.map(|c| vec![c]),
                    None => Err(("tool_call.unrecognized", "\"function_call\" is not a tool call".to_string())),
                });
            }
            call_from_object(v).map(|r| r.map(|c| vec![c]))
        }
        Value::Array(items) if !items.is_empty() => {
            let mut out = Vec::new();
            for item in items {
                match call_from_object(item)? {
                    Ok(c) => out.push(c),
                    Err(e) => return Some(Err(e)),
                }
            }
            Some(Ok(out))
        }
        _ => None,
    }
}

fn to_calls(found: Vec<(String, Arguments)>, format: &'static str) -> Vec<ToolCall> {
    found.into_iter().map(|(name, arguments)| ToolCall { name, arguments, format }).collect()
}

/// Parses `content` (at byte `base` of `text`) as a JSON document that must be
/// a tool call (or list of calls).
fn tagged_json(text: &str, content: &str, base: usize, format: &'static str) -> Result<Vec<ToolCall>, BlockError> {
    let lead = content.len() - content.trim_start().len();
    let trimmed = content.trim();
    let value = json::parse_document(trimmed).map_err(|e| json_err(text, &e, base + lead))?;
    match calls_from_value(&value) {
        Some(Ok(calls)) => Ok(to_calls(calls, format)),
        Some(Err((code, msg))) => Err(malformed(code, msg, text, base + lead)),
        None => {
            Err(malformed("tool_call.unrecognized", "tagged content is not a recognized tool call", text, base + lead))
        }
    }
}

// ------------------------------------------------------------------ python literals

struct PyParser<'a> {
    text: &'a str,
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> PyParser<'a> {
    fn new(text: &'a str, pos: usize) -> Self {
        PyParser { text, bytes: text.as_bytes(), pos }
    }

    fn err(&self, code: &'static str, message: impl Into<String>) -> BlockError {
        malformed(code, message, self.text, self.pos)
    }

    fn found(&self) -> String {
        self.text[self.pos..].chars().next().map_or("end of input".to_string(), describe_char)
    }

    fn ws(&mut self) {
        while self.pos < self.bytes.len() && (self.bytes[self.pos] as char).is_ascii_whitespace() {
            self.pos += 1;
        }
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn ident(&mut self) -> Option<&'a str> {
        let start = self.pos;
        match self.peek() {
            Some(b) if b.is_ascii_alphabetic() || b == b'_' => self.pos += 1,
            _ => return None,
        }
        while matches!(self.peek(), Some(b) if b.is_ascii_alphanumeric() || b == b'_') {
            self.pos += 1;
        }
        Some(&self.text[start..self.pos])
    }

    fn value(&mut self, depth: usize) -> Result<Value, BlockError> {
        if depth > MAX_DEPTH {
            return Err(self.err("tool_call.too_deep", format!("argument nesting is deeper than {MAX_DEPTH} levels")));
        }
        match self.peek() {
            None => Err(self.err("tool_call.unexpected_end", "unexpected end of input")),
            Some(b'"' | b'\'') => self.string().map(Value::Str),
            Some(b'-' | b'0'..=b'9') => match json::parse_value_at(self.text, self.pos) {
                Ok((v, end)) => {
                    self.pos = end;
                    Ok(v)
                }
                Err(e) => Err(json_err(self.text, &e, 0)),
            },
            Some(b'[') => self.sequence(b']', depth).map(Value::Array),
            Some(b'(') => self.sequence(b')', depth).map(Value::Array),
            Some(b'{') => self.dict(depth),
            Some(_) => {
                let start = self.pos;
                match self.ident() {
                    Some("True" | "true") => Ok(Value::Bool(true)),
                    Some("False" | "false") => Ok(Value::Bool(false)),
                    Some("None" | "null") => Ok(Value::Null),
                    _ => {
                        self.pos = start;
                        Err(self.err(
                            "tool_call.expected_value",
                            format!("expected a literal value, found {}", self.found()),
                        ))
                    }
                }
            }
        }
    }

    fn string(&mut self) -> Result<String, BlockError> {
        let open = self.pos;
        let quote = self.bytes[self.pos];
        self.pos += 1;
        let mut out = String::new();
        loop {
            let Some(c) = self.text[self.pos..].chars().next() else {
                self.pos = open;
                return Err(self.err("tool_call.unterminated_string", "unterminated string"));
            };
            match c {
                '\n' | '\r' => {
                    self.pos = open;
                    return Err(self.err("tool_call.unterminated_string", "unterminated string"));
                }
                '\\' => {
                    let esc = self.pos;
                    self.pos += 1;
                    let Some(e) = self.text[self.pos..].chars().next() else {
                        self.pos = open;
                        return Err(self.err("tool_call.unterminated_string", "unterminated string"));
                    };
                    self.pos += e.len_utf8();
                    let decoded = match e {
                        '\\' => Some('\\'),
                        '\'' => Some('\''),
                        '"' => Some('"'),
                        'n' => Some('\n'),
                        't' => Some('\t'),
                        'r' => Some('\r'),
                        '0' => Some('\0'),
                        'u' | 'x' => {
                            let n = if e == 'u' { 4 } else { 2 };
                            let hex = self.text.get(self.pos..self.pos + n);
                            let code = hex.and_then(|h| u32::from_str_radix(h, 16).ok());
                            self.pos += n;
                            code.and_then(char::from_u32)
                        }
                        _ => None,
                    };
                    match decoded {
                        Some(d) => out.push(d),
                        None => {
                            self.pos = esc;
                            return Err(self.err("tool_call.invalid_escape", "invalid escape sequence in string"));
                        }
                    }
                }
                c if c as u32 == u32::from(quote) => {
                    self.pos += 1;
                    return Ok(out);
                }
                c => {
                    out.push(c);
                    self.pos += c.len_utf8();
                }
            }
        }
    }

    fn sequence(&mut self, close: u8, depth: usize) -> Result<Vec<Value>, BlockError> {
        self.pos += 1;
        let mut items = Vec::new();
        loop {
            self.ws();
            if self.peek() == Some(close) {
                self.pos += 1;
                return Ok(items);
            }
            items.push(self.value(depth + 1)?);
            self.ws();
            match self.peek() {
                Some(b',') => self.pos += 1,
                Some(b) if b == close => {
                    self.pos += 1;
                    return Ok(items);
                }
                _ => {
                    return Err(self.err(
                        "tool_call.expected_comma",
                        format!("expected ',' or '{}', found {}", close as char, self.found()),
                    ));
                }
            }
        }
    }

    fn dict(&mut self, depth: usize) -> Result<Value, BlockError> {
        self.pos += 1;
        let mut entries: Arguments = Vec::new();
        loop {
            self.ws();
            match self.peek() {
                Some(b'}') => {
                    self.pos += 1;
                    return Ok(Value::Object(entries));
                }
                Some(b'"' | b'\'') => {}
                _ => {
                    return Err(self.err(
                        "tool_call.expected_key",
                        format!("expected a quoted dictionary key, found {}", self.found()),
                    ));
                }
            }
            let key_pos = self.pos;
            let key = self.string()?;
            if entries.iter().any(|(k, _)| *k == key) {
                self.pos = key_pos;
                return Err(self.err("tool_call.duplicate_key", format!("duplicate dictionary key {key:?}")));
            }
            self.ws();
            if self.peek() != Some(b':') {
                return Err(self.err("tool_call.expected_colon", format!("expected ':', found {}", self.found())));
            }
            self.pos += 1;
            self.ws();
            let v = self.value(depth + 1)?;
            entries.push((key, v));
            self.ws();
            match self.peek() {
                Some(b',') => self.pos += 1,
                Some(b'}') => {
                    self.pos += 1;
                    return Ok(Value::Object(entries));
                }
                _ => {
                    return Err(
                        self.err("tool_call.expected_comma", format!("expected ',' or '}}', found {}", self.found()))
                    );
                }
            }
        }
    }

    /// Parses `(key=value, ...)` starting at `(`. Returns the arguments.
    fn call_arguments(&mut self) -> Result<Arguments, BlockError> {
        self.pos += 1; // '('
        let mut args: Arguments = Vec::new();
        loop {
            self.ws();
            if self.peek() == Some(b')') {
                self.pos += 1;
                return Ok(args);
            }
            let arg_start = self.pos;
            let name = self.ident();
            self.ws();
            let is_kw = name.is_some() && self.peek() == Some(b'=') && self.bytes.get(self.pos + 1) != Some(&b'=');
            let Some(name) = name.filter(|_| is_kw) else {
                self.pos = arg_start;
                return Err(
                    self.err("tool_call.positional_argument", "positional arguments are not supported; use name=value")
                );
            };
            if args.iter().any(|(k, _)| k == name) {
                self.pos = arg_start;
                return Err(self.err("tool_call.duplicate_argument", format!("duplicate argument '{name}'")));
            }
            self.pos += 1; // '='
            self.ws();
            let v = self.value(1)?;
            args.push((name.to_string(), v));
            self.ws();
            match self.peek() {
                Some(b',') => self.pos += 1,
                Some(b')') => {
                    self.pos += 1;
                    return Ok(args);
                }
                _ => {
                    return Err(self.err(
                        "tool_call.expected_comma",
                        format!("expected ',' or ')' after argument, found {}", self.found()),
                    ));
                }
            }
        }
    }
}

/// Reads a (possibly dotted) identifier ending at `(` at `pos`. Returns the
/// name and the byte offset of `(`.
fn call_head(text: &str, pos: usize) -> Option<(&str, usize)> {
    let bytes = text.as_bytes();
    let mut i = pos;
    loop {
        match bytes.get(i) {
            Some(b) if b.is_ascii_alphabetic() || *b == b'_' => i += 1,
            _ => return None,
        }
        while matches!(bytes.get(i), Some(b) if b.is_ascii_alphanumeric() || *b == b'_') {
            i += 1;
        }
        match bytes.get(i) {
            Some(b'.') => i += 1,
            Some(b'(') => return Some((&text[pos..i], i)),
            _ => return None,
        }
    }
}

/// Whether the parenthesised content at `paren` starts like keyword args.
fn call_like(text: &str, paren: usize) -> bool {
    let mut p = PyParser::new(text, paren + 1);
    p.ws();
    if p.peek() == Some(b')') {
        return true;
    }
    if p.ident().is_none() {
        return false;
    }
    p.ws();
    p.peek() == Some(b'=') && p.bytes.get(p.pos + 1) != Some(&b'=')
}

fn python_call_at(text: &str, pos: usize, format: &'static str) -> Option<Result<(ToolCall, usize), BlockError>> {
    let (name, paren) = call_head(text, pos)?;
    if !call_like(text, paren) {
        return None;
    }
    let mut p = PyParser::new(text, paren);
    Some(p.call_arguments().map(|arguments| (ToolCall { name: name.to_string(), arguments, format }, p.pos)))
}

fn scan_python(text: &str) -> Result<Vec<ToolCall>, BlockError> {
    let bytes = text.as_bytes();
    let mut calls = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        let starts_ident = (b.is_ascii_alphabetic() || b == b'_')
            && (i == 0 || !(bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b'_' || bytes[i - 1] == b'.'));
        if starts_ident {
            match python_call_at(text, i, "python") {
                Some(Ok((call, end))) => {
                    calls.push(call);
                    i = end;
                    continue;
                }
                Some(Err(e)) => return Err(e),
                None => {}
            }
        }
        i += 1;
    }
    Ok(calls)
}

// ------------------------------------------------------------------ tagged formats

struct Tagged {
    start: usize,
    result: Result<Vec<ToolCall>, BlockError>,
}

/// Finds `open ... close` blocks (an unclosed block runs to the end).
fn blocks<'t>(text: &'t str, open: &str, closes: &[&str]) -> Vec<(usize, usize, &'t str)> {
    let mut out = Vec::new();
    let mut from = 0;
    while let Some(rel) = text[from..].find(open) {
        let start = from + rel;
        let content_start = start + open.len();
        let (content_end, next) = closes
            .iter()
            .filter_map(|c| text[content_start..].find(c).map(|r| (content_start + r, content_start + r + c.len())))
            .min()
            .unwrap_or((text.len(), text.len()));
        out.push((start, content_start, &text[content_start..content_end]));
        from = next.max(content_start);
    }
    out
}

fn parse_bracket(text: &str, content: &str, base: usize) -> Result<Vec<ToolCall>, BlockError> {
    let trimmed = content.trim_start();
    if trimmed.starts_with('{') || trimmed.starts_with('[') {
        return tagged_json(text, content, base, "bracket");
    }
    // name=search;args={...}
    let lead = content.len() - trimmed.len();
    let bad = |at: usize| {
        malformed(
            "tool_call.unrecognized",
            "expected 'name=<tool>;args=<json object>' inside [TOOL_CALL]",
            text,
            base + at,
        )
    };
    let Some(rest) = trimmed.strip_prefix("name=") else { return Err(bad(lead)) };
    let Some(semi) = rest.find(';') else { return Err(bad(lead)) };
    let name = rest[..semi].trim();
    if name.is_empty() {
        return Err(bad(lead));
    }
    let after = &rest[semi + 1..];
    let after_trim = after.trim_start();
    let Some(json_part) = after_trim.strip_prefix("args=").or_else(|| after_trim.strip_prefix("arguments=")) else {
        return Err(bad(lead + 5 + semi + 1));
    };
    let json_base = base + content.len() - json_part.len();
    let args_lead = json_part.len() - json_part.trim_start().len();
    let value = json::parse_document(json_part.trim()).map_err(|e| json_err(text, &e, json_base + args_lead))?;
    let arguments = arguments_from(&value).map_err(|(c, m)| malformed(c, m, text, json_base + args_lead))?;
    Ok(vec![ToolCall { name: name.to_string(), arguments, format: "bracket" }])
}

fn parse_mistral(text: &str, content_start: usize) -> Result<Vec<ToolCall>, BlockError> {
    let bytes = text.as_bytes();
    let mut p = content_start;
    while p < bytes.len() && is_json_ws(bytes[p]) {
        p += 1;
    }
    if matches!(bytes.get(p), Some(b'[' | b'{')) {
        let (value, _) = json::parse_value_at(text, p).map_err(|e| json_err(text, &e, 0))?;
        return match calls_from_value(&value) {
            Some(Ok(calls)) => Ok(to_calls(calls, "mistral")),
            Some(Err((c, m))) => Err(malformed(c, m, text, p)),
            None => {
                Err(malformed("tool_call.unrecognized", "[TOOL_CALLS] content is not a recognized tool call", text, p))
            }
        };
    }
    // name[ARGS]{...} or name[CALL_ID]id[ARGS]{...}
    let rest = &text[p..];
    let Some(args_rel) = rest.find("[ARGS]") else {
        return Err(malformed(
            "tool_call.unrecognized",
            "expected '[ARGS]' after the tool name in [TOOL_CALLS]",
            text,
            p,
        ));
    };
    let head = &rest[..args_rel];
    let name = head.split("[CALL_ID]").next().unwrap_or("").trim();
    if name.is_empty() {
        return Err(malformed("tool_call.invalid_name", "tool call name must be a non-empty string", text, p));
    }
    let json_start = p + args_rel + "[ARGS]".len();
    let (value, _) = json::parse_value_at(text, json_start).map_err(|e| json_err(text, &e, 0))?;
    let arguments = arguments_from(&value).map_err(|(c, m)| malformed(c, m, text, json_start))?;
    Ok(vec![ToolCall { name: name.to_string(), arguments, format: "mistral" }])
}

fn parse_llama(text: &str, content: &str, base: usize) -> Result<Vec<ToolCall>, BlockError> {
    let trimmed = content.trim_start();
    let lead = content.len() - trimmed.len();
    if trimmed.starts_with('{') || trimmed.starts_with('[') {
        return tagged_json(text, content, base, "llama");
    }
    match python_call_at(text, base + lead, "llama") {
        Some(Ok((call, end))) if text[end..base + content.len()].trim().is_empty() => Ok(vec![call]),
        Some(Ok((_, end))) => {
            Err(malformed("tool_call.trailing_characters", "unexpected text after tool call", text, end))
        }
        Some(Err(e)) => Err(e),
        None => Err(malformed(
            "tool_call.unrecognized",
            "<|python_tag|> content is not a recognized tool call",
            text,
            base + lead,
        )),
    }
}

/// Reads `name="value"` (double or single quotes) from an XML start tag.
fn xml_attr<'t>(tag: &'t str, attr: &str) -> Option<&'t str> {
    let mut from = 0;
    while let Some(rel) = tag[from..].find(attr) {
        let i = from + rel;
        let before_ok = i == 0 || tag.as_bytes()[i - 1].is_ascii_whitespace();
        let rest = tag[i + attr.len()..].trim_start();
        if before_ok {
            if let Some(rest) = rest.strip_prefix('=') {
                let rest = rest.trim_start();
                let q = rest.chars().next()?;
                if q == '"' || q == '\'' {
                    let end = rest[1..].find(q)?;
                    return Some(&rest[1..1 + end]);
                }
            }
        }
        from = i + attr.len();
    }
    None
}

fn xml_unescape(s: &str) -> String {
    s.replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&apos;", "'").replace("&amp;", "&")
}

fn parse_invoke(text: &str, start: usize) -> Result<Vec<ToolCall>, BlockError> {
    let bad = |msg: &str, at: usize| malformed("tool_call.unrecognized", msg.to_string(), text, at);
    let Some(tag_end_rel) = text[start..].find('>') else {
        return Err(bad("unterminated <invoke> tag", start));
    };
    let tag = &text[start + "<invoke".len()..start + tag_end_rel];
    let name = xml_attr(tag, "name").map(str::trim).filter(|n| !n.is_empty());
    let Some(name) = name else {
        return Err(malformed("tool_call.invalid_name", "<invoke> requires a non-empty name attribute", text, start));
    };
    let body_start = start + tag_end_rel + 1;
    let Some(body_len) = text[body_start..].find("</invoke>") else {
        return Err(malformed("tool_call.unexpected_end", "missing </invoke>", text, text.len()));
    };
    let body = &text[body_start..body_start + body_len];
    let mut arguments: Arguments = Vec::new();
    let mut from = 0;
    while let Some(rel) = body[from..].find("<parameter") {
        let p_start = from + rel;
        let abs = body_start + p_start;
        let Some(gt) = body[p_start..].find('>') else { return Err(bad("unterminated <parameter> tag", abs)) };
        let ptag = &body[p_start + "<parameter".len()..p_start + gt];
        let Some(pname) = xml_attr(ptag, "name") else {
            return Err(bad("<parameter> requires a name attribute", abs));
        };
        let v_start = p_start + gt + 1;
        let Some(v_len) = body[v_start..].find("</parameter>") else {
            return Err(malformed("tool_call.unexpected_end", "missing </parameter>", text, body_start + v_start));
        };
        let raw = body[v_start..v_start + v_len].trim();
        // Values that parse as strict JSON are JSON; everything else is a string.
        let value = json::parse_document(raw).unwrap_or_else(|_| Value::Str(xml_unescape(raw)));
        if arguments.iter().any(|(k, _)| k == pname) {
            return Err(malformed("tool_call.duplicate_argument", format!("duplicate argument '{pname}'"), text, abs));
        }
        arguments.push((pname.to_string(), value));
        from = v_start + v_len + "</parameter>".len();
    }
    Ok(vec![ToolCall { name: name.to_string(), arguments, format: "xml_invoke" }])
}

fn find_tagged(text: &str) -> Vec<Tagged> {
    let mut found = Vec::new();
    for (start, content_start, content) in blocks(text, "<tool_call>", &["</tool_call>"]) {
        found.push(Tagged { start, result: tagged_json(text, content, content_start, "hermes") });
    }
    for (start, content_start, content) in blocks(text, "[TOOL_CALL]", &["[/TOOL_CALL]"]) {
        found.push(Tagged { start, result: parse_bracket(text, content, content_start) });
    }
    for (start, content_start, _) in blocks(text, "[TOOL_CALLS]", &["[TOOL_CALLS]"]) {
        found.push(Tagged { start, result: parse_mistral(text, content_start) });
    }
    for (start, content_start, content) in
        blocks(text, "<|python_tag|>", &["<|eom_id|>", "<|eot_id|>", "<|python_tag|>"])
    {
        found.push(Tagged { start, result: parse_llama(text, content, content_start) });
    }
    let mut from = 0;
    while let Some(rel) = text[from..].find("<invoke") {
        let start = from + rel;
        let next = text.as_bytes().get(start + "<invoke".len());
        if matches!(next, Some(b' ' | b'\t' | b'\n' | b'\r' | b'>')) {
            found.push(Tagged { start, result: parse_invoke(text, start) });
        }
        from = start + "<invoke".len();
    }
    found.sort_by_key(|t| t.start);
    found
}

// ------------------------------------------------------------------ JSON tier

fn find_json_calls(text: &str) -> Result<Vec<ToolCall>, BlockError> {
    let fences: Vec<_> = find_fences(text).into_iter().filter(|f| f.is_json).collect();
    let ranges: Vec<(usize, usize)> = if fences.is_empty() {
        vec![(0, text.len())]
    } else {
        fences.iter().map(|f| (f.content_start, f.content_end)).collect()
    };
    let bytes = text.as_bytes();
    let mut calls = Vec::new();
    for (from, to) in ranges {
        let mut i = from;
        while i < to {
            if bytes[i] != b'{' && bytes[i] != b'[' {
                i += 1;
                continue;
            }
            match json::parse_value_at(text, i) {
                Ok((value, end)) if end <= to => {
                    match calls_from_value(&value) {
                        Some(Ok(found)) => calls.extend(to_calls(found, "json")),
                        Some(Err((code, msg))) => return Err(malformed(code, msg, text, i)),
                        None => {}
                    }
                    i = end;
                }
                Ok(_) => i += 1,
                Err(e) => {
                    if json_like_opener(bytes, i) && looks_like_call(text, i) {
                        return Err(json_err(text, &e, 0));
                    }
                    i += 1;
                }
            }
        }
    }
    Ok(calls)
}

/// A malformed JSON value only counts as a broken tool call if it mentions a
/// call key near its start; otherwise it is unrelated broken JSON.
fn looks_like_call(text: &str, i: usize) -> bool {
    let window: String = text[i..].chars().take(200).collect();
    ["\"name\"", "\"function\"", "\"tool_calls\"", "\"tool_use\"", "\"function_call\""]
        .iter()
        .any(|k| window.contains(k))
}

// ------------------------------------------------------------------ model-template formats

/// Parses `raw` (at byte `base` of `text`) as a JSON object of arguments.
fn json_object_args(text: &str, raw: &str, base: usize) -> Result<Arguments, BlockError> {
    let lead = raw.len() - raw.trim_start().len();
    let value = json::parse_document(raw.trim()).map_err(|e| json_err(text, &e, base + lead))?;
    arguments_from(&value).map_err(|(c, m)| malformed(c, m, text, base + lead))
}

fn invalid_name(text: &str, at: usize) -> BlockError {
    malformed("tool_call.invalid_name", "tool call name must be a non-empty string", text, at)
}

/// Ends of a block's content: the earliest of `closes` after `from`, else the
/// end of the text. Returns `(content_end, next_search_start)`.
fn block_end(text: &str, from: usize, closes: &[&str]) -> (usize, usize) {
    closes
        .iter()
        .filter_map(|c| text[from..].find(c).map(|r| (from + r, from + r + c.len())))
        .min()
        .unwrap_or((text.len(), text.len()))
}

/// gpt-oss harmony: `<|channel|>commentary to=functions.NAME <|constrain|>json<|message|>{...}<|call|>`.
/// `to=` may also come before `<|channel|>`; `<|constrain|>` is optional.
fn parse_harmony(text: &str) -> Option<Result<Vec<ToolCall>, BlockError>> {
    const TO: &str = "to=functions.";
    let mut calls = Vec::new();
    let mut found = false;
    let mut from = 0;
    while let Some(rel) = text[from..].find(TO) {
        let at = from + rel;
        let name_start = at + TO.len();
        let name_len =
            text[name_start..].find(|c: char| c.is_whitespace() || c == '<').unwrap_or(text.len() - name_start);
        let name = &text[name_start..name_start + name_len];
        let after_name = name_start + name_len;
        // Only a call if a `<|message|>` follows within the same header.
        let Some(msg_rel) = text[after_name..].find("<|message|>") else {
            from = after_name;
            continue;
        };
        let header = &text[after_name..after_name + msg_rel];
        if header.contains("<|call|>") || header.contains(TO) || header.contains("<|start|>") {
            from = after_name;
            continue;
        }
        found = true;
        if name.is_empty() {
            return Some(Err(invalid_name(text, name_start)));
        }
        let content_start = after_name + msg_rel + "<|message|>".len();
        let (content_end, next) = block_end(text, content_start, &["<|call|>", "<|end|>", "<|return|>", "<|start|>"]);
        match json_object_args(text, &text[content_start..content_end], content_start) {
            Ok(arguments) => calls.push(ToolCall { name: name.to_string(), arguments, format: "harmony" }),
            Err(e) => return Some(Err(e)),
        }
        from = next.max(content_start);
    }
    found.then_some(Ok(calls))
}

/// DeepSeek V3 (`function<｜tool▁sep｜>NAME` + fenced JSON) and V3.1/V3.2
/// (`NAME<｜tool▁sep｜>{...}`).
fn parse_deepseek(text: &str) -> Option<Result<Vec<ToolCall>, BlockError>> {
    const BEGIN: &str = "<｜tool▁call▁begin｜>";
    const SEP: &str = "<｜tool▁sep｜>";
    const END: &str = "<｜tool▁call▁end｜>";
    const SECTION_END: &str = "<｜tool▁calls▁end｜>";
    let found = blocks(text, BEGIN, &[END, SECTION_END, BEGIN]);
    if found.is_empty() {
        return None;
    }
    let mut calls = Vec::new();
    for (start, content_start, content) in found {
        let Some(sep) = content.find(SEP) else {
            return Some(Err(malformed(
                "tool_call.unrecognized",
                "expected '<｜tool▁sep｜>' after the tool name",
                text,
                start,
            )));
        };
        let left = content[..sep].trim();
        let right_start = content_start + sep + SEP.len();
        let right = &content[sep + SEP.len()..];
        let (name, args_raw, args_base) = if left == "function" && !right.trim_start().starts_with('{') {
            // V3: NAME\n```json\n{...}\n```
            let r = right.trim_start();
            let lead = right.len() - r.len();
            let (name, body) = r.split_once('\n').unwrap_or((r, ""));
            let body_trim = body.trim();
            let inner = body_trim
                .strip_prefix("```")
                .map(|b| b.strip_prefix("json").unwrap_or(b))
                .map(|b| b.strip_suffix("```").unwrap_or(b));
            let Some(inner) = inner else {
                return Some(Err(malformed(
                    "tool_call.unrecognized",
                    "expected a ```json fenced arguments block after the tool name",
                    text,
                    right_start + lead,
                )));
            };
            let inner_base = right_start + lead + name.len() + 1 + (body.len() - body.trim_start().len()) + 3;
            (name.trim(), inner, inner_base)
        } else {
            (left, right, right_start)
        };
        if name.is_empty() {
            return Some(Err(invalid_name(text, start)));
        }
        match json_object_args(text, args_raw, args_base) {
            Ok(arguments) => calls.push(ToolCall { name: name.to_string(), arguments, format: "deepseek" }),
            Err(e) => return Some(Err(e)),
        }
    }
    Some(Ok(calls))
}

/// Kimi K2: `<|tool_call_begin|>functions.NAME:IDX<|tool_call_argument_begin|>{...}<|tool_call_end|>`.
fn parse_kimi(text: &str) -> Option<Result<Vec<ToolCall>, BlockError>> {
    const BEGIN: &str = "<|tool_call_begin|>";
    const ARGS: &str = "<|tool_call_argument_begin|>";
    let found = blocks(text, BEGIN, &["<|tool_call_end|>", "<|tool_calls_section_end|>", BEGIN]);
    if found.is_empty() {
        return None;
    }
    let mut calls = Vec::new();
    for (start, content_start, content) in found {
        let Some(sep) = content.find(ARGS) else {
            return Some(Err(malformed(
                "tool_call.unrecognized",
                "expected '<|tool_call_argument_begin|>' after the tool id",
                text,
                start,
            )));
        };
        let id = content[..sep].trim();
        let id = id.strip_prefix("functions.").unwrap_or(id);
        let name = match id.rsplit_once(':') {
            Some((n, idx)) if !idx.is_empty() && idx.bytes().all(|b| b.is_ascii_digit()) => n,
            _ => id,
        };
        if name.is_empty() {
            return Some(Err(invalid_name(text, start)));
        }
        let args_start = content_start + sep + ARGS.len();
        match json_object_args(text, &content[sep + ARGS.len()..], args_start) {
            Ok(arguments) => calls.push(ToolCall { name: name.to_string(), arguments, format: "kimi" }),
            Err(e) => return Some(Err(e)),
        }
    }
    Some(Ok(calls))
}

/// GLM 4.5/4.7: `<tool_call>NAME\n<arg_key>K</arg_key>\n<arg_value>V</arg_value></tool_call>`.
/// Only claims blocks that contain `<arg_key>` or a bare name, so Qwen3-Coder's
/// `<function=...>` blocks are not read as GLM calls.
fn parse_glm(text: &str) -> Option<Result<Vec<ToolCall>, BlockError>> {
    let mut calls = Vec::new();
    let mut found = false;
    for (_, content_start, content) in blocks(text, "<tool_call>", &["</tool_call>"]) {
        let name_end = content.find(['\n', '<']).unwrap_or(content.len());
        let name = content[..name_end].trim();
        let name_ok = !name.is_empty() && !name.contains(|c: char| c.is_whitespace() || "<>{}[]\"'".contains(c));
        if !name_ok {
            return None;
        }
        found = true;
        let mut arguments: Arguments = Vec::new();
        let mut pos = name_end;
        loop {
            let rest = &content[pos..];
            let trimmed = rest.trim_start();
            if trimmed.is_empty() {
                break;
            }
            let at = content_start + pos + (rest.len() - trimmed.len());
            let Some(after_open) = trimmed.strip_prefix("<arg_key>") else {
                return Some(Err(malformed(
                    "tool_call.unrecognized",
                    "expected '<arg_key>' inside <tool_call>",
                    text,
                    at,
                )));
            };
            let Some(key_len) = after_open.find("</arg_key>") else {
                return Some(Err(malformed("tool_call.unexpected_end", "missing </arg_key>", text, text.len())));
            };
            let key = after_open[..key_len].trim();
            let after_key = &after_open[key_len + "</arg_key>".len()..];
            let value_rest = after_key.trim_start();
            let Some(after_vopen) = value_rest.strip_prefix("<arg_value>") else {
                return Some(Err(malformed(
                    "tool_call.unrecognized",
                    "expected '<arg_value>' after '</arg_key>'",
                    text,
                    content_start + content.len() - value_rest.len(),
                )));
            };
            let Some(val_len) = after_vopen.find("</arg_value>") else {
                return Some(Err(malformed("tool_call.unexpected_end", "missing </arg_value>", text, text.len())));
            };
            if key.is_empty() {
                return Some(Err(malformed("tool_call.unrecognized", "empty <arg_key>", text, at)));
            }
            if arguments.iter().any(|(k, _)| k == key) {
                return Some(Err(malformed(
                    "tool_call.duplicate_argument",
                    format!("duplicate argument '{key}'"),
                    text,
                    at,
                )));
            }
            let raw = after_vopen[..val_len].trim();
            let value = json::parse_document(raw).unwrap_or_else(|_| Value::Str(raw.to_string()));
            arguments.push((key.to_string(), value));
            pos = content.len() - (after_vopen.len() - val_len - "</arg_value>".len());
        }
        calls.push(ToolCall { name: name.to_string(), arguments, format: "glm" });
    }
    found.then_some(Ok(calls))
}

/// Qwen3-Coder: `<tool_call>\n<function=NAME>\n<parameter=K>\nV\n</parameter>\n</function>\n</tool_call>`.
/// Only claims `<tool_call>` blocks whose content starts with `<function=`.
/// A value that parses as strict JSON is JSON, anything else is a string;
/// whitespace around a value is trimmed.
fn parse_qwen_xml(text: &str) -> Option<Result<Vec<ToolCall>, BlockError>> {
    const FN_OPEN: &str = "<function=";
    const FN_CLOSE: &str = "</function>";
    const P_OPEN: &str = "<parameter=";
    const P_CLOSE: &str = "</parameter>";
    let end_err = |msg: &str| malformed("tool_call.unexpected_end", msg.to_string(), text, text.len());
    let mut calls = Vec::new();
    let mut found = false;
    for (_, content_start, content) in blocks(text, "<tool_call>", &["</tool_call>"]) {
        if !content.trim_start().starts_with(FN_OPEN) {
            return None;
        }
        found = true;
        let mut rest = content;
        loop {
            let trimmed = rest.trim_start();
            if trimmed.is_empty() {
                break;
            }
            let at = content_start + content.len() - trimmed.len();
            let Some(after_open) = trimmed.strip_prefix(FN_OPEN) else {
                return Some(Err(malformed(
                    "tool_call.unrecognized",
                    "expected '<function=NAME>' inside <tool_call>",
                    text,
                    at,
                )));
            };
            let Some(gt) = after_open.find('>') else {
                return Some(Err(end_err("unterminated <function=...> tag")));
            };
            let name = after_open[..gt].trim();
            if name.is_empty() {
                return Some(Err(invalid_name(text, at)));
            }
            let mut arguments: Arguments = Vec::new();
            let mut body = &after_open[gt + 1..];
            loop {
                let t = body.trim_start();
                let here = content_start + content.len() - t.len();
                if let Some(after) = t.strip_prefix(FN_CLOSE) {
                    body = after;
                    break;
                }
                let Some(after_p) = t.strip_prefix(P_OPEN) else {
                    return Some(Err(if t.is_empty() {
                        end_err("missing </function>")
                    } else {
                        malformed(
                            "tool_call.unrecognized",
                            "expected '<parameter=NAME>' or '</function>' inside <function>",
                            text,
                            here,
                        )
                    }));
                };
                let Some(pgt) = after_p.find('>') else {
                    return Some(Err(end_err("unterminated <parameter=...> tag")));
                };
                let key = after_p[..pgt].trim();
                let after_tag = &after_p[pgt + 1..];
                let Some(val_len) = after_tag.find(P_CLOSE) else {
                    return Some(Err(end_err("missing </parameter>")));
                };
                if key.is_empty() {
                    return Some(Err(malformed("tool_call.unrecognized", "empty <parameter=> name", text, here)));
                }
                if arguments.iter().any(|(k, _)| k == key) {
                    return Some(Err(malformed(
                        "tool_call.duplicate_argument",
                        format!("duplicate argument '{key}'"),
                        text,
                        here,
                    )));
                }
                let raw = after_tag[..val_len].trim();
                let value = json::parse_document(raw).unwrap_or_else(|_| Value::Str(raw.to_string()));
                arguments.push((key.to_string(), value));
                body = &after_tag[val_len + P_CLOSE.len()..];
            }
            calls.push(ToolCall { name: name.to_string(), arguments, format: "qwen_xml" });
            rest = body;
        }
    }
    found.then_some(Ok(calls))
}

/// Formats from other models' chat templates. Tried only after every earlier
/// format found nothing or failed; the first one whose markers appear decides.
fn parse_templates(text: &str) -> Option<Result<Vec<ToolCall>, BlockError>> {
    parse_harmony(text)
        .or_else(|| parse_deepseek(text))
        .or_else(|| parse_kimi(text))
        .or_else(|| parse_glm(text))
        .or_else(|| parse_qwen_xml(text))
}
// ------------------------------------------------------------------ public API

/// Finds every tool call in `text`. Errors if there is none.
pub fn parse_all(text: &str) -> Result<Vec<ToolCall>, BlockError> {
    let first = parse_builtin(text);
    if first.is_ok() {
        return first;
    }
    match parse_templates(text) {
        Some(r) => r,
        None => first,
    }
}

fn parse_builtin(text: &str) -> Result<Vec<ToolCall>, BlockError> {
    let tagged = find_tagged(text);
    if !tagged.is_empty() {
        let mut calls = Vec::new();
        for t in tagged {
            calls.extend(t.result?);
        }
        return Ok(calls);
    }
    let json_calls = find_json_calls(text)?;
    if !json_calls.is_empty() {
        return Ok(json_calls);
    }
    let py_calls = scan_python(text)?;
    if !py_calls.is_empty() {
        return Ok(py_calls);
    }
    Err(BlockError::new(ErrorKind::NoToolCallFound, "tool_call.not_found", "no tool call found in text"))
}

/// Finds exactly one tool call.
pub fn parse_one(text: &str) -> Result<ToolCall, BlockError> {
    let mut calls = parse_all(text)?;
    if calls.len() != 1 {
        return Err(BlockError::new(
            ErrorKind::Malformed,
            "tool_call.multiple",
            format!("expected exactly one tool call, found {}; use parse_tool_calls()", calls.len()),
        ));
    }
    Ok(calls.remove(0))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn one(text: &str) -> (String, String, &'static str) {
        let c = parse_one(text).unwrap();
        (c.name, Value::Object(c.arguments).to_json(), c.format)
    }

    #[test]
    fn python_style() {
        assert_eq!(
            one(r#"Call: search(query="rust async", limit=5)"#),
            ("search".into(), r#"{"query": "rust async", "limit": 5}"#.into(), "python")
        );
        assert_eq!(
            one("get_weather(city='Paris', units=None, tags=['a', \"b\"], opts={'x': True},)"),
            (
                "get_weather".into(),
                r#"{"city": "Paris", "units": null, "tags": ["a", "b"], "opts": {"x": true}}"#.into(),
                "python"
            )
        );
        assert_eq!(one("now()").1, "{}");
    }

    #[test]
    fn bracket_and_json() {
        assert_eq!(
            one(r#"[TOOL_CALL]name=search;args={"q":"rust"}[/TOOL_CALL]"#),
            ("search".into(), r#"{"q": "rust"}"#.into(), "bracket")
        );
        assert_eq!(one(r#"{"name": "search", "arguments": {"q": "rust"}}"#).2, "json");
        assert_eq!(
            one(r#"{"type": "function", "function": {"name": "search", "arguments": "{\"q\": \"rust\"}"}}"#).1,
            r#"{"q": "rust"}"#
        );
        assert_eq!(one(r#"{"type": "tool_use", "id": "x", "name": "search", "input": {"q": 1}}"#).0, "search");
    }

    #[test]
    fn tagged_formats() {
        assert_eq!(one(r#"<tool_call>{"name": "f", "arguments": {}}</tool_call>"#).2, "hermes");
        assert_eq!(one(r#"[TOOL_CALLS] [{"name": "f", "arguments": {"a": 1}}]"#).2, "mistral");
        assert_eq!(one(r#"[TOOL_CALLS]f[ARGS]{"a": 1}"#).1, r#"{"a": 1}"#);
        assert_eq!(one(r#"<|python_tag|>{"name": "f", "parameters": {"a": 1}}<|eom_id|>"#).2, "llama");
        assert_eq!(one("<|python_tag|>brave_search.call(query=\"x\")").0, "brave_search.call");
        assert_eq!(
            one(r#"<invoke name="search"><parameter name="q">rust &amp; go</parameter><parameter name="n">5</parameter></invoke>"#).1,
            r#"{"q": "rust & go", "n": 5}"#
        );
    }

    #[test]
    fn multiple_and_errors() {
        let calls = parse_all(r#"<tool_call>{"name": "a", "arguments": {}}</tool_call><tool_call>{"name": "b", "arguments": {}}</tool_call>"#).unwrap();
        assert_eq!(calls.len(), 2);
        assert_eq!(parse_one("a(x=1) b(y=2)").unwrap_err().code, "tool_call.multiple");
        assert_eq!(parse_one("search(5)").unwrap_err().kind, ErrorKind::NoToolCallFound);
        assert_eq!(parse_one("search(q=1, 5)").unwrap_err().code, "tool_call.positional_argument");
        assert_eq!(parse_one(r#"{"name": "f", "arguments": "{bad"}"#).unwrap_err().code, "tool_call.invalid_arguments");
        let e = parse_one(r#"{"name": "search", "arguments": {"q": "rust""#).unwrap_err();
        assert_eq!(e.code, "json.unexpected_end");
        assert!(e.position.is_some());
        assert_eq!(parse_one("Just a normal answer.").unwrap_err().kind, ErrorKind::NoToolCallFound);
        assert_eq!(parse_one(r#"{"name": "Alice", "age": 3}"#).unwrap_err().kind, ErrorKind::NoToolCallFound);
    }

    fn fmt_calls(text: &str) -> Vec<(String, String, &'static str)> {
        parse_all(text).unwrap().into_iter().map(|c| (c.name, Value::Object(c.arguments).to_json(), c.format)).collect()
    }

    #[test]
    fn harmony_formats() {
        let a = "<|start|>assistant<|channel|>commentary to=functions.get_weather <|constrain|>json<|message|>{\"city\": \"Paris\"}<|call|>";
        assert_eq!(fmt_calls(a), vec![("get_weather".into(), r#"{"city": "Paris"}"#.into(), "harmony")]);
        let b = "<|start|>assistant to=functions.f<|channel|>commentary json<|message|>{\"a\": 1}<|call|><|start|>assistant<|channel|>commentary to=functions.g<|message|>{}<|call|>";
        let got = fmt_calls(b);
        assert_eq!(got.len(), 2);
        assert_eq!((got[0].0.as_str(), got[1].0.as_str()), ("f", "g"));
        assert_eq!(parse_all("to=functions.f<|message|>{\"a\":").unwrap_err().kind, ErrorKind::Malformed);
    }

    #[test]
    fn deepseek_formats() {
        let v3 = "<｜tool▁calls▁begin｜><｜tool▁call▁begin｜>function<｜tool▁sep｜>get_weather\n```json\n{\"city\": \"Paris\"}\n```<｜tool▁call▁end｜><｜tool▁call▁begin｜>function<｜tool▁sep｜>time\n```json\n{}\n```<｜tool▁call▁end｜><｜tool▁calls▁end｜>";
        let got = fmt_calls(v3);
        assert_eq!(got.len(), 2);
        assert_eq!(got[0], ("get_weather".into(), r#"{"city": "Paris"}"#.into(), "deepseek"));
        let v31 = "<｜tool▁calls▁begin｜><｜tool▁call▁begin｜>get_weather<｜tool▁sep｜>{\"city\": \"Paris\"}<｜tool▁call▁end｜><｜tool▁calls▁end｜>";
        assert_eq!(fmt_calls(v31), vec![("get_weather".into(), r#"{"city": "Paris"}"#.into(), "deepseek")]);
        assert_eq!(parse_all("<｜tool▁call▁begin｜>f").unwrap_err().kind, ErrorKind::Malformed);
    }

    #[test]
    fn kimi_format() {
        let t = "<|tool_calls_section_begin|><|tool_call_begin|>functions.get_weather:0<|tool_call_argument_begin|>{\"city\": \"Paris\"}<|tool_call_end|><|tool_call_begin|>functions.time:1<|tool_call_argument_begin|>{}<|tool_call_end|><|tool_calls_section_end|>";
        let got = fmt_calls(t);
        assert_eq!(got.len(), 2);
        assert_eq!(got[0], ("get_weather".into(), r#"{"city": "Paris"}"#.into(), "kimi"));
        assert_eq!(got[1].0, "time");
    }

    #[test]
    fn glm_format() {
        let t = "<tool_call>get_weather\n<arg_key>city</arg_key>\n<arg_value>Paris</arg_value>\n<arg_key>days</arg_key>\n<arg_value>3</arg_value>\n</tool_call><tool_call>ping</tool_call>";
        let got = fmt_calls(t);
        assert_eq!(got[0], ("get_weather".into(), r#"{"city": "Paris", "days": 3}"#.into(), "glm"));
        assert_eq!(got[1], ("ping".into(), "{}".into(), "glm"));
        let bad = "<tool_call>f\n<arg_key>a</arg_key>\n<arg_value>x";
        assert_eq!(parse_all(bad).unwrap_err().kind, ErrorKind::Malformed);
    }

    #[test]
    fn qwen_coder_is_not_glm() {
        let t = "<tool_call>\n<function=f>\n<parameter=a>\n1\n</parameter>\n</function>\n</tool_call>";
        assert_eq!(fmt_calls(t), vec![("f".into(), r#"{"a": 1}"#.into(), "qwen_xml")]);
    }

    #[test]
    fn qwen_xml_format() {
        let t = "ok <tool_call>\n<function=get_weather>\n<parameter=city>\nParis\n</parameter>\n<parameter=opts>\n{\"d\": 2}\n</parameter>\n</function>\n</tool_call>\n<tool_call>\n<function=ping>\n</function>\n</tool_call>";
        let got = fmt_calls(t);
        assert_eq!(got[0], ("get_weather".into(), r#"{"city": "Paris", "opts": {"d": 2}}"#.into(), "qwen_xml"));
        assert_eq!(got[1], ("ping".into(), "{}".into(), "qwen_xml"));
        let bad = "<tool_call>\n<function=f>\n<parameter=a>\nx\n</function>\n</tool_call>";
        assert_eq!(parse_all(bad).unwrap_err().kind, ErrorKind::Malformed);
    }

    #[test]
    fn qwen_xml_corpus_cases() {
        let single = "<tool_call>\n<function=get_weather>\n<parameter=city>\nParis\n</parameter>\n<parameter=days>\n3\n</parameter>\n</function>\n</tool_call>";
        assert_eq!(
            fmt_calls(single),
            vec![("get_weather".into(), r#"{"city": "Paris", "days": 3}"#.into(), "qwen_xml")]
        );
        let multi = format!(
            "{single}\n<tool_call>\n<function=get_time>\n<parameter=tz>\nUTC\n</parameter>\n<parameter=opts>\n{{\"fmt\": \"iso\"}}\n</parameter>\n</function>\n</tool_call>"
        );
        let got = fmt_calls(&multi);
        assert_eq!(got.len(), 2);
        assert_eq!(got[1], ("get_time".into(), r#"{"tz": "UTC", "opts": {"fmt": "iso"}}"#.into(), "qwen_xml"));
        let bad = "<tool_call>\n<function=get_weather>\n<parameter=city>\nParis";
        assert_eq!(parse_all(bad).unwrap_err().code, "tool_call.unexpected_end");
    }
}

// ------------------------------------------------------------------ resumable stream support

/// The block formats the resumable `ToolCallStream` parses span by span.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BlockKind {
    Hermes,
    Bracket,
    Invoke,
}

/// Parses one tagged block with the same function `parse_all` uses. `text`
/// ends at the end of the block (or of the buffer, for an unclosed block);
/// `content_start..content_end` is the block content. For `Invoke`, `start`
/// is the offset of `<invoke`.
pub(crate) fn parse_block(
    kind: BlockKind,
    text: &str,
    start: usize,
    content_start: usize,
    content_end: usize,
) -> Result<Vec<ToolCall>, BlockError> {
    match kind {
        BlockKind::Hermes => tagged_json(text, &text[content_start..content_end], content_start, "hermes"),
        BlockKind::Bracket => parse_bracket(text, &text[content_start..content_end], content_start),
        BlockKind::Invoke => parse_invoke(text, start),
    }
}
