//! JSON Schema validation for the subset of JSON Schema (2020-12) that LLM
//! applications use, including everything Pydantic's `model_json_schema()`
//! emits.
//!
//! Two passes:
//!
//! 1. **Schema check** — the whole schema is walked once. Unknown keywords,
//!    keyword values of the wrong type, invalid regexes and unresolvable
//!    `$ref`s raise `SchemaError` *before* the instance is looked at, so a bad
//!    schema fails the same way for every instance. A `$ref` target the walk
//!    does not reach itself (under an `x-*` key, or an unknown keyword in
//!    2020-12) is checked and compiled the same way.
//! 2. **Validation** — strict, never coercing (`"42"` is not a number). All
//!    errors are collected in a fixed order:
//!    `$ref` → `type` (stops this node on failure) → `enum`/`const` →
//!    string / number / array / object keywords → `dependentSchemas` →
//!    `allOf`, `anyOf`, `oneOf`, `not`, `if`/`then`/`else`, and finally
//!    `unevaluatedProperties` (then `unevaluatedItems` under 2020-12). Object
//!    members are visited in the instance's key order; array items in index
//!    order.
//!
//! Keys starting with `x-` are vendor annotations in every dialect. The
//! [`Dialect`] in [`Options`] picks the remaining rules: [`Dialect::Beacon`]
//! (the default, the 2.0 behaviour) rejects every keyword it does not
//! implement and uses Rust regex syntax; [`Dialect::Draft2020_12`] treats
//! unknown keywords as annotations, uses ECMA-262 patterns with a
//! deterministic step limit, and adds `$anchor` references and
//! `unevaluatedItems`.

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;

use regex::Regex;

use crate::error::{BlockError, ErrorKind};
use crate::value::{Value, compare_numbers, json_equal};

/// Maximum combined depth of schema nesting, `$ref` hops and instance nesting.
pub const MAX_DEPTH: usize = 256;

/// Longest `pattern` / `patternProperties` regex accepted under
/// [`Dialect::Draft2020_12`], in characters.
pub const MAX_PATTERN_LEN: usize = 1000;

/// Regex engine steps one ECMA-262 pattern may take on one string under
/// [`Dialect::Draft2020_12`] before validation stops with
/// `schema.pattern_limit`. A step is one executed instruction, one start
/// position tried, or one character scanned or compared; lookarounds count
/// like any other work. Counted, never timed. Frozen within a minor version.
pub const MAX_PATTERN_STEPS: u64 = 10_000_000;

/// Which JSON Schema rules a schema is checked and applied with.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Dialect {
    /// beacon's subset (the 2.0 behaviour): unknown keywords raise
    /// `SchemaError`, patterns use Rust `regex` syntax.
    #[default]
    Beacon,
    /// JSON Schema draft 2020-12: unknown keywords are annotations, patterns
    /// are ECMA-262 (`u` flag), `$ref` resolves `$anchor`s, and
    /// `unevaluatedItems` is supported. Needs the `ecma-regex` feature.
    Draft2020_12,
}

impl Dialect {
    /// Parses a binding's dialect name: `"beacon"` or `"2020-12"`.
    pub fn parse(name: &str) -> Result<Dialect, BlockError> {
        match name {
            "beacon" => Ok(Dialect::Beacon),
            "2020-12" => Ok(Dialect::Draft2020_12),
            _ => Err(BlockError::invalid_argument(
                "schema.invalid_dialect",
                format!("unknown schema dialect {}: expected \"beacon\" or \"2020-12\"", quote(name)),
            )),
        }
    }

    /// The binding name of this dialect.
    pub fn name(self) -> &'static str {
        match self {
            Dialect::Beacon => "beacon",
            Dialect::Draft2020_12 => "2020-12",
        }
    }
}

/// Output-affecting validation options. `Default` is the 2.0 behaviour.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Options {
    pub dialect: Dialect,
    /// Check `format` for `date`, `time`, `date-time`, `email`, `ipv4`,
    /// `ipv6`, `uuid`, `uri` and `json-pointer` (other formats always pass).
    /// Off by default: `format` is an annotation.
    pub assert_formats: bool,
}

/// One validation failure. `path` is a JSON Pointer into the instance
/// (`""` is the root).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidationError {
    pub path: String,
    pub keyword: &'static str,
    pub message: String,
}

const TYPES: [&str; 7] = ["null", "boolean", "integer", "number", "string", "array", "object"];

/// Keywords that never affect validation.
const ANNOTATIONS: [&str; 17] = [
    "$schema",
    "$id",
    "$comment",
    "$anchor",
    "title",
    "description",
    "default",
    "examples",
    "deprecated",
    "readOnly",
    "writeOnly",
    "format",
    "contentEncoding",
    "contentMediaType",
    "contentSchema",
    "discriminator",
    "$vocabulary",
];

const KEYWORDS: [&str; 39] = [
    "$ref",
    "$defs",
    "definitions",
    "type",
    "enum",
    "const",
    "minLength",
    "maxLength",
    "pattern",
    "minimum",
    "maximum",
    "exclusiveMinimum",
    "exclusiveMaximum",
    "multipleOf",
    "minItems",
    "maxItems",
    "uniqueItems",
    "prefixItems",
    "items",
    "contains",
    "minContains",
    "maxContains",
    "required",
    "dependentRequired",
    "dependentSchemas",
    "minProperties",
    "maxProperties",
    "propertyNames",
    "properties",
    "patternProperties",
    "additionalProperties",
    "unevaluatedProperties",
    "allOf",
    "anyOf",
    "oneOf",
    "not",
    "if",
    "then",
    "else",
];

/// Keywords implemented only under [`Dialect::Draft2020_12`].
const DRAFT_2020_12_KEYWORDS: [&str; 1] = ["unevaluatedItems"];

#[cfg(not(feature = "ecma-regex"))]
fn dialect_unavailable() -> BlockError {
    BlockError::invalid_argument(
        "schema.invalid_dialect",
        "schema dialect \"2020-12\" is not available: beacon-core was built without the `ecma-regex` feature",
    )
}

fn schema_err(message: String) -> BlockError {
    BlockError::new(ErrorKind::Schema, "schema.invalid", message)
}

#[cfg(feature = "ecma-regex")]
fn pattern_limit_err(message: String) -> BlockError {
    BlockError::new(ErrorKind::Schema, "schema.pattern_limit", message)
}

/// `nullable` is OpenAPI 3.0, not JSON Schema; point at the JSON Schema form.
fn nullable_err(schema: &Value, loc: &str) -> BlockError {
    let mut types: Vec<String> = match schema.get("type") {
        Some(Value::Str(t)) => vec![t.clone()],
        Some(Value::Array(ts)) => ts.iter().filter_map(Value::as_str).map(str::to_string).collect(),
        _ => vec!["T".to_string()],
    };
    if !types.iter().any(|t| t == "null") {
        types.push("null".to_string());
    }
    let list: Vec<String> = types.iter().map(|t| quote(t)).collect();
    BlockError::new(
        ErrorKind::Schema,
        "schema.nullable",
        format!(
            "\"nullable\" at '{loc}' is an OpenAPI keyword, not JSON Schema; write {{\"type\": [{}]}} instead",
            list.join(", ")
        ),
    )
}

fn push_pointer(base: &str, token: &str) -> String {
    let mut s = String::with_capacity(base.len() + token.len() + 1);
    s.push_str(base);
    s.push('/');
    for c in token.chars() {
        match c {
            '~' => s.push_str("~0"),
            '/' => s.push_str("~1"),
            c => s.push(c),
        }
    }
    s
}

fn quote(s: &str) -> String {
    let mut out = String::new();
    crate::value::write_json_string(s, &mut out);
    out
}

/// JSON text of a value, cut to 80 characters for error messages.
fn shown(v: &Value) -> String {
    let json = v.to_json();
    if json.chars().count() <= 80 {
        json
    } else {
        let mut cut: String = json.chars().take(79).collect();
        cut.push('…');
        cut
    }
}

fn as_count(v: &Value) -> Option<u64> {
    match v {
        Value::Int(i) if *i >= 0 => Some(*i as u64),
        Value::Float(f) if *f >= 0.0 && f.fract() == 0.0 && *f < 1.8e19 => Some(*f as u64),
        _ => None,
    }
}

fn is_integer(v: &Value) -> bool {
    match v {
        Value::Int(_) | Value::BigInt(_) => true,
        Value::Float(f) => f.is_finite() && f.fract() == 0.0,
        _ => false,
    }
}

fn matches_type(v: &Value, t: &str) -> bool {
    match t {
        "null" => matches!(v, Value::Null),
        "boolean" => matches!(v, Value::Bool(_)),
        "integer" => is_integer(v),
        "number" => v.is_number(),
        "string" => matches!(v, Value::Str(_)),
        "array" => matches!(v, Value::Array(_)),
        "object" => matches!(v, Value::Object(_)),
        _ => false,
    }
}

