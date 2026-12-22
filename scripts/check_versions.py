"""Fail if the release version is not the same everywhere it is recorded.

beacon ships one version to three registries (PyPI and npm ``llm-beacon`` and
``beacon-stream``, crates.io ``beacon-core``). They must never drift apart again,
so CI runs this on every push, and the release workflow runs it with the tag:

    python scripts/check_versions.py              # manifests + lockfiles + changelogs agree
    python scripts/check_versions.py --tag v2.0.0 # ...and equal the release tag

Checked:

* ``Cargo.toml``                         ``[workspace.package] version`` (the source of truth)
* ``pyproject.toml``                     ``[project] version`` and the exact ``beacon-stream==`` pin
* ``crates/beacon-js/pkg/package.json``  ``version`` (the npm package) and the exact ``beacon-stream`` pin
* ``crates/beacon-stream-python/pyproject.toml``, ``crates/beacon-stream-js/pkg/package.json``  the slim packages
* ``Cargo.lock``, ``crates/beacon-js/Cargo.lock``, ``crates/beacon-stream-js/Cargo.lock``  the workspace crates' entries
* ``CHANGELOG.md``                       the newest ``## [X.Y.Z]`` heading
* ``website/.../reference/changelog.mdx`` the newest ``## X.Y.Z`` heading

An ``[Unreleased]`` section above the newest versioned heading is fine.
Standard library only; Python 3.11+ (``tomllib``).
"""

from __future__ import annotations

import argparse
import json
import re
import sys
from pathlib import Path

import tomllib

ROOT = Path(__file__).resolve().parent.parent  # default; `--root` overrides (used by tests)
SEMVER = r"\d+\.\d+\.\d+(?:-[0-9A-Za-z.-]+)?"

# crates whose version is inherited from [workspace.package] and recorded in lockfiles
WORKSPACE_CRATES = ("beacon-core", "beacon-ffi", "beacon-python", "beacon-stream-python", "beacon-pyconv")


def _toml(root: Path, path: str) -> dict:
    return tomllib.loads((root / path).read_text(encoding="utf-8"))


def _json(root: Path, path: str) -> dict:
    return json.loads((root / path).read_text(encoding="utf-8"))


def _lock_versions(root: Path, path: str, crates: tuple[str, ...]) -> dict[str, str]:
    packages = _toml(root, path).get("package", [])
    return {f"{path} [{p['name']}]": p["version"] for p in packages if p["name"] in crates}


def _first_heading(root: Path, path: str, pattern: str) -> dict[str, str]:
    text = (root / path).read_text(encoding="utf-8")
    match = re.search(pattern, text, flags=re.MULTILINE)
    return {f"{path} (newest release heading)": match.group(1) if match else "<none found>"}


def collect(root: Path = ROOT) -> tuple[str, dict[str, str]]:
    truth = _toml(root, "Cargo.toml")["workspace"]["package"]["version"]
    pyproject = _toml(root, "pyproject.toml")
    pins = [d for d in pyproject["project"].get("dependencies", []) if re.match(r"beacon-stream\s*==", d)]
    py_pin = re.sub(r"^beacon-stream\s*==\s*", "", pins[0]) if pins else "<none found>"
    npm_deps = _json(root, "crates/beacon-js/pkg/package.json").get("dependencies", {})
    found: dict[str, str] = {
        "pyproject.toml [project]": pyproject["project"]["version"],
        "pyproject.toml beacon-stream== pin": py_pin,
        "crates/beacon-js/pkg/package.json": _json(root, "crates/beacon-js/pkg/package.json")["version"],
        "crates/beacon-js/pkg/package.json beacon-stream pin": npm_deps.get("beacon-stream", "<none found>"),
        "crates/beacon-stream-python/pyproject.toml [project]": _toml(
            root, "crates/beacon-stream-python/pyproject.toml"
        )["project"]["version"],
        "crates/beacon-stream-js/pkg/package.json": _json(root, "crates/beacon-stream-js/pkg/package.json")[
            "version"
        ],
    }
    found |= _lock_versions(root, "Cargo.lock", WORKSPACE_CRATES)
    found |= _lock_versions(root, "crates/beacon-js/Cargo.lock", ("beacon-core",))
    found |= _lock_versions(root, "crates/beacon-stream-js/Cargo.lock", ("beacon-core", "beacon-stream-js"))
    found |= _first_heading(root, "CHANGELOG.md", rf"^## \[({SEMVER})\]")
    found |= _first_heading(root, "website/src/content/docs/reference/changelog.mdx", rf"^## ({SEMVER})\b")
    return truth, found


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description="Check that every recorded release version agrees.")
    parser.add_argument("--tag", help="release tag (e.g. v2.0.0) that must equal the version")
    parser.add_argument("--root", type=Path, default=ROOT, help="repository root to check (default: this repo)")
    args = parser.parse_args(argv)

    truth, found = collect(args.root)
    expected = {"Cargo.toml [workspace.package]": truth, **found}
    if args.tag is not None:
        expected["release tag"] = args.tag.removeprefix("refs/tags/").removeprefix("v")

    width = max(map(len, expected))
    mismatches = 0
    for where, version in expected.items():
        ok = version == truth
        mismatches += not ok
        print(f"{'ok ' if ok else 'BAD'}  {where:<{width}}  {version}")

    if mismatches:
        print(
            f"\n{mismatches} location(s) disagree with Cargo.toml ({truth}). Set the same version in "
            "every manifest, run `cargo check --workspace` and `cargo check --manifest-path "
            "crates/beacon-js/Cargo.toml` to refresh the lockfiles, and add matching changelog headings.",
            file=sys.stderr,
        )
        return 1
    print(f"\nall {len(expected)} locations agree on {truth}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
