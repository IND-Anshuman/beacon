//! PII and secret detection / redaction.
//!
//! Every detector is a regular expression plus an optional validation step
//! (Luhn for card numbers, range rules for SSNs, digit counts for phone
//! numbers, a real parser for IPv6). Matches from all detectors are merged
//! deterministically:
//!
//! 1. sort by start offset, then longer match first, then detector priority
//!    (the order of [`BUILTIN_LABELS`], then custom patterns in the order
//!    given, then term lists in the order given);
//! 2. keep a match only if it does not overlap one already kept.

use std::net::Ipv6Addr;
use std::sync::LazyLock;

use aho_corasick::{AhoCorasick, AhoCorasickBuilder, MatchKind};
use regex::Regex;

use crate::error::BlockError;

/// Built-in detector labels, in priority order.
pub const BUILTIN_LABELS: [&str; 11] = [
    "private_key",
    "jwt",
    "bearer_token",
    "api_key",
    "aws_access_key",
    "email",
    "credit_card",
    "ssn",
    "phone",
    "ipv6",
    "ipv4",
];

/// Labels enabled by each policy.
pub fn policy_labels(policy: &str) -> Result<&'static [&'static str], BlockError> {
    const SECRETS: &[&str] = &["private_key", "jwt", "bearer_token", "api_key", "aws_access_key"];
    const PII: &[&str] = &["email", "credit_card", "ssn", "phone"];
    const DEFAULT: &[&str] =
        &["private_key", "jwt", "bearer_token", "api_key", "aws_access_key", "email", "credit_card", "ssn", "phone"];
    match policy {
        "default" => Ok(DEFAULT),
        "strict" => Ok(&BUILTIN_LABELS),
        "secrets" => Ok(SECRETS),
        "pii" => Ok(PII),
        "none" => Ok(&[]),
        _ => Err(BlockError::invalid_argument(
            "redact.invalid_policy",
            format!("policy must be 'default', 'strict', 'secrets', 'pii' or 'none', got '{policy}'"),
        )),
    }
}

#[derive(Clone, Copy)]
enum Check {
    None,
    Luhn,
    Ssn,
    Phone,
    Ipv6,
    WordBounded,
    EmailBounded,
}

struct Detector {
    label: &'static str,
    regex: Regex,
    /// Capture group holding the sensitive part (0 = whole match).
    group: usize,
    check: Check,
}

const BUILTIN_PATTERNS: [(&str, &str, usize, Check); 18] = [
    (
        "private_key",
        r"-----BEGIN (?:[A-Z0-9]+ )*PRIVATE KEY-----[\s\S]*?-----END (?:[A-Z0-9]+ )*PRIVATE KEY-----",
        0,
        Check::None,
    ),
    ("jwt", r"\beyJ[A-Za-z0-9_-]{8,}\.eyJ[A-Za-z0-9_-]{8,}\.[A-Za-z0-9_-]{8,}", 0, Check::None),
    ("bearer_token", r"(?i)\bbearer\s+([A-Za-z0-9._~+/-]{20,}=*)", 1, Check::None),
    ("api_key", r"\bsk-ant-[A-Za-z0-9_-]{20,}", 0, Check::None),
    ("api_key", r"\bsk-(?:proj-|svcacct-|admin-)?[A-Za-z0-9_-]{20,}", 0, Check::None),
    ("api_key", r"\bgh[pousr]_[A-Za-z0-9]{36,255}\b", 0, Check::None),
    ("api_key", r"\bgithub_pat_[A-Za-z0-9_]{22,255}\b", 0, Check::None),
    ("api_key", r"\bxox[abprs]-[A-Za-z0-9-]{10,}", 0, Check::None),
    ("api_key", r"\bAIza[0-9A-Za-z_-]{35}", 0, Check::None),
    ("api_key", r"\b[sr]k_(?:live|test)_[0-9A-Za-z]{16,}", 0, Check::None),
    ("api_key", r"\bhf_[A-Za-z0-9]{30,}", 0, Check::None),
    ("aws_access_key", r"\b(?:AKIA|ASIA)[0-9A-Z]{16}\b", 0, Check::None),
    ("email", r"(?i)[\p{L}\p{N}._%+-]+@[\p{L}\p{N}-]+(?:\.[\p{L}\p{N}-]+)*\.\p{L}{2,}\b", 0, Check::EmailBounded),
    ("credit_card", r"\b(?:[0-9][ -]?){12,18}[0-9]\b", 0, Check::Luhn),
    ("ssn", r"\b[0-9]{3}-[0-9]{2}-[0-9]{4}\b", 0, Check::Ssn),
    ("phone", r"\+[0-9]{1,3}(?:[ .-]?\(?[0-9]{1,4}\)?){2,6}", 0, Check::Phone),
    ("phone", r"(?:\([0-9]{3}\)[ .-]?|[0-9]{3}[ .-])[0-9]{3}[ .-][0-9]{4}\b", 0, Check::Phone),
    ("ipv6", r"(?i)[0-9a-f:]*:[0-9a-f:]*:[0-9a-f:]*", 0, Check::Ipv6),
];