/// Percent-decodes a URI fragment (`%41` -> `A`). A `%` that is not followed
/// by two hex digits stays as it is. `None` when the decoded bytes are not UTF-8.
fn percent_decode(s: &str) -> Option<String> {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && let (Some(hi), Some(lo)) = (
                bytes.get(i + 1).and_then(|b| char::from(*b).to_digit(16)),
                bytes.get(i + 2).and_then(|b| char::from(*b).to_digit(16)),
            )
        {
            out.push((hi * 16 + lo) as u8);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// Resolves a local `$ref` against the root schema. `anchors` (2020-12 only)
/// maps `$anchor` names to the JSON Pointer of the schema that declares them.
fn resolve_ref<'s>(
    root: &'s Value,
    anchors: Option<&HashMap<String, String>>,
    reference: &str,
) -> Result<&'s Value, BlockError> {
    let Some(pointer) = reference.strip_prefix('#') else {
        return Err(schema_err(format!(
            "unsupported $ref {}: only local references ('#' or '#/...') are supported",
            quote(reference)
        )));
    };
    if pointer.is_empty() {
        return Ok(root);
    }
    let Some(rest) = pointer.strip_prefix('/') else {
        if let Some(anchors) = anchors {
            return match anchors.get(pointer) {
                Some(target) => resolve_ref(root, None, target),
                None => Err(schema_err(format!("unresolvable $ref {}: no such $anchor", quote(reference)))),
            };
        }
        return Err(schema_err(format!(
            "unsupported $ref {}: only local references ('#' or '#/...') are supported",
            quote(reference)
        )));
    };
    let mut node = root;
    // 2020-12 (`anchors` is `Some`): the fragment is percent-decoded before it
    // is read as a JSON Pointer (RFC 6901 §6). The default dialect reads it as written.
    let decoded;
    let rest = if anchors.is_some() {
        decoded = percent_decode(rest).ok_or_else(|| schema_err(format!("unresolvable $ref {}", quote(reference))))?;
        decoded.as_str()
    } else {
        rest
    };
    for raw in rest.split('/') {
        let token = raw.replace("~1", "/").replace("~0", "~");
        node = match node {
            Value::Object(_) => node.get(&token),
            Value::Array(items) => token.parse::<usize>().ok().and_then(|i| items.get(i)),
            _ => None,
        }
        .ok_or_else(|| schema_err(format!("unresolvable $ref {}", quote(reference))))?;
    }
    Ok(node)
}

/// A compiled `pattern` / `patternProperties` regex.
#[derive(Debug, Clone)]
enum Pattern {
    /// [`Dialect::Beacon`]: Rust `regex` syntax, linear time.
    Rust(Regex),
    /// [`Dialect::Draft2020_12`]: ECMA-262 with the `u` flag, step-limited.
    #[cfg(feature = "ecma-regex")]
    Ecma(crate::ecma_regex::Regex),
}

/// Whether `name` is a valid `$anchor` (draft 2020-12 §8.2.2).
fn is_anchor_name(name: &str) -> bool {
    let mut chars = name.chars();
    chars.next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '.' | '_'))
}

/// Records every `$anchor` in subschema positions (2020-12 only), so `$ref`s
/// can be resolved before or after the declaration in walk order.
fn collect_anchors(
    schema: &Value,
    loc: &str,
    depth: usize,
    out: &mut HashMap<String, String>,
) -> Result<(), BlockError> {
    // Too-deep schemas are reported by check_schema.
    let (true, Value::Object(entries)) = (depth <= MAX_DEPTH, schema) else {
        return Ok(());
    };
    for (key, value) in entries {
        let here = push_pointer(loc, key);
        match key.as_str() {
            "$anchor" => {
                let name = value.as_str().filter(|n| is_anchor_name(n)).ok_or_else(|| {
                    schema_err(format!(
                        "invalid value for \"$anchor\" at '{loc}': expected a name matching [A-Za-z_][-A-Za-z0-9._]*"
                    ))
                })?;
                if out.insert(name.to_string(), loc.to_string()).is_some() {
                    return Err(schema_err(format!("duplicate $anchor {} at '{loc}'", quote(name))));
                }
            }
            "$defs" | "definitions" | "properties" | "patternProperties" | "dependentSchemas" => {
                if let Value::Object(members) = value {
                    for (name, sub) in members {
                        collect_anchors(sub, &push_pointer(&here, name), depth + 1, out)?;
                    }
                }
            }
            "prefixItems" | "allOf" | "anyOf" | "oneOf" => {
                if let Value::Array(subs) = value {
                    for (i, sub) in subs.iter().enumerate() {
                        collect_anchors(sub, &push_pointer(&here, &i.to_string()), depth + 1, out)?;
                    }
                }
            }
            "items"
            | "contains"
            | "propertyNames"
            | "additionalProperties"
            | "unevaluatedProperties"
            | "unevaluatedItems"
            | "not"
            | "if"
            | "then"
            | "else" => collect_anchors(value, &here, depth + 1, out)?,
            _ => {}
        }
    }
    Ok(())
}

struct Validator<'s> {
    root: &'s Value,
    options: Options,
    regexes: Cow<'s, HashMap<String, Pattern>>,
    anchors: Cow<'s, HashMap<String, String>>,
    /// Schema nodes the check pass has visited (by address).
    checked: HashSet<*const Value>,
    /// `$ref` targets met while checking, with their JSON Pointer location.
    pending: Vec<(&'s Value, String)>,
    /// Values of x-* keys the check pass skipped on walked schema objects.
    x_roots: HashSet<*const Value>,
    errors: Vec<ValidationError>,
}

impl<'s> Validator<'s> {
    fn draft(&self) -> bool {
        self.options.dialect == Dialect::Draft2020_12
    }

