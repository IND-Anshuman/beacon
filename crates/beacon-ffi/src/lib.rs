//! C ABI over `beacon-core`: the FFI foundation for native bindings (Go, JVM, C).
//!
//! Every function takes UTF-8, NUL-terminated C strings and returns a freshly
//! allocated UTF-8 C string — free it with [`beacon_string_free`] — or `NULL`
//! on error. After a `NULL`, [`beacon_last_error_code`] and
//! [`beacon_last_error_message`] give the stable beacon error code and message
//! for the current thread (valid until that thread's next beacon call).
//!
//! Structured results are beacon's canonical JSON text, byte-identical to the
//! Python and WebAssembly bindings — the cross-language conformance corpus
//! asserts it. JSON-value inputs (schemas, hash values, tool-call arguments,
//! template variables, citation kinds) are passed as JSON text and parsed with
//! beacon's own strict parser. Deterministic: no clock, RNG, locale, env,
//! network or model.

use std::cell::RefCell;
use std::ffi::{CStr, CString};
use std::os::raw::{c_char, c_int};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::ptr;

use beacon_core::error::{BlockError, ErrorKind};
use beacon_core::extract_json::{self, Kind, Select};
use beacon_core::normalize::{self, Form, Options};
use beacon_core::parse_tool_call::{self, ToolCall};
use beacon_core::redact::{self, Spec};
use beacon_core::template::{self, Escape};
use beacon_core::value::Value;
use beacon_core::{citations, hash, injection, json, partial, repair, validate_schema};

// ------------------------------------------------------------------ errors

thread_local! {
    static LAST_ERROR: RefCell<Option<(CString, CString)>> = const { RefCell::new(None) };
}

fn set_last_error(code: &str, message: &str) {
    let code = CString::new(code).unwrap_or_default();
    let message = CString::new(message.replace('\0', " ")).unwrap_or_default();
    LAST_ERROR.with(|cell| *cell.borrow_mut() = Some((code, message)));
}

fn ffi_err(code: &'static str, message: &str) -> BlockError {
    BlockError::new(ErrorKind::InvalidType, code, message.to_string())
}

/// Stable error code for the last failing call on this thread, or `NULL` if the
/// last call succeeded. Valid until the next beacon call on this thread.
#[unsafe(no_mangle)]
pub extern "C" fn beacon_last_error_code() -> *const c_char {
    LAST_ERROR.with(|cell| match &*cell.borrow() {
        Some((code, _)) => code.as_ptr(),
        None => ptr::null(),
    })
}

/// Human-readable message for the last failing call on this thread, or `NULL`.
/// Valid until the next beacon call on this thread.
#[unsafe(no_mangle)]
pub extern "C" fn beacon_last_error_message() -> *const c_char {
    LAST_ERROR.with(|cell| match &*cell.borrow() {
        Some((_, message)) => message.as_ptr(),
        None => ptr::null(),
    })
}

/// Free a string returned by any `beacon_*` function. Passing `NULL` is a no-op.
///
/// # Safety
/// `s` must be a pointer returned by a `beacon_*` function and not already freed.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn beacon_string_free(s: *mut c_char) {
    if !s.is_null() {
        // SAFETY: `s` was produced by `CString::into_raw` in this crate.
        drop(unsafe { CString::from_raw(s) });
    }
}

// ------------------------------------------------------------------ marshalling

/// # Safety
/// `ptr` must be `NULL` or a valid NUL-terminated C string that stays valid for
/// the duration of the call.
unsafe fn as_str<'a>(ptr: *const c_char) -> Result<&'a str, BlockError> {
    if ptr.is_null() {
        return Err(ffi_err("ffi.null_argument", "a required argument was NULL"));
    }
    // SAFETY: the caller upholds the contract above.
    unsafe { CStr::from_ptr(ptr) }.to_str().map_err(|_| ffi_err("ffi.invalid_utf8", "argument was not valid UTF-8"))
}

fn finish(result: Result<String, BlockError>) -> *mut c_char {
    match result {
        Ok(s) => match CString::new(s) {
            Ok(cs) => cs.into_raw(),
            Err(_) => {
                set_last_error("ffi.interior_nul", "result contained a NUL byte");
                ptr::null_mut()
            }
        },
        Err(e) => {
            set_last_error(e.code, &e.message);
            ptr::null_mut()
        }
    }
}

/// Run a fallible body, catching panics at the boundary, and marshal the result.
fn run<F: FnOnce() -> Result<String, BlockError>>(f: F) -> *mut c_char {
    LAST_ERROR.with(|cell| *cell.borrow_mut() = None);
    match catch_unwind(AssertUnwindSafe(f)) {
        Ok(result) => finish(result),
        Err(_) => {
            set_last_error("ffi.panic", "a panic was caught at the FFI boundary");
            ptr::null_mut()
        }
    }
}

fn parse_json(text: &str, what: &str) -> Result<Value, BlockError> {
    json::parse_document(text)
        .map_err(|e| BlockError::at(ErrorKind::Malformed, e.code, format!("{what}: {}", e.message), text, e.byte))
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

/// # Safety
/// All string pointers must be `NULL` or valid NUL-terminated C strings.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn beacon_extract_json(
    text: *const c_char,
    select: *const c_char,
    kind: *const c_char,
    required: c_int,
) -> *mut c_char {
    let text = unsafe { as_str(text) };
    let select = unsafe { as_str(select) };
    let kind = unsafe { as_str(kind) };
    run(move || {
        let sel = Select::parse(select?)?;
        let k = Kind::parse(kind?)?;
        let found = if required != 0 {
            Some(extract_json::extract_required(text?, sel, k)?)
        } else {
            extract_json::extract(text?, sel, k)?
        };
        Ok(match found {
            Some(e) => e.value.to_json(),
            None => "null".to_string(),
        })
    })
}