const IPV4: &str =
    r"\b(?:(?:25[0-5]|2[0-4][0-9]|1[0-9][0-9]|[1-9]?[0-9])\.){3}(?:25[0-5]|2[0-4][0-9]|1[0-9][0-9]|[1-9]?[0-9])\b";

static BUILTINS: LazyLock<Result<Vec<Detector>, String>> = LazyLock::new(|| {
    let mut out = Vec::new();
    for (label, pattern, group, check) in BUILTIN_PATTERNS {
        let regex = Regex::new(pattern).map_err(|e| e.to_string())?;
        out.push(Detector { label, regex, group, check });
    }
    let regex = Regex::new(IPV4).map_err(|e| e.to_string())?;
    out.push(Detector { label: "ipv4", regex, group: 0, check: Check::None });
    Ok(out)
});

fn builtins() -> Result<&'static [Detector], BlockError> {
    match &*BUILTINS {
        Ok(v) => Ok(v),
        Err(e) => Err(BlockError::invalid_argument("redact.internal", format!("internal error: {e}"))),
    }
}

fn luhn(digits: &[u32]) -> bool {
    let mut sum = 0;
    for (i, d) in digits.iter().rev().enumerate() {
        let mut d = *d;
        if i % 2 == 1 {
            d *= 2;
            if d > 9 {
                d -= 9;
            }
        }
        sum += d;
    }
    sum % 10 == 0
}

fn digits_of(s: &str) -> Vec<u32> {
    s.chars().filter_map(|c| c.to_digit(10)).collect()
}

fn passes(check: Check, text: &str, start: usize, end: usize) -> bool {
    let m = &text[start..end];
    let before = text[..start].chars().next_back();
    let after = text[end..].chars().next();
    match check {
        Check::None => true,
        Check::Luhn => {
            let d = digits_of(m);
            (13..=19).contains(&d.len()) && luhn(&d)
        }
        Check::Ssn => {
            let d = digits_of(m);
            if d.len() != 9 {
                return false;
            }
            let area = d[0] * 100 + d[1] * 10 + d[2];
            let group = d[3] * 10 + d[4];
            let serial = d[5] * 1000 + d[6] * 100 + d[7] * 10 + d[8];
            area != 0 && area != 666 && area < 900 && group != 0 && serial != 0
        }
        Check::Phone => {
            let n = digits_of(m).len();
            let range = if m.starts_with('+') { 9..=15 } else { 10..=10 };
            range.contains(&n)
                && !before.is_some_and(|c| c.is_alphanumeric() || matches!(c, '+' | '-' | '.' | '/' | '_'))
                && !after.is_some_and(|c| c.is_alphanumeric() || matches!(c, '-' | '/' | '_'))
        }
        Check::Ipv6 => {
            let hex_digits = m.chars().filter(char::is_ascii_hexdigit).count();
            hex_digits >= 4
                && m.parse::<Ipv6Addr>().is_ok()
                && !before.is_some_and(|c| c.is_alphanumeric())
                && !after.is_some_and(|c| c.is_alphanumeric())
        }
        // The local part may not continue a longer word-ish token on the left.
        Check::EmailBounded => !before.is_some_and(|c| c.is_alphanumeric() || matches!(c, '.' | '_' | '%' | '+' | '-')),
        Check::WordBounded => {
            !before.is_some_and(|c| c.is_alphanumeric() || c == '_')
                && !after.is_some_and(|c| c.is_alphanumeric() || c == '_')
        }
    }
}