    fn resolve(&self, reference: &str) -> Result<&'s Value, BlockError> {
        let anchors = if self.draft() { Some(self.anchors.as_ref()) } else { None };
        resolve_ref(self.root, anchors, reference)
    }

    fn compile(&mut self, pattern: &str, keyword: &str, loc: &str) -> Result<(), BlockError> {
        if self.regexes.contains_key(pattern) {
            return Ok(());
        }
        if self.draft() {
            return self.compile_ecma(pattern, keyword, loc);
        }
        match Regex::new(pattern) {
            Ok(re) => {
                self.regexes.to_mut().insert(pattern.to_string(), Pattern::Rust(re));
                Ok(())
            }
            Err(_) => Err(schema_err(format!(
                "invalid or unsupported regular expression {} in '{keyword}' at '{loc}' \
                 (beacon uses Rust regex syntax: no look-around or backreferences)",
                quote(pattern)
            ))),
        }
    }

    #[cfg(feature = "ecma-regex")]
    fn compile_ecma(&mut self, pattern: &str, keyword: &str, loc: &str) -> Result<(), BlockError> {
        let len = pattern.chars().count();
        if len > MAX_PATTERN_LEN {
            return Err(pattern_limit_err(format!(
                "regular expression in '{keyword}' at '{loc}' is {len} characters long, \
                 more than the limit of {MAX_PATTERN_LEN}"
            )));
        }
        match crate::ecma_regex::Regex::with_flags(pattern, "u") {
            Ok(re) => {
                self.regexes.to_mut().insert(pattern.to_string(), Pattern::Ecma(re));
                Ok(())
            }
            Err(e) => Err(schema_err(format!(
                "invalid regular expression {} in '{keyword}' at '{loc}' (ECMA-262 syntax, u flag): {e}",
                quote(pattern)
            ))),
        }
    }

    #[cfg(not(feature = "ecma-regex"))]
    fn compile_ecma(&mut self, _pattern: &str, _keyword: &str, _loc: &str) -> Result<(), BlockError> {
        Err(dialect_unavailable())
    }

    fn is_match(&self, pattern: &str, s: &str) -> Result<bool, BlockError> {
        match self.regexes.get(pattern) {
            // 2020-12: check_schema compiles every pattern the validation pass
            // can reach (see `check_ref_targets`), so a miss is a bug. The
            // default dialect keeps 2.0.0's result: a pattern in a position the
            // check pass never reached (a `$ref` into a non-schema value)
            // does not match.
            None if self.draft() => {
                Err(schema_err(format!("internal error: regular expression {} was not compiled", quote(pattern))))
            }
            None => Ok(false),
            Some(Pattern::Rust(re)) => Ok(re.is_match(s)),
            #[cfg(feature = "ecma-regex")]
            Some(Pattern::Ecma(re)) => re.is_match_limited(s, MAX_PATTERN_STEPS).map_err(|_| {
                pattern_limit_err(format!(
                    "regular expression {} needed more than {MAX_PATTERN_STEPS} regex engine steps \
                     on a {}-character string; simplify the pattern",
                    quote(pattern),
                    s.chars().count()
                ))
            }),
        }
    }

    // ---------------------------------------------------------------- pass 1

    /// JSON Pointer location of a (resolvable) `$ref` target, for messages.
    fn ref_location(&self, reference: &str) -> String {
        match reference.strip_prefix('#') {
            Some(name) if !name.is_empty() && !name.starts_with('/') => {
                self.anchors.get(name).cloned().unwrap_or_else(|| reference.to_string())
            }
            _ => reference.to_string(),
        }
    }

    /// Checks (and so compiles the patterns of) every `$ref` target the keyword
    /// walk did not visit itself: subtrees under `x-*` keys, unknown keywords
    /// under 2020-12 (`components`, ...), or any other position the walk skips.
    /// The same dialect rules apply there. Targets are visited once, so cycles
    /// through such subtrees end here; validating them reports the usual
    /// depth-limit error.
    fn check_ref_targets(&mut self) -> Result<(), BlockError> {
        let mut next = 0;
        while let Some((target, location)) = self.pending.get(next).cloned() {
            next += 1;
            if !self.checked.contains(&std::ptr::from_ref(target)) && (self.draft() || self.through_x_root(&location)) {
                self.check_schema(target, &location, 0)?;
            }
        }
        Ok(())
    }

    /// Whether the #/... pointer passes through (or ends at) an x-* value
    /// the check pass skipped. The default dialect checks only such targets.
    fn through_x_root(&self, pointer: &str) -> bool {
        let Some(rest) = pointer.strip_prefix("#/") else {
            return false;
        };
        let mut node = self.root;
        for raw in rest.split('/') {
            let token = raw.replace("~1", "/").replace("~0", "~");
            let next = match node {
                Value::Object(_) => node.get(&token),
                Value::Array(items) => token.parse::<usize>().ok().and_then(|i| items.get(i)),
                _ => None,
            };
            let Some(next) = next else {
                return false;
            };
            if self.x_roots.contains(&std::ptr::from_ref(next)) {
                return true;
            }
            node = next;
        }
        false
    }

    fn check_schema(&mut self, schema: &'s Value, loc: &str, depth: usize) -> Result<(), BlockError> {
        if depth > MAX_DEPTH {
            return Err(schema_err(format!("schema nesting is deeper than {MAX_DEPTH} levels")));
        }
        self.checked.insert(std::ptr::from_ref(schema));
        let entries = match schema {
            Value::Bool(_) => return Ok(()),
            Value::Object(entries) => entries,
            _ => {
                return Err(schema_err(format!(
                    "schema at '{loc}' must be an object or a boolean, got {}",
                    schema.type_name()
                )));
            }
        };
        for (key, value) in entries {
            let here = push_pointer(loc, key);
            if ANNOTATIONS.contains(&key.as_str()) || key.starts_with("x-") {
                if key.starts_with("x-") {
                    self.x_roots.insert(std::ptr::from_ref(value));
                }
                continue;
            }
            if key == "nullable" {
                return Err(nullable_err(schema, loc));
            }
            let draft = self.draft();
            if draft && key == "$dynamicRef" {
                return Err(schema_err(format!("unsupported schema keyword \"$dynamicRef\" at '{loc}'")));
            }
            if !KEYWORDS.contains(&key.as_str()) && !(draft && DRAFT_2020_12_KEYWORDS.contains(&key.as_str())) {
                if draft {
                    // 2020-12: an unknown keyword is an annotation.
                    continue;
                }
                return Err(schema_err(format!("unsupported schema keyword {} at '{loc}'", quote(key))));
            }
            let bad = |expected: &str| {
                schema_err(format!("invalid value for {} at '{loc}': expected {expected}", quote(key)))
            };
            match key.as_str() {
                "$ref" => {
                    let r = value.as_str().ok_or_else(|| bad("a string"))?;
                    let target = self.resolve(r)?;
                    let location = self.ref_location(r);
                    self.pending.push((target, location));
                }
                "$defs" | "definitions" | "properties" | "patternProperties" | "dependentSchemas" => {
                    let Value::Object(members) = value else {
                        return Err(bad("an object"));
                    };
                    for (name, sub) in members {
                        if key == "patternProperties" {
                            self.compile(name, key, loc)?;
                        }
                        self.check_schema(sub, &push_pointer(&here, name), depth + 1)?;
                    }
                }
                "type" => {
                    let ok = match value {
                        Value::Str(t) => TYPES.contains(&t.as_str()),
                        Value::Array(ts) => {
                            !ts.is_empty()
                                && ts.iter().all(|t| t.as_str().is_some_and(|t| TYPES.contains(&t)))
                                && ts.iter().enumerate().all(|(i, t)| !ts[..i].contains(t))
                        }
                        _ => false,
                    };
                    if !ok {
                        return Err(bad("a type name or a non-empty array of unique type names \
                             (null, boolean, integer, number, string, array, object)"));
                    }
                }
                "enum" => {
                    if !matches!(value, Value::Array(_)) {
                        return Err(bad("an array"));
                    }
                }
                "const" => {}
                "minLength" | "maxLength" | "minItems" | "maxItems" | "minProperties" | "maxProperties"
                | "minContains" | "maxContains" => {
                    as_count(value).ok_or_else(|| bad("a non-negative integer"))?;
                }
                "pattern" => {
                    let p = value.as_str().ok_or_else(|| bad("a string"))?;
                    self.compile(p, key, loc)?;
                }
                "minimum" | "maximum" | "exclusiveMinimum" | "exclusiveMaximum" => {
                    if !value.is_number() {
                        return Err(bad("a number"));
                    }
                }
                "multipleOf" => {
                    if !value.as_f64().is_some_and(|f| f > 0.0) {
                        return Err(bad("a number greater than 0"));
                    }
                }
                "uniqueItems" => {
                    if !matches!(value, Value::Bool(_)) {
                        return Err(bad("a boolean"));
                    }
                }
                "required" => {
                    let Value::Array(names) = value else {
                        return Err(bad("an array of strings"));
                    };
                    if !names.iter().all(|n| matches!(n, Value::Str(_))) {
                        return Err(bad("an array of strings"));
                    }
                }
                "dependentRequired" => {
                    let Value::Object(members) = value else {
                        return Err(bad("an object of string arrays"));
                    };
                    for (_, deps) in members {
                        match deps {
                            Value::Array(ns) if ns.iter().all(|n| matches!(n, Value::Str(_))) => {}
                            _ => return Err(bad("an object of string arrays")),
                        }
                    }
                }
                "items" => {
                    if matches!(value, Value::Array(_)) {
                        return Err(schema_err(format!(
                            "the array form of \"items\" at '{loc}' is not supported; use \"prefixItems\""
                        )));
                    }
                    self.check_schema(value, &here, depth + 1)?;
                }
                "prefixItems" | "allOf" | "anyOf" | "oneOf" => {
                    let Value::Array(subs) = value else {
                        return Err(bad("a non-empty array of schemas"));
                    };
                    if subs.is_empty() {
                        return Err(bad("a non-empty array of schemas"));
                    }
                    for (i, sub) in subs.iter().enumerate() {
                        self.check_schema(sub, &push_pointer(&here, &i.to_string()), depth + 1)?;
                    }
                }
                // Single subschemas.
                _ => self.check_schema(value, &here, depth + 1)?,
            }
        }
        Ok(())
    }

    // ---------------------------------------------------------------- pass 2

    fn error(&mut self, path: &str, keyword: &'static str, message: String) {
        self.errors.push(ValidationError { path: path.to_string(), keyword, message });
    }

    /// Validates into a fresh error list and returns it, leaving `self.errors`
    /// untouched.
    fn collect(
        &mut self,
        inst: &Value,
        schema: &'s Value,
        path: &str,
        depth: usize,
    ) -> Result<Vec<ValidationError>, BlockError> {
        let saved = std::mem::take(&mut self.errors);
        let result = self.validate(inst, schema, path, depth);
        let produced = std::mem::replace(&mut self.errors, saved);
        result.map(|()| produced)
    }

    fn validate(&mut self, inst: &Value, schema: &'s Value, path: &str, depth: usize) -> Result<(), BlockError> {
        if depth > MAX_DEPTH {
            return Err(schema_err(format!("validation depth limit ({MAX_DEPTH}) exceeded; check for a cyclic $ref")));
        }
        let s = match schema {
            Value::Bool(true) => return Ok(()),
            Value::Bool(false) => {
                self.error(path, "false", "no value is allowed here".to_string());
                return Ok(());
            }
            Value::Object(_) => schema,
            _ => return Err(schema_err("schema must be an object or a boolean".to_string())),
        };

        if let Some(Value::Str(r)) = s.get("$ref") {
            let target = self.resolve(r)?;
            self.validate(inst, target, path, depth + 1)?;
        }

        if let Some(t) = s.get("type") {
            let ok = match t {
                Value::Str(name) => matches_type(inst, name),
                Value::Array(names) => names.iter().any(|n| n.as_str().is_some_and(|n| matches_type(inst, n))),
                _ => true,
            };
            if !ok {
                let expected = match t {
                    Value::Str(name) => format!("expected type {}", quote(name)),
                    Value::Array(names) => {
                        let list: Vec<String> = names.iter().filter_map(Value::as_str).map(quote).collect();
                        format!("expected one of types {}", list.join(", "))
                    }
                    _ => String::new(),
                };
                self.error(path, "type", format!("{expected}, got {}", quote(inst.type_name())));
                return Ok(());
            }
        }

        if let Some(Value::Array(allowed)) = s.get("enum") {
            if !allowed.iter().any(|a| json_equal(a, inst)) {
                self.error(
                    path,
                    "enum",
                    format!("{} is not one of {}", shown(inst), shown(&Value::Array(allowed.clone()))),
                );
            }
        }
        if let Some(c) = s.get("const") {
            if !json_equal(c, inst) {
                self.error(path, "const", format!("{} is not equal to the constant {}", shown(inst), shown(c)));
            }
        }

        match inst {
            Value::Str(text) => self.validate_string(text, s, path)?,
            Value::Int(_) | Value::BigInt(_) | Value::Float(_) => self.validate_number(inst, s, path),
            Value::Array(items) => self.validate_array(items, s, path, depth)?,
            Value::Object(entries) => self.validate_object(entries, s, path, depth)?,
            Value::Null | Value::Bool(_) => {}
        }

        self.validate_combinators(inst, s, path, depth)?;
        self.validate_unevaluated(inst, s, path, depth)?;
        self.validate_unevaluated_items(inst, s, path, depth)
    }

    fn validate_string(&mut self, text: &str, s: &Value, path: &str) -> Result<(), BlockError> {
        let len = text.chars().count() as u64;
        if let Some(min) = s.get("minLength").and_then(as_count) {
            if len < min {
                self.error(path, "minLength", format!("string has {len} characters, fewer than the minimum of {min}"));
            }
        }
        if let Some(max) = s.get("maxLength").and_then(as_count) {
            if len > max {
                self.error(path, "maxLength", format!("string has {len} characters, more than the maximum of {max}"));
            }
        }
        if let Some(Value::Str(p)) = s.get("pattern") {
            if !self.is_match(p, text)? {
                self.error(path, "pattern", format!("string does not match the pattern {}", quote(p)));
            }
        }
        if self.options.assert_formats {
            if let Some(Value::Str(format)) = s.get("format") {
                if crate::schema_formats::check(format, text) == Some(false) {
                    self.error(path, "format", format!("string is not a valid {}", quote(format)));
                }
            }
        }
        Ok(())
    }

    fn validate_number(&mut self, inst: &Value, s: &Value, path: &str) {
        use std::cmp::Ordering::{Equal, Greater, Less};
        let v = inst.to_json();
        let checks: [(&'static str, &[std::cmp::Ordering], &str); 4] = [
            ("minimum", &[Less], "is less than the minimum of"),
            ("exclusiveMinimum", &[Less, Equal], "is less than or equal to the exclusive minimum of"),
            ("maximum", &[Greater], "is greater than the maximum of"),
            ("exclusiveMaximum", &[Greater, Equal], "is greater than or equal to the exclusive maximum of"),
        ];
        for (keyword, failing, phrase) in checks {
            if let Some(bound) = s.get(keyword).filter(|b| b.is_number()) {
                if compare_numbers(inst, bound).is_some_and(|o| failing.contains(&o)) {
                    self.error(path, keyword, format!("{v} {phrase} {}", bound.to_json()));
                }
            }
        }
        if let Some(m) = s.get("multipleOf").filter(|m| m.is_number()) {
            if !is_multiple_of(inst, m) {
                self.error(path, "multipleOf", format!("{v} is not a multiple of {}", m.to_json()));
            }
        }
    }

    fn validate_array(&mut self, items: &[Value], s: &'s Value, path: &str, depth: usize) -> Result<(), BlockError> {
        let n = items.len() as u64;
        if let Some(min) = s.get("minItems").and_then(as_count) {
            if n < min {
                self.error(path, "minItems", format!("array has {n} items, fewer than the minimum of {min}"));
            }
        }
        if let Some(max) = s.get("maxItems").and_then(as_count) {
            if n > max {
                self.error(path, "maxItems", format!("array has {n} items, more than the maximum of {max}"));
            }
        }
        if let Some(Value::Bool(true)) = s.get("uniqueItems") {
            'outer: for i in 0..items.len() {
                for j in i + 1..items.len() {
                    if json_equal(&items[i], &items[j]) {
                        self.error(path, "uniqueItems", format!("array items {i} and {j} are equal"));
                        break 'outer;
                    }
                }
            }
        }
        let mut prefix_len = 0;
        if let Some(Value::Array(prefix)) = s.get("prefixItems") {
            prefix_len = prefix.len();
            for (i, (item, sub)) in items.iter().zip(prefix).enumerate() {
                self.validate(item, sub, &push_pointer(path, &i.to_string()), depth + 1)?;
            }
        }
        if let Some(sub) = s.get("items") {
            if matches!(sub, Value::Bool(false)) {
                if items.len() > prefix_len {
                    self.error(path, "items", format!("array has {n} items, but only {prefix_len} are allowed"));
                }
            } else {
                for (i, item) in items.iter().enumerate().skip(prefix_len) {
                    self.validate(item, sub, &push_pointer(path, &i.to_string()), depth + 1)?;
                }
            }
        }
        if let Some(sub) = s.get("contains") {
            let mut matching = 0u64;
            for (i, item) in items.iter().enumerate() {
                if self.collect(item, sub, &push_pointer(path, &i.to_string()), depth + 1)?.is_empty() {
                    matching += 1;
                }
            }
            let min = s.get("minContains").and_then(as_count).unwrap_or(1);
            if matching < min {
                if min == 1 {
                    self.error(path, "contains", "array has no item matching 'contains'".to_string());
                } else {
                    self.error(
                        path,
                        "minContains",
                        format!("array has {matching} items matching 'contains', fewer than the minimum of {min}"),
                    );
                }
            }
            if let Some(max) = s.get("maxContains").and_then(as_count) {
                if matching > max {
                    self.error(
                        path,
                        "maxContains",
                        format!("array has {matching} items matching 'contains', more than the maximum of {max}"),
                    );
                }
            }
        }
        Ok(())
    }

    fn validate_object(
        &mut self,
        entries: &[(String, Value)],
        s: &'s Value,
        path: &str,
        depth: usize,
    ) -> Result<(), BlockError> {
        let has = |k: &str| entries.iter().any(|(e, _)| e == k);
        if let Some(Value::Array(required)) = s.get("required") {
            for name in required.iter().filter_map(Value::as_str) {
                if !has(name) {
                    self.error(path, "required", format!("missing required property {}", quote(name)));
                }
            }
        }
        if let Some(Value::Object(deps)) = s.get("dependentRequired") {
            for (name, needed) in deps {
                if !has(name) {
                    continue;
                }
                if let Value::Array(needed) = needed {
                    for other in needed.iter().filter_map(Value::as_str) {
                        if !has(other) {
                            self.error(
                                path,
                                "dependentRequired",
                                format!("property {} requires property {}", quote(name), quote(other)),
                            );
                        }
                    }
                }
            }
        }
        let n = entries.len() as u64;
        if let Some(min) = s.get("minProperties").and_then(as_count) {
            if n < min {
                self.error(
                    path,
                    "minProperties",
                    format!("object has {n} properties, fewer than the minimum of {min}"),
                );
            }
        }
        if let Some(max) = s.get("maxProperties").and_then(as_count) {
            if n > max {
                self.error(path, "maxProperties", format!("object has {n} properties, more than the maximum of {max}"));
            }
        }
        if let Some(names_schema) = s.get("propertyNames") {
            for (key, _) in entries {
                let errs = self.collect(&Value::Str(key.clone()), names_schema, path, depth + 1)?;
                if let Some(first) = errs.first() {
                    self.error(
                        path,
                        "propertyNames",
                        format!("property name {} is invalid: {}", quote(key), first.message),
                    );
                }
            }
        }

        let properties = match s.get("properties") {
            Some(Value::Object(p)) => Some(p),
            _ => None,
        };
        let patterns = match s.get("patternProperties") {
            Some(Value::Object(p)) => Some(p),
            _ => None,
        };
        let additional = s.get("additionalProperties");
        for (key, value) in entries {
            let child = push_pointer(path, key);
            let mut evaluated = false;
            if let Some(sub) = properties.and_then(|p| p.iter().find(|(k, _)| k == key)).map(|(_, v)| v) {
                evaluated = true;
                self.validate(value, sub, &child, depth + 1)?;
            }
            if let Some(patterns) = patterns {
                for (pattern, sub) in patterns {
                    if self.is_match(pattern, key)? {
                        evaluated = true;
                        self.validate(value, sub, &child, depth + 1)?;
                    }
                }
            }
            if !evaluated {
                match additional {
                    Some(Value::Bool(false)) => {
                        self.error(
                            path,
                            "additionalProperties",
                            format!("additional property {} is not allowed", quote(key)),
                        );
                    }
                    Some(sub) => self.validate(value, sub, &child, depth + 1)?,
                    None => {}
                }
            }
        }
        Ok(())
    }

    fn validate_combinators(&mut self, inst: &Value, s: &'s Value, path: &str, depth: usize) -> Result<(), BlockError> {
        if let Value::Object(entries) = inst {
            if let Some(Value::Object(deps)) = s.get("dependentSchemas") {
                for (name, sub) in deps {
                    if entries.iter().any(|(e, _)| e == name) {
                        self.validate(inst, sub, path, depth + 1)?;
                    }
                }
            }
        }
        if let Some(Value::Array(subs)) = s.get("allOf") {
            for sub in subs {
                self.validate(inst, sub, path, depth + 1)?;
            }
        }
        if let Some(Value::Array(subs)) = s.get("anyOf") {
            let mut branches = Vec::with_capacity(subs.len());
            for sub in subs {
                let errs = self.collect(inst, sub, path, depth + 1)?;
                if errs.is_empty() {
                    branches.clear();
                    break;
                }
                branches.push(errs);
            }
            if !branches.is_empty() {
                self.report_union(path, "anyOf", branches);
            }
        }
        if let Some(Value::Array(subs)) = s.get("oneOf") {
            let mut passing = Vec::new();
            let mut branches = Vec::with_capacity(subs.len());
            for (i, sub) in subs.iter().enumerate() {
                let errs = self.collect(inst, sub, path, depth + 1)?;
                if errs.is_empty() {
                    passing.push(i);
                } else {
                    branches.push(errs);
                }
            }
            match passing.as_slice() {
                [] => self.report_union(path, "oneOf", branches),
                [_] => {}
                [i, j, ..] => self.error(
                    path,
                    "oneOf",
                    format!("value matches more than one subschema in oneOf (indices {i} and {j})"),
                ),
            }
        }
        if let Some(sub) = s.get("not") {
            if self.collect(inst, sub, path, depth + 1)?.is_empty() {
                self.error(path, "not", "value must not match the 'not' schema".to_string());
            }
        }
        if let Some(cond) = s.get("if") {
            let branch =
                if self.collect(inst, cond, path, depth + 1)?.is_empty() { s.get("then") } else { s.get("else") };
            if let Some(sub) = branch {
                self.validate(inst, sub, path, depth + 1)?;
            }
        }
        Ok(())
    }

    /// Applies `unevaluatedProperties` to the object's properties that no other
    /// keyword — here or in any in-place applicator that validates — evaluated.
    fn validate_unevaluated(&mut self, inst: &Value, s: &'s Value, path: &str, depth: usize) -> Result<(), BlockError> {
        let (Value::Object(entries), Some(unevaluated)) = (inst, s.get("unevaluatedProperties")) else {
            return Ok(());
        };
        let mut evaluated = HashSet::new();
        self.evaluated_properties(inst, s, depth, false, &mut evaluated)?;
        for (key, value) in entries {
            if evaluated.contains(key) {
                continue;
            }
            match unevaluated {
                Value::Bool(false) => {
                    self.error(
                        path,
                        "unevaluatedProperties",
                        format!("unevaluated property {} is not allowed", quote(key)),
                    );
                }
                sub => self.validate(value, sub, &push_pointer(path, key), depth + 1)?,
            }
        }
        Ok(())
    }

    /// Collects the names of the object instance's properties that `schema`
    /// evaluates, following `$ref` and the in-place applicators. Per draft
    /// 2020-12, a subschema contributes only when it validates the instance, so
    /// `unevaluatedProperties` sees a property as evaluated exactly when some
    /// applied subschema actually covered it.
    fn evaluated_properties(
        &mut self,
        inst: &Value,
        schema: &'s Value,
        depth: usize,
        // Whether `schema`'s own `unevaluatedProperties` counts: false for the
        // node being resolved (it has not run yet), true for nested applicator
        // subschemas (theirs applies to their leftover properties).
        count_unevaluated: bool,
        out: &mut HashSet<String>,
    ) -> Result<(), BlockError> {
        if depth > MAX_DEPTH {
            return Err(schema_err(format!("validation depth limit ({MAX_DEPTH}) exceeded; check for a cyclic $ref")));
        }
        let (Value::Object(entries), Value::Object(_)) = (inst, schema) else {
            return Ok(());
        };
        let s = schema;

        if let Some(Value::Object(props)) = s.get("properties") {
            for (key, _) in entries {
                if props.iter().any(|(p, _)| p == key) {
                    out.insert(key.clone());
                }
            }
        }
        if let Some(Value::Object(patterns)) = s.get("patternProperties") {
            for (key, _) in entries {
                for (p, _) in patterns {
                    if self.is_match(p, key)? {
                        out.insert(key.clone());
                        break;
                    }
                }
            }
        }
        // `additionalProperties` (and, for a nested schema, its own
        // `unevaluatedProperties`) applies to and so evaluates every property
        // not already matched above.
        if s.get("additionalProperties").is_some() || (count_unevaluated && s.get("unevaluatedProperties").is_some()) {
            for (key, _) in entries {
                out.insert(key.clone());
            }
        }

        if let Some(Value::Str(r)) = s.get("$ref") {
            let target = self.resolve(r)?;
            if self.collect(inst, target, "", depth + 1)?.is_empty() {
                self.evaluated_properties(inst, target, depth + 1, true, out)?;
            }
        }
        for keyword in ["allOf", "anyOf", "oneOf"] {
            if let Some(Value::Array(subs)) = s.get(keyword) {
                for sub in subs {
                    if self.collect(inst, sub, "", depth + 1)?.is_empty() {
                        self.evaluated_properties(inst, sub, depth + 1, true, out)?;
                    }
                }
            }
        }
        if let Some(cond) = s.get("if") {
            if self.collect(inst, cond, "", depth + 1)?.is_empty() {
                self.evaluated_properties(inst, cond, depth + 1, true, out)?;
                if let Some(then) = s.get("then") {
                    if self.collect(inst, then, "", depth + 1)?.is_empty() {
                        self.evaluated_properties(inst, then, depth + 1, true, out)?;
                    }
                }
            } else if let Some(els) = s.get("else") {
                if self.collect(inst, els, "", depth + 1)?.is_empty() {
                    self.evaluated_properties(inst, els, depth + 1, true, out)?;
                }
            }
        }
        if let Some(Value::Object(deps)) = s.get("dependentSchemas") {
            for (name, sub) in deps {
                if entries.iter().any(|(e, _)| e == name) && self.collect(inst, sub, "", depth + 1)?.is_empty() {
                    self.evaluated_properties(inst, sub, depth + 1, true, out)?;
                }
            }
        }
        Ok(())
    }

    /// Applies `unevaluatedItems` (2020-12 only; the check pass rejects it
    /// under [`Dialect::Beacon`]) to the array items that no other keyword
    /// evaluated, mirroring [`Self::validate_unevaluated`].
    fn validate_unevaluated_items(
        &mut self,
        inst: &Value,
        s: &'s Value,
        path: &str,
        depth: usize,
    ) -> Result<(), BlockError> {
        let (Value::Array(items), Some(unevaluated)) = (inst, s.get("unevaluatedItems")) else {
            return Ok(());
        };
        let mut evaluated = vec![false; items.len()];
        self.evaluated_items(inst, s, depth, false, &mut evaluated)?;
        for (i, item) in items.iter().enumerate() {
            if evaluated[i] {
                continue;
            }
            match unevaluated {
                Value::Bool(false) => {
                    self.error(path, "unevaluatedItems", format!("unevaluated item {i} is not allowed"));
                }
                sub => self.validate(item, sub, &push_pointer(path, &i.to_string()), depth + 1)?,
            }
        }
        Ok(())
    }

    /// Marks the indices of the array instance's items that `schema`
    /// evaluates: `prefixItems`, `items`, matching `contains` items, and the
    /// in-place applicators that validate, as for
    /// [`Self::evaluated_properties`].
    fn evaluated_items(
        &mut self,
        inst: &Value,
        schema: &'s Value,
        depth: usize,
        count_unevaluated: bool,
        out: &mut [bool],
    ) -> Result<(), BlockError> {
        if depth > MAX_DEPTH {
            return Err(schema_err(format!("validation depth limit ({MAX_DEPTH}) exceeded; check for a cyclic $ref")));
        }
        let (Value::Array(items), Value::Object(_)) = (inst, schema) else {
            return Ok(());
        };
        let s = schema;
        let mut prefix_len = 0;
        if let Some(Value::Array(prefix)) = s.get("prefixItems") {
            prefix_len = prefix.len().min(items.len());
            out[..prefix_len].iter_mut().for_each(|e| *e = true);
        }
        if s.get("items").is_some() || (count_unevaluated && s.get("unevaluatedItems").is_some()) {
            out[prefix_len..].iter_mut().for_each(|e| *e = true);
        }
        if let Some(sub) = s.get("contains") {
            for (i, item) in items.iter().enumerate() {
                if self.collect(item, sub, "", depth + 1)?.is_empty() {
                    out[i] = true;
                }
            }
        }
        if let Some(Value::Str(r)) = s.get("$ref") {
            let target = self.resolve(r)?;
            if self.collect(inst, target, "", depth + 1)?.is_empty() {
                self.evaluated_items(inst, target, depth + 1, true, out)?;
            }
        }
        for keyword in ["allOf", "anyOf", "oneOf"] {
            if let Some(Value::Array(subs)) = s.get(keyword) {
                for sub in subs {
                    if self.collect(inst, sub, "", depth + 1)?.is_empty() {
                        self.evaluated_items(inst, sub, depth + 1, true, out)?;
                    }
                }
            }
        }
        if let Some(cond) = s.get("if") {
            if self.collect(inst, cond, "", depth + 1)?.is_empty() {
                self.evaluated_items(inst, cond, depth + 1, true, out)?;
                if let Some(then) = s.get("then") {
                    if self.collect(inst, then, "", depth + 1)?.is_empty() {
                        self.evaluated_items(inst, then, depth + 1, true, out)?;
                    }
                }
            } else if let Some(els) = s.get("else") {
                if self.collect(inst, els, "", depth + 1)?.is_empty() {
                    self.evaluated_items(inst, els, depth + 1, true, out)?;
                }
            }
        }
        Ok(())
    }

    /// Reports a failed `anyOf`/`oneOf`. If every branch but one failed on
    /// `type` at the value itself, the value was evidently meant for the
    /// remaining branch, so that branch's errors are reported. Otherwise one
    /// summary error is reported.
    fn report_union(&mut self, path: &str, keyword: &'static str, branches: Vec<Vec<ValidationError>>) {
        let type_mismatch =
            |errs: &Vec<ValidationError>| errs.len() == 1 && errs[0].keyword == "type" && errs[0].path == path;
        let candidates: Vec<&Vec<ValidationError>> = branches.iter().filter(|e| !type_mismatch(e)).collect();
        if let [only] = candidates.as_slice() {
            self.errors.extend(only.iter().cloned());
        } else {
            let n = branches.len();
            self.error(path, keyword, format!("value does not match any of the {n} subschemas in {keyword}"));
        }
    }
}

