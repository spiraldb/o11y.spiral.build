"""Qualification guard tests; real Docker replay is a separate command."""

import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

import collector_qualification as qualification


class QualificationTests(unittest.TestCase):
    def test_unowned_resources_block_kill_and_send(self) -> None:
        with (
            patch.object(qualification, "owned_resources", side_effect=ValueError("unowned")),
            patch.object(qualification, "compose") as compose,
            patch.object(qualification, "send") as send,
            self.assertRaisesRegex(ValueError, "unowned"),
        ):
            qualification.qualify(Path("unused"))
        compose.assert_not_called()
        send.assert_not_called()

    def test_valid_typed_fixtures_and_mutated_payload_rejected(self) -> None:
        for signal in qualification.SIGNALS:
            payload = (qualification.ROOT / f"fixtures/otel/{signal}.pb").read_bytes()
            qualification.validate_payload(signal, payload)
            with self.subTest(signal=signal), self.assertRaises(AssertionError):
                qualification.validate_payload(signal, b"")

    def test_wrong_overflow_status_does_not_pass(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            state = Path(directory)
            (state / "target").mkdir()
            (state / "target/attempts").touch()
            with (
                patch.object(qualification, "owned_resources"),
                patch.object(qualification, "origin", return_value="unused"),
                patch.object(qualification, "healthy", return_value=True),
                patch.object(qualification, "send", side_effect=[200, 200, 200, 500]),
                patch.object(qualification, "compose") as compose,
                self.assertRaises(AssertionError),
            ):
                qualification.qualify(state)
            compose.assert_not_called()


if __name__ == "__main__":
    unittest.main()
