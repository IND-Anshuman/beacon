# Releasing beacon (maintainer handoff)

This is the checklist for cutting a release. **Claude never runs these steps**:
publishing to PyPI, npm and crates.io is a credentialed, irreversible action on
your accounts. You run the real publish.

One GitHub Release publishes **all three registries at the same version**.
`beacon-stream` (the slim engine) publishes first, because `llm-beacon` pins it
exactly:

| Registry | Package | Built by the `Release` workflow job |
| --- | --- | --- |
| PyPI | `beacon-stream` | `stream-wheels` (6 platforms, abi3, size-gated) + `stream-sdist` |
| npm | `beacon-stream` | `stream-npm-package` (wasm + wasm-opt, tested, size-gated, `npm pack`) |
| PyPI | `llm-beacon` | `wheels` (6 platforms, abi3) + `sdist` |
| npm | `llm-beacon` | `npm-package` (wasm + bindings, smoke-tested, `npm pack`) |
| crates.io | `beacon-core` | `crate-package` (`cargo publish --dry-run`) |

The `sbom` job also writes CycloneDX SBOMs (`cargo cyclonedx`), and
`attach-sbom` uploads them to the GitHub Release.

The workflow (`.github/workflows/release.yml`) runs **verify → build everything
→ publish**:

- **verify** runs `scripts/check_versions.py --tag <tag>`. It fails the release
  if any manifest, lockfile or changelog disagrees with the tag.
- **build**: nothing is published unless every artifact for every registry
  built and passed its checks.
- **publish**, in order: `beacon-stream` on PyPI and npm; then `llm-beacon`
  (PyPI waits for `beacon-stream` on PyPI, npm for `beacon-stream` on npm);
  then `beacon-core` on crates.io. Each publish job skips a version that is
  already live, so re-running a partly failed release is safe.

## 0. One-time setup (trusted publishing, no stored tokens)

All three registries use OIDC trusted publishing. For each one, the trusted
publisher is GitHub Actions, repository `IND-Anshuman/beacon`, workflow
`release.yml`, plus the environment named below.

| Registry | Where to configure | Environment |
| --- | --- | --- |
| PyPI | project `llm-beacon` → *Publishing* → *Add a trusted publisher* (likely done already: 0.1.0 and 0.3.0 went out this way) | `pypi` |
| PyPI | project `beacon-stream`: it does not exist yet, so add a *pending* publisher at *Your account* → *Publishing* before the first release | `pypi` |
| npm | package `llm-beacon` → *Settings* → *Trusted Publisher* → GitHub Actions | `npm` |
| npm | package `beacon-stream`: npm needs the package to exist before a trusted publisher can be attached, so publish a first version with a token (`NPM_TOKEN` on the `npm` environment), then configure *Trusted Publisher* | `npm` |
| crates.io | crate `beacon-core` → *Settings* → *Trusted Publishing* → *Add* | `crates-io` |

Then, in GitHub → *Settings* → *Environments*, make sure `pypi`, `npm` and
`crates-io` exist. Adding yourself as a required reviewer on each gives you a
final approval click before anything is uploaded.

If you'd rather use an npm token than trusted publishing, add it as the
`NPM_TOKEN` secret on the `npm` environment; the workflow falls back to it.
Likewise for crates.io: a `CARGO_REGISTRY_TOKEN` secret on the `crates-io`
environment (a crates.io API token with the `publish-update` scope) is used
when trusted publishing is not configured. Without either, the crates.io job
fails with "No Trusted Publishing config found for repository".

Every action in `.github/workflows/` is pinned to a full commit SHA with the
version in a trailing comment. Dependabot (`.github/dependabot.yml`) bumps
both weekly; when adding a step by hand, pin it the same way.

## 1. Cut a release

1. Choose the version. Set it in `Cargo.toml` (`[workspace.package] version`),
   `pyproject.toml` (`[project] version` and the `beacon-stream==X.Y.Z` pin),
   `crates/beacon-js/pkg/package.json` (`version` and the `beacon-stream`
   dependency), `crates/beacon-stream-python/pyproject.toml`,
   `crates/beacon-stream-js/pkg/package.json` and
   `crates/beacon-stream-js/Cargo.toml`.