/// Decomposes a number into `(mantissa, exponent)` with `value = ±mantissa ×
/// 10^exponent`, using the shortest round-trip decimal form of floats.
fn to_decimal(v: &Value) -> Option<(u128, i32)> {
    let text = match v {
        Value::Int(i) => return Some((u128::from(i.unsigned_abs()), 0)),
        Value::BigInt(s) => return s.trim_start_matches('-').parse::<u128>().ok().map(|m| (m, 0)),
        Value::Float(f) if f.is_finite() => format!("{:e}", f.abs()),
        _ => return None,
    };
    let (mant, exp) = text.split_once('e')?;
    let exp: i32 = exp.parse().ok()?;
    let (int_part, frac_part) = mant.split_once('.').unwrap_or((mant, ""));
    let digits = format!("{int_part}{frac_part}");
    let mantissa = digits.parse::<u128>().ok()?;
    Some((mantissa, exp - frac_part.len() as i32))
}

fn is_multiple_of(v: &Value, m: &Value) -> bool {
    if let (Some((a, p)), Some((b, q))) = (to_decimal(v), to_decimal(m)) {
        if b == 0 {
            return false;
        }
        let k = p.min(q);
        let scale =
            |x: u128, e: i32| -> Option<u128> { 10u128.checked_pow((e - k) as u32).and_then(|f| x.checked_mul(f)) };
        if let (Some(aa), Some(bb)) = (scale(a, p), scale(b, q)) {
            return aa % bb == 0;
        }
    }
    match (v.as_f64(), m.as_f64()) {
        (Some(x), Some(y)) if y != 0.0 => {
            let r = x / y;
            r.is_finite() && r == r.trunc()
        }
        _ => false,
    }
}

