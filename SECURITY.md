# Security policy

## Supported versions

| Version | Supported |
| ------- | --------- |
| 2.x     | Yes       |
| < 2.0   | No        |

Security fixes go into the latest 2.x release of every published package:
`llm-beacon` on PyPI, `llm-beacon` on npm and `beacon-core` on crates.io. The
C ABI (`beacon-ffi`) is built from source, so take fixes for it from the
matching release tag.

## Reporting a vulnerability

Please don't open a public issue for a security problem.

Report it privately through GitHub instead: open the **Security** tab of this
repository and choose **Report a vulnerability**. Include what you found, the
version and language binding you used, and the smallest input that shows the
problem.

I aim to acknowledge a report within 7 days and to agree a fix and disclosure
date with you after that. Once a fix is released I'll publish a GitHub
security advisory and credit you, unless you'd rather stay anonymous.

## Scope

beacon's job is to read untrusted text: model output, tool-call arguments,
retrieved documents. Treat any input that misbehaves as a potential report.

In scope:

- **Crashes on hostile input.** A panic, abort or segfault in the Rust core,
  the C ABI or a binding, from any input string or chunk sequence.
- **Denial of service.** Input that makes a block take super-linear time or
  memory, for example deeply nested JSON, pathological tool-call syntax, or a
  stream that makes the streaming engines re-scan their buffer.
- **Memory safety at the C ABI** (`beacon-ffi`): out-of-bounds reads or
  writes, use-after-free or double-free when the documented contract in
  `beacon.h` is followed.
- **Redaction misses for supported detectors.** A value of a supported kind
  (email, phone, SSN, card number, API key, JWT, private key, IP address) that
  should match and doesn't, or a chunking that makes streaming redaction
  disagree with whole-text redaction.
- **Template escaping bypasses.** A value passed to `template()` that escapes
  its surrounding tag without the `!raw` opt-out.
- **The release pipeline.** Anything that could let someone other than the
  maintainer publish a package, or alter one in the release workflow
  (`.github/workflows/release.yml`).

Out of scope (documented limitations, not vulnerabilities):

- Redaction of person names, postal addresses, dates of birth and other
  free-form PII. The detectors match recognisable shapes only; see the
  [redaction docs](https://www.anshumanbuilds.dev/beacon/blocks/redact/).
- Prompt injections that `detect_injection` doesn't flag. It is a heuristic
  signal, not a security boundary.
- Strict parsing that rejects input another parser would accept. Rejecting
  malformed output is the intended behaviour.

## Verifying releases

Every release is built and published by `.github/workflows/release.yml` using
OIDC trusted publishing, with no long-lived registry tokens. Every action in
the workflows is pinned to a commit SHA.

- **PyPI**: each file carries a PEP 740 attestation (Sigstore), shown on the
  file's page on pypi.org and tied to this repository and workflow.
- **npm**: the package carries SLSA provenance. `npm audit signatures` in a
  project that depends on `llm-beacon` verifies it.
- **crates.io**: the crate is published through trusted publishing from the
  same workflow.

The repository is also scored weekly by
[OpenSSF Scorecard](https://securityscorecards.dev/viewer/?uri=github.com/IND-Anshuman/beacon).