/// # Safety
/// `text` must be `NULL` or a valid NUL-terminated C string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn beacon_repair_json(text: *const c_char) -> *mut c_char {
    let text = unsafe { as_str(text) };
    run(move || {
        let out = repair::repair(text?)?;
        let repairs = Value::Array(
            out.repairs
                .iter()
                .map(|r| obj(vec![("kind", s(r.kind)), ("at", n(r.at as i64)), ("detail", s(&r.detail))]))
                .collect(),
        );
        Ok(obj(vec![("value", out.value), ("repairs", repairs), ("incomplete", Value::Bool(out.incomplete))]).to_json())
    })
}

/// # Safety
/// `text` must be `NULL` or a valid NUL-terminated C string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn beacon_parse_partial(text: *const c_char) -> *mut c_char {
    let text = unsafe { as_str(text) };
    run(move || {
        let out = partial::parse_partial(text?);
        Ok(obj(vec![
            ("value", out.value),
            ("complete", Value::Bool(out.complete)),
            ("consumed", n(out.consumed as i64)),
            ("in_progress", Value::Array(out.in_progress.into_iter().map(Value::Str).collect())),
        ])
        .to_json())
    })
}

// ------------------------------------------------------------------ tool calls

fn call_value(c: ToolCall, include_format: bool) -> Value {
    let mut pairs = vec![("name", s(&c.name)), ("arguments", Value::Object(c.arguments))];
    if include_format {
        pairs.push(("format", s(c.format)));
    }
    obj(pairs)
}

/// # Safety
/// `text` must be `NULL` or a valid NUL-terminated C string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn beacon_parse_tool_calls(text: *const c_char, include_format: c_int) -> *mut c_char {
    let text = unsafe { as_str(text) };
    run(move || {
        let calls = parse_tool_call::parse_all(text?)?;
        Ok(Value::Array(calls.into_iter().map(|c| call_value(c, include_format != 0)).collect()).to_json())
    })
}

// ------------------------------------------------------------------ schema

/// # Safety
/// Both pointers must be `NULL` or valid NUL-terminated C strings.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn beacon_schema_errors(instance: *const c_char, schema: *const c_char) -> *mut c_char {
    let instance = unsafe { as_str(instance) };
    let schema = unsafe { as_str(schema) };
    run(move || schema_errors_json(instance?, schema?, validate_schema::Options::default()))
}

/// `beacon_schema_errors` under a named dialect: `"beacon"` or `"2020-12"`.
/// Any other name fails with `schema.invalid_dialect`.
///
/// # Safety
/// All three pointers must be `NULL` or valid NUL-terminated C strings.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn beacon_schema_errors_dialect(
    instance: *const c_char,
    schema: *const c_char,
    dialect: *const c_char,
) -> *mut c_char {
    let instance = unsafe { as_str(instance) };
    let schema = unsafe { as_str(schema) };
    let dialect = unsafe { as_str(dialect) };
    run(move || {
        let dialect = validate_schema::Dialect::parse(dialect?)?;
        schema_errors_json(instance?, schema?, validate_schema::Options { dialect, assert_formats: false })
    })
}

fn schema_errors_json(instance: &str, schema: &str, options: validate_schema::Options) -> Result<String, BlockError> {
    let instance = parse_json(instance, "instance")?;
    let schema = parse_json(schema, "schema")?;
    let errors = validate_schema::validate_with(&instance, &schema, options)?;
    Ok(Value::Array(
        errors
            .iter()
            .map(|e| obj(vec![("path", s(&e.path)), ("keyword", s(e.keyword)), ("message", s(&e.message))]))
            .collect(),
    )
    .to_json())
}

// ------------------------------------------------------------------ normalize / hash

/// # Safety
/// `text` and `form` must be `NULL` or valid NUL-terminated C strings. `form`
/// may be `NULL` to skip Unicode normalization.
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn beacon_normalize(
    text: *const c_char,
    form: *const c_char,
    strip_accents: c_int,
    lowercase: c_int,
    remove_control: c_int,
    remove_zero_width: c_int,
    collapse_whitespace: c_int,
    preserve_newlines: c_int,
    strip: c_int,
) -> *mut c_char {
    let text = unsafe { as_str(text) };
    let form = if form.is_null() { None } else { Some(unsafe { as_str(form) }) };
    run(move || {
        let form = match form {
            Some(f) => Some(Form::parse(f?)?),
            None => None,
        };
        let opts = Options {
            form,
            strip_accents: strip_accents != 0,
            lowercase: lowercase != 0,
            remove_control: remove_control != 0,
            remove_zero_width: remove_zero_width != 0,
            collapse_whitespace: collapse_whitespace != 0,
            preserve_newlines: preserve_newlines != 0,
            strip: strip != 0,
        };
        Ok(normalize::normalize(text?, &opts))
    })
}

/// # Safety
/// `json_value` must be `NULL` or a valid NUL-terminated C string (JSON text).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn beacon_hash_content(json_value: *const c_char, length: usize) -> *mut c_char {
    let json_value = unsafe { as_str(json_value) };
    run(move || {
        let len = hash::check_length(length)?;
        let value = parse_json(json_value?, "value")?;
        hash::hash_value(&value, len)
    })
}

/// # Safety
/// `parts_json` must be `NULL` or a valid NUL-terminated C string (a JSON array).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn beacon_cache_key(parts_json: *const c_char, length: usize) -> *mut c_char {
    unsafe { beacon_hash_content(parts_json, length) }
}

