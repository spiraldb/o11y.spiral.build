"""Verify image publication uses the successful push result without reading the tag."""

import os
import subprocess
import tempfile
import unittest
from pathlib import Path

PUBLISH = Path(__file__).with_name("publish-image.sh")
REPOSITORY = "us-east4-docker.pkg.dev/test-project/o11y/o11y-web"
SHA = "a" * 40
PUSHED = "sha256:" + "1" * 64
RETARGETED = "sha256:" + "2" * 64


class PublishImageTest(unittest.TestCase):
    def publish(self, push_output: str, push_status: int = 0) -> subprocess.CompletedProcess[str]:
        with tempfile.TemporaryDirectory() as tmp:
            docker = Path(tmp, "docker")
            docker.write_text(
                """#!/bin/sh
case "$*" in
    "tag o11y-web:$TEST_SHA $TEST_REPOSITORY:$TEST_SHA") ;;
    "push $TEST_REPOSITORY:$TEST_SHA")
        printf '%s\\n' "$TEST_PUSH_OUTPUT"
        exit "$TEST_PUSH_STATUS" ;;
    "buildx imagetools inspect "*) printf '%s\\n' "$TEST_RETARGETED" ;;
    *) exit 99 ;;
esac
""",
                encoding="utf-8",
            )
            docker.chmod(0o755)
            return subprocess.run(
                ["bash", PUBLISH, f"o11y-web:{SHA}", REPOSITORY, SHA],
                env={
                    **os.environ,
                    "PATH": f"{tmp}{os.pathsep}{os.environ['PATH']}",
                    "TEST_SHA": SHA,
                    "TEST_REPOSITORY": REPOSITORY,
                    "TEST_PUSH_OUTPUT": push_output,
                    "TEST_PUSH_STATUS": str(push_status),
                    "TEST_RETARGETED": RETARGETED,
                },
                check=False,
                capture_output=True,
                text=True,
            )

    def test_returns_pushed_digest_even_when_the_tag_is_retargeted(self):
        result = self.publish(f"8c5a: Layer already exists\n{SHA}: digest: {PUSHED} size: 123")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout, f"{REPOSITORY}@{PUSHED}\n")

    def test_rejects_missing_ambiguous_or_unsuccessful_push_receipt(self):
        receipt = f"{SHA}: digest: {PUSHED} size: 123"
        for output, status in (
            ("8c5a: Layer already exists", 0),
            (f"{'b' * 40}: digest: {PUSHED} size: 123", 0),
            (f"{receipt}\n{SHA}: digest: {RETARGETED} size: 123", 0),
            (receipt, 1),
        ):
            with self.subTest(output=output, status=status):
                result = self.publish(output, status)
                self.assertNotEqual(result.returncode, 0)
                self.assertEqual(result.stdout, "")
