"""Credential-free tests for the controlled response fault and bounded child ownership."""

import http.client
import json
import os
import sys
import tempfile
import threading
import unittest
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from types import SimpleNamespace

import qualify_mixed_runtime as mixed


class MixedPolicy(unittest.TestCase):
    def test_response_failure_only_after_matching_upstream_success_and_only_once(self):
        requests = []

        class Upstream(BaseHTTPRequestHandler):
            def log_message(self, format: str, *_args):
                pass

            def do_POST(self):
                requests.append(self.rfile.read(int(self.headers["Content-Length"])))
                self.send_response(503 if requests[-1] == b"marked-fail" else 200)
                self.send_header("Content-Length", "0")
                self.end_headers()

        with tempfile.TemporaryDirectory() as directory:
            upstream = ThreadingHTTPServer(("127.0.0.1", 0), Upstream)
            fault = mixed.ResponseFault(
                upstream.server_port, "owned", "marked", Path(directory) / "events.jsonl"
            )
            fault.allowed_sinks = ["owned", "other"]
            proxy = ThreadingHTTPServer(("127.0.0.1", 0), fault.handler())
            threads = [
                threading.Thread(target=server.serve_forever, daemon=True)
                for server in [upstream, proxy]
            ]
            for thread in threads:
                thread.start()
            try:
                statuses = []
                for sink, body in [
                    ("other", b"marked"),
                    ("owned", b"ordinary"),
                    ("owned", b"marked-fail"),
                    ("owned", b"marked"),
                    ("owned", b"marked"),
                ]:
                    conn = http.client.HTTPConnection("127.0.0.1", proxy.server_port, timeout=5)
                    conn.request(
                        "POST", f"/sinks/{sink}/v1/logs", body, {"Authorization": "never-record"}
                    )
                    response = conn.getresponse()
                    statuses.append(response.status)
                    response.read()
                    conn.close()
                self.assertEqual(statuses, [200, 200, 503, 503, 200])
                self.assertEqual(len(fault.seen), 1)
                text = fault.evidence.read_text()
                self.assertNotIn("never-record", text)
                self.assertNotIn("marked", text)
                events = [json.loads(line) for line in text.splitlines()]
                self.assertEqual(events[3]["upstream_status"], 200)
                self.assertEqual(events[3]["downstream_status"], 503)
                self.assertEqual(events[4]["body_sha256"], events[3]["body_sha256"])
                self.assertEqual(len(requests), 5)
            finally:
                for server in [proxy, upstream]:
                    server.shutdown()
                    server.server_close()
                for thread in threads:
                    thread.join(timeout=5)

    def test_process_cleanup_reaps_only_owned_child(self):
        with tempfile.TemporaryDirectory() as directory:
            processes = mixed.Processes(Path(directory))
            child = processes.start(
                "child", [sys.executable, "-c", "import time;time.sleep(60)"], os.environ.copy()
            )
            processes.close()
            self.assertIsNotNone(child.returncode)
            self.assertEqual(processes.handles, [])
            with self.assertRaises(ChildProcessError):
                os.waitpid(child.pid, os.WNOHANG)

    def test_grant_comparison_validates_scope_without_reconstructing_review_order(self):
        grant = SimpleNamespace(
            projects=SimpleNamespace(all=False, project_ids=["b", "a"]), scopes=["read", "write"]
        )
        self.assertTrue(mixed.grant_matches(grant, ["a", "b"], ["write", "read"]))
        self.assertFalse(mixed.grant_matches(grant, ["a"], ["write", "read"]))
        grant.projects.all = True
        self.assertFalse(mixed.grant_matches(grant, ["a", "b"], ["write", "read"]))

    def test_only_missing_publication_can_poll(self):
        def pending(*_args):
            raise mixed.Pending("publication_pending")

        def permanent(*_args):
            raise mixed.Failure("native_corrupt")

        self.assertFalse(mixed.verify_ready(pending, ["initial"]))
        with self.assertRaises(mixed.Failure):
            mixed.verify_ready(permanent, ["initial"])

    def test_cleanup_requires_exact_404(self):
        def denied():
            class Denied(RuntimeError):
                status = 401

            raise Denied()

        with self.assertRaises(mixed.Failure):
            mixed.require_404(denied)
        with self.assertRaises(mixed.Failure):
            mixed.require_404(lambda: None)


if __name__ == "__main__":
    unittest.main()
