/* beacon — C ABI over the deterministic beacon-core Rust library.
 *
 * Every function takes UTF-8, NUL-terminated C strings and returns a freshly
 * allocated UTF-8 C string (free it with beacon_string_free), or NULL on error.
 * After a NULL return, beacon_last_error_code() / beacon_last_error_message()
 * give the stable beacon error code and message for the CURRENT THREAD, valid
 * until that thread's next beacon call.
 *
 * Structured results are beacon's canonical JSON text — byte-identical to the
 * Python and WebAssembly bindings (asserted by the cross-language conformance
 * corpus). JSON-value inputs (schemas, hash values, tool-call arguments,
 * template variables, citation kinds) are passed as JSON text.
 *
 * Deterministic: no clock, RNG, locale, environment, network or model.
 */
#ifndef BEACON_H
#define BEACON_H

#include <stddef.h> /* size_t */

#ifdef __cplusplus
extern "C" {
#endif

/* Free a string returned by any beacon_* function. NULL is a no-op. */
void beacon_string_free(char *s);

/* Last error on this thread (NULL if the last call succeeded). Borrowed; valid
 * until the next beacon call on this thread — copy if you need to keep it. */
const char *beacon_last_error_code(void);
const char *beacon_last_error_message(void);

/* text -> JSON value (canonical JSON text; "null" when required=0 and none). */
char *beacon_extract_json(const char *text, const char *select, const char *kind, int required);

/* text -> {value, repairs, incomplete}. */
char *beacon_repair_json(const char *text);

/* streaming prefix -> {value, complete, consumed}. */
char *beacon_parse_partial(const char *text);

/* text -> [ {name, arguments[, format]} ]. */
char *beacon_parse_tool_calls(const char *text, int include_format);

/* instance JSON, schema JSON -> [ {path, keyword, message} ] ([] if valid). */
char *beacon_schema_errors(const char *instance, const char *schema);
/* Same, under a named dialect: "beacon" (the default above) or "2020-12"
 * (unknown keywords are annotations, ECMA-262 patterns with a deterministic
 * step limit, $anchor, unevaluatedItems). Other names fail with
 * schema.invalid_dialect; an over-limit pattern fails with schema.pattern_limit. */
char *beacon_schema_errors_dialect(const char *instance, const char *schema, const char *dialect);

/* text -> normalized text. `form` may be NULL to skip Unicode normalization. */
char *beacon_normalize(const char *text, const char *form, int strip_accents, int lowercase,
                       int remove_control, int remove_zero_width, int collapse_whitespace,
                       int preserve_newlines, int strip);

/* JSON value text -> BLAKE3 hex digest of `length` bytes (1..=64). */
char *beacon_hash_content(const char *json_value, size_t length);

/* JSON array text (prompt parts) -> cache key (hex). */
char *beacon_cache_key(const char *parts_json, size_t length);

/* text -> redacted text. */
char *beacon_redact(const char *text, const char *policy, const char *replacement);

/* text -> [ {label, start, end, text} ]. */
char *beacon_detect_pii(const char *text, const char *policy);

/* source, variables JSON object text -> rendered text. */
char *beacon_template(const char *source, const char *variables_json, const char *escape, int strict);

/* template source -> [ names ]. */
char *beacon_template_variables(const char *source);

/* text, kinds JSON array text -> [ {kind, ref, start, end, text} ]. */
char *beacon_extract_citations(const char *text, const char *kinds_json);

/* text -> [ {label, severity, start, end, text, path} ]. */
char *beacon_detect_injection(const char *text, const char *policy);

/* arguments JSON text -> [ {label, severity, start, end, text, path} ]. */
char *beacon_scan_arguments(const char *arguments_json, const char *policy);

/* ---------------------------------------------------------------- streaming
 *
 * The streaming engines as opaque handles. *_new returns a handle (NULL on
 * error); *_feed and *_close return a fresh string like every function above
 * (free it with beacon_string_free); *_free releases the handle (NULL is a
 * no-op). Each step costs time proportional to the new chunk, so a stream is
 * linear. A handle is NOT thread-safe: use it from one thread at a time.
 *
 * A chunk is NUL-terminated UTF-8 that may END INSIDE a multi-byte character:
 * the incomplete bytes are held until the next chunk, so a byte stream can be
 * split anywhere. Invalid UTF-8 fails with "ffi.invalid_utf8" and changes
 * nothing. Closing while a character is incomplete fails the same way and
 * leaves the stream open. Feeding after close fails with "stream.closed".
 * close is idempotent.
 */
typedef struct BeaconJsonStream BeaconJsonStream;
typedef struct BeaconRedactStream BeaconRedactStream;
typedef struct BeaconToolCallStream BeaconToolCallStream;

/* Incremental JSON. feed/close -> {complete, consumed, committed, buffered}:
 * committed holds the top-level items that settled in this step, each once, in
 * order (an object member is [key, value]); complete/consumed equal
 * beacon_parse_partial of the whole buffer. Pass `buffered` (bytes) to
 * beacon_json_stream_value_at for the best value at that step. */
BeaconJsonStream *beacon_json_stream_new(void);
char *beacon_json_stream_feed(BeaconJsonStream *stream, const char *chunk);
char *beacon_json_stream_close(BeaconJsonStream *stream);
char *beacon_json_stream_value_at(BeaconJsonStream *stream, size_t buffered);
void beacon_json_stream_free(BeaconJsonStream *stream);

/* Streaming redaction. feed/close -> the newly finalized redacted text (often
 * ""). The concatenation of every result equals beacon_redact of the whole
 * text, for any chunking, while no match is longer than max_secret_len code
 * points (>= 1; 1024 is a good default). */
BeaconRedactStream *beacon_redact_stream_new(const char *policy, const char *replacement, size_t max_secret_len);
char *beacon_redact_stream_feed(BeaconRedactStream *stream, const char *chunk);
char *beacon_redact_stream_close(BeaconRedactStream *stream);
void beacon_redact_stream_free(BeaconRedactStream *stream);

/* Streaming tool calls. feed/close -> [ {name, arguments[, format]} ]: each
 * call once it has fully parsed, in text order. */
BeaconToolCallStream *beacon_tool_call_stream_new(int include_format);
char *beacon_tool_call_stream_feed(BeaconToolCallStream *stream, const char *chunk);
char *beacon_tool_call_stream_close(BeaconToolCallStream *stream);
void beacon_tool_call_stream_free(BeaconToolCallStream *stream);

/* ---------------------------------------------------------------- provider tool-call events
 *
 * Assembles tool calls from a model provider's streaming events. `provider` is
 * "openai" (Chat Completions chunks), "openai_responses" (Responses API
 * events), "anthropic" (Messages events) or "gemini"; any other name fails with
 * "tool_call.invalid_provider". Each push takes ONE whole event as JSON object
 * text (not a byte chunk) and returns the calls it completed,
 * [ {id, name, arguments, index} ] (id is null when the provider sent none).
 * finish completes the calls still open (same shape); partial returns every
 * call so far, [ {id, name, arguments, index, complete} ], with in-progress
 * arguments as partial JSON values. Argument text that is not one JSON object
 * fails with "tool_call.invalid_arguments" (that call is dropped; calls
 * completed before the failure come back from the next push or finish).
 * Pushing after finish fails with "stream.closed". Same handle rules as the
 * streams above: free with *_free, one thread at a time.
 */
typedef struct BeaconToolCallAccumulator BeaconToolCallAccumulator;

BeaconToolCallAccumulator *beacon_tool_call_accumulator_new(const char *provider);
char *beacon_tool_call_accumulator_push(BeaconToolCallAccumulator *acc, const char *event_json);
char *beacon_tool_call_accumulator_partial(BeaconToolCallAccumulator *acc);
char *beacon_tool_call_accumulator_finish(BeaconToolCallAccumulator *acc);
void beacon_tool_call_accumulator_free(BeaconToolCallAccumulator *acc);

#ifdef __cplusplus
} /* extern "C" */
#endif

#endif /* BEACON_H */
