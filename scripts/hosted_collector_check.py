# /// script
# requires-python = ">=3.12"
# dependencies = ["opentelemetry-proto==1.38.0"]
# ///
"""Check a running hosted o11y collector against a real Spiral sink. Not run in CI.

Sends each official OTLP fixture, marked with a fresh request ID, to a sink's endpoint exactly as
a stock `otlphttp` exporter does, and checks the responses a sender relies on:

- every signal is acknowledged with 200 (each acknowledgement follows a committed write);
- a malformed request is refused with 400, which senders do not retry;
- a refused credential is refused with 401 or 403, never a retryable status.

The sink needs its three Tables (`logs`, `traces`, `metrics` on `main` in its Project) and their
fold Automation. Find the written rows by the printed request ID, in the resource attribute
`o11y.qualification.request_id`.

    uv run --script scripts/hosted_collector_check.py \\
        --endpoint https://collector.example/projects/proj_.../workloads/wl_... \\
        --token-file /var/run/secrets/tokens/o11y
"""

from __future__ import annotations

import argparse
import gzip
import json
import sys
import urllib.error
import urllib.request
import uuid
from pathlib import Path

from collector_qualification import MARKER, marked_payload

SIGNALS = ("logs", "traces", "metrics")


def post(url: str, token: str, body: bytes, *, compress: bool = False) -> tuple[int, str]:
    headers = {"Content-Type": "application/x-protobuf", "Authorization": f"Bearer {token}"}
    if compress:
        body = gzip.compress(body)
        headers["Content-Encoding"] = "gzip"
    request = urllib.request.Request(url, data=body, headers=headers, method="POST")
    try:
        with urllib.request.urlopen(request, timeout=90) as response:
            return response.status, response.headers.get("Retry-After", "")
    except urllib.error.HTTPError as error:
        return error.code, error.headers.get("Retry-After", "")


def check(endpoint: str, token: str) -> dict[str, object]:
    request_id = str(uuid.uuid4())
    results: dict[str, object] = {"request_id": request_id, "marker": MARKER}
    for index, signal in enumerate(SIGNALS):
        status, retry_after = post(
            f"{endpoint}/v1/{signal}",
            token,
            marked_payload(signal, request_id),
            compress=index % 2 == 1,
        )
        assert status == 200, f"{signal}: HTTP {status} (Retry-After {retry_after!r})"
        results[signal] = status
    status, _ = post(f"{endpoint}/v1/logs", token, b"\xff")
    assert status == 400, f"malformed request: HTTP {status}, want 400"
    status, _ = post(f"{endpoint}/v1/logs", "not-a-token", marked_payload("logs", request_id))
    assert status in (401, 403), f"refused credential: HTTP {status}, want 401 or 403"
    results["refusals"] = "ok"
    return results


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument(
        "--endpoint",
        required=True,
        help="the sink's URL, without /v1/<signal>",
    )
    parser.add_argument(
        "--token-file",
        required=True,
        type=Path,
        help="a platform token for /workloads/ URLs, otherwise a Spiral access token",
    )
    args = parser.parse_args()
    token = args.token_file.read_text().strip()
    sys.stdout.write(json.dumps(check(args.endpoint.rstrip("/"), token), indent=2) + "\n")


if __name__ == "__main__":
    main()
