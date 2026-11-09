"""Prepare/validate native mixed-qualification executables without credentials or cloud calls."""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import platform
import re
import stat
import subprocess
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
NAMES = ("o11y", "renew_collector_token", "qualify_mixed_runtime")
KIND = "o11y-native-qualification-artifacts"
MAX_BINARY_BYTES = 512 * 1024 * 1024
BUILD_COMMANDS = [
    [
        "cargo",
        "build",
        "--locked",
        "--message-format=json",
        "-p",
        "o11y",
        "--bin",
        "o11y",
        "--example",
        "qualify_mixed_runtime",
    ],
    [
        "cargo",
        "build",
        "--locked",
        "--message-format=json",
        "-p",
        "o11y-ingest",
        "--example",
        "renew_collector_token",
    ],
]


class ArtifactError(Exception):
    """Static diagnosis only; never include subprocess output or environment values."""


def digest(path: Path) -> str:
    value = hashlib.sha256()
    with path.open("rb") as file:
        for chunk in iter(lambda: file.read(1024 * 1024), b""):
            value.update(chunk)
    return value.hexdigest()


def run_text(root: Path, *args: str) -> str:
    try:
        result = subprocess.run(args, cwd=root, capture_output=True, timeout=30, check=True)
        return result.stdout.decode().strip()
    except (OSError, subprocess.SubprocessError, UnicodeError):
        raise ArtifactError("source/tool inspection failed") from None


def source_identity(root: Path) -> dict:
    """Bind provenance to actual clean checkouts, not manifest assertions alone."""
    commit = run_text(root, "git", "rev-parse", "HEAD")
    dirty = bool(run_text(root, "git", "status", "--porcelain", "--untracked-files=all"))
    pin_file = root / "toolchains/spiral-source.json"
    pin = json.loads(pin_file.read_text())
    sdk = root / ".upstream/spiraldb"
    sdk_commit = run_text(sdk, "git", "rev-parse", "HEAD")
    sdk_dirty = bool(run_text(sdk, "git", "status", "--porcelain", "--untracked-files=all"))
    if dirty or sdk_dirty or sdk_commit != pin["revision"]:
        raise ArtifactError("clean app and exact clean pinned Spiral source required")
    if not re.fullmatch(r"[0-9a-f]{40}", commit):
        raise ArtifactError("invalid source identity")
    return {
        "app_commit": commit,
        "app_dirty": dirty,
        "spiral_commit": sdk_commit,
        "spiral_dirty": sdk_dirty,
        "spiral_pin_sha256": digest(pin_file),
        "cargo_lock_sha256": digest(root / "Cargo.lock"),
        "rust_toolchain_sha256": digest(root / "rust-toolchain.toml"),
    }


def build(root: Path) -> tuple[dict[str, Path], dict]:
    """Ask Cargo to validate current artifacts; never select stale files by convention."""
    if any(os.environ.get(key) for key in ("CARGO_TARGET_DIR", "CARGO_BUILD_TARGET")):
        raise ArtifactError("native ordinary Cargo target required")
    if (root / "target").is_symlink():
        raise ArtifactError("ordinary Cargo target must not be a symlink")
    env = dict(os.environ, CARGO_UNSTABLE_BINDEPS="true")
    commands = BUILD_COMMANDS
    executables = {}
    for command in commands:
        # File-backed compiler output stays bounded in memory and is never printed or copied.
        with tempfile.TemporaryFile() as output, tempfile.TemporaryFile() as errors:
            try:
                subprocess.run(
                    command,
                    cwd=root,
                    env=env,
                    stdout=output,
                    stderr=errors,
                    timeout=900,
                    check=True,
                )
                output.seek(0)
                for line in output:
                    event = json.loads(line)
                    if event.get("reason") != "compiler-artifact" or not event.get("executable"):
                        continue
                    name = event["target"]["name"]
                    if name in NAMES:
                        path = Path(event["executable"]).resolve(strict=True)
                        expected = root / "target/debug"
                        if name != "o11y":
                            expected /= "examples"
                        expected /= name
                        if path != expected:
                            raise ArtifactError(
                                "Cargo executable differs from ordinary native target path"
                            )
                        executables[name] = path
            except (OSError, subprocess.SubprocessError, ValueError):
                raise ArtifactError("locked native artifact build failed") from None
    if set(executables) != set(NAMES):
        raise ArtifactError("Cargo did not report every required executable")
    compiler = run_text(root, "rustc", "-vV")
    host = next(
        (
            line.removeprefix("host: ")
            for line in compiler.splitlines()
            if line.startswith("host: ")
        ),
        None,
    )
    if not host:
        raise ArtifactError("rustc host unavailable")
    return executables, {
        "system": platform.system(),
        "machine": platform.machine(),
        "rustc_host": host,
        "rustc": compiler,
        "cargo": run_text(root, "cargo", "--version"),
        "profile": "debug",
        "commands": commands,
    }