// ------------------------------------------------------------------ redact

fn policy_spec(policy: &str) -> Result<Spec<'static>, BlockError> {
    let labels = redact::policy_labels(policy)?.to_vec();
    Ok(Spec { labels, custom: &[], terms: &[] })
}

/// # Safety
/// All string pointers must be `NULL` or valid NUL-terminated C strings.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn beacon_redact(
    text: *const c_char,
    policy: *const c_char,
    replacement: *const c_char,
) -> *mut c_char {
    let text = unsafe { as_str(text) };
    let policy = unsafe { as_str(policy) };
    let replacement = unsafe { as_str(replacement) };
    run(move || {
        let spec = policy_spec(policy?)?;
        redact::redact(text?, &spec, replacement?)
    })
}

/// # Safety
/// Both pointers must be `NULL` or valid NUL-terminated C strings.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn beacon_detect_pii(text: *const c_char, policy: *const c_char) -> *mut c_char {
    let text = unsafe { as_str(text) };
    let policy = unsafe { as_str(policy) };
    run(move || {
        let spec = policy_spec(policy?)?;
        let findings = redact::detect(text?, &spec)?;
        Ok(Value::Array(
            findings
                .iter()
                .map(|f| {
                    obj(vec![
                        ("label", s(&f.label)),
                        ("start", n(f.start as i64)),
                        ("end", n(f.end as i64)),
                        ("text", s(&f.text)),
                    ])
                })
                .collect(),
        )
        .to_json())
    })
}

// ------------------------------------------------------------------ template

/// # Safety
/// All string pointers must be `NULL` or valid NUL-terminated C strings;
/// `variables_json` is JSON object text.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn beacon_template(
    source: *const c_char,
    variables_json: *const c_char,
    escape: *const c_char,
    strict: c_int,
) -> *mut c_char {
    let source = unsafe { as_str(source) };
    let variables_json = unsafe { as_str(variables_json) };
    let escape = unsafe { as_str(escape) };
    run(move || {
        let esc = Escape::parse(escape?)?;
        let mut vars = Vec::new();
        if let Value::Object(entries) = parse_json(variables_json?, "variables")? {
            for (k, v) in entries {
                let text = match &v {
                    Value::Str(t) => t.clone(),
                    Value::Bool(b) => if *b { "True" } else { "False" }.to_string(),
                    Value::Int(_) | Value::BigInt(_) | Value::Float(_) => v.to_json(),
                    _ => {
                        return Err(ffi_err(
                            "template.invalid_value",
                            &format!("template variable '{k}' has unsupported type '{}'", v.type_name()),
                        ));
                    }
                };
                vars.push((k, text));
            }
        }
        template::render(source?, &vars, esc, strict != 0)
    })
}

/// # Safety
/// `source` must be `NULL` or a valid NUL-terminated C string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn beacon_template_variables(source: *const c_char) -> *mut c_char {
    let source = unsafe { as_str(source) };
    run(move || {
        let vars = template::variables(source?)?;
        Ok(Value::Array(vars.into_iter().map(Value::Str).collect()).to_json())
    })
}

// ------------------------------------------------------------------ citations

/// # Safety
/// Both pointers must be `NULL` or valid NUL-terminated C strings; `kinds_json`
/// is a JSON array of kind names.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn beacon_extract_citations(text: *const c_char, kinds_json: *const c_char) -> *mut c_char {
    let text = unsafe { as_str(text) };
    let kinds_json = unsafe { as_str(kinds_json) };
    run(move || {
        let kinds: Vec<String> = match parse_json(kinds_json?, "kinds")? {
            Value::Array(items) => items.iter().filter_map(|v| v.as_str().map(str::to_string)).collect(),
            _ => citations::ALL_KINDS.iter().map(|k| k.to_string()).collect(),
        };
        let kind_refs: Vec<&str> = kinds.iter().map(String::as_str).collect();
        let cits = citations::extract(text?, &kind_refs)?;
        Ok(Value::Array(
            cits.into_iter()
                .map(|c| {
                    obj(vec![
                        ("kind", s(c.kind)),
                        ("ref", s(&c.reference)),
                        ("start", n(c.start as i64)),
                        ("end", n(c.end as i64)),
                        ("text", s(&c.text)),
                    ])
                })
                .collect(),
        )
        .to_json())
    })
}

// ------------------------------------------------------------------ injection

fn findings_value(findings: Vec<injection::Finding>) -> Value {
    Value::Array(
        findings
            .into_iter()
            .map(|f| {
                obj(vec![
                    ("label", s(f.label)),
                    ("severity", s(f.severity)),
                    ("start", n(f.start as i64)),
                    ("end", n(f.end as i64)),
                    ("text", s(&f.text)),
                    ("path", s(&f.path)),
                ])
            })
            .collect(),
    )
}

/// # Safety
/// Both pointers must be `NULL` or valid NUL-terminated C strings.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn beacon_detect_injection(text: *const c_char, policy: *const c_char) -> *mut c_char {
    let text = unsafe { as_str(text) };
    let policy = unsafe { as_str(policy) };
    run(move || {
        let findings = injection::detect(text?, policy?)?;
        Ok(findings_value(findings).to_json())
    })
}

/// # Safety
/// Both pointers must be `NULL` or valid NUL-terminated C strings; `arguments_json`
/// is JSON text.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn beacon_scan_arguments(arguments_json: *const c_char, policy: *const c_char) -> *mut c_char {
    let arguments_json = unsafe { as_str(arguments_json) };
    let policy = unsafe { as_str(policy) };
    run(move || {
        let args = parse_json(arguments_json?, "arguments")?;
        let findings = injection::scan_arguments(&args, policy?)?;
        Ok(findings_value(findings).to_json())
    })
}