/// A detected span. Offsets are code points.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finding {
    pub label: String,
    pub start: usize,
    pub end: usize,
    pub text: String,
}

/// What to detect.
pub struct Spec<'a> {
    pub labels: Vec<&'a str>,
    /// `(label, regex)` pairs, compiled per call (no caching).
    pub custom: &'a [(String, String)],
    /// `(label, terms)` pairs matched as whole words, ASCII case-insensitive.
    pub terms: &'a [(String, Vec<String>)],
}

pub fn check_label(label: &str) -> Result<(), BlockError> {
    let mut chars = label.chars();
    let ok = matches!(chars.next(), Some('a'..='z')) && chars.all(|c| matches!(c, 'a'..='z' | '0'..='9' | '_'));
    if ok {
        Ok(())
    } else {
        Err(BlockError::invalid_argument("redact.invalid_label", format!("label {label:?} must match [a-z][a-z0-9_]*")))
    }
}

pub(crate) struct RawMatch {
    pub(crate) start: usize,
    pub(crate) end: usize,
    priority: usize,
    pub(crate) label: String,
}

enum Pattern {
    Builtin(&'static Detector),
    Custom(Regex),
    Terms(AhoCorasick),
}

/// One detector of a compiled spec, with its merge priority and label.
struct Scanner {
    priority: usize,
    label: String,
    pattern: Pattern,
}

/// A [`Spec`] with its custom patterns and term lists compiled once, so it can
/// be applied many times (the streaming redactor reuses it on every step).
pub(crate) struct CompiledSpec {
    scanners: Vec<Scanner>,
}

/// One candidate match of a scanner: the whole match (which decides where the
/// scanner resumes) and the sensitive span, if it is one.
struct Candidate {
    start: usize,
    end: usize,
    hit: Option<(usize, usize)>,
}

impl Scanner {
    /// The leftmost candidate starting at or after `at`.
    fn candidate_at(&self, text: &str, at: usize) -> Option<Candidate> {
        match &self.pattern {
            Pattern::Builtin(det) => {
                if det.group == 0 {
                    let m = det.regex.find_at(text, at)?;
                    let hit = (m.start() < m.end() && passes(det.check, text, m.start(), m.end()))
                        .then_some((m.start(), m.end()));
                    Some(Candidate { start: m.start(), end: m.end(), hit })
                } else {
                    let caps = det.regex.captures_at(text, at)?;
                    let whole = caps.get(0)?;
                    let hit = caps
                        .get(det.group)
                        .filter(|g| g.start() < g.end() && passes(det.check, text, g.start(), g.end()))
                        .map(|g| (g.start(), g.end()));
                    Some(Candidate { start: whole.start(), end: whole.end(), hit })
                }
            }
            Pattern::Custom(re) => {
                let m = re.find_at(text, at)?;
                let hit = (m.start() < m.end()).then_some((m.start(), m.end()));
                Some(Candidate { start: m.start(), end: m.end(), hit })
            }
            Pattern::Terms(ac) => {
                let m = ac.find(aho_corasick::Input::new(text).span(at..text.len()))?;
                let hit = passes(Check::WordBounded, text, m.start(), m.end()).then_some((m.start(), m.end()));
                Some(Candidate { start: m.start(), end: m.end(), hit })
            }
        }
    }