def regular(path: Path, maximum: int, *, executable: bool = False) -> os.stat_result:
    info = path.lstat()
    if not stat.S_ISREG(info.st_mode) or not 0 < info.st_size <= maximum:
        raise ArtifactError("artifact file type/size invalid")
    if info.st_uid != os.getuid():
        raise ArtifactError("artifact ownership invalid")
    if executable and (not info.st_mode & stat.S_IXUSR or info.st_mode & 0o022):
        raise ArtifactError("artifact executable permissions invalid")
    return info


def binary_digest(path: Path) -> str:
    before = regular(path, MAX_BINARY_BYTES, executable=True)
    value = hashlib.sha256()
    fd = os.open(path, os.O_RDONLY | os.O_NOFOLLOW)
    try:
        opened = os.fstat(fd)
        if (opened.st_dev, opened.st_ino) != (before.st_dev, before.st_ino):
            raise ArtifactError("artifact changed before hashing")
        total = 0
        with os.fdopen(fd, "rb", closefd=False) as file:
            for chunk in iter(lambda: file.read(1024 * 1024), b""):
                total += len(chunk)
                if total > before.st_size:
                    raise ArtifactError("artifact changed during hashing")
                value.update(chunk)
        after = path.lstat()
        if (before.st_dev, before.st_ino, before.st_size, before.st_mtime_ns) != (
            after.st_dev,
            after.st_ino,
            after.st_size,
            after.st_mtime_ns,
        ):
            raise ArtifactError("artifact changed during hashing")
        return value.hexdigest()
    finally:
        os.close(fd)


def freeze(source: Path, directory: Path, name: str) -> dict:
    """Copy one observed inode atomically; reject concurrent replacement or mutation."""
    before = regular(source, MAX_BINARY_BYTES, executable=True)
    temporary = directory / ("." + name + ".tmp")
    fd = os.open(source, os.O_RDONLY | os.O_NOFOLLOW)
    try:
        opened = os.fstat(fd)
        if (opened.st_dev, opened.st_ino) != (before.st_dev, before.st_ino):
            raise ArtifactError("build artifact changed before copying")
        value = hashlib.sha256()
        with os.fdopen(fd, "rb", closefd=False) as reader, temporary.open("xb") as writer:
            total = 0
            for chunk in iter(lambda: reader.read(1024 * 1024), b""):
                total += len(chunk)
                if total > before.st_size:
                    raise ArtifactError("build artifact grew during copying")
                value.update(chunk)
                writer.write(chunk)
            writer.flush()
            os.fsync(writer.fileno())
        after = source.lstat()
        if (before.st_dev, before.st_ino, before.st_size, before.st_mtime_ns) != (
            after.st_dev,
            after.st_ino,
            after.st_size,
            after.st_mtime_ns,
        ) or os.fstat(fd).st_size != before.st_size:
            raise ArtifactError("build artifact changed during copying")
        temporary.chmod(0o555)
        temporary.replace(directory / name)
        return {"path": name, "size": before.st_size, "sha256": value.hexdigest()}
    finally:
        os.close(fd)
        temporary.unlink(missing_ok=True)


def prepare(root: Path, output: Path) -> Path:
    root = root.resolve(strict=True)
    # Resolve only the existing parent; the output leaf must be new, never a symlink/alias.
    output = output.parent.resolve(strict=True) / output.name
    sdk = (root / ".upstream/spiraldb").resolve(strict=True)
    if (
        output.is_relative_to(root)
        or output.is_relative_to(sdk)
        or output.exists()
        or output.is_symlink()
    ):
        raise ArtifactError("new output directory outside both source trees required")
    source = source_identity(root)
    executables, built = build(root)
    if source_identity(root) != source:
        raise ArtifactError("source changed during build")
    output.mkdir(mode=0o700)
    # An interrupted preparation deliberately leaves no valid manifest.
    artifacts = {name: freeze(executables[name], output, name) for name in NAMES}
    if source_identity(root) != source:
        raise ArtifactError("source changed during artifact freeze")
    manifest = {
        "version": 1,
        "kind": KIND,
        "source": source,
        "build": built,
        "artifacts": artifacts,
    }
    temporary = output / ".manifest.tmp"
    with temporary.open("x") as file:
        json.dump(manifest, file, indent=2)
        file.write("\n")
        file.flush()
        os.fsync(file.fileno())
    temporary.replace(output / "manifest.json")
    return output