// ------------------------------------------------------------------ streaming
//
// The three streaming engines as opaque handles: `*_new` returns a handle (or
// NULL on error), `*_feed` / `*_close` return a fresh string like every other
// function, and `*_free` releases the handle. A handle is not thread-safe: use
// it from one thread at a time. Chunks are NUL-terminated UTF-8, but a chunk
// may end in the middle of a multi-byte character: the incomplete bytes are
// carried over to the next chunk, so splitting a byte stream anywhere is fine.

/// Joins raw chunks into whole UTF-8 text, carrying an incomplete trailing
/// sequence over to the next chunk.
#[derive(Default)]
struct Utf8Carry {
    pending: Vec<u8>,
}

impl Utf8Carry {
    fn push(&mut self, bytes: &[u8]) -> Result<String, BlockError> {
        let mut joined = std::mem::take(&mut self.pending);
        let before = joined.len();
        joined.extend_from_slice(bytes);
        match std::str::from_utf8(&joined) {
            Ok(_) => Ok(String::from_utf8(joined).unwrap_or_default()),
            Err(e) if e.error_len().is_none() => {
                let tail = joined.split_off(e.valid_up_to());
                self.pending = tail;
                Ok(String::from_utf8(joined).unwrap_or_default())
            }
            Err(_) => {
                joined.truncate(before); // leave the state as it was
                self.pending = joined;
                Err(ffi_err("ffi.invalid_utf8", "chunk was not valid UTF-8"))
            }
        }
    }

    fn finish(&self) -> Result<(), BlockError> {
        if self.pending.is_empty() {
            Ok(())
        } else {
            Err(ffi_err("ffi.invalid_utf8", "the stream ended inside a UTF-8 sequence"))
        }
    }
}

/// # Safety
/// `ptr` must be `NULL` or a valid NUL-terminated C string.
unsafe fn as_bytes<'a>(ptr: *const c_char) -> Result<&'a [u8], BlockError> {
    if ptr.is_null() {
        return Err(ffi_err("ffi.null_argument", "a required argument was NULL"));
    }
    // SAFETY: the caller upholds the contract above.
    Ok(unsafe { CStr::from_ptr(ptr) }.to_bytes())
}

/// # Safety
/// `handle` must be `NULL` or a live handle of type `T` from this crate, not
/// used concurrently from another thread.
unsafe fn handle_mut<'a, T>(handle: *mut T) -> Result<&'a mut T, BlockError> {
    // SAFETY: the caller upholds the contract above.
    unsafe { handle.as_mut() }.ok_or_else(|| ffi_err("ffi.null_argument", "the stream handle was NULL"))
}

/// Build a handle, catching panics; NULL (with the last error set) on failure.
fn new_handle<T, F: FnOnce() -> Result<T, BlockError>>(f: F) -> *mut T {
    LAST_ERROR.with(|cell| *cell.borrow_mut() = None);
    match catch_unwind(AssertUnwindSafe(f)) {
        Ok(Ok(value)) => Box::into_raw(Box::new(value)),
        Ok(Err(e)) => {
            set_last_error(e.code, &e.message);
            ptr::null_mut()
        }
        Err(_) => {
            set_last_error("ffi.panic", "a panic was caught at the FFI boundary");
            ptr::null_mut()
        }
    }
}

/// # Safety
/// `handle` must be `NULL` or a handle of type `T` from this crate, not already
/// freed.
unsafe fn free_handle<T>(handle: *mut T) {
    if !handle.is_null() {
        // SAFETY: `handle` was produced by `Box::into_raw` in `new_handle`.
        drop(unsafe { Box::from_raw(handle) });
    }
}

/// Incremental JSON stream handle (opaque to C).
pub struct BeaconJsonStream {
    inner: beacon_core::stream::JsonStream,
    carry: Utf8Carry,
}

/// New incremental JSON stream. Free it with [`beacon_json_stream_free`].
#[unsafe(no_mangle)]
pub extern "C" fn beacon_json_stream_new() -> *mut BeaconJsonStream {
    new_handle(|| Ok(BeaconJsonStream { inner: beacon_core::stream::JsonStream::new(), carry: Utf8Carry::default() }))
}

/// Append `chunk`; returns `{complete, consumed, committed, buffered}` (a
/// committed object member is `[key, value]`). `buffered` is the byte count to
/// pass to [`beacon_json_stream_value_at`] for this update's value.
///
/// # Safety
/// `stream` must be `NULL` or a live handle; `chunk` `NULL` or a valid
/// NUL-terminated C string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn beacon_json_stream_feed(stream: *mut BeaconJsonStream, chunk: *const c_char) -> *mut c_char {
    let stream = unsafe { handle_mut(stream) };
    let chunk = unsafe { as_bytes(chunk) };
    run(move || {
        let stream = stream?;
        let chunk = chunk?;
        if stream.inner.is_closed() {
            return Ok(stream.inner.feed("")?.into_value().to_json()); // raises stream.closed
        }
        let text = stream.carry.push(chunk)?;
        Ok(stream.inner.feed(&text)?.into_value().to_json())
    })
}

/// End the stream and flush the remaining items; same shape as feed.
/// Idempotent. Fails (and stays open) if the stream ended mid-character.
///
/// # Safety
/// `stream` must be `NULL` or a live handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn beacon_json_stream_close(stream: *mut BeaconJsonStream) -> *mut c_char {
    let stream = unsafe { handle_mut(stream) };
    run(move || {
        let stream = stream?;
        stream.carry.finish()?;
        Ok(stream.inner.close().into_value().to_json())
    })
}