    fn raw(&self, start: usize, end: usize) -> RawMatch {
        RawMatch { start, end, priority: self.priority, label: self.label.clone() }
    }

    /// Every match in the whole text, exactly as the batch block finds them.
    fn find_all(&self, text: &str, raw: &mut Vec<RawMatch>) {
        match &self.pattern {
            Pattern::Builtin(det) => {
                for caps in det.regex.captures_iter(text) {
                    let Some(m) = caps.get(det.group) else { continue };
                    if m.start() < m.end() && passes(det.check, text, m.start(), m.end()) {
                        raw.push(self.raw(m.start(), m.end()));
                    }
                }
            }
            Pattern::Custom(re) => {
                for m in re.find_iter(text) {
                    if m.start() < m.end() {
                        raw.push(self.raw(m.start(), m.end()));
                    }
                }
            }
            Pattern::Terms(ac) => {
                for m in ac.find_iter(text) {
                    if passes(Check::WordBounded, text, m.start(), m.end()) {
                        raw.push(self.raw(m.start(), m.end()));
                    }
                }
            }
        }
    }
}

/// Sorts by start, longer first, then priority, and keeps each match that does
/// not overlap the last kept one (`last_end`).
fn merge(mut raw: Vec<RawMatch>, last_end: &mut usize, kept: &mut Vec<RawMatch>) {
    raw.sort_by(|a, b| a.start.cmp(&b.start).then(b.end.cmp(&a.end)).then(a.priority.cmp(&b.priority)));
    for m in raw {
        if m.start >= *last_end {
            *last_end = m.end;
            kept.push(m);
        }
    }
}

impl CompiledSpec {
    pub(crate) fn compile(spec: &Spec<'_>) -> Result<Self, BlockError> {
        let detectors = builtins()?;
        let mut scanners = Vec::new();
        for (priority, label) in BUILTIN_LABELS.iter().enumerate() {
            if !spec.labels.contains(label) {
                continue;
            }
            for det in detectors.iter().filter(|d| d.label == *label) {
                scanners.push(Scanner { priority, label: det.label.to_string(), pattern: Pattern::Builtin(det) });
            }
        }
        let mut priority = BUILTIN_LABELS.len();
        for (label, pattern) in spec.custom {
            check_label(label)?;
            let re = Regex::new(pattern).map_err(|_| {
                BlockError::invalid_argument(
                    "redact.invalid_pattern",
                    format!("invalid regular expression for label '{label}'"),
                )
            })?;
            scanners.push(Scanner { priority, label: label.clone(), pattern: Pattern::Custom(re) });
            priority += 1;
        }
        for (label, values) in spec.terms {
            check_label(label)?;
            let values: Vec<&String> = values.iter().filter(|t| !t.is_empty()).collect();
            if values.is_empty() {
                continue;
            }
            let ac: AhoCorasick = AhoCorasickBuilder::new()
                .match_kind(MatchKind::LeftmostLongest)
                .ascii_case_insensitive(true)
                .build(&values)
                .map_err(|_| {
                    BlockError::invalid_argument("redact.invalid_terms", format!("invalid terms for label '{label}'"))
                })?;
            scanners.push(Scanner { priority, label: label.clone(), pattern: Pattern::Terms(ac) });
            priority += 1;
        }
        Ok(CompiledSpec { scanners })
    }

    /// The longest candidate match (in code points) any detector finds in a
    /// single left-to-right scan of `text`: the streaming redactor is exact
    /// when this is at most `max_secret_len`.
    #[cfg(test)]
    pub(crate) fn longest_candidate(&self, text: &str) -> usize {
        let mut longest = 0;
        for scanner in &self.scanners {
            let (mut at, mut last_end) = (0, None);
            while at <= text.len() {
                let Some(c) = scanner.candidate_at(text, at) else { break };
                if c.start == c.end && Some(c.end) == last_end {
                    match text[at..].chars().next() {
                        Some(ch) => at += ch.len_utf8(),
                        None => break,
                    }
                    continue;
                }
                longest = longest.max(text[c.start..c.end].chars().count());
                at = c.end;
                last_end = Some(c.end);
            }
        }
        longest
    }

