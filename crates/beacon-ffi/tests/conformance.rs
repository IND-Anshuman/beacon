//! The C ABI is a *proven*-conformant binding: every case in the shared golden
//! corpus (`tests/conformance/corpus.json`) run through the `extern "C"`
//! functions must be byte-identical to the frozen `expected` output.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::ffi::{CStr, CString};
use std::os::raw::c_char;
use std::ptr;

use beacon_ffi::*;
use serde_json::Value;

const CORPUS: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../tests/conformance/corpus.json");

fn cstr(v: &Value) -> CString {
    CString::new(v.as_str().expect("string arg")).expect("no interior NUL")
}

fn flag(v: &Value) -> i32 {
    i32::from(v.as_bool().expect("bool arg"))
}

fn len(v: &Value) -> usize {
    v.as_u64().expect("length arg") as usize
}

/// Dispatch one corpus case to the matching C ABI function. CString temporaries
/// live to the end of each statement, so the pointers are valid during the call.
unsafe fn call(fn_name: &str, args: &[Value]) -> *mut c_char {
    unsafe {
        match fn_name {
            "extractJson" => beacon_extract_json(
                cstr(&args[0]).as_ptr(),
                cstr(&args[1]).as_ptr(),
                cstr(&args[2]).as_ptr(),
                flag(&args[3]),
            ),
            "repairJson" => beacon_repair_json(cstr(&args[0]).as_ptr()),
            "parsePartial" => beacon_parse_partial(cstr(&args[0]).as_ptr()),
            "parseToolCalls" => beacon_parse_tool_calls(cstr(&args[0]).as_ptr(), flag(&args[1])),
            "schemaErrors" => beacon_schema_errors(cstr(&args[0]).as_ptr(), cstr(&args[1]).as_ptr()),
            "schemaErrorsDialect" => {
                beacon_schema_errors_dialect(cstr(&args[0]).as_ptr(), cstr(&args[1]).as_ptr(), cstr(&args[2]).as_ptr())
            }
            "normalize" => {
                let text = cstr(&args[0]);
                let form = args[1].as_str().map(|f| CString::new(f).unwrap());
                let form_ptr = form.as_ref().map_or(ptr::null(), |c| c.as_ptr());
                beacon_normalize(
                    text.as_ptr(),
                    form_ptr,
                    flag(&args[2]),
                    flag(&args[3]),
                    flag(&args[4]),
                    flag(&args[5]),
                    flag(&args[6]),
                    flag(&args[7]),
                    flag(&args[8]),
                )
            }
            "hashContent" => beacon_hash_content(cstr(&args[0]).as_ptr(), len(&args[1])),
            "cacheKey" => beacon_cache_key(cstr(&args[0]).as_ptr(), len(&args[1])),
            "redact" => beacon_redact(cstr(&args[0]).as_ptr(), cstr(&args[1]).as_ptr(), cstr(&args[2]).as_ptr()),
            "detectPii" => beacon_detect_pii(cstr(&args[0]).as_ptr(), cstr(&args[1]).as_ptr()),
            "template" => beacon_template(
                cstr(&args[0]).as_ptr(),
                cstr(&args[1]).as_ptr(),
                cstr(&args[2]).as_ptr(),
                flag(&args[3]),
            ),
            "templateVariables" => beacon_template_variables(cstr(&args[0]).as_ptr()),
            "extractCitations" => beacon_extract_citations(cstr(&args[0]).as_ptr(), cstr(&args[1]).as_ptr()),
            "detectInjection" => beacon_detect_injection(cstr(&args[0]).as_ptr(), cstr(&args[1]).as_ptr()),
            "scanArguments" => beacon_scan_arguments(cstr(&args[0]).as_ptr(), cstr(&args[1]).as_ptr()),
            other => panic!("corpus uses an op with no C ABI mapping: {other}"),
        }
    }
}

/// Take an owned result string from the C ABI, freeing the buffer.
fn take(ptr: *mut c_char, what: &str) -> String {
    assert!(!ptr.is_null(), "{what}: C ABI returned NULL ({})", last_error());
    let out = unsafe { CStr::from_ptr(ptr) }.to_str().unwrap().to_owned();
    unsafe { beacon_string_free(ptr) };
    out
}

fn chunks(v: &Value) -> Vec<CString> {
    v.as_array().expect("chunks array").iter().map(cstr).collect()
}