/// The best value at an update: `parse_partial` of the first `buffered` bytes
/// (the `buffered` field of a feed/close result), as JSON text.
///
/// # Safety
/// `stream` must be `NULL` or a live handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn beacon_json_stream_value_at(stream: *mut BeaconJsonStream, buffered: usize) -> *mut c_char {
    let stream = unsafe { handle_mut(stream) };
    run(move || Ok(stream?.inner.value_at(buffered).to_json()))
}

/// Free a JSON stream handle. `NULL` is a no-op.
///
/// # Safety
/// `stream` must be `NULL` or a handle from [`beacon_json_stream_new`], not
/// already freed.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn beacon_json_stream_free(stream: *mut BeaconJsonStream) {
    unsafe { free_handle(stream) }
}

/// Streaming redaction handle (opaque to C).
pub struct BeaconRedactStream {
    inner: beacon_core::stream::RedactStream,
    carry: Utf8Carry,
}

/// New streaming redactor, or `NULL` on a bad policy, replacement or
/// `max_secret_len` (0). Free it with [`beacon_redact_stream_free`].
///
/// # Safety
/// Both pointers must be `NULL` or valid NUL-terminated C strings.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn beacon_redact_stream_new(
    policy: *const c_char,
    replacement: *const c_char,
    max_secret_len: usize,
) -> *mut BeaconRedactStream {
    let policy = unsafe { as_str(policy) };
    let replacement = unsafe { as_str(replacement) };
    new_handle(move || {
        let spec = policy_spec(policy?)?;
        let inner = beacon_core::stream::RedactStream::new(&spec, replacement?, max_secret_len)?;
        Ok(BeaconRedactStream { inner, carry: Utf8Carry::default() })
    })
}

/// Append `chunk`; returns the newly finalized redacted text (often "").
///
/// # Safety
/// `stream` must be `NULL` or a live handle; `chunk` `NULL` or a valid
/// NUL-terminated C string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn beacon_redact_stream_feed(
    stream: *mut BeaconRedactStream,
    chunk: *const c_char,
) -> *mut c_char {
    let stream = unsafe { handle_mut(stream) };
    let chunk = unsafe { as_bytes(chunk) };
    run(move || {
        let stream = stream?;
        let chunk = chunk?;
        if stream.inner.is_closed() {
            return stream.inner.feed(""); // raises stream.closed
        }
        let text = stream.carry.push(chunk)?;
        stream.inner.feed(&text)
    })
}

/// End the stream and return the redacted remainder. Idempotent. Fails (and
/// stays open) if the stream ended mid-character.
///
/// # Safety
/// `stream` must be `NULL` or a live handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn beacon_redact_stream_close(stream: *mut BeaconRedactStream) -> *mut c_char {
    let stream = unsafe { handle_mut(stream) };
    run(move || {
        let stream = stream?;
        stream.carry.finish()?;
        Ok(stream.inner.close())
    })
}

/// Free a redaction stream handle. `NULL` is a no-op.
///
/// # Safety
/// `stream` must be `NULL` or a handle from [`beacon_redact_stream_new`], not
/// already freed.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn beacon_redact_stream_free(stream: *mut BeaconRedactStream) {
    unsafe { free_handle(stream) }
}

/// Streaming tool-call detection handle (opaque to C).
pub struct BeaconToolCallStream {
    inner: beacon_core::stream::ToolCallStream,
    include_format: bool,
    carry: Utf8Carry,
}

impl BeaconToolCallStream {
    fn calls_json(&self, calls: Vec<ToolCall>) -> String {
        Value::Array(calls.into_iter().map(|c| call_value(c, self.include_format)).collect()).to_json()
    }
}

/// New streaming tool-call detector. Free it with
/// [`beacon_tool_call_stream_free`].
#[unsafe(no_mangle)]
pub extern "C" fn beacon_tool_call_stream_new(include_format: c_int) -> *mut BeaconToolCallStream {
    new_handle(|| {
        Ok(BeaconToolCallStream {
            inner: beacon_core::stream::ToolCallStream::new(),
            include_format: include_format != 0,
            carry: Utf8Carry::default(),
        })
    })
}

/// Append `chunk`; returns the newly complete calls, `[ {name, arguments[,
/// format]} ]` (often `[]`).
///
/// # Safety
/// `stream` must be `NULL` or a live handle; `chunk` `NULL` or a valid
/// NUL-terminated C string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn beacon_tool_call_stream_feed(
    stream: *mut BeaconToolCallStream,
    chunk: *const c_char,
) -> *mut c_char {
    let stream = unsafe { handle_mut(stream) };
    let chunk = unsafe { as_bytes(chunk) };
    run(move || {
        let stream = stream?;
        let chunk = chunk?;
        if stream.inner.is_closed() {
            stream.inner.feed("")?; // raises stream.closed
        }
        let text = stream.carry.push(chunk)?;
        let calls = stream.inner.feed(&text)?;
        Ok(stream.calls_json(calls))
    })
}

/// End the stream and return any final complete calls. Idempotent. Fails (and
/// stays open) if the stream ended mid-character.
///
/// # Safety
/// `stream` must be `NULL` or a live handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn beacon_tool_call_stream_close(stream: *mut BeaconToolCallStream) -> *mut c_char {
    let stream = unsafe { handle_mut(stream) };
    run(move || {
        let stream = stream?;
        stream.carry.finish()?;
        let calls = stream.inner.close();
        Ok(stream.calls_json(calls))
    })
}

/// Free a tool-call stream handle. `NULL` is a no-op.
///
/// # Safety
/// `stream` must be `NULL` or a handle from [`beacon_tool_call_stream_new`],
/// not already freed.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn beacon_tool_call_stream_free(stream: *mut BeaconToolCallStream) {
    unsafe { free_handle(stream) }
}