/// A schema that has been checked once (keywords, `$ref`s, regexes) and can
/// then validate any number of instances without repeating that work.
///
/// Owns the schema value, so the keyword tree is walked and every regex
/// compiled exactly once, in [`CompiledSchema::new`].
#[derive(Debug, Clone)]
pub struct CompiledSchema {
    schema: Value,
    options: Options,
    regexes: HashMap<String, Pattern>,
    anchors: HashMap<String, String>,
}

impl CompiledSchema {
    /// Checks `schema` and compiles its regexes with the default
    /// [`Options`]. Fails with the same `schema.invalid` errors as
    /// [`validate`] for a bad schema.
    pub fn new(schema: Value) -> Result<Self, BlockError> {
        Self::with_options(schema, Options::default())
    }

    /// Checks `schema` under `options` and compiles its regexes. Fails with
    /// the same errors as [`validate_with`] for a bad schema, and with
    /// `schema.invalid_dialect` if the dialect needs a feature this build
    /// lacks.
    pub fn with_options(schema: Value, options: Options) -> Result<Self, BlockError> {
        #[cfg(not(feature = "ecma-regex"))]
        if options.dialect == Dialect::Draft2020_12 {
            return Err(dialect_unavailable());
        }
        let mut anchors = HashMap::new();
        if options.dialect == Dialect::Draft2020_12 {
            collect_anchors(&schema, "#", 0, &mut anchors)?;
        }
        let regexes = {
            let mut v = Validator {
                root: &schema,
                options,
                regexes: Cow::Owned(HashMap::new()),
                anchors: Cow::Borrowed(&anchors),
                checked: HashSet::new(),
                pending: Vec::new(),
                x_roots: HashSet::new(),
                errors: Vec::new(),
            };
            v.check_schema(&schema, "#", 0)?;
            v.check_ref_targets()?;
            v.regexes.into_owned()
        };
        Ok(Self { schema, options, regexes, anchors })
    }

