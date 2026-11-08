"""Generate or check all application API bindings from the authored contract IR source."""

from __future__ import annotations

import argparse
import subprocess
import sys

from spiral_source import ROOT, verify_source


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--check", action="store_true")
    options = parser.parse_args()
    source = verify_source()
    tools = source / "tools" / "service-contracts"
    generated = ROOT / "contracts" / "generated"
    ir = generated / "o11y.ir.json"
    openapi = generated / "o11y.openapi.json"
    check = ["--check"] if options.check else []
    commands = [
        [
            "uv",
            "run",
            "--isolated",
            "--no-project",
            "--with",
            "PyYAML==6.0.3",
            "python",
            str(tools / "compiler.py"),
            str(ROOT / "contracts" / "o11y.yaml"),
            "--out",
            str(generated),
            *check,
        ],
        [
            sys.executable,
            str(tools / "rust.py"),
            "--ir",
            str(ir),
            "--objects",
            str(ROOT / "crates/o11y-api/src/objects.rs"),
            "--api",
            str(ROOT / "crates/o11y-api/src/service.rs"),
            "--axum",
            str(ROOT / "crates/o11y-api/src/server.rs"),
            "--client",
            str(ROOT / "crates/o11y-api/src/client.rs"),
            "--objects-import",
            "crate::objects",
            "--api-import",
            "crate::service",
            "--client-policy",
            "caller",
            *check,
        ],
        [
            "node",
            str(tools / "typescript/generate.mjs"),
            "--ir",
            str(ir),
            "--openapi",
            str(openapi),
            "--out",
            str(ROOT / "packages/api/src/generated"),
            *check,
        ],
    ]
    for command in commands:
        subprocess.run(command, cwd=ROOT, check=True)


if __name__ == "__main__":
    main()
