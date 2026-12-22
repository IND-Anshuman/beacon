"""scripts/check_versions.py: every recorded version agrees, including both beacon-stream packages and pins."""

from __future__ import annotations

import importlib.util
import re
import shutil
from pathlib import Path

REPO = Path(__file__).resolve().parent.parent
_spec = importlib.util.spec_from_file_location("check_versions", REPO / "scripts" / "check_versions.py")
assert _spec and _spec.loader
check_versions = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(check_versions)

FILES = [
    "Cargo.toml",
    "Cargo.lock",
    "pyproject.toml",
    "CHANGELOG.md",
    "crates/beacon-js/pkg/package.json",
    "crates/beacon-js/Cargo.lock",
    "crates/beacon-stream-js/pkg/package.json",
    "crates/beacon-stream-js/Cargo.lock",
    "crates/beacon-stream-python/pyproject.toml",
    "website/src/content/docs/reference/changelog.mdx",
]


def _copy_root(tmp_path: Path) -> Path:
    for rel in FILES:
        dest = tmp_path / rel
        dest.parent.mkdir(parents=True, exist_ok=True)
        shutil.copy(REPO / rel, dest)
    return tmp_path


def _edit(path: Path, old: str, new: str) -> None:
    text = path.read_text(encoding="utf-8")
    assert old in text
    path.write_text(text.replace(old, new, 1), encoding="utf-8")


def test_untouched_copy_passes(tmp_path, capsys):
    root = _copy_root(tmp_path)
    assert check_versions.main(["--root", str(root)]) == 0


def test_python_pin_mismatch_fails(tmp_path, capsys):
    root = _copy_root(tmp_path)
    pyproject = root / "pyproject.toml"
    text = pyproject.read_text(encoding="utf-8")
    start = text.index("beacon-stream==") + len("beacon-stream==")
    end = text.index('"', start)
    _edit(pyproject, f"beacon-stream=={text[start:end]}", "beacon-stream==2.0.9")
    assert check_versions.main(["--root", str(root)]) == 1
    out = capsys.readouterr().out
    assert "beacon-stream" in out and "2.0.9" in out and "BAD" in out


def test_npm_pin_mismatch_fails(tmp_path, capsys):
    root = _copy_root(tmp_path)
    package = root / "crates/beacon-js/pkg/package.json"
    text = package.read_text(encoding="utf-8")
    current = re.search(r'"beacon-stream":\s*"([^"]+)"', text).group(1)
    _edit(package, f'"beacon-stream": "{current}"', '"beacon-stream": "2.0.9"')
    assert check_versions.main(["--root", str(root)]) == 1
    assert "2.0.9" in capsys.readouterr().out


def test_slim_manifest_mismatch_fails(tmp_path, capsys):
    root = _copy_root(tmp_path)
    manifest = root / "crates/beacon-stream-python/pyproject.toml"
    text = manifest.read_text(encoding="utf-8")
    current = re.search(r'^version = "([^"]+)"', text, flags=re.MULTILINE).group(1)
    _edit(manifest, f'version = "{current}"', 'version = "2.0.9"')
    assert check_versions.main(["--root", str(root)]) == 1
    assert "beacon-stream-python/pyproject.toml" in capsys.readouterr().out