    /// The schema this was compiled from.
    pub fn schema(&self) -> &Value {
        &self.schema
    }

    /// The options this was compiled with.
    pub fn options(&self) -> Options {
        self.options
    }

    /// Validates `instance`, returning every violation in the documented
    /// order. `Err` only for a runaway `$ref` cycle (depth limit) or, under
    /// 2020-12, a pattern over its step limit (`schema.pattern_limit`),
    /// exactly as [`validate_with`] reports them.
    pub fn validate(&self, instance: &Value) -> Result<Vec<ValidationError>, BlockError> {
        let mut v = Validator {
            root: &self.schema,
            options: self.options,
            regexes: Cow::Borrowed(&self.regexes),
            anchors: Cow::Borrowed(&self.anchors),
            checked: HashSet::new(),
            pending: Vec::new(),
            x_roots: HashSet::new(),
            errors: Vec::new(),
        };
        v.validate(instance, &self.schema, "", 0)?;
        Ok(v.errors)
    }
}

/// Validates `instance` against `schema`, returning every violation in the
/// documented order. Returns `Err` only if the schema itself is invalid.
pub fn validate(instance: &Value, schema: &Value) -> Result<Vec<ValidationError>, BlockError> {
    validate_with(instance, schema, Options::default())
}

/// [`validate`] with explicit [`Options`] (dialect, format assertion).
pub fn validate_with(instance: &Value, schema: &Value, options: Options) -> Result<Vec<ValidationError>, BlockError> {
    CompiledSchema::with_options(schema.clone(), options)?.validate(instance)
}