/// Streaming ops: drive the stream handles and assemble the canonical
/// transcript (one step per feed, then the close) from the C ABI's own output.
fn stream_transcript(fn_name: &str, args: &[Value]) -> Option<String> {
    let steps: Vec<String> = match fn_name {
        "streamJson" => unsafe {
            let s = beacon_json_stream_new();
            let step = |update: String| {
                let at = update.rfind(", \"buffered\": ").expect("buffered field");
                let buffered: usize = update[at + 14..update.len() - 1].parse().unwrap();
                format!(
                    "{}, \"value\": {}}}",
                    &update[..at],
                    take(beacon_json_stream_value_at(s, buffered), "value_at")
                )
            };
            let mut steps: Vec<String> =
                chunks(&args[0]).iter().map(|c| step(take(beacon_json_stream_feed(s, c.as_ptr()), "feed"))).collect();
            steps.push(step(take(beacon_json_stream_close(s), "close")));
            beacon_json_stream_free(s);
            steps
        },
        "streamRedact" => unsafe {
            let s = beacon_redact_stream_new(cstr(&args[1]).as_ptr(), cstr(&args[2]).as_ptr(), len(&args[3]));
            assert!(!s.is_null(), "redact stream: {}", last_error());
            let mut pieces: Vec<String> =
                chunks(&args[0]).iter().map(|c| take(beacon_redact_stream_feed(s, c.as_ptr()), "feed")).collect();
            pieces.push(take(beacon_redact_stream_close(s), "close"));
            beacon_redact_stream_free(s);
            pieces.into_iter().map(|p| beacon_core::value::Value::Str(p).to_json()).collect()
        },
        "streamToolCalls" => unsafe {
            let s = beacon_tool_call_stream_new(flag(&args[1]));
            let mut steps: Vec<String> =
                chunks(&args[0]).iter().map(|c| take(beacon_tool_call_stream_feed(s, c.as_ptr()), "feed")).collect();
            steps.push(take(beacon_tool_call_stream_close(s), "close"));
            beacon_tool_call_stream_free(s);
            steps
        },
        "toolCallAccumulate" => unsafe {
            let acc = beacon_tool_call_accumulator_new(cstr(&args[0]).as_ptr());
            assert!(!acc.is_null(), "accumulator: {}", last_error());
            // One step per push, then the finish: what completed (or the
            // error code), then partial().
            let step = |out: *mut c_char| {
                let head = if out.is_null() {
                    format!("\"error\": {}", beacon_core::value::Value::Str(last_error()).to_json())
                } else {
                    format!("\"completed\": {}", take(out, "push"))
                };
                format!("{{{head}, \"partial\": {}}}", take(beacon_tool_call_accumulator_partial(acc), "partial"))
            };
            let mut steps: Vec<String> =
                chunks(&args[1]).iter().map(|e| step(beacon_tool_call_accumulator_push(acc, e.as_ptr()))).collect();
            steps.push(step(beacon_tool_call_accumulator_finish(acc)));
            beacon_tool_call_accumulator_free(acc);
            steps
        },
        _ => return None,
    };
    Some(format!("[{}]", steps.join(", ")))
}

fn last_error() -> String {
    let code = beacon_last_error_code();
    if code.is_null() {
        return String::new();
    }
    unsafe { CStr::from_ptr(code) }.to_string_lossy().into_owned()
}

#[test]
fn c_abi_matches_the_golden_corpus() {
    let data = std::fs::read_to_string(CORPUS).expect("read corpus.json");
    let corpus: Value = serde_json::from_str(&data).expect("parse corpus.json");
    let cases = corpus["cases"].as_array().expect("cases array");
    assert!(cases.len() >= 29, "corpus unexpectedly small");

    for case in cases {
        let id = case["id"].as_str().unwrap();
        let fn_name = case["fn"].as_str().unwrap();
        let args = case["args"].as_array().unwrap();
        let expected = case["expected"].as_str().unwrap();

        if let Some(got) = stream_transcript(fn_name, args) {
            assert_eq!(got, expected, "{id}: C ABI stream transcript differs from the golden corpus");
            continue;
        }
        let out = unsafe { call(fn_name, args) };
        // An error case's golden is `<error:CODE>` in every binding.
        let got = if out.is_null() {
            format!("<error:{}>", last_error())
        } else {
            let got = unsafe { CStr::from_ptr(out) }.to_str().unwrap().to_owned();
            unsafe { beacon_string_free(out) };
            got
        };

        assert_eq!(got, expected, "{id}: C ABI output differs from the golden corpus");
    }
}