    /// All non-overlapping sensitive spans of `text`, in order (byte offsets).
    pub(crate) fn find_all(&self, text: &str) -> Vec<RawMatch> {
        let mut raw = Vec::new();
        for s in &self.scanners {
            s.find_all(text, &mut raw);
        }
        let (mut last_end, mut kept) = (0, Vec::new());
        merge(raw, &mut last_end, &mut kept);
        kept
    }
}

/// Where one scanner's global left-to-right scan has reached.
#[derive(Clone, Copy)]
struct ScanState {
    /// Every candidate starting before this has been seen.
    resume: usize,
    /// End of the last candidate (an empty match there is skipped, as the
    /// batch iterators do).
    last_end: Option<usize>,
}

/// [`CompiledSpec`] matching over a growing text, producing exactly the
/// batch matches of the final text, provided no candidate match is longer than
/// the stable margin the caller keeps unscanned (see [`Self::advance`]).
pub(crate) struct IncrementalFinder {
    spec: CompiledSpec,
    states: Vec<ScanState>,
    /// Sensitive spans found but not yet merged (some scanner may still find
    /// an earlier or overlapping one).
    pending: Vec<RawMatch>,
    /// Final, merged matches not yet consumed by the caller.
    pub(crate) kept: Vec<RawMatch>,
    last_kept_end: usize,
}

impl IncrementalFinder {
    pub(crate) fn new(spec: CompiledSpec) -> Self {
        let states = vec![ScanState { resume: 0, last_end: None }; spec.scanners.len()];
        IncrementalFinder { spec, states, pending: Vec::new(), kept: Vec::new(), last_kept_end: 0 }
    }

    /// Scans every detector forward over `text` and merges what is final.
    ///
    /// A candidate is final when it starts before byte `stable` (the caller
    /// keeps at least `max_secret_len` code points after it) and ends before
    /// the end of the text, or always when `last` (the text is complete).
    /// Afterwards [`Self::kept`] holds every final match starting before
    /// [`Self::frontier`] (at most `stable`; everything when `last`).
    pub(crate) fn advance(&mut self, text: &str, stable: usize, last: bool) {
        let len = text.len();
        let limit = if last { len } else { stable };
        for (scanner, state) in self.spec.scanners.iter().zip(self.states.iter_mut()) {
            let mut at = state.resume;
            loop {
                let Some(c) = (at <= len).then(|| scanner.candidate_at(text, at)).flatten() else {
                    at = at.max(limit);
                    break;
                };
                if c.start == c.end && Some(c.end) == state.last_end {
                    match text.get(at..).and_then(|r| r.chars().next()) {
                        Some(ch) => {
                            at += ch.len_utf8();
                            continue;
                        }
                        None => {
                            at = len;
                            break;
                        }
                    }
                }
                if !last && c.start >= limit {
                    at = at.max(limit);
                    break;
                }
                if !last && c.end >= len {
                    // It relies on the end of the text so far (a `` there, a
                    // greedy run cut short): more text may change it. Hold the
                    // scan here; the caller must not finalize past it.
                    break;
                }
                at = c.end;
                state.last_end = Some(c.end);
                if let Some((s, e)) = c.hit {
                    self.pending.push(scanner.raw(s, e));
                }
            }
            state.resume = at;
        }
        // Every scanner has seen all candidates starting before `frontier`.
        let frontier = if last { usize::MAX } else { self.states.iter().map(|s| s.resume).min().unwrap_or(limit) };
        let (ready, rest): (Vec<RawMatch>, Vec<RawMatch>) =
            std::mem::take(&mut self.pending).into_iter().partition(|m| m.start < frontier);
        self.pending = rest;
        merge(ready, &mut self.last_kept_end, &mut self.kept);
    }

