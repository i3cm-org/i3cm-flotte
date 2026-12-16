# SPDX-License-Identifier: Apache-2.0
"""A stand-in for the kernel in the compose check: the calls of the enrolment tool and the
registration helper, plain HTTP on port 8080. It answers every redemption with a token of the
account in ACCOUNT_ID, and counts the requests by path (GET /seen)."""

import json
import os
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

ACCOUNT = os.environ["ACCOUNT_ID"]
SEEN: dict[str, int] = {}


class Handler(BaseHTTPRequestHandler):
    def log_message(self, fmt, *args):
        print("mock-kernel:", fmt % args, flush=True)

    def answer(self, status: int, body: object) -> None:
        data = json.dumps(body).encode("utf-8")
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def do_GET(self):
        if self.path == "/seen":
            return self.answer(200, SEEN)
        SEEN[self.path] = SEEN.get(self.path, 0) + 1
        self.answer(200, {"kernel": "mock"})

    def do_POST(self):
        size = int(self.headers.get("Content-Length") or 0)
        body = json.loads(self.rfile.read(size) or b"null")
        SEEN[self.path] = SEEN.get(self.path, 0) + 1
        if self.path == "/v1/invitations/redeem":
            return self.answer(200, {"account": ACCOUNT, "token": "ci-token-not-secret",
                                     "expires": "2099-01-01T00:00:00Z"})
        if self.path == "/v1/objects/batch":
            ids = body.get("ids") or [] if isinstance(body, dict) else []
            return self.answer(200, {"objects": [{"id": i, "references": {}} for i in ids]})
        if self.path == "/v1/orders":
            return self.answer(200, {"created": []})
        self.answer(404, {"error_id": "route.not_found"})


ThreadingHTTPServer(("0.0.0.0", 8080), Handler).serve_forever()