/// Provider streaming tool-call accumulator handle (opaque to C).
pub struct BeaconToolCallAccumulator {
    inner: beacon_core::provider_stream::ToolCallAccumulator,
}

fn completed_json(calls: Vec<beacon_core::provider_stream::CompletedCall>) -> String {
    Value::Array(calls.into_iter().map(beacon_core::provider_stream::CompletedCall::into_value).collect()).to_json()
}

/// New accumulator for `provider` (`"openai"`, `"openai_responses"`,
/// `"anthropic"` or `"gemini"`), or `NULL` with `tool_call.invalid_provider`.
/// Free it with [`beacon_tool_call_accumulator_free`].
///
/// # Safety
/// `provider` must be `NULL` or a valid NUL-terminated C string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn beacon_tool_call_accumulator_new(provider: *const c_char) -> *mut BeaconToolCallAccumulator {
    let provider = unsafe { as_str(provider) };
    new_handle(move || {
        let inner = beacon_core::provider_stream::ToolCallAccumulator::for_provider(provider?)?;
        Ok(BeaconToolCallAccumulator { inner })
    })
}

/// Read one provider event (JSON object text); returns the calls it
/// completed, `[ {id, name, arguments, index} ]` (often `[]`).
///
/// # Safety
/// `acc` must be `NULL` or a live handle; `event_json` `NULL` or a valid
/// NUL-terminated C string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn beacon_tool_call_accumulator_push(
    acc: *mut BeaconToolCallAccumulator,
    event_json: *const c_char,
) -> *mut c_char {
    let acc = unsafe { handle_mut(acc) };
    let event_json = unsafe { as_str(event_json) };
    run(move || {
        let acc = acc?;
        let event = parse_json(event_json?, "event")?;
        Ok(completed_json(acc.inner.push(&event)?))
    })
}

/// Every call so far, `[ {id, name, arguments, index, complete} ]`, in
/// arrival order; in-progress arguments are partial JSON values.
///
/// # Safety
/// `acc` must be `NULL` or a live handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn beacon_tool_call_accumulator_partial(acc: *mut BeaconToolCallAccumulator) -> *mut c_char {
    let acc = unsafe { handle_mut(acc) };
    run(move || {
        let calls = acc?.inner.partial();
        Ok(Value::Array(calls.into_iter().map(beacon_core::provider_stream::PartialCall::into_value).collect())
            .to_json())
    })
}

/// End the stream: complete every call still open; same shape as push.
///
/// # Safety
/// `acc` must be `NULL` or a live handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn beacon_tool_call_accumulator_finish(acc: *mut BeaconToolCallAccumulator) -> *mut c_char {
    let acc = unsafe { handle_mut(acc) };
    run(move || Ok(completed_json(acc?.inner.finish()?)))
}

/// Free an accumulator handle. `NULL` is a no-op.
///
/// # Safety
/// `acc` must be `NULL` or a handle from [`beacon_tool_call_accumulator_new`],
/// not already freed.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn beacon_tool_call_accumulator_free(acc: *mut BeaconToolCallAccumulator) {
    unsafe { free_handle(acc) }
}

