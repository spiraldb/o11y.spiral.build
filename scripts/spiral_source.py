"""Resolve the pinned, explicitly prepared Spiral development source."""

from __future__ import annotations

import json
import subprocess
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
SOURCE = ROOT / ".upstream" / "spiraldb"
PIN = json.loads((ROOT / "toolchains" / "spiral-source.json").read_text())


def verify_source(source: Path = SOURCE) -> Path:
    """Require the expected source revision without changing the supplied checkout."""
    if not source.is_dir():
        raise SystemExit(
            "Prepare Spiral source first: python3 scripts/setup-spiral.py "
            "--source /path/to/spiraldb (or --clone)."
        )
    revision = subprocess.check_output(
        ["git", "-C", str(source), "rev-parse", "HEAD"], text=True
    ).strip()
    if revision != PIN["revision"]:
        raise SystemExit(
            f"Spiral source revision {revision} differs from the pin {PIN['revision']}. "
            "Use a checkout at the pinned revision, or update the pin and validate the change."
        )
    changes = subprocess.check_output(
        ["git", "-C", str(source), "status", "--porcelain", "--untracked-files=no"], text=True
    )
    if changes:
        raise SystemExit(
            "Spiral source has tracked changes. Use a clean checkout at the pinned revision; "
            "a matching HEAD alone does not make the build reproducible."
        )
    return source.resolve()
