# `ecma_regex`: vendored `regress`

This directory is a trimmed copy of the [`regress`](https://github.com/ridiculousfish/regress)
crate, an ECMA-262 (JavaScript) regular expression engine. beacon uses it for
`pattern` and `patternProperties` under `dialect="2020-12"`, with a
deterministic step limit added. It is a private module of `beacon-core`,
compiled only with the `ecma-regex` Cargo feature (part of `full`).

| | |
|---|---|
| Upstream crate | `regress` 0.12.0 (crates.io) |
| Upstream commit | `aae35dee1596cc9a9caaad2425b088081c09e5d5` |
| Licence | MIT OR Apache-2.0 (`LICENSE-MIT`, `LICENSE-APACHE` in this directory) |
| Author | ridiculousfish <corydoras@ridiculousfish.com> |

## Why vendored

`regress` has no limit on backtracking. A pattern such as `^(a+)+$` on
`"aaaa…!"` runs in exponential time, and beacon's determinism contract forbids
ending it with a timer. The budget has to live inside the executor, which is
private in the published crate.

## Modifications

Configuration resolved as if upstream's `std`, `prohibit-unsafe` and
`index-positions` features were on and `backend-pikevm`, `utf16`, `pattern` and
`alloc` were off. Matching semantics are unchanged except for the added step
limit.

1. **Paths.** `src/lib.rs` became `mod.rs`; every `crate::` path became
   `crate::ecma_regex::`. Upstream's crate-level docs (with `regress::`
   doctests) were replaced by a module doc; the remaining ```` ```rust ````
   doc examples in `api.rs` were changed to ```` ```text ```` so rustdoc does
   not run them.
2. **No `unsafe`.** Every unsafe fast path was deleted and its checked branch
   kept: `util.rs` (`rs_unreachable!`, `DebugCheckIndex`), `bytesearch.rs`
   (`ByteBitmap::unsafe_find_in_slice` removed; the byte loop is kept),
   `classicalbacktrack.rs` (`pop_backtrack` uses `Vec::pop`), `indexing.rs`
   (slicing via checked indexing), `unicode.rs` (`fold`, `uppercase`: checked
   `get`; upstream's `uppercase` had the cfg arms inverted) and `position.rs`.
   The pointer-based `RefPosition` (upstream's default without
   `index-positions`) is removed: it is unsafe by construction, so positions
   are always the index-based `IndexPosition`.
3. **Dropped code.** `pikevm.rs`; the UTF-16/UCS-2 inputs and their
   `CharProperties` and emit path; the `pattern` (nightly `Pattern` trait)
   module; `Regex::replace*`, `expand_replacement` and `escape`; the public
   `find*` APIs with `Matches`, `AsciiMatches`, `Groups`, `NamedGroups`,
   `Match` accessors, `exec::Matches` and the `backends::find*` helpers;
   `literal::Piece::into_nodes`; `no_std`/`alloc`/`hashbrown` imports. The
   integration tests under upstream's `tests/` are not copied.
   `ByteBitmap::bitnot` is kept for upstream's unit tests only
   (`#[cfg(test)]`).
4. **Step limit (beacon addition).** `MatchAttempter` counts work: one step
   per executed instruction in `try_at_pos` (so every resumption from the
   backtrack stack and every instruction inside a lookaround, successful or
   not), one per start position tried, one per character scanned by a
   single-character loop (`run_scm_loop_impl`, `compute_max_pos`), one per
   character of a backreference compared and one per capture group a
   lookaround saves. The count is shared by the whole search of one string (all
   start positions and every lookaround); `validate_schema` gives it 10,000,000
   steps.
   When the count exceeds the budget the search stops, a flag is set, and
   lookarounds that ran out of steps stop the outer search instead of reporting
   "no match". `BacktrackExecutor::set_max_steps` / `step_limit_hit` and
   `Regex::is_match_limited(text, max_steps) -> Result<bool, StepLimitExceeded>`
   expose it. Nothing reads a clock.
5. **Lints.** `mod.rs` allows exactly `clippy::manual_range_contains`
   (upstream's own allow), `clippy::unwrap_used`, `clippy::expect_used` and
   `clippy::panic` (upstream's invariant checks). `unsafe_code` stays
   forbidden. `Match` and `ir::Walk::unicode` carry `#[allow(dead_code)]`
   because beacon reads only whether a match exists.
6. **Formatting.** Upstream formatting is kept (`#[rustfmt::skip]` on the
   module in `lib.rs`), so the copy diffs cleanly against upstream.
7. **Tests.** `beacon_tests.rs` (new) covers lookahead, lookbehind,
   backreferences, `\p{…}` under the `u` flag and the step limit. Upstream's
   in-module unit tests are kept.

beacon compiles every pattern with the `u` flag, as JSON Schema validators
built on JavaScript engines do: `\p{L}` works, `.` matches one code point, and
`\d`/`\w` stay ASCII-only.

To review the copy against upstream:

```sh
git diff --no-index ~/.cargo/registry/src/index.crates.io-*/regress-0.12.0/src crates/beacon-core/src/ecma_regex
```