/// Formats violations as the message of a `SchemaValidationError`.
pub fn format_errors(errors: &[ValidationError]) -> String {
    let mut out = String::new();
    let n = errors.len();
    let _ = write!(out, "{n} schema violation{}:", if n == 1 { "" } else { "s" });
    for e in errors {
        let where_ = if e.path.is_empty() { "(root)" } else { e.path.as_str() };
        let _ = write!(out, "\n  - {where_}: {}", e.message);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::json::parse_document;

    fn errs(instance: &str, schema: &str) -> Vec<(String, &'static str, String)> {
        let i = parse_document(instance).unwrap();
        let s = parse_document(schema).unwrap();
        validate(&i, &s).unwrap().into_iter().map(|e| (e.path, e.keyword, e.message)).collect()
    }

    const INTENT: &str = r#"{
        "type": "object",
        "properties": {
            "intent": {"type": "string", "enum": ["cancel", "refund", "question"]},
            "confidence": {"type": "number", "minimum": 0, "maximum": 1}
        },
        "required": ["intent", "confidence"]
    }"#;

    #[test]
    fn valid_instance() {
        assert!(errs(r#"{"intent": "cancel", "confidence": 0.9}"#, INTENT).is_empty());
    }

    #[test]
    fn field_level_errors_in_instance_order() {
        let e = errs(r#"{"intent": "explode", "confidence": 1.5}"#, INTENT);
        assert_eq!(
            e,
            vec![
                (
                    "/intent".to_string(),
                    "enum",
                    r#""explode" is not one of ["cancel", "refund", "question"]"#.to_string()
                ),
                ("/confidence".to_string(), "maximum", "1.5 is greater than the maximum of 1".to_string()),
            ]
        );
    }

    #[test]
    fn no_coercion() {
        let e = errs(r#""42""#, r#"{"type": "number"}"#);
        assert_eq!(e[0].2, r#"expected type "number", got "string""#);
        assert!(errs("1.0", r#"{"type": "integer"}"#).is_empty());
        assert_eq!(errs("true", r#"{"type": "integer"}"#).len(), 1);
    }

    #[test]
    fn required_and_additional() {
        let e = errs(
            r#"{"a": 1, "extra": 2}"#,
            r#"{"type": "object", "properties": {"a": {}}, "required": ["a", "b"], "additionalProperties": false}"#,
        );
        assert_eq!(e[0].1, "required");
        assert_eq!(e[1].1, "additionalProperties");
    }

    #[test]
    fn refs_and_optional_unions() {
        let schema = r##"{
            "$defs": {"User": {"type": "object", "properties": {"age": {"type": "integer", "minimum": 0}}, "required": ["age"]}},
            "type": "object",
            "properties": {"user": {"anyOf": [{"$ref": "#/$defs/User"}, {"type": "null"}]}}
        }"##;
        assert!(errs(r#"{"user": null}"#, schema).is_empty());
        let e = errs(r#"{"user": {"age": -1}}"#, schema);
        assert_eq!(e, vec![("/user/age".to_string(), "minimum", "-1 is less than the minimum of 0".to_string())]);
        let e = errs(r#"{"user": "bob"}"#, schema);
        assert_eq!(e[0].1, "anyOf");
    }

    #[test]
    fn multiple_of_is_exact_for_decimals() {
        assert!(errs("0.3", r#"{"multipleOf": 0.1}"#).is_empty());
        assert!(errs("19.99", r#"{"multipleOf": 0.01}"#).is_empty());
        assert_eq!(errs("0.35", r#"{"multipleOf": 0.1}"#).len(), 1);
        assert!(errs("10", r#"{"multipleOf": 5}"#).is_empty());
    }

    #[test]
    fn schema_errors() {
        let check = |schema: &str| {
            let s = parse_document(schema).unwrap();
            validate(&Value::Null, &s).unwrap_err().kind
        };
        assert_eq!(check(r#"{"typo": 1}"#), ErrorKind::Schema);
        assert_eq!(check(r#"{"minimum": "0"}"#), ErrorKind::Schema);
        assert_eq!(check(r#"{"pattern": "(?=x)"}"#), ErrorKind::Schema);
        assert_eq!(check(r##"{"$ref": "#/nope"}"##), ErrorKind::Schema);
        assert_eq!(check(r#"{"$ref": "http://example.com/s.json"}"#), ErrorKind::Schema);
        assert_eq!(check(r#"{"items": [{}]}"#), ErrorKind::Schema);
        assert_eq!(check(r#"{"type": "float"}"#), ErrorKind::Schema);
    }

    #[test]
    fn compiled_schema_matches_validate_and_is_reusable() {
        let schema = parse_document(
            r#"{"type": "object", "properties": {"a": {"type": "string", "pattern": "^[a-z]+$"},
                "b": {"type": "integer", "minimum": 1}}, "required": ["a", "b"],
                "patternProperties": {"^x": {"type": "null"}}}"#,
        )
        .unwrap();
        let compiled = CompiledSchema::new(schema.clone()).unwrap();
        for text in [r#"{"a": "ok", "b": 2}"#, r#"{"a": "NO", "b": 0, "xy": 1}"#, r#"{}"#, "3"] {
            let inst = parse_document(text).unwrap();
            assert_eq!(compiled.validate(&inst).unwrap(), validate(&inst, &schema).unwrap());
        }
        assert_eq!(compiled.schema(), &schema);
        let bad = parse_document(r#"{"type": 3}"#).unwrap();
        assert_eq!(CompiledSchema::new(bad).unwrap_err().kind, ErrorKind::Schema);
    }

    #[test]
    fn cyclic_ref_is_an_error_not_a_crash() {
        let s = parse_document(r##"{"$ref": "#"}"##).unwrap();
        assert_eq!(validate(&Value::Null, &s).unwrap_err().kind, ErrorKind::Schema);
    }

    #[test]
    fn dependent_schemas() {
        let schema = r#"{
            "type": "object",
            "properties": {"name": {"type": "string"}},
            "dependentSchemas": {"credit_card": {"required": ["billing_address"]}}
        }"#;
        assert!(errs(r#"{"name": "a"}"#, schema).is_empty());
        assert!(errs(r#"{"name": "a", "credit_card": "x", "billing_address": "y"}"#, schema).is_empty());
        let e = errs(r#"{"name": "a", "credit_card": "x"}"#, schema);
        assert_eq!(e, vec![("".to_string(), "required", r#"missing required property "billing_address""#.to_string())]);
    }

    #[test]
    fn unevaluated_properties_false() {
        let schema = r#"{"type": "object", "properties": {"a": {"type": "integer"}}, "unevaluatedProperties": false}"#;
        assert!(errs(r#"{"a": 1}"#, schema).is_empty());
        let e = errs(r#"{"a": 1, "b": 2}"#, schema);
        assert_eq!(
            e,
            vec![("".to_string(), "unevaluatedProperties", r#"unevaluated property "b" is not allowed"#.to_string())]
        );
    }

    #[test]
    fn unevaluated_properties_sees_through_applicators() {
        // "b" is evaluated by the allOf branch, so it must be allowed; only the
        // genuinely unevaluated "c" is rejected.
        let schema = r#"{
            "type": "object",
            "properties": {"a": {"type": "integer"}},
            "allOf": [{"properties": {"b": {"type": "integer"}}}],
            "unevaluatedProperties": false
        }"#;
        assert!(errs(r#"{"a": 1, "b": 2}"#, schema).is_empty());
        let e = errs(r#"{"a": 1, "b": 2, "c": 3}"#, schema);
        assert_eq!(e.len(), 1, "{e:?}");
        assert_eq!(e[0].1, "unevaluatedProperties");
        assert_eq!(e[0].2, r#"unevaluated property "c" is not allowed"#);
    }

    #[test]
    fn unevaluated_properties_as_schema() {
        let schema = r#"{"type": "object", "properties": {"a": {"type": "integer"}}, "unevaluatedProperties": {"type": "string"}}"#;
        assert!(errs(r#"{"a": 1, "b": "ok"}"#, schema).is_empty());
        let e = errs(r#"{"a": 1, "b": 2}"#, schema);
        assert_eq!(e, vec![("/b".to_string(), "type", r#"expected type "string", got "integer""#.to_string())]);
    }

    #[test]
    fn format_is_stable() {
        let e = vec![ValidationError { path: String::new(), keyword: "type", message: "x".into() }];
        assert_eq!(format_errors(&e), "1 schema violation:\n  - (root): x");
    }

    const DRAFT: Options = Options { dialect: Dialect::Draft2020_12, assert_formats: false };

    fn errs_with(instance: &str, schema: &str, options: Options) -> Result<Vec<(String, &'static str)>, BlockError> {
        let i = parse_document(instance).unwrap();
        let s = parse_document(schema).unwrap();
        Ok(validate_with(&i, &s, options)?.into_iter().map(|e| (e.path, e.keyword)).collect())
    }

    #[test]
    fn x_keys_are_annotations_in_both_dialects() {
        let schema = r#"{"type": "integer", "x-foo": {"any": 1}, "properties": {"a": {"x-ui": 1}}}"#;
        assert!(errs("1", schema).is_empty());
        #[cfg(feature = "ecma-regex")]
        assert!(errs_with("1", schema, DRAFT).unwrap().is_empty());
    }

    #[test]
    fn nullable_suggests_the_type_array() {
        #[cfg(feature = "ecma-regex")]
        let all = [Options::default(), DRAFT];
        #[cfg(not(feature = "ecma-regex"))]
        let all = [Options::default()];
        for options in all {
            let e = errs_with("null", r#"{"type": "string", "nullable": true}"#, options).unwrap_err();
            assert_eq!((e.kind, e.code), (ErrorKind::Schema, "schema.nullable"));
            assert!(e.message.contains(r#"{"type": ["string", "null"]}"#), "{}", e.message);
        }
        let e = errs_with("null", r#"{"nullable": true}"#, Options::default()).unwrap_err();
        assert!(e.message.contains(r#"["T", "null"]"#), "{}", e.message);
    }

    #[test]
    fn beacon_dialect_keeps_the_2_0_errors() {
        let e = errs_with("1", r#"{"foo": 1}"#, Options::default()).unwrap_err();
        assert_eq!(e.code, "schema.invalid");
        assert_eq!(e.message, "unsupported schema keyword \"foo\" at '#'");
        for schema in [r#"{"unevaluatedItems": false}"#, r##"{"$ref": "#foo"}"##, r##"{"$dynamicRef": "#x"}"##] {
            assert_eq!(errs_with("1", schema, Options::default()).unwrap_err().kind, ErrorKind::Schema, "{schema}");
        }
        // Long patterns are not limited under the default dialect.
        let long = format!(r#"{{"pattern": "{}"}}"#, "a".repeat(1500));
        assert!(errs_with("1", &long, Options::default()).unwrap().is_empty());
    }

    #[test]
    fn dialect_names() {
        assert_eq!(Dialect::parse("beacon").unwrap(), Dialect::Beacon);
        assert_eq!(Dialect::parse("2020-12").unwrap(), Dialect::Draft2020_12);
        let e = Dialect::parse("draft-07").unwrap_err();
        assert_eq!((e.kind, e.code), (ErrorKind::InvalidArgument, "schema.invalid_dialect"));
        assert_eq!(Dialect::Draft2020_12.name(), "2020-12");
    }

    #[cfg(feature = "ecma-regex")]
    #[test]
    fn draft_2020_12_behaviour() {
        assert!(errs_with("1", r#"{"foo": 1, "dependencies": {}}"#, DRAFT).unwrap().is_empty());
        assert!(errs_with(r#""ab""#, r#"{"pattern": "^(?=a)\\w+$"}"#, DRAFT).unwrap().is_empty());
        let anchor = r##"{"$defs": {"A": {"$anchor": "foo", "type": "integer"}}, "$ref": "#foo"}"##;
        assert_eq!(errs_with(r#""x""#, anchor, DRAFT).unwrap(), vec![(String::new(), "type")]);
        assert_eq!(
            errs_with("1", r##"{"$ref": "#nope"}"##, DRAFT).unwrap_err().message,
            "unresolvable $ref \"#nope\": no such $anchor"
        );
        let dup = r#"{"$defs": {"A": {"$anchor": "a"}, "B": {"$anchor": "a"}}}"#;
        assert_eq!(errs_with("1", dup, DRAFT).unwrap_err().code, "schema.invalid");
        let uneval = r#"{"prefixItems": [{"type": "integer"}], "unevaluatedItems": false}"#;
        assert_eq!(errs_with("[1, 2]", uneval, DRAFT).unwrap(), vec![(String::new(), "unevaluatedItems")]);
        let contains = r#"{"contains": {"type": "string"}, "unevaluatedItems": {"type": "integer"}}"#;
        assert_eq!(errs_with(r#"["a", 1, null]"#, contains, DRAFT).unwrap(), vec![("/2".to_string(), "type")]);
        assert_eq!(errs_with("1", r##"{"$dynamicRef": "#x"}"##, DRAFT).unwrap_err().kind, ErrorKind::Schema);
    }

    /// RFC 6901 §6: a `$ref` fragment is percent-decoded before it is read as a
    /// JSON Pointer (JSON-Schema-Test-Suite `ref.json`, "escaped pointer ref"
    /// and "refs with quote"). Only under 2020-12: the default dialect keeps
    /// reading the fragment literally.
    #[cfg(feature = "ecma-regex")]
    #[test]
    fn draft_2020_12_percent_decodes_ref_fragments() {
        let schema = r##"{
            "$defs": {"percent%field": {"type": "integer"}, "foo\"bar": {"type": "integer"},
                      "a/b": {"type": "integer"}, "100%": {"type": "integer"}},
            "properties": {
                "p": {"$ref": "#/$defs/percent%25field"},
                "q": {"$ref": "#/$defs/foo%22bar"},
                "r": {"$ref": "#/$defs/a%7E1b"},
                "s": {"$ref": "#/$defs/100%"}
            }
        }"##;
        for key in ["p", "q", "r", "s"] {
            let bad = format!(r#"{{"{key}": "x"}}"#);
            assert_eq!(errs_with(&bad, schema, DRAFT).unwrap(), vec![(format!("/{key}"), "type")], "{key}");
            assert!(errs_with(&format!(r#"{{"{key}": 1}}"#), schema, DRAFT).unwrap().is_empty(), "{key}");
        }
        // Bytes that do not decode to UTF-8 do not resolve.
        let bytes = r##"{"$defs": {"x": {}}, "$ref": "#/$defs/%ff"}"##;
        assert_eq!(errs_with("1", bytes, DRAFT).unwrap_err().kind, ErrorKind::Schema);
        // An `$anchor`'s target pointer is already decoded: a `%` key is not decoded twice.
        let anchor =
            r##"{"$defs": {"a%41": {"$anchor": "x", "type": "integer"}, "aA": {"type": "string"}}, "$ref": "#x"}"##;
        assert_eq!(errs_with(r#""s""#, anchor, DRAFT).unwrap(), vec![(String::new(), "type")]);
        // The default dialect reads the fragment as written.
        let literal = r##"{"$defs": {"percent%field": {"type": "integer"}}, "$ref": "#/$defs/percent%25field"}"##;
        assert_eq!(errs_with("1", literal, Options::default()).unwrap_err().kind, ErrorKind::Schema);
        let raw = r##"{"$defs": {"percent%25field": {"type": "integer"}}, "$ref": "#/$defs/percent%25field"}"##;
        assert!(errs_with("1", raw, Options::default()).unwrap().is_empty());
    }

    #[cfg(feature = "ecma-regex")]
    #[test]
    fn pattern_limits() {
        let long = format!(r#"{{"pattern": "{}"}}"#, "a".repeat(MAX_PATTERN_LEN + 1));
        assert_eq!(errs_with("1", &long, DRAFT).unwrap_err().code, "schema.pattern_limit");
        let text = format!(r#""{}!""#, "a".repeat(30));
        let outcomes: Vec<_> = (0..3).map(|_| errs_with(&text, r#"{"pattern": "^(a+)+$"}"#, DRAFT)).collect();
        let first = outcomes[0].clone().unwrap_err();
        assert_eq!((first.kind, first.code), (ErrorKind::Schema, "schema.pattern_limit"));
        assert!(outcomes.iter().all(|o| o.as_ref().unwrap_err() == &first));
        // patternProperties keys are step-limited too.
        let props = r#"{"patternProperties": {"^(a+)+$": {}}}"#;
        let obj = format!(r#"{{"{}!": 1}}"#, "a".repeat(30));
        assert_eq!(errs_with(&obj, props, DRAFT).unwrap_err().code, "schema.pattern_limit");
    }

    // ---- `$ref` into subtrees the keyword walk skips (x-*, unknown keywords)

    #[test]
    fn ref_into_x_subtree_is_checked_and_compiled_in_the_default_dialect() {
        let ok = r##"{"x-defs": {"S": {"type": "string", "pattern": "^a"}}, "$ref": "#/x-defs/S"}"##;
        // Used to report a false pattern violation: the regex was never compiled.
        assert!(errs_with(r#""abc""#, ok, Options::default()).unwrap().is_empty());
        assert_eq!(errs_with(r#""xbc""#, ok, Options::default()).unwrap(), vec![(String::new(), "pattern")]);
        assert_eq!(errs_with("1", ok, Options::default()).unwrap(), vec![(String::new(), "type")]);

        // Unknown keyword inside the ref'd subtree: rejected, as anywhere else.
        let unknown = r##"{"x-defs": {"S": {"foo": 1}}, "$ref": "#/x-defs/S"}"##;
        let e = errs_with("1", unknown, Options::default()).unwrap_err();
        assert_eq!((e.kind, e.code), (ErrorKind::Schema, "schema.invalid"));
        assert_eq!(e.message, "unsupported schema keyword \"foo\" at '#/x-defs/S'");

        // Invalid regex inside it: reported at compile time.
        let bad = r##"{"x-defs": {"S": {"pattern": "("}}, "$ref": "#/x-defs/S"}"##;
        let e = errs_with("\"a\"", bad, Options::default()).unwrap_err();
        assert_eq!((e.kind, e.code), (ErrorKind::Schema, "schema.invalid"));
        assert!(e.message.contains("regular expression"), "{}", e.message);
        assert!(e.message.contains("'#/x-defs/S'"), "{}", e.message);
    }

    #[test]
    fn ref_into_unchecked_subtrees_follows_nested_refs() {
        // The ref'd subtree itself refs into another skipped subtree.
        let nested = r##"{"x-a": {"A": {"items": {"$ref": "#/x-b/B"}}}, "x-b": {"B": {"foo": 1}}, "$ref": "#/x-a/A"}"##;
        let e = errs_with("[1]", nested, Options::default()).unwrap_err();
        assert_eq!(e.message, "unsupported schema keyword \"foo\" at '#/x-b/B'");
        // A cycle through an x-* subtree terminates in the check pass; validating
        // it is the usual depth-limit error, not a hang.
        let cycle = r##"{"x-defs": {"A": {"$ref": "#/x-defs/B"}, "B": {"$ref": "#/x-defs/A"}}, "$ref": "#/x-defs/A"}"##;
        let e = errs_with("1", cycle, Options::default()).unwrap_err();
        assert_eq!(e.kind, ErrorKind::Schema);
        // A well-founded recursion through an x-* subtree is fine.
        let tree = r##"{"x-defs": {"N": {"type": "object", "properties": {"kids": {"type": "array",
            "items": {"$ref": "#/x-defs/N"}}, "name": {"type": "string", "pattern": "^n"}}}}, "$ref": "#/x-defs/N"}"##;
        assert!(errs_with(r#"{"name": "n1", "kids": [{"name": "n2"}]}"#, tree, Options::default()).unwrap().is_empty());
        assert_eq!(
            errs_with(r#"{"kids": [{"name": "x"}]}"#, tree, Options::default()).unwrap(),
            vec![("/kids/0/name".to_string(), "pattern")]
        );
    }

    #[cfg(feature = "ecma-regex")]
    #[test]
    fn ref_into_unchecked_subtrees_under_2020_12() {
        // The OpenAPI shape: schemas live under "components", an unknown keyword.
        let openapi = r##"{"components": {"S": {"type": "string", "pattern": "^a(?=b)"}}, "$ref": "#/components/S"}"##;
        assert!(errs_with(r#""abc""#, openapi, DRAFT).unwrap().is_empty());
        assert_eq!(errs_with(r#""acb""#, openapi, DRAFT).unwrap(), vec![(String::new(), "pattern")]);
        // Same dialect rules inside: unknown keywords stay annotations, patterns compile.
        let annotated = r##"{"components": {"S": {"foo": 1, "type": "integer"}}, "$ref": "#/components/S"}"##;
        assert_eq!(errs_with(r#""x""#, annotated, DRAFT).unwrap(), vec![(String::new(), "type")]);
        let bad = r##"{"components": {"S": {"pattern": "\\:"}}, "$ref": "#/components/S"}"##;
        let e = errs_with(r#""a""#, bad, DRAFT).unwrap_err();
        assert_eq!((e.kind, e.code), (ErrorKind::Schema, "schema.invalid"));
        // Limits apply to ref'd targets too.
        let long =
            format!(r##"{{"components": {{"S": {{"pattern": "{}"}}}}, "$ref": "#/components/S"}}"##, "a".repeat(1001));
        assert_eq!(errs_with("1", &long, DRAFT).unwrap_err().code, "schema.pattern_limit");
        // Nested $defs in an x-* subtree, reached through an anchor.
        let anchored =
            r##"{"$defs": {"A": {"$anchor": "t", "$ref": "#/x-s/S"}}, "x-s": {"S": {"pattern": "^q"}}, "$ref": "#t"}"##;
        assert_eq!(errs_with(r#""abc""#, anchored, DRAFT).unwrap(), vec![(String::new(), "pattern")]);
        // A cycle through an x-* subtree terminates.
        let cycle = r##"{"x-defs": {"A": {"$ref": "#/x-defs/B"}, "B": {"$ref": "#/x-defs/A"}}, "$ref": "#/x-defs/A"}"##;
        assert_eq!(errs_with("1", cycle, DRAFT).unwrap_err().kind, ErrorKind::Schema);
    }

    /// `$ref`s into positions that are not subschemas. The default dialect
    /// returns exactly what 2.0.0 did; 2020-12 checks every ref target.
    const NON_SUBSCHEMA_REFS: [(&str, &str); 5] = [
        (r##"{"$ref":"#/properties","properties":{"name":{"type":"string"}}}"##, "{}"),
        (r##"{"$ref":"#/$defs","$defs":{"A":{"type":"string"}}}"##, "{}"),
        (r##"{"$ref":"#/default","default":{"foo":1}}"##, "{}"),
        (r##"{"properties":{"a":{"$ref":"#/default"}},"default":5}"##, "{}"),
        (r##"{"$ref":"#/default","default":{"pattern":"^a"}}"##, "\"abc\""),
    ];

    #[test]
    fn ref_into_non_subschema_keeps_2_0_0_results_in_the_default_dialect() {
        for (schema, instance) in &NON_SUBSCHEMA_REFS[..4] {
            assert!(errs(instance, schema).is_empty(), "{schema}");
        }
        // 2.0.0 quirk: a pattern that was never compiled does not match.
        let (schema, instance) = NON_SUBSCHEMA_REFS[4];
        assert_eq!(
            errs(instance, schema),
            vec![(String::new(), "pattern", "string does not match the pattern \"^a\"".to_string())]
        );
        // `default` is not a walked schema object, so its x-* keys are not x roots.
        let deep = r##"{"$ref":"#/default/x-foo","default":{"x-foo":{"pattern":"^a"}}}"##;
        assert_eq!(errs("\"abc\"", deep).len(), 1);
        // The same pattern behind a walked object's x-* key is checked.
        let walked = r##"{"$ref":"#/x-foo","x-foo":{"pattern":"^a"}}"##;
        assert!(errs("\"abc\"", walked).is_empty());
    }

    #[cfg(feature = "ecma-regex")]
    #[test]
    fn ref_into_non_subschema_is_checked_under_2020_12() {
        for (schema, instance) in &NON_SUBSCHEMA_REFS[..3] {
            assert!(errs_with(instance, schema, DRAFT).unwrap().is_empty(), "{schema}");
        }
        let e = errs_with("{}", NON_SUBSCHEMA_REFS[3].0, DRAFT).unwrap_err();
        assert_eq!((e.kind, e.code), (ErrorKind::Schema, "schema.invalid"));
        assert_eq!(e.message, "schema at '#/default' must be an object or a boolean, got integer");
        // The target's pattern is compiled, so it matches.
        let (schema, instance) = NON_SUBSCHEMA_REFS[4];
        assert!(errs_with(instance, schema, DRAFT).unwrap().is_empty());
        let deep = r##"{"$ref":"#/default/x-foo","default":{"x-foo":{"pattern":"^a"}}}"##;
        assert!(errs_with("\"abc\"", deep, DRAFT).unwrap().is_empty());
    }
    #[test]
    fn a_pattern_that_was_not_compiled_is_an_error_not_no_match_under_2020_12() {
        let schema = Value::Object(Vec::new());
        let v = Validator {
            root: &schema,
            options: DRAFT,
            regexes: Cow::Owned(HashMap::new()),
            anchors: Cow::Owned(HashMap::new()),
            checked: HashSet::new(),
            pending: Vec::new(),
            x_roots: HashSet::new(),
            errors: Vec::new(),
        };
        let e = v.is_match("^a", "abc").unwrap_err();
        assert_eq!(e.kind, ErrorKind::Schema);
        assert!(e.message.contains("was not compiled"), "{}", e.message);
    }

    #[test]
    fn assert_formats_is_opt_in() {
        let on = Options { dialect: Dialect::Beacon, assert_formats: true };
        assert!(errs_with(r#""2026-13-01""#, r#"{"format": "date"}"#, Options::default()).unwrap().is_empty());
        assert_eq!(errs_with(r#""2026-13-01""#, r#"{"format": "date"}"#, on).unwrap(), vec![(String::new(), "format")]);
        assert!(errs_with("3", r#"{"format": "date"}"#, on).unwrap().is_empty());
        assert!(errs_with(r#""x""#, r#"{"format": "hostname-ish"}"#, on).unwrap().is_empty());
    }

    #[cfg(not(feature = "ecma-regex"))]
    #[test]
    fn draft_2020_12_needs_the_feature() {
        let e = errs_with("1", "{}", DRAFT).unwrap_err();
        assert_eq!((e.kind, e.code), (ErrorKind::InvalidArgument, "schema.invalid_dialect"));
    }
}
