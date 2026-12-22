//! beacon's tests for the vendored engine: a few ECMA-262 features JSON
//! Schema patterns rely on, and the deterministic step limit.
//!
//! beacon compiles every schema pattern with the `u` flag (as JSON Schema
//! validators built on JavaScript engines do), so `\p{...}` property escapes
//! work and the pattern is read as code points, not UTF-16 units.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use super::{Regex, StepLimitExceeded};

fn is_match(pattern: &str, text: &str) -> bool {
    Regex::with_flags(pattern, "u").unwrap().is_match_limited(text, u64::MAX).unwrap()
}

#[test]
fn lookahead() {
    assert!(is_match(r"^(?=a)\w+$", "ab"));
    assert!(!is_match(r"^(?=a)\w+$", "ba"));
    assert!(is_match(r"^(?!x)\d+$", "12"));
    assert!(!is_match(r"^(?!1)\d+$", "12"));
}

#[test]
fn lookbehind() {
    assert!(is_match(r"(?<=\$)\d+", "cost: $42"));
    assert!(!is_match(r"(?<=\$)\d+", "cost: 42"));
    assert!(is_match(r"(?<!-)\b\d+", "42"));
    assert!(!is_match(r"^.*(?<!-)\b\d+$", "-42"));
}

#[test]
fn backreference() {
    assert!(is_match(r"^(\w)\1$", "aa"));
    assert!(!is_match(r"^(\w)\1$", "ab"));
    assert!(is_match(r#"^(?<q>['"]).*\k<q>$"#, "'hi'"));
    assert!(!is_match(r#"^(?<q>['"]).*\k<q>$"#, "'hi\""));
}

#[test]
fn unicode_property_escapes_with_u_flag() {
    assert!(is_match(r"^\p{L}+$", "héllo"));
    assert!(is_match(r"^\p{Letter}+$", "日本語"));
    assert!(!is_match(r"^\p{L}+$", "h3llo"));
    assert!(is_match(r"^\P{L}$", "3"));
    // `.` is one code point under `u`, even outside the BMP.
    assert!(is_match(r"^.$", "🌍"));
    // ECMA `\d` and `\w` stay ASCII-only, unlike Rust regex.
    assert!(!is_match(r"^\d$", "٣"));
    assert!(!is_match(r"^\w$", "é"));
}

#[test]
fn ecma_syntax_errors() {
    assert!(Regex::with_flags("(", "u").is_err());
    assert!(Regex::with_flags(r"\p{NotAProperty}", "u").is_err());
}

/// The budget `validate_schema` gives one string.
const BUDGET: u64 = 10_000_000;

#[test]
fn step_limit_is_deterministic() {
    let re = Regex::with_flags("^(a+)+$", "u").unwrap();
    let text = format!("{}!", "a".repeat(30));
    let outcomes: Vec<_> = (0..3).map(|_| re.is_match_limited(&text, 1_000_000)).collect();
    assert_eq!(outcomes, vec![Err(StepLimitExceeded); 3]);
}

#[test]
fn step_limit_counts_work_exactly() {
    // A small input finishes under the budget with the right answer, and the
    // boundary is exact: some budget passes and one step less fails.
    let re = Regex::with_flags("^(a+)+$", "u").unwrap();
    let text = "aaaaaaaa!";
    assert_eq!(re.is_match_limited(text, 100_000), Ok(false));
    let needed = (0..100_000u64).find(|&n| re.is_match_limited(text, n).is_ok()).unwrap();
    assert!(needed > 0);
    assert_eq!(re.is_match_limited(text, needed), Ok(false));
    assert_eq!(re.is_match_limited(text, needed - 1), Err(StepLimitExceeded));
}

#[test]
fn step_limit_applies_inside_lookarounds() {
    // A negative lookahead that runs out of steps must not count as "did
    // not match" (which would make the whole pattern match).
    let re = Regex::with_flags("^(?!(a+)+$)", "u").unwrap();
    let text = format!("{}!", "a".repeat(30));
    assert_eq!(re.is_match_limited(&text, 1_000_000), Err(StepLimitExceeded));
    assert_eq!(re.is_match_limited("aaa!", 1_000_000), Ok(true));
}

#[test]
fn unanchored_search_shares_one_budget() {
    let re = Regex::with_flags("(a+)+b", "u").unwrap();
    let text = "a".repeat(40);
    assert_eq!(re.is_match_limited(&text, 1_000_000), Err(StepLimitExceeded));
    assert_eq!(re.is_match_limited("xxaab", 1_000_000), Ok(true));
}

/// Runs `pattern` on `text` three times and returns the (identical) outcome.
fn limited(pattern: &str, text: &str) -> Result<bool, StepLimitExceeded> {
    let re = Regex::with_flags(pattern, "u").unwrap();
    let first = re.is_match_limited(text, BUDGET);
    for _ in 0..2 {
        assert_eq!(re.is_match_limited(text, BUDGET), first, "{pattern}");
    }
    first
}

#[test]
fn forward_work_in_lookaheads_is_counted() {
    // Each start position runs a lookahead that scans the rest of the string
    // without ever backtracking: quadratic forward work, zero backtracks.
    let text = "a".repeat(80_000);
    let started = std::time::Instant::now();
    assert_eq!(limited(r"a(?=[^!]*$)b", &text), Err(StepLimitExceeded));
    // Cubic: a loop of lookaheads that each scan to the end.
    assert_eq!(limited(r"a(?=(?:a(?=[^!]*$))*$)b", &text), Err(StepLimitExceeded));
    // Debug builds are an order of magnitude slower; the 2 s bound is for release.
    let bound = if cfg!(debug_assertions) { 60.0 } else { 2.0 };
    assert!(started.elapsed().as_secs_f64() < bound, "took {:?}", started.elapsed());
}

#[test]
fn successful_lookarounds_are_counted_too() {
    // The lookahead succeeds at every position (then  fails); only forward
    // work is spent.
    let text = "a".repeat(80_000);
    assert_eq!(limited(r"a(?=[^!]*$)", &text), Ok(true));
    assert_eq!(limited(r"a(?=[^!]*$)b", &text), Err(StepLimitExceeded));
    // Lookbehind scans backwards.
    assert_eq!(limited(r"a(?<=^[^!]*)b", &text), Err(StepLimitExceeded));
}

#[test]
fn backreference_work_is_counted() {
    // A long captured group re-compared over and over.
    let text = "a".repeat(40_000);
    assert_eq!(limited(r"(a+)(?:\1)*b", &text), Err(StepLimitExceeded));
}

#[test]
fn honest_quadratic_searches_stay_under_the_budget() {
    assert_eq!(limited("a.*!", &"a".repeat(450)), Ok(false));
    assert_eq!(limited(r"\d+$", &format!("{}x", "1".repeat(501))), Ok(false));
    assert_eq!(limited("^(a+)+$", &format!("{}!", "a".repeat(30))), Err(StepLimitExceeded));
}