"""Exercise the qualification ledger against a local Git remote."""

import subprocess
import tempfile
import unittest
from pathlib import Path

QUALIFY = Path(__file__).with_name("qualify.sh").resolve()
QUALIFIED_REF = "refs/heads/o11y-qualified-develop"


class QualifyTest(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.remote = Path(tmp.name, "remote.git")
        self.checkout = Path(tmp.name, "checkout")
        self.checkout.mkdir()
        self.git("init", "--bare", str(self.remote))
        self.git("init", "--initial-branch=develop")
        self.git("config", "user.name", "Release Test")
        self.git("config", "user.email", "release-test@example.com")
        self.git("remote", "add", "origin", str(self.remote))
        self.first = self.commit("first")
        self.second = self.commit("second")
        self.third = self.commit("third")
        self.git("push", "origin", "develop")

    def git(self, *args, cwd=None):
        return subprocess.run(
            ["git", *args], cwd=cwd or self.checkout, check=True, capture_output=True, text=True
        ).stdout.strip()

    def commit(self, name):
        self.git("commit", "--allow-empty", "-m", name)
        return self.git("rev-parse", "HEAD")

    def qualify(self, sha, *, check=True):
        self.git("checkout", "--detach", sha)
        result = subprocess.run(
            ["bash", QUALIFY, sha],
            cwd=self.checkout,
            check=False,
            capture_output=True,
            text=True,
        )
        if check:
            self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        return result

    def qualified(self):
        return self.git("show", "-s", "--format=%B", QUALIFIED_REF, cwd=self.remote)

    def test_older_green_qualifies_while_tip_is_ahead_and_cannot_displace_newer_green(self):
        self.qualify(self.first)
        self.assertEqual(self.qualified(), self.first)
        self.qualify(self.third)
        self.qualify(self.second)
        self.assertEqual(self.qualified(), self.third)
        self.assertEqual(self.git("ls-tree", QUALIFIED_REF, cwd=self.remote), "")
        self.assertEqual(self.git("rev-list", "--count", QUALIFIED_REF, cwd=self.remote), "2")

    def test_retries_a_concurrent_ref_update(self):
        self.qualify(self.first)
        old = self.git("rev-parse", QUALIFIED_REF, cwd=self.remote)
        tree = self.git("rev-parse", f"{old}^{{tree}}", cwd=self.remote)
        competing_record = self.git(
            "-c",
            "user.name=Other Release Job",
            "-c",
            "user.email=other-release-job@example.com",
            "commit-tree",
            tree,
            "-p",
            old,
            "-m",
            self.second,
            cwd=self.remote,
        )
        hook = self.remote / "hooks" / "update"
        hook.write_text(
            f'#!/bin/sh\nif [ "$1" = "{QUALIFIED_REF}" ] && [ "$2" = "{old}" ]; then\n'
            f'  git update-ref "$1" "{competing_record}" "$2"\nfi\n'
        )
        hook.chmod(0o755)
        self.qualify(self.third)
        self.assertEqual(self.qualified(), self.third)
        self.assertEqual(
            self.git("rev-parse", f"{QUALIFIED_REF}^", cwd=self.remote), competing_record
        )

    def test_rejects_a_commit_outside_develop(self):
        self.qualify(self.first)
        self.git("checkout", "--detach", self.first)
        off_branch = self.commit("unmerged change")
        result = self.qualify(off_branch, check=False)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("outside develop history", result.stdout)
        self.assertEqual(self.qualified(), self.first)

    def test_rejects_a_source_commit_where_a_ledger_record_is_expected(self):
        self.git("push", "origin", f"{self.first}:{QUALIFIED_REF}")
        result = self.qualify(self.third, check=False)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("Invalid qualification record", result.stdout)
        self.assertEqual(self.git("rev-parse", QUALIFIED_REF, cwd=self.remote), self.first)
