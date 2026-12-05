"""Fail if the release version is not the same everywhere it is recorded.

beacon ships one version to three registries (PyPI ``llm-beacon``, npm
``llm-beacon``, crates.io ``beacon-core``). They must never drift apart again,
so CI runs this on every push, and the release workflow runs it with the tag:

    python scripts/check_versions.py              # manifests + lockfiles + changelogs agree
    python scripts/check_versions.py --tag v2.0.0 # ...and equal the release tag

Checked:

* ``Cargo.toml``                         ``[workspace.package] version`` (the source of truth)
* ``pyproject.toml``                     ``[project] version``
* ``crates/beacon-js/pkg/package.json``  ``version`` (the npm package)
* ``Cargo.lock``, ``crates/beacon-js/Cargo.lock``  the workspace crates' entries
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

ROOT = Path(__file__).resolve().parent.parent
SEMVER = r"\d+\.\d+\.\d+(?:-[0-9A-Za-z.-]+)?"

# crates whose version is inherited from [workspace.package] and recorded in lockfiles
WORKSPACE_CRATES = ("beacon-core", "beacon-ffi", "beacon-python")


def _toml(path: str) -> dict:
    return tomllib.loads((ROOT / path).read_text(encoding="utf-8"))


def _lock_versions(path: str, crates: tuple[str, ...]) -> dict[str, str]:
    packages = _toml(path).get("package", [])
    return {f"{path} [{p['name']}]": p["version"] for p in packages if p["name"] in crates}


def _first_heading(path: str, pattern: str) -> dict[str, str]:
    text = (ROOT / path).read_text(encoding="utf-8")
    match = re.search(pattern, text, flags=re.MULTILINE)
    return {f"{path} (newest release heading)": match.group(1) if match else "<none found>"}


def collect() -> tuple[str, dict[str, str]]:
    truth = _toml("Cargo.toml")["workspace"]["package"]["version"]
    found: dict[str, str] = {
        "pyproject.toml [project]": _toml("pyproject.toml")["project"]["version"],
        "crates/beacon-js/pkg/package.json": json.loads(
            (ROOT / "crates/beacon-js/pkg/package.json").read_text(encoding="utf-8")
        )["version"],
    }
    found |= _lock_versions("Cargo.lock", WORKSPACE_CRATES)
    found |= _lock_versions("crates/beacon-js/Cargo.lock", ("beacon-core",))
    found |= _first_heading("CHANGELOG.md", rf"^## \[({SEMVER})\]")
    found |= _first_heading("website/src/content/docs/reference/changelog.mdx", rf"^## ({SEMVER})\b")
    return truth, found


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description="Check that every recorded release version agrees.")
    parser.add_argument("--tag", help="release tag (e.g. v2.0.0) that must equal the version")
    args = parser.parse_args(argv)

    truth, found = collect()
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
