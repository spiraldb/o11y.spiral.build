"""Prepare a local source link or clone at toolchains/spiral-source.json's revision."""

from __future__ import annotations

import argparse
import subprocess
import sys
from pathlib import Path

from spiral_source import PIN, SOURCE, verify_source


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    choices = parser.add_mutually_exclusive_group(required=True)
    choices.add_argument("--source", type=Path, help="Existing checkout; never modified")
    choices.add_argument("--clone", action="store_true", help="Clone the pinned source")
    choices.add_argument("--verify", action="store_true", help="Verify the prepared source")
    options = parser.parse_args()
    if options.verify:
        verify_source()
        return
    if options.source:
        source = verify_source(options.source.resolve())
        SOURCE.parent.mkdir(parents=True, exist_ok=True)
        if SOURCE.exists() or SOURCE.is_symlink():
            if SOURCE.resolve() != source:
                raise SystemExit(
                    ".upstream/spiraldb already names another checkout; leave it intact."
                )
        else:
            SOURCE.symlink_to(source, target_is_directory=True)
    elif SOURCE.exists() or SOURCE.is_symlink():
        verify_source()
    else:
        SOURCE.parent.mkdir(parents=True, exist_ok=True)
        subprocess.run(
            ["git", "clone", "--filter=blob:none", "--no-checkout", PIN["repository"], str(SOURCE)],
            check=True,
        )
        subprocess.run(
            ["git", "-C", str(SOURCE), "checkout", "--detach", PIN["revision"]], check=True
        )
        verify_source()
    sys.stdout.write(f"Spiral source prepared at {PIN['revision']}\n")


if __name__ == "__main__":
    main()