def unique_object(pairs):
    value = {}
    for key, item in pairs:
        if key in value:
            raise ArtifactError("duplicate manifest field")
        value[key] = item
    return value


def validate(directory: Path, root: Path = ROOT) -> dict:
    """Reject invalid bundles before the runner can discover credentials or provision."""
    try:
        info = directory.lstat()
        if not stat.S_ISDIR(info.st_mode) or info.st_mode & 0o022 or info.st_uid != os.getuid():
            raise ArtifactError("artifact directory must be owned and non-writable by others")
        directory = directory.resolve(strict=True)
        path = directory / "manifest.json"
        regular(path, 65536)
        manifest = json.loads(path.read_text(), object_pairs_hook=unique_object)
        if not isinstance(manifest, dict) or set(manifest) != {
            "version",
            "kind",
            "source",
            "build",
            "artifacts",
        }:
            raise ArtifactError("invalid manifest schema")
        if (
            type(manifest["version"]) is not int
            or manifest["version"] != 1
            or manifest["kind"] != KIND
        ):
            raise ArtifactError("unsupported artifact manifest")
        declared_source = manifest["source"]
        if (
            not isinstance(declared_source, dict)
            or declared_source.get("app_dirty") is not False
            or declared_source.get("spiral_dirty") is not False
        ):
            raise ArtifactError("invalid source status")
        if declared_source != source_identity(root.resolve(strict=True)):
            raise ArtifactError("artifact source differs from actual clean checkout/pin/locks")
        built = manifest["build"]
        keys = {"system", "machine", "rustc_host", "rustc", "cargo", "profile", "commands"}
        if not isinstance(built, dict) or set(built) != keys or built["profile"] != "debug":
            raise ArtifactError("invalid build provenance")
        if built["system"] != platform.system() or built["machine"] != platform.machine():
            raise ArtifactError("native artifact platform mismatch")
        if (
            built["rustc"] != run_text(root, "rustc", "-vV")
            or built["cargo"] != run_text(root, "cargo", "--version")
            or f"host: {built['rustc_host']}" not in built["rustc"].splitlines()
        ):
            raise ArtifactError("artifact compiler/toolchain differs")
        if not all(
            isinstance(built[key], str) and 0 < len(built[key]) <= 8192
            for key in keys - {"commands"}
        ):
            raise ArtifactError("invalid build identity")
        if built["commands"] != BUILD_COMMANDS:
            raise ArtifactError("invalid build commands")
        if not isinstance(manifest["artifacts"], dict) or set(manifest["artifacts"]) != set(NAMES):
            raise ArtifactError("required artifact set differs")
        for name in NAMES:
            entry = manifest["artifacts"][name]
            if not isinstance(entry, dict) or set(entry) != {"path", "size", "sha256"}:
                raise ArtifactError("invalid artifact schema")
            if (
                entry["path"] != name
                or type(entry["size"]) is not int
                or not isinstance(entry["sha256"], str)
                or not re.fullmatch(r"[a-f0-9]{64}", entry["sha256"])
            ):
                raise ArtifactError("invalid artifact identity/path")
            info = regular(directory / name, MAX_BINARY_BYTES, executable=True)
            if info.st_size != entry["size"] or binary_digest(directory / name) != entry["sha256"]:
                raise ArtifactError("artifact hash/size mismatch")
        return manifest
    except (OSError, ValueError, KeyError, TypeError, RecursionError):
        raise ArtifactError("artifact bundle unavailable or malformed") from None


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("output", type=Path)
    parser.add_argument("--validate", action="store_true", help="Validate an existing bundle only")
    args = parser.parse_args()
    try:
        if args.validate:
            validate(args.output)
            print("Artifact manifest, source and executable integrity verified")  # noqa: T201
        else:
            output = prepare(ROOT, args.output)
            print(f"Prepared native artifacts: {output}")  # noqa: T201
    except (ArtifactError, OSError, ValueError, KeyError, TypeError):
        raise SystemExit(
            "Artifact preparation/validation failed; source, permissions or build invalid"
        ) from None


if __name__ == "__main__":
    main()
