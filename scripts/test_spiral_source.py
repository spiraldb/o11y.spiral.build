"""Check reproducibility guards against a real temporary Git checkout."""

from __future__ import annotations

import subprocess
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

from spiral_source import PIN, verify_source


class SourceVerificationTest(unittest.TestCase):
    def test_matching_head_does_not_allow_modified_generator_source(self) -> None:
        with tempfile.TemporaryDirectory(prefix="o11y-source-test-") as directory:
            source = Path(directory).resolve()

            def git(*arguments: str) -> str:
                return subprocess.check_output(
                    [
                        "git",
                        "-c",
                        "core.hooksPath=/dev/null",
                        "-c",
                        "commit.gpgsign=false",
                        "-c",
                        "user.name=Foundation test",
                        "-c",
                        "user.email=o11y@example.invalid",
                        "-C",
                        str(source),
                        *arguments,
                    ],
                    text=True,
                ).strip()

            git("init", "--quiet")
            generator = source / "generator.py"
            generator.write_text("original\n")
            git("add", "generator.py")
            git("commit", "--quiet", "-m", "Fixture source")
            revision = git("rev-parse", "HEAD")
            with patch.dict(PIN, {"revision": revision}):
                self.assertEqual(verify_source(source), source)
                generator.write_text("modified without a new commit\n")
                self.assertEqual(git("rev-parse", "HEAD"), revision)
                with self.assertRaisesRegex(SystemExit, "tracked changes"):
                    verify_source(source)


if __name__ == "__main__":
    unittest.main()
