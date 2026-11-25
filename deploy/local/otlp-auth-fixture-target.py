"""Loopback-only synthetic RFC 7523 issuer and OTLP receiver for Collector qualification."""

import base64
import json
import os
import ssl
import subprocess
import sys
import tempfile
import time
import urllib.error
import urllib.request
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from threading import Lock
from urllib.parse import parse_qs, urlsplit
from uuid import uuid4

STATE = Path("/state")
AUTH_URL = os.environ["SPIRAL_AUTH_URL"]
TOKEN_URL = f"{AUTH_URL}/oauth/token"
SINK_URL = os.environ["O11Y_SINK_ENDPOINT"]
APP_AUDIENCE = os.environ["O11Y_APP_AUDIENCE"]
WORKLOAD = os.environ["SPIRAL_WORKLOAD_ID"]
KEY_ID = os.environ["SPIRAL_WORKLOAD_KEY_ID"]
GRANT_TYPE = "urn:ietf:params:oauth:grant-type:jwt-bearer"
LIFETIME = 20
LOCK = Lock()
ASSERTION_IDS: set[str] = set()
TOKENS: dict[str, tuple[int, float]] = {}


def decode_segment(segment: str) -> bytes:
    return base64.urlsafe_b64decode(segment + "=" * (-len(segment) % 4))


def verify_grant(payload: bytes) -> str:
    form = parse_qs(payload.decode())
    assert form["grant_type"] == [GRANT_TYPE]
    assert form["resource"] == [APP_AUDIENCE]
    (assertion,) = form["assertion"]
    header, claims, signature = assertion.split(".")
    protected = json.loads(decode_segment(header))
    attributes = json.loads(decode_segment(claims))
    assert (protected["alg"], protected["kid"]) == ("RS256", KEY_ID)
    assert attributes["iss"] == attributes["sub"] == WORKLOAD
    assert attributes["aud"] == AUTH_URL
    assert attributes["iat"] <= time.time() < attributes["exp"]
    assert isinstance(attributes["jti"], str) and attributes["jti"]

    with tempfile.NamedTemporaryFile() as signature_file:
        signature_file.write(decode_segment(signature))
        signature_file.flush()
        subprocess.run(
            [
                "openssl",
                "dgst",
                "-sha256",
                "-verify",
                str(STATE / "workload.pub"),
                "-signature",
                signature_file.name,
            ],
            input=f"{header}.{claims}".encode(),
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
            timeout=2,
            check=True,
        )
    return attributes["jti"]


class Handler(BaseHTTPRequestHandler):
    def log_message(self, format: str, *args: object) -> None:
        pass

    def answer(self, status: int, body: bytes, content_type: str = "application/json") -> None:
        self.send_response(status)
        self.send_header("Content-Type", content_type)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def grant(self, payload: bytes) -> None:
        try:
            assertion_id = verify_grant(payload)
            assert assertion_id not in ASSERTION_IDS
        except (AssertionError, KeyError, TypeError, ValueError, subprocess.CalledProcessError):
            self.answer(400, b'{"error":"invalid_grant"}')
            return
        ASSERTION_IDS.add(assertion_id)
        if (STATE / "issuer-unavailable").exists():
            (STATE / "issuer-failed").touch()
            self.answer(503, b'{"error":"temporarily_unavailable"}')
            return

        token = uuid4().hex
        generation = len(TOKENS) + 1
        expires = time.time() + LIFETIME
        TOKENS[token] = (generation, expires)
        (STATE / f"issued-{generation}").write_text(str(expires))
        self.answer(
            200,
            json.dumps(
                {"access_token": token, "token_type": "Bearer", "expires_in": LIFETIME}
            ).encode(),
        )

    def receive(self, payload: bytes) -> None:
        scheme, _, token = self.headers.get("Authorization", "").partition(" ")
        grant = TOKENS.get(token) if scheme == "Bearer" else None
        if grant is None or time.time() >= grant[1]:
            self.answer(401, b"", "application/x-protobuf")
            return
        if (
            self.headers.get("Content-Type") != "application/x-protobuf"
            or self.headers.get("Content-Encoding", "identity") != "identity"
        ):
            self.answer(400, b"", "application/x-protobuf")
            return
        (STATE / f"accepted-{grant[0]}-{uuid4().hex}.pb").write_bytes(payload)
        self.answer(200, b"", "application/x-protobuf")

    def do_POST(self) -> None:
        size = int(self.headers.get("Content-Length", "0"))
        if not 0 < size <= 1048576:
            self.answer(400, b"")
            return
        payload = self.rfile.read(size)
        with LOCK:
            if self.path == urlsplit(TOKEN_URL).path:
                self.grant(payload)
            elif self.path == urlsplit(SINK_URL).path + "/v1/logs":
                self.receive(payload)
            else:
                self.answer(404, b"")


def probe(name: str) -> None:
    request = urllib.request.Request(
        "http://127.0.0.1:4318/v1/logs",
        data=(STATE / f"request-{name}.pb").read_bytes(),
        headers={"Content-Type": "application/x-protobuf"},
    )
    try:
        with urllib.request.urlopen(request, timeout=8) as response:
            result = {"status": response.status, "body_hex": response.read().hex()}
    except urllib.error.HTTPError as error:
        result = {"status": error.code}
    print(json.dumps(result))  # noqa: T201


if __name__ == "__main__":
    if len(sys.argv) == 2:
        probe(sys.argv[1])
    else:
        server = ThreadingHTTPServer(("127.0.0.1", 4319), Handler)
        context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        context.load_cert_chain("/state/server.crt", "/state/server.key")
        server.socket = context.wrap_socket(server.socket, server_side=True)
        server.serve_forever()
