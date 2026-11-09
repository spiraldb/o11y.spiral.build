"""Private protocol fixture target, never application intake or Spiral publication."""

from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from uuid import uuid4

STATE = Path("/state")


class Handler(BaseHTTPRequestHandler):
    def do_POST(self) -> None:
        signal = self.path.removeprefix("/v1/")
        body = self.rfile.read(int(self.headers.get("Content-Length", "0")))
        if signal not in ("logs", "metrics", "traces"):
            self.send_error(404)
            return
        if not (STATE / "available").exists():
            (STATE / "attempts").touch()
            self.send_response(503)
            self.send_header("Content-Length", "0")
            self.end_headers()
            return
        if self.headers.get("Content-Type") != "application/x-protobuf":
            self.send_error(415)
            return
        path = STATE / f"{signal}-{uuid4().hex}.pb"
        temporary = path.with_suffix(".tmp")
        temporary.write_bytes(body)
        temporary.replace(path)
        # Empty serialized Export*ServiceResponse is a valid full-success OTLP response.
        self.send_response(200)
        self.send_header("Content-Type", "application/x-protobuf")
        self.send_header("Content-Length", "0")
        self.end_headers()


if __name__ == "__main__":
    ThreadingHTTPServer(("0.0.0.0", 4318), Handler).serve_forever()