    /// Every final match starting before this byte offset is in [`Self::kept`].
    pub(crate) fn frontier(&self) -> usize {
        self.states.iter().map(|s| s.resume).min().unwrap_or(usize::MAX)
    }

    /// The smallest byte offset any future step can look at.
    pub(crate) fn horizon(&self) -> usize {
        let resume = self.states.iter().map(|s| s.resume).min().unwrap_or(usize::MAX);
        let pending = self.pending.iter().map(|m| m.start).min().unwrap_or(usize::MAX);
        let kept = self.kept.first().map_or(usize::MAX, |m| m.start);
        resume.min(pending).min(kept)
    }

    /// Shifts every offset down by `by` bytes, after the caller dropped that
    /// much text from the front.
    pub(crate) fn shift(&mut self, by: usize) {
        for s in &mut self.states {
            s.resume -= by;
            s.last_end = s.last_end.and_then(|e| e.checked_sub(by));
        }
        for m in self.pending.iter_mut().chain(self.kept.iter_mut()) {
            m.start -= by;
            m.end -= by;
        }
        self.last_kept_end = self.last_kept_end.saturating_sub(by);
    }
}

/// Finds all non-overlapping sensitive spans, in order. Byte offsets.
fn find(text: &str, spec: &Spec<'_>) -> Result<Vec<RawMatch>, BlockError> {
    Ok(CompiledSpec::compile(spec)?.find_all(text))
}

/// Detects sensitive spans.
pub fn detect(text: &str, spec: &Spec<'_>) -> Result<Vec<Finding>, BlockError> {
    let matches = find(text, spec)?;
    let mut out = Vec::with_capacity(matches.len());
    // Convert byte offsets to code points incrementally.
    let mut last_byte = 0;
    let mut last_cp = 0;
    for m in matches {
        let start = last_cp + text[last_byte..m.start].chars().count();
        let end = start + text[m.start..m.end].chars().count();
        last_byte = m.end;
        last_cp = end;
        out.push(Finding { label: m.label, start, end, text: text[m.start..m.end].to_string() });
    }
    Ok(out)
}

/// Validates a replacement template: only `{label}` and `{hash}` placeholders
/// (and `{{`/`}}` escapes) are allowed.
pub fn check_replacement(replacement: &str) -> Result<(), BlockError> {
    let mut rest = replacement;
    while let Some(i) = rest.find(['{', '}']) {
        let tail = &rest[i..];
        let step = if tail.starts_with("{{") || tail.starts_with("}}") {
            2
        } else if tail.starts_with("{label}") {
            7
        } else if tail.starts_with("{hash}") {
            6
        } else {
            return Err(BlockError::invalid_argument(
                "redact.invalid_replacement",
                "replacement may only contain the placeholders '{label}' and '{hash}' \
                 (write '{{' or '}}' for literal braces)",
            ));
        };
        rest = &tail[step..];
    }
    Ok(())
}

pub(crate) fn render_replacement(replacement: &str, label: &str, matched: &str, out: &mut String) {
    let mut rest = replacement;
    while let Some(i) = rest.find(['{', '}']) {
        out.push_str(&rest[..i]);
        let tail = &rest[i..];
        if let Some(t) = tail.strip_prefix("{{") {
            out.push('{');
            rest = t;
        } else if let Some(t) = tail.strip_prefix("}}") {
            out.push('}');
            rest = t;
        } else if let Some(t) = tail.strip_prefix("{label}") {
            out.push_str(label);
            rest = t;
        } else if let Some(t) = tail.strip_prefix("{hash}") {
            out.push_str(&blake3::hash(matched.as_bytes()).to_hex()[..8]);
            rest = t;
        } else {
            out.push_str(&tail[..1]);
            rest = &tail[1..];
        }
    }
    out.push_str(rest);
}

/// Replaces every detected span with the rendered replacement.
pub fn redact(text: &str, spec: &Spec<'_>, replacement: &str) -> Result<String, BlockError> {
    check_replacement(replacement)?;
    let matches = find(text, spec)?;
    let mut out = String::with_capacity(text.len());
    let mut cursor = 0;
    for m in matches {
        out.push_str(&text[cursor..m.start]);
        render_replacement(replacement, &m.label, &text[m.start..m.end], &mut out);
        cursor = m.end;
    }
    out.push_str(&text[cursor..]);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn r(text: &str, policy: &str) -> String {
        let spec = Spec { labels: policy_labels(policy).unwrap().to_vec(), custom: &[], terms: &[] };
        redact(text, &spec, "[REDACTED:{label}]").unwrap()
    }

    #[test]
    fn basics() {
        assert_eq!(r("Email me at alice@example.com", "default"), "Email me at [REDACTED:email]");
        assert_eq!(r("Card: 4111-1111-1111-1111", "strict"), "Card: [REDACTED:credit_card]");
        assert_eq!(r("Card: 4111-1111-1111-1112", "strict"), "Card: 4111-1111-1111-1112");
        assert_eq!(r("SSN 123-45-6789.", "default"), "SSN [REDACTED:ssn].");
        assert_eq!(r("SSN 000-45-6789.", "default"), "SSN 000-45-6789.");
        assert_eq!(r("Call +1 (555) 123-4567 now", "default"), "Call [REDACTED:phone] now");
        assert_eq!(r("Tél +33 1 23 45 67 89.", "default"), "Tél [REDACTED:phone].");
        assert_eq!(r("zoë@exemple.fr", "default"), "[REDACTED:email]");
        assert_eq!(r("Date 2024-01-15", "default"), "Date 2024-01-15");
        assert_eq!(r("host 10.0.0.1", "default"), "host 10.0.0.1");
        assert_eq!(r("host 10.0.0.1", "strict"), "host [REDACTED:ipv4]");
        assert_eq!(r("at 12:30:45 or 2001:db8::1", "strict"), "at 12:30:45 or [REDACTED:ipv6]");
    }

    #[test]
    fn secrets() {
        let key = "sk-proj-abcdefghijklmnopqrstuvwxyz0123";
        assert_eq!(r(&format!("key={key}"), "secrets"), "key=[REDACTED:api_key]");
        assert_eq!(
            r("Authorization: Bearer abcdefghijklmnopqrstuvwxyz", "default"),
            "Authorization: Bearer [REDACTED:bearer_token]"
        );
        assert_eq!(r("AKIAIOSFODNN7EXAMPLE", "default"), "[REDACTED:aws_access_key]");
    }

    #[test]
    fn custom_terms_and_hash() {
        let custom = vec![("employee_id".to_string(), r"EMP-\d{6}".to_string())];
        let terms = vec![("project".to_string(), vec!["Falcon".to_string()])];
        let spec = Spec { labels: vec![], custom: &custom, terms: &terms };
        assert_eq!(
            redact("EMP-123456 on falcon, not Falconry", &spec, "<{label}>").unwrap(),
            "<employee_id> on <project>, not Falconry"
        );
        let a = redact("falcon", &spec, "{hash}").unwrap();
        assert_eq!(a.len(), 8);
        assert_eq!(a, redact("falcon", &spec, "{hash}").unwrap());
        assert!(check_replacement("{oops}").is_err());
    }

    #[test]
    fn detect_offsets_are_code_points() {
        let spec = Spec { labels: vec!["email"], custom: &[], terms: &[] };
        let f = detect("é a@b.co é c@d.io", &spec).unwrap();
        assert_eq!((f[0].start, f[0].end), (2, 8));
        assert_eq!((f[1].start, f[1].end), (11, 17));
    }
}
