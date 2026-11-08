"""Offline artifact policy tests; fake files isolate filesystem and Cargo selection."""

import json
import os
import platform
import subprocess
import tempfile
import unittest
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import patch

import prepare_mixed_artifacts as artifacts
import qualify_mixed_runtime as mixed


class ArtifactPolicy(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.base = Path(self.temp.name).resolve()
        self.root = self.base / "app"
        self.root.mkdir()
        sdk = self.root / ".upstream/spiraldb"
        sdk.mkdir(parents=True)
        (sdk / "source").write_text("pinned\n")
        self.commit(sdk)
        (self.root / "toolchains").mkdir()
        (self.root / "toolchains/spiral-source.json").write_text(
            json.dumps({"revision": self.git(sdk, "rev-parse", "HEAD")})
        )
        (self.root / ".gitignore").write_text("target/\n.upstream/\n")
        (self.root / "Cargo.lock").write_text("locked\n")
        (self.root / "rust-toolchain.toml").write_text('[toolchain]\nchannel="test"\n')
        self.commit(self.root)
        self.exe = {}
        for name in artifacts.NAMES:
            path = self.root / "target/debug"
            if name != "o11y":
                path /= "examples"
            path /= name
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_bytes(b"fixture-executable-" + name.encode())
            path.chmod(0o755)
            self.exe[name] = path
        self.built = {
            "system": platform.system(),
            "machine": platform.machine(),
            "profile": "debug",
            "rustc_host": "test-host",
            "rustc": "rustc test\nhost: test-host",
            "cargo": "cargo test",
            "commands": artifacts.BUILD_COMMANDS,
        }
        original = artifacts.run_text

        def inspect(root, *args):
            if args == ("rustc", "-vV"):
                return self.built["rustc"]
            if args == ("cargo", "--version"):
                return self.built["cargo"]
            return original(root, *args)

        self.tools = patch.object(artifacts, "run_text", side_effect=inspect)
        self.tools.start()
        self.addCleanup(self.tools.stop)

    def git(self, root, *args):
        return subprocess.check_output(
            ["git", "-C", str(root), *args], stderr=subprocess.DEVNULL, text=True
        ).strip()

    def commit(self, root):
        self.git(root, "init", "-q")
        self.git(root, "add", ".")
        self.git(
            root,
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.invalid",
            "commit",
            "-qm",
            "fixture",
        )

    def bundle(self):
        output = self.base / "frozen"
        with patch.object(artifacts, "build", return_value=(self.exe, self.built)):
            artifacts.prepare(self.root, output)
        return output

    def mutate(self, bundle, update):
        path = bundle / "manifest.json"
        value = json.loads(path.read_text())
        update(value)
        path.write_text(json.dumps(value))

    def test_atomic_freeze_is_independent_of_later_target_rebuild(self):
        bundle = self.bundle()
        manifest = artifacts.validate(bundle, self.root)
        self.exe["o11y"].write_bytes(b"later-build")
        self.assertEqual(artifacts.validate(bundle, self.root), manifest)
        self.assertNotEqual(
            artifacts.digest(self.exe["o11y"]), manifest["artifacts"]["o11y"]["sha256"]
        )
        self.assertEqual(list(bundle.glob("*.tmp")), [])

    def test_modified_or_missing_binary_is_rejected(self):
        bundle = self.bundle()
        path = bundle / "o11y"
        path.chmod(0o755)
        value = path.read_bytes()
        path.write_bytes(b"X" + value[1:])
        with self.assertRaises(artifacts.ArtifactError):
            artifacts.validate(bundle, self.root)
        path.unlink()
        with self.assertRaises(artifacts.ArtifactError):
            artifacts.validate(bundle, self.root)

    def test_symlink_binary_or_manifest_is_not_followed(self):
        bundle = self.bundle()
        path = bundle / "o11y"
        path.unlink()
        path.symlink_to(self.exe["o11y"])
        with self.assertRaises(artifacts.ArtifactError):
            artifacts.validate(bundle, self.root)
        path.unlink()
        path.write_bytes(self.exe["o11y"].read_bytes())
        path.chmod(0o555)
        manifest = bundle / "manifest.json"
        moved = self.base / "elsewhere.json"
        manifest.replace(moved)
        manifest.symlink_to(moved)
        with self.assertRaises(artifacts.ArtifactError):
            artifacts.validate(bundle, self.root)

    def test_manifest_schema_paths_and_false_source_assertions_rejected(self):
        bundle = self.bundle()
        original = (bundle / "manifest.json").read_text()
        mutations = [
            lambda v: v.update(version=True),
            lambda v: v.update(extra=True),
            lambda v: v["source"].update(app_commit="a" * 40),
            lambda v: v["source"].update(app_dirty=0),
            lambda v: v["source"].update(spiral_commit="a" * 40),
            lambda v: v["source"].update(cargo_lock_sha256="0" * 64),
            lambda v: v["artifacts"]["o11y"].update(path="../other"),
            lambda v: v["artifacts"]["o11y"].update(path="/absolute"),
            lambda v: v["artifacts"]["o11y"].update(size=True),
            lambda v: v["build"].update(machine="wrong"),
            lambda v: v["build"].update(rustc="wrong"),
            lambda v: v["build"].update(commands=[["untrusted"], ["command"]]),
        ]
        for update in mutations:
            with self.subTest(update=update):
                (bundle / "manifest.json").write_text(original)
                self.mutate(bundle, update)
                with self.assertRaises(artifacts.ArtifactError):
                    artifacts.validate(bundle, self.root)
        (bundle / "manifest.json").write_text('{"version":1,"version":1}')
        with self.assertRaises(artifacts.ArtifactError):
            artifacts.validate(bundle, self.root)

    def test_actual_dirty_source_and_sdk_or_missing_sdk_rejected(self):
        bundle = self.bundle()
        path = self.root / "Cargo.lock"
        path.write_text("dirty\n")
        with self.assertRaises(artifacts.ArtifactError):
            artifacts.validate(bundle, self.root)
        path.write_text("locked\n")
        sdk = self.root / ".upstream/spiraldb"
        (sdk / "source").write_text("dirty\n")
        with self.assertRaises(artifacts.ArtifactError):
            artifacts.validate(bundle, self.root)
        (sdk / "source").write_text("pinned\n")
        sdk.rename(sdk.with_name("missing"))
        with self.assertRaises(artifacts.ArtifactError):
            artifacts.validate(bundle, self.root)

    def test_source_change_during_build_never_emits_manifest(self):
        output = self.base / "failed"

        def changed(_root):
            (self.root / "Cargo.lock").write_text("changed\n")
            return self.exe, self.built

        with (
            patch.object(artifacts, "build", side_effect=changed),
            self.assertRaises(artifacts.ArtifactError),
        ):
            artifacts.prepare(self.root, output)
        self.assertFalse((output / "manifest.json").exists())

    def test_existing_source_or_symlink_output_never_overwritten(self):
        for output in [self.root / "new", self.exe["o11y"]]:
            with self.subTest(output=output), self.assertRaises(artifacts.ArtifactError):
                artifacts.prepare(self.root, output)
        alias = self.base / "alias"
        alias.symlink_to(self.root, target_is_directory=True)
        with self.assertRaises(artifacts.ArtifactError):
            artifacts.prepare(self.root, alias / "new")
        self.assertTrue(self.exe["o11y"].is_file())

    def test_replacement_during_copy_fails_without_finished_artifact(self):
        output = self.base / "output"
        output.mkdir()
        source = self.exe["o11y"]
        original = os.fstat
        replaced = False

        def replace(fd):
            nonlocal replaced
            if not replaced:
                replaced = True
                other = source.with_name("replacement")
                other.write_bytes(source.read_bytes())
                other.chmod(0o755)
                other.replace(source)
            return original(fd)

        with (
            patch.object(artifacts.os, "fstat", side_effect=replace),
            self.assertRaises(artifacts.ArtifactError),
        ):
            artifacts.freeze(source, output, "o11y")
        self.assertFalse((output / "o11y").exists())

    def test_invalid_manifest_never_discovers_credentials_or_provisions(self):
        args = SimpleNamespace(artifacts=self.base, qualifier=None, historical_935=False)
        with (
            patch.object(mixed.common, "fixture_module") as fixture,
            patch.object(mixed.tempfile, "mkdtemp") as temporary,
        ):
            with self.assertRaises(artifacts.ArtifactError):
                mixed.run(args)
            fixture.assert_not_called()
            temporary.assert_not_called()

    def test_build_requires_cargo_reported_executables_not_stale_conventional_paths(self):
        with patch.object(artifacts.subprocess, "run"), self.assertRaises(artifacts.ArtifactError):
            artifacts.build(self.root)

        def reported(command, **kwargs):
            for name, path in self.exe.items():
                kwargs["stdout"].write(
                    json.dumps(
                        {
                            "reason": "compiler-artifact",
                            "target": {"name": name},
                            "executable": str(path),
                        }
                    ).encode()
                    + b"\n"
                )

        with patch.object(artifacts.subprocess, "run", side_effect=reported):
            selected, _ = artifacts.build(self.root)
        self.assertEqual(selected, self.exe)
        self.exe["o11y"] = self.base / "outside"
        self.exe["o11y"].write_bytes(b"outside")
        with (
            patch.object(artifacts.subprocess, "run", side_effect=reported),
            self.assertRaises(artifacts.ArtifactError),
        ):
            artifacts.build(self.root)

    def test_cargo_config_cross_target_output_is_not_labelled_native(self):
        cross = self.root / "target/cross-triple/debug/o11y"
        cross.parent.mkdir(parents=True)
        cross.write_bytes(b"cross-target")

        def reported(command, **kwargs):
            kwargs["stdout"].write(
                json.dumps(
                    {
                        "reason": "compiler-artifact",
                        "target": {"name": "o11y"},
                        "executable": str(cross),
                    }
                ).encode()
                + b"\n"
            )

        with (
            patch.object(artifacts.subprocess, "run", side_effect=reported),
            self.assertRaises(artifacts.ArtifactError),
        ):
            artifacts.build(self.root)

    def test_target_override_is_rejected_without_building(self):
        with (
            patch.dict(os.environ, {"CARGO_TARGET_DIR": "never-created"}),
            patch.object(artifacts.subprocess, "run") as command,
        ):
            with self.assertRaises(artifacts.ArtifactError):
                artifacts.build(self.root)
            command.assert_not_called()

    def test_relative_bundle_executes_absolute_validated_path_without_path_search(self):
        bundle = self.bundle()
        args = SimpleNamespace(artifacts=Path("."), qualifier=None, historical_935=False)
        original_validate = artifacts.validate
        previous = Path.cwd()
        try:
            os.chdir(bundle)
            with patch.object(
                artifacts, "validate", side_effect=lambda path: original_validate(path, self.root)
            ):
                mixed.select_artifacts(args)
        finally:
            os.chdir(previous)
        self.assertEqual(args.artifacts, bundle)
        self.assertEqual(args.qualifier, bundle / "qualify_mixed_runtime")
        trap = self.base / "path-shadow"
        trap.mkdir()
        (trap / "o11y").write_text("not-the-validated-executable")
        log = self.base / "process-log"
        log.mkdir()
        with (
            patch.dict(os.environ, {"PATH": str(trap)}),
            patch.object(mixed.subprocess, "Popen") as spawn,
        ):
            spawn.return_value.pid = 123
            mixed.Processes(log).start("main", [str(args.artifacts / "o11y")], os.environ.copy())
            self.assertEqual(spawn.call_args.args[0][0], str(bundle / "o11y"))
            mixed.Processes(log).start("qualifier", [str(args.qualifier)], os.environ.copy())
            self.assertEqual(spawn.call_args.args[0][0], str(bundle / "qualify_mixed_runtime"))

    def test_historical_bare_qualifier_becomes_absolute_after_allowlist_check(self):
        bundle = self.bundle()
        args = SimpleNamespace(
            artifacts=Path("."), qualifier=Path("qualify_mixed_runtime"), historical_935=True
        )

        def expected(path):
            return (
                mixed.HISTORICAL_QUALIFIER_SHA256
                if path.name == "qualify_mixed_runtime"
                else mixed.HISTORICAL_BINARY_HASHES[path.name]
            )

        previous = Path.cwd()
        try:
            os.chdir(bundle)
            with patch.object(artifacts, "binary_digest", side_effect=expected):
                mixed.select_artifacts(args)
        finally:
            os.chdir(previous)
        self.assertEqual(args.artifacts, bundle)
        self.assertEqual(args.qualifier, bundle / "qualify_mixed_runtime")

    def test_historical_allowlist_matches_durable_evidence(self):
        evidence = json.loads((artifacts.ROOT / "docs/mixed-publication-evidence.json").read_text())
        baseline = next(v for v in evidence["runs"] if v["scenario"] == "frozen935_mixed")
        last = next(v for v in evidence["runs"] if v["scenario"] == "catalog_commit_response_loss")
        self.assertEqual(mixed.HISTORICAL_SOURCE, baseline["backend_source"])
        self.assertEqual(mixed.HISTORICAL_BINARY_HASHES, baseline["binary_hashes"])
        self.assertEqual(mixed.HISTORICAL_QUALIFIER_SHA256, last["qualifier_binary_sha256"])
        self.assertEqual(mixed.HISTORICAL_LIBRARY_SOURCE, last["backend_source"])
        self.assertEqual(mixed.HISTORICAL_QUALIFIER_CHECKPOINT, evidence["live_source_checkpoint"])


if __name__ == "__main__":
    unittest.main()
