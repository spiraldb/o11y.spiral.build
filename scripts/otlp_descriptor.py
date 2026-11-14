"""Regenerate or check the OTLP FileDescriptorSet used by SPQL protobuf extraction.

The descriptor is compiled from the `.proto` files vendored by the locked `opentelemetry-proto`
crate, the same messages the writer encodes into `log_record_proto` and `span_proto`.
"""

from __future__ import annotations

import argparse
import json
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
OUTPUT = ROOT / "crates" / "o11y-storage" / "proto" / "otlp-signals.fds"
ENTRY = "opentelemetry/proto/logs/v1/logs.proto"


def proto_root() -> Path:
    metadata = json.loads(
        subprocess.check_output(
            ["cargo", "metadata", "--locked", "--format-version", "1"], cwd=ROOT, text=True
        )
    )
    manifests = {
        Path(package["manifest_path"]).parent
        for package in metadata["packages"]
        if package["name"] == "opentelemetry-proto"
    }
    if len(manifests) != 1:
        raise SystemExit(f"expected one locked opentelemetry-proto package, found {len(manifests)}")
    root = manifests.pop() / "src" / "proto" / "opentelemetry-proto"
    if not (root / ENTRY).is_file():
        raise SystemExit(f"{root / ENTRY} is missing from the locked crate")
    return root


def compile_descriptor(target: Path) -> None:
    subprocess.run(
        [
            "protoc",
            "-I",
            str(proto_root()),
            "--include_imports",
            f"--descriptor_set_out={target}",
            ENTRY,
            "opentelemetry/proto/trace/v1/trace.proto",
        ],
        check=True,
    )


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--check", action="store_true", help="Fail if the committed file differs")
    options = parser.parse_args()
    if not options.check:
        compile_descriptor(OUTPUT)
        return
    with tempfile.TemporaryDirectory() as scratch:
        fresh = Path(scratch) / "otlp-signals.fds"
        compile_descriptor(fresh)
        if fresh.read_bytes() != OUTPUT.read_bytes():
            sys.exit(f"{OUTPUT.relative_to(ROOT)} is stale; run python3 scripts/otlp_descriptor.py")


if __name__ == "__main__":
    main()
