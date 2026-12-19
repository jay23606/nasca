#!/usr/bin/env python3
"""Record the captured example files and their SHA-256 digests.

Every directory under docs/examples/ that contains a provenance.json is an
example. This script refreshes `files` from what is actually on disk, so a
regenerated or accidentally edited artifact is either recorded deliberately or
caught by `cargo test --test examples` (tests/examples.rs verifies the digests).

Usage:
    python3 scripts/examples/record-provenance.py
"""

from __future__ import annotations

import hashlib
import json
from pathlib import Path

EXAMPLES = Path(__file__).resolve().parents[2] / "docs" / "examples"
SKIP = {"README.md", "provenance.json"}


def digest(path: Path) -> str:
    return hashlib.sha256(path.read_bytes()).hexdigest()


def main() -> int:
    updated = 0
    for provenance in sorted(EXAMPLES.glob("*/provenance.json")):
        directory = provenance.parent
        data = json.loads(provenance.read_text())
        files = {
            path.relative_to(directory).as_posix(): digest(path)
            for path in sorted(directory.rglob("*"))
            if path.is_file() and path.relative_to(directory).as_posix() not in SKIP
        }
        data["files"] = files
        provenance.write_text(json.dumps(data, indent=2) + "\n")
        updated += 1
        print(f"{directory.name}: recorded {len(files)} files")
    return 0 if updated else 1


if __name__ == "__main__":
    raise SystemExit(main())
