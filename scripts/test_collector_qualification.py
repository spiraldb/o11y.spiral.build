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
            request_id = f"{signal}-unique-request"
            payload = qualification.marked_payload(signal, request_id)
            self.assertEqual(qualification.validate_payload(signal, payload), request_id)
            mutated = qualification.decode(signal, payload)
            getattr(mutated, qualification.RESOURCE_FIELD[signal])[0].schema_url = "mutated"
            with self.subTest(signal=signal), self.assertRaises(AssertionError):
                qualification.validate_payload(signal, mutated.SerializeToString())
            with self.subTest(signal=signal), self.assertRaises(AssertionError):
                qualification.validate_payload(signal, b"")

    def test_duplicate_cannot_replace_missing_acknowledged_identity(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            state = Path(directory)
            (state / "target").mkdir()
            acknowledged: dict[str, dict[str, bytes]] = {
                signal: {
                    identity: qualification.marked_payload(signal, identity)
                    for identity in ("first", "second")
                }
                for signal in qualification.SIGNALS
            }
            for signal in qualification.SIGNALS:
                for index in range(2):
                    (state / f"target/{signal}-{index}.pb").write_bytes(
                        acknowledged[signal]["first"]
                    )
            received = qualification.received_payloads(state, acknowledged)
            # Every signal has the same delivery count as acknowledgement count.
            self.assertTrue(all(len(identities) == 2 for identities in received.values()))
            self.assertFalse(qualification.replay_complete(acknowledged, received))
            for signal in qualification.SIGNALS:
                (state / f"target/{signal}-second.pb").write_bytes(acknowledged[signal]["second"])
            self.assertTrue(
                qualification.replay_complete(
                    acknowledged, qualification.received_payloads(state, acknowledged)
                )
            )

    def test_unacknowledged_overflow_identity_cannot_substitute(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            state = Path(directory)
            (state / "target").mkdir()
            acknowledged = {signal: {} for signal in qualification.SIGNALS}
            (state / "target/logs-rejected.pb").write_bytes(
                qualification.marked_payload("logs", "rejected")
            )
            with self.assertRaisesRegex(AssertionError, "unacknowledged"):
                qualification.received_payloads(state, acknowledged)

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
