"""Private synthetic TLS/auth OTLP fixture; not Spiral authentication or publication."""

import hmac
import ssl
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from uuid import uuid4

STATE = Path("/state")


class Handler(BaseHTTPRequestHandler):
    def log_message(self, format: str, *args: object) -> None:
        pass

    def do_POST(self) -> None:
        size = int(self.headers.get("Content-Length", "0"))
        if self.path != "/v1/logs" or size > 1048576:
            self.send_error(400)
            return
        payload = self.rfile.read(size)
        expected = "Bearer " + (STATE / "expected.token").read_text()
        accepted = hmac.compare_digest(self.headers.get("Authorization", ""), expected)
        if accepted:
            destination = STATE / f"accepted-{uuid4().hex}.pb"
            temporary = destination.with_suffix(".tmp")
            temporary.write_bytes(payload)
            temporary.replace(destination)
        else:
            with (STATE / "denied").open("a") as file:
                file.write("denied\n")
        self.send_response(200 if accepted else 401)
        self.send_header("Content-Type", "application/x-protobuf")
        self.send_header("Content-Length", "0")
        self.end_headers()


if __name__ == "__main__":
    server = ThreadingHTTPServer(("0.0.0.0", 4318), Handler)
    context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    context.load_cert_chain("/state/server.crt", "/state/server.key")
    server.socket = context.wrap_socket(server.socket, server_side=True)
    server.serve_forever()