2. Refresh the lockfiles:
   ```bash
   cargo check --workspace
   cargo check --manifest-path crates/beacon-js/Cargo.toml
   cargo check --manifest-path crates/beacon-stream-js/Cargo.toml
   ```
3. Rename the `[Unreleased]` section in `CHANGELOG.md` to `## [X.Y.Z] - YYYY-MM-DD`.
   Add a matching `## X.Y.Z · YYYY-MM-DD` section to
   `website/src/content/docs/reference/changelog.mdx`.
4. Run `python scripts/check_versions.py --tag vX.Y.Z` locally. Every line
   should say `ok`.
5. Commit, push, and wait for CI to go green on `main`.
6. Optional rehearsal: *Actions* → *Release* → *Run workflow* with **dry_run**
   ticked. It builds and verifies everything and publishes nothing.
7. Publish a GitHub Release with tag `vX.Y.Z`. The workflow does the rest.
8. Confirm:
   - `pip install llm-beacon==X.Y.Z` (also installs `beacon-stream==X.Y.Z`)
   - `npm view llm-beacon version` and `npm view beacon-stream version`
   - `cargo search beacon-core`

`crates/beacon-js/Cargo.toml` and `crates/beacon-wasm/Cargo.toml` are
`publish = false`, and their versions don't ship anywhere. The same goes for
`beacon-python` and `beacon-ffi` on crates.io.

## 2. Verifying locally first (optional)

Python wheel (GNU toolchain on this machine; see the windows-gnu-build note):

```bash
RUSTFLAGS="-L native=C:/Users/knigh/AppData/Local/Programs/Python/Python314/libs" \
  PYO3_USE_RAW_DYLIB=0 maturin build --release
```

Rust crate: `cargo publish -p beacon-core --dry-run --allow-dirty`.

npm package (needs `wasm-bindgen` 0.2.130; see below):

```bash
cd crates/beacon-js
WASM_BINDGEN=/path/to/wasm-bindgen node build.mjs
cd pkg && npm pack --dry-run      # expect llm-beacon-X.Y.Z.tgz, 10 files, ~517 kB
```

Cross-language gate (needs the wheel installed, the wasm package built and
`cargo build -p beacon-ffi`):

```bash
python tests/conformance/report.py --check   # python, javascript, c-abi all byte-identical
```

### wasm-bindgen on this machine

`wasm-bindgen` **cannot be compiled from source on the rustup GNU toolchain
here**. `cargo install wasm-bindgen-cli` fails building `windows-sys`
(`dlltool.exe` not found), the same gap behind the raw-dylib issue (see the
`windows-gnu-build` note). Use the **official prebuilt `wasm-bindgen` 0.2.130**
binary, which matches the `wasm-bindgen` crate pinned in
`crates/beacon-js/Cargo.toml`. Put it on `PATH` or pass it through
`WASM_BINDGEN`. If you bump the `wasm-bindgen` crate, bump the CLI to the
**same** version, including `wasm-bindgen-cli@<version>` in both `ci.yml` and
`release.yml`.

## 3. What CI enforces on every push

- `scripts/check_versions.py`: the version agrees across every manifest,
  lockfile, `beacon-stream` pin and changelog.
- `cargo deny check` (`deny.toml`): licences, advisories, yanked crates, sources.
- `cargo fmt --check` for the workspace **and** the excluded `beacon-js` /
  `beacon-wasm` crates, plus clippy (default and `--no-default-features`) and
  `cargo test` (this includes the `beacon-ffi` corpus conformance test).
- The full `pytest` on 3 OSes × Python 3.10–3.14 in strict snapshot mode, plus
  a `LANG=C` run.
- The `js` job:
  - builds the npm package and runs the Node smoke test;
  - runs `tests/test_conformance.py` (Python and JS against the golden corpus);
  - builds `beacon-ffi`;
  - runs `tests/conformance/report.py --check`, which fails unless
    **python, javascript and c-abi** are all byte-identical.

## 4. Not done by Claude (by design)

- No commits, branches or pull requests. You commit everything.
- No real publishes, and no changes to registry, environment or trusted-publisher
  settings.