// ------------------------------------------------------------------ tests

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    /// Call an FFI fn, return the result String (freeing the C buffer), or the
    /// error code on NULL.
    fn take(ptr: *mut c_char) -> Result<String, String> {
        if ptr.is_null() {
            let code = beacon_last_error_code();
            let code = if code.is_null() {
                String::new()
            } else {
                unsafe { CStr::from_ptr(code) }.to_string_lossy().into_owned()
            };
            return Err(code);
        }
        let out = unsafe { CStr::from_ptr(ptr) }.to_string_lossy().into_owned();
        unsafe { beacon_string_free(ptr) };
        Ok(out)
    }

    fn c(s: &str) -> CString {
        CString::new(s).expect("no interior NUL in test input")
    }

    #[test]
    fn extract_json_ok() {
        let out = unsafe {
            beacon_extract_json(c("say: {\"a\": 1} ok").as_ptr(), c("first").as_ptr(), c("auto").as_ptr(), 1)
        };
        assert_eq!(take(out).unwrap(), "{\"a\": 1}");
    }

    #[test]
    fn repair_and_partial() {
        let r = unsafe { beacon_repair_json(c("{\"a\": 1, \"b\": 2,}").as_ptr()) };
        let r = take(r).unwrap();
        assert!(r.contains("trailing_comma"));
        let p = unsafe { beacon_parse_partial(c("{\"intent\": \"canc").as_ptr()) };
        assert!(take(p).unwrap().contains("\"complete\": false"));
    }

    #[test]
    fn hash_is_stable_and_normalize_works() {
        let a = unsafe { beacon_hash_content(c("{\"a\": 1, \"b\": 2}").as_ptr(), 16) };
        let b = unsafe { beacon_hash_content(c("{\"b\": 2, \"a\": 1}").as_ptr(), 16) };
        assert_eq!(take(a).unwrap(), take(b).unwrap()); // key order irrelevant
        let norm =
            unsafe { beacon_normalize(c("Hello   World\n\n").as_ptr(), c("NFKC").as_ptr(), 0, 0, 1, 1, 1, 0, 1) };
        assert_eq!(take(norm).unwrap(), "Hello World");
    }

    #[test]
    fn redact_and_tool_calls() {
        let r = unsafe {
            beacon_redact(
                c("Email alice@example.com now").as_ptr(),
                c("default").as_ptr(),
                c("[REDACTED:{label}]").as_ptr(),
            )
        };
        assert_eq!(take(r).unwrap(), "Email [REDACTED:email] now");
        let t = unsafe { beacon_parse_tool_calls(c("search(query=\"rust\", limit=5)").as_ptr(), 0) };
        assert!(take(t).unwrap().contains("\"search\""));
    }

    #[test]
    fn null_argument_sets_error_code() {
        let out = unsafe { beacon_repair_json(ptr::null()) };
        assert_eq!(take(out).unwrap_err(), "ffi.null_argument");
    }

    #[test]
    fn invalid_json_reports_beacon_code() {
        let out = unsafe { beacon_hash_content(c("{not json").as_ptr(), 16) };
        let err = take(out).unwrap_err();
        assert!(err.starts_with("json."), "unexpected code: {err}");
    }

    #[test]
    fn free_null_is_safe() {
        unsafe { beacon_string_free(ptr::null_mut()) };
    }

    #[test]
    fn success_clears_last_error() {
        let _ = take(unsafe { beacon_repair_json(ptr::null()) }); // set an error
        let ok = unsafe { beacon_template_variables(c("{a} {b}").as_ptr()) };
        assert!(take(ok).is_ok());
        assert!(beacon_last_error_code().is_null()); // cleared on the next call
    }

    // ----------------------------------------------------------- streaming

    fn feed_bytes(s: *mut BeaconJsonStream, bytes: &[u8]) -> Result<String, String> {
        let chunk = CString::new(bytes).unwrap();
        take(unsafe { beacon_json_stream_feed(s, chunk.as_ptr()) })
    }

    #[test]
    fn json_stream_commits_items_and_values() {
        let s = beacon_json_stream_new();
        let u = take(unsafe { beacon_json_stream_feed(s, c("[1, {\"a\": \"x").as_ptr()) }).unwrap();
        assert_eq!(u, "{\"complete\": false, \"consumed\": 12, \"committed\": [1], \"buffered\": 12}");
        let v = take(unsafe { beacon_json_stream_value_at(s, 12) }).unwrap();
        assert_eq!(v, "[1, {\"a\": \"x\"}]");
        let u = take(unsafe { beacon_json_stream_feed(s, c("yz\"}, 3]").as_ptr()) }).unwrap();
        assert!(u.contains("\"complete\": true") && u.contains("\"committed\": [{\"a\": \"xyz\"}, 3]"), "{u}");
        let closed = take(unsafe { beacon_json_stream_close(s) }).unwrap();
        assert!(closed.contains("\"committed\": []"), "{closed}");
        // feeding a closed stream is an error with a stable code
        assert_eq!(take(unsafe { beacon_json_stream_feed(s, c("x").as_ptr()) }).unwrap_err(), "stream.closed");
        unsafe { beacon_json_stream_free(s) };
    }

    #[test]
    fn json_stream_members_are_key_value_pairs() {
        let s = beacon_json_stream_new();
        let u = take(unsafe { beacon_json_stream_feed(s, c("{\"a\": 1, \"b\": [2]}").as_ptr()) }).unwrap();
        assert!(u.contains("\"committed\": [[\"a\", 1], [\"b\", [2]]]"), "{u}");
        unsafe { beacon_json_stream_free(s) };
    }

    #[test]
    fn a_chunk_may_split_a_utf8_character() {
        let text = "[\"h\u{e9}llo \u{1f30d}\", \"\u{4e16}\"]".as_bytes();
        for cut in 0..=text.len() {
            let s = beacon_json_stream_new();
            let mut committed = String::new();
            for part in [&text[..cut], &text[cut..]] {
                let u = feed_bytes(s, part).unwrap();
                committed.push_str(&u);
            }
            let close = take(unsafe { beacon_json_stream_close(s) }).unwrap();
            let all = format!("{committed}{close}");
            assert!(all.contains("\"h\u{e9}llo \u{1f30d}\"") && all.contains("\"\u{4e16}\""), "cut {cut}: {all}");
            unsafe { beacon_json_stream_free(s) };
        }
    }

    #[test]
    fn invalid_utf8_and_mid_character_close_are_errors() {
        let s = beacon_json_stream_new();
        assert_eq!(feed_bytes(s, b"[\"\xff").unwrap_err(), "ffi.invalid_utf8");
        // the bad chunk changed nothing; a split character is held, not an error
        assert!(feed_bytes(s, b"[\"\xe2\x82").is_ok());
        assert_eq!(take(unsafe { beacon_json_stream_close(s) }).unwrap_err(), "ffi.invalid_utf8");
        let u = feed_bytes(s, b"\xac\"]").unwrap(); // still open
        assert_eq!(u, "{\"complete\": true, \"consumed\": 5, \"committed\": [\"\u{20ac}\"], \"buffered\": 7}");
        assert!(take(unsafe { beacon_json_stream_close(s) }).is_ok());
        unsafe { beacon_json_stream_free(s) };
    }

    #[test]
    fn null_stream_handles_are_errors_and_free_is_safe() {
        let out = unsafe { beacon_json_stream_feed(ptr::null_mut(), c("1").as_ptr()) };
        assert_eq!(take(out).unwrap_err(), "ffi.null_argument");
        assert_eq!(take(unsafe { beacon_redact_stream_close(ptr::null_mut()) }).unwrap_err(), "ffi.null_argument");
        let s = beacon_tool_call_stream_new(0);
        assert_eq!(take(unsafe { beacon_tool_call_stream_feed(s, ptr::null()) }).unwrap_err(), "ffi.null_argument");
        unsafe {
            beacon_tool_call_stream_free(s);
            beacon_json_stream_free(ptr::null_mut());
            beacon_redact_stream_free(ptr::null_mut());
            beacon_tool_call_stream_free(ptr::null_mut());
        }
    }

    #[test]
    fn redact_stream_equals_batch_for_every_split() {
        let text = "mail al\u{e9}ce@example.com or call 555-123-4567, ssn 123-45-6789 \u{1f30d} done";
        let policy = c("default");
        let replacement = c("[REDACTED:{label}]");
        let batch = take(unsafe { beacon_redact(c(text).as_ptr(), policy.as_ptr(), replacement.as_ptr()) }).unwrap();
        let bytes = text.as_bytes();
        for cut in 0..=bytes.len() {
            let s = unsafe { beacon_redact_stream_new(policy.as_ptr(), replacement.as_ptr(), 24) };
            assert!(!s.is_null());
            let mut out = String::new();
            for part in [&bytes[..cut], &bytes[cut..]] {
                let chunk = CString::new(part).unwrap();
                out.push_str(&take(unsafe { beacon_redact_stream_feed(s, chunk.as_ptr()) }).unwrap());
            }
            out.push_str(&take(unsafe { beacon_redact_stream_close(s) }).unwrap());
            assert_eq!(take(unsafe { beacon_redact_stream_close(s) }).unwrap(), ""); // idempotent
            assert_eq!(out, batch, "cut {cut}");
            unsafe { beacon_redact_stream_free(s) };
        }
    }

    #[test]
    fn redact_stream_rejects_bad_options() {
        let ok = c("[REDACTED:{label}]");
        let s = unsafe { beacon_redact_stream_new(c("bogus").as_ptr(), ok.as_ptr(), 16) };
        assert!(s.is_null());
        assert!(!beacon_last_error_code().is_null());
        let s = unsafe { beacon_redact_stream_new(c("default").as_ptr(), ok.as_ptr(), 0) };
        assert!(s.is_null());
        let code = unsafe { CStr::from_ptr(beacon_last_error_code()) }.to_str().unwrap().to_owned();
        assert_eq!(code, "stream.invalid_max_secret_len");
    }

    #[test]
    fn tool_call_stream_emits_each_call_once() {
        let s = beacon_tool_call_stream_new(1);
        let mut got = Vec::new();
        for chunk in ["search(query=\"ru", "st\", limit=5) then pi", "ng()"] {
            got.push(take(unsafe { beacon_tool_call_stream_feed(s, c(chunk).as_ptr()) }).unwrap());
        }
        got.push(take(unsafe { beacon_tool_call_stream_close(s) }).unwrap());
        let batch =
            take(unsafe { beacon_parse_tool_calls(c("search(query=\"rust\", limit=5) then ping()").as_ptr(), 1) })
                .unwrap();
        assert_eq!(got[0], "[]");
        let joined: Vec<&str> =
            got.iter().map(|g| g.trim_start_matches('[').trim_end_matches(']')).filter(|g| !g.is_empty()).collect();
        assert_eq!(format!("[{}]", joined.join(", ")), batch);
        assert_eq!(take(unsafe { beacon_tool_call_stream_feed(s, c("x").as_ptr()) }).unwrap_err(), "stream.closed");
        unsafe { beacon_tool_call_stream_free(s) };
    }

    #[test]
    fn tool_call_accumulator_round_trip_and_errors() {
        assert!(unsafe { beacon_tool_call_accumulator_new(c("cohere").as_ptr()) }.is_null());
        let code = unsafe { CStr::from_ptr(beacon_last_error_code()) }.to_str().unwrap().to_owned();
        assert_eq!(code, "tool_call.invalid_provider");

        let acc = unsafe { beacon_tool_call_accumulator_new(c("anthropic").as_ptr()) };
        assert!(!acc.is_null());
        let push = |event: &str| take(unsafe { beacon_tool_call_accumulator_push(acc, c(event).as_ptr()) });
        let start = r#"{"type": "content_block_start", "index": 0, "content_block": {"type": "tool_use", "id": "toolu_1", "name": "f", "input": {}}}"#;
        assert_eq!(push(start).unwrap(), "[]");
        let delta = r#"{"type": "content_block_delta", "index": 0, "delta": {"type": "input_json_delta", "partial_json": "{\"q\": \"ru"}}"#;
        assert_eq!(push(delta).unwrap(), "[]");
        let partial = take(unsafe { beacon_tool_call_accumulator_partial(acc) }).unwrap();
        assert_eq!(
            partial,
            r#"[{"id": "toolu_1", "name": "f", "arguments": {"q": "ru"}, "index": 0, "complete": false}]"#
        );
        assert_eq!(push("{bad").unwrap_err(), "json.expected_key");
        assert_eq!(push("[1]").unwrap_err(), "tool_call.invalid_event");
        let rest = r#"{"type": "content_block_delta", "index": 0, "delta": {"type": "input_json_delta", "partial_json": "st\"}"}}"#;
        assert_eq!(push(rest).unwrap(), "[]");
        let stop = r#"{"type": "content_block_stop", "index": 0}"#;
        assert_eq!(push(stop).unwrap(), r#"[{"id": "toolu_1", "name": "f", "arguments": {"q": "rust"}, "index": 0}]"#);
        assert_eq!(take(unsafe { beacon_tool_call_accumulator_finish(acc) }).unwrap(), "[]");
        assert_eq!(push(stop).unwrap_err(), "stream.closed");
        unsafe {
            beacon_tool_call_accumulator_free(acc);
            beacon_tool_call_accumulator_free(ptr::null_mut());
        }
        let out = unsafe { beacon_tool_call_accumulator_finish(ptr::null_mut()) };
        assert_eq!(take(out).unwrap_err(), "ffi.null_argument");
    }
}
