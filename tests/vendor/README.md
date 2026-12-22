# Vendored test material

## JSON-Schema-Test-Suite

- Upstream: https://github.com/json-schema-org/JSON-Schema-Test-Suite
- Pinned commit: `2196a531f341776adcf2e32601621d6db5c03c15` (2025-10-29)
- Licence: MIT (see `JSON-Schema-Test-Suite/LICENSE`; also listed in `THIRD_PARTY_NOTICES`)
- Copied: `tests/draft2020-12/*.json` (top level only, not `optional/`) and `LICENSE`, byte for byte.
  `.gitattributes` marks `tests/vendor/**` as `-text` so git never rewrites line endings.

Why this commit: it is the last upstream state that still has the per-draft `tests/draft2020-12/`
directory. From 2026-11-03 upstream moved to one draft-agnostic `validation/tests/` tree whose tests
carry a `compatibility` field and whose schemas have no `$schema`. beacon's runner
(`tests/test_json_schema_suite.py`) feeds the 2020-12 files to `dialect="2020-12"`, which needs the
per-draft files.

To bump the pin: copy the new files over the old ones, update the commit above, rerun
`python -m pytest tests/test_json_schema_suite.py -q`, and update `tests/json_schema_suite_skip.txt`
(the runner fails when a skipped test starts passing or a skip entry no longer matches a test).
The published pass rate is in `docs/blocks_reference.md` and `website/src/content/docs/blocks/validate-schema.mdx`.
