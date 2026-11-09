"""Export only tracked pinned Spiral source into a new, explicit Linux build context."""

from __future__ import annotations

import argparse
import json
import shutil
import subprocess
import tarfile
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]


def prepare(source: Path, destination: Path) -> None:
    pin = json.loads((ROOT / "toolchains/spiral-source.json").read_text())["revision"]
    revision = subprocess.check_output(
        ["git", "-C", str(source), "rev-parse", "HEAD"], text=True
    ).strip()
    if revision != pin:
        raise ValueError("Spiral source revision differs from toolchains/spiral-source.json")
    if subprocess.check_output(
        ["git", "-C", str(source), "status", "--porcelain", "--untracked-files=no"], text=True
    ):
        raise ValueError("Spiral checkout has tracked changes")
    destination.mkdir(mode=0o700)  # Refuse existing destinations, including symlinks.
    try:
        with tempfile.TemporaryFile() as archive:
            subprocess.run(["git", "-C", str(source), "archive", pin], stdout=archive, check=True)
            archive.seek(0)
            with tarfile.open(fileobj=archive) as tree:
                tree.extractall(destination, filter="data")
        (destination / "o11y-source-revision").write_text(pin + "\n")
    except BaseException:
        shutil.rmtree(destination)
        raise


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("source", type=Path)
    parser.add_argument("destination", type=Path)
    args = parser.parse_args()
    prepare(args.source, args.destination)
