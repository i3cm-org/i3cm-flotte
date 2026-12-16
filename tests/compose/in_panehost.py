# SPDX-License-Identifier: Apache-2.0
"""Run inside the pane host's container by the compose check (python3 -I - <command> ...).

    reach URL                 a GET through the relay must answer the kernel stand-in
    blocked HOST:PORT ...     each TCP connection must fail (3 s each)
    noresolve NAME ...        each name must not resolve
    call METHOD PATH [JSON]   one call to the pane host's socket; prints the answer
"""

import json
import socket
import sys
import urllib.request

SOCKET = "/run/i3cm-flotte/panehost.sock"


def reach(url: str) -> int:
    with urllib.request.urlopen(url, timeout=10) as r:
        body = json.loads(r.read())
    print(f"reach {url}: {r.status} {body}")
    return 0 if body == {"kernel": "mock"} else 1


def blocked(targets: list[str]) -> int:
    bad = 0
    for t in targets:
        host, _, port = t.rpartition(":")
        try:
            with socket.create_connection((host, int(port)), timeout=3):
                print(f"OPEN    {t}: the pane host reaches it")
                bad += 1
        except OSError as exc:
            print(f"blocked {t}: {type(exc).__name__}: {exc}")
    return 1 if bad else 0


def noresolve(names: list[str]) -> int:
    bad = 0
    for n in names:
        try:
            addrs = sorted({a[4][0] for a in socket.getaddrinfo(n, 443)})
            print(f"RESOLVES {n}: {addrs}")
            bad += 1
        except OSError as exc:
            print(f"no name  {n}: {exc}")
    return 1 if bad else 0


def call(method: str, path: str, body: str | None) -> int:
    data = body.encode("utf-8") if body else b""
    head = f"{method} {path} HTTP/1.0\r\nHost: panehost\r\n"
    if body:
        head += f"Content-Type: application/json\r\nContent-Length: {len(data)}\r\n"
    s = socket.socket(socket.AF_UNIX)
    s.settimeout(30)
    s.connect(SOCKET)
    s.sendall(head.encode("ascii") + b"\r\n" + data)
    reply = b""
    while chunk := s.recv(65536):
        reply += chunk
    s.close()
    status_line, _, rest = reply.partition(b"\r\n")
    print(rest.partition(b"\r\n\r\n")[2].decode("utf-8", "replace"))
    return 0 if b" 200 " in status_line + b" " else 1


def main(argv: list[str]) -> int:
    cmd, args = argv[0], argv[1:]
    if cmd == "reach":
        return reach(args[0])
    if cmd == "blocked":
        return blocked(args)
    if cmd == "noresolve":
        return noresolve(args)
    if cmd == "call":
        return call(args[0], args[1], args[2] if len(args) > 2 else None)
    print(__doc__, file=sys.stderr)
    return 2


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
