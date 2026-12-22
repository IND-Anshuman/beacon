"""Build and install beacon-stream and llm-beacon from this checkout.

    python scripts/dev_install.py [--release]

Builds the slim ``beacon-stream`` wheel first and then ``llm-beacon`` with
maturin into ``dist/``, and pip-installs both with ``--force-reinstall
--no-deps``. Works on Windows (GNU toolchain: sets ``PYO3_USE_RAW_DYLIB=0`` and
points the linker at the interpreter's ``libs`` directory) and Linux.
"""

from __future__ import annotations

import argparse
import glob
import os
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
DIST = ROOT / "dist"
PACKAGES = (
    ("beacon-stream", ROOT / "crates" / "beacon-stream-python" / "Cargo.toml", "beacon_stream"),
    ("llm-beacon", ROOT / "Cargo.toml", "llm_beacon"),
)


def build_env() -> dict[str, str]:
    env = dict(os.environ)
    env["PYO3_USE_RAW_DYLIB"] = "0"
    if sys.platform == "win32":
        libs = os.path.join(sys.base_prefix, "libs")
        flag = f"-L native={libs}"
        existing = env.get("RUSTFLAGS", "")
        if flag not in existing:
            env["RUSTFLAGS"] = f"{existing} {flag}".strip()
    return env


def run(cmd: list[str], env: dict[str, str]) -> None:
    print("+", " ".join(cmd), flush=True)
    subprocess.run(cmd, check=True, cwd=ROOT, env=env)


def main(argv: list[str] | None = None) -> int:
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("--release", action="store_true", help="optimized build (what CI and the size gates use)")
    args = ap.parse_args(argv)

    env = build_env()
    DIST.mkdir(exist_ok=True)
    wheels: list[str] = []
    for name, manifest, stem in PACKAGES:
        before = set(glob.glob(str(DIST / f"{stem}-*.whl")))
        cmd = [sys.executable, "-m", "maturin", "build", "--out", str(DIST)]
        if manifest != ROOT / "Cargo.toml":
            # pyproject.toml of the crate drives the metadata and module name
            cmd += ["-m", str(manifest)]
        if args.release:
            cmd.append("--release")
        run(cmd, env)
        after = set(glob.glob(str(DIST / f"{stem}-*.whl")))
        fresh = sorted(after - before) or sorted(after, key=os.path.getmtime)[-1:]
        if not fresh:
            print(f"no wheel found for {name} in {DIST}", file=sys.stderr)
            return 1
        wheels.append(max(fresh, key=os.path.getmtime))
    run([sys.executable, "-m", "pip", "install", "--force-reinstall", "--no-deps", *wheels], env)
    print("installed:", *wheels, sep="\n  ")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
