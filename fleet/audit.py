# SPDX-License-Identifier: Apache-2.0
"""Append-only audit log, one JSON object per line."""

from __future__ import annotations

import json
import os
import threading
import time


class AuditLog:
    def __init__(self, path: str):
        self.path = path
        self._lock = threading.Lock()
        os.makedirs(os.path.dirname(path) or ".", exist_ok=True)

    def write(self, event: str, **fields) -> None:
        record = {"ts": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()), "event": event, **fields}
        line = json.dumps(record, ensure_ascii=False, sort_keys=True) + "\n"
        with self._lock:
            fd = os.open(self.path, os.O_WRONLY | os.O_APPEND | os.O_CREAT, 0o600)
            try:
                os.write(fd, line.encode())
            finally:
                os.close(fd)

    def tail(self, limit: int = 50, window: int = 256 * 1024) -> list[dict]:
        """The last `limit` records, read from the end of the file only."""
        try:
            with open(self.path, "rb") as fh:
                fh.seek(0, os.SEEK_END)
                size = fh.tell()
                fh.seek(max(0, size - window))
                chunk = fh.read()
        except FileNotFoundError:
            return []
        lines = chunk.decode("utf-8", "replace").split("\n")
        if size > window:
            lines = lines[1:]  # first line may be cut
        lines = [ln for ln in lines if ln][-limit:]
        out = []
        for line in lines:
            try:
                out.append(json.loads(line))
            except json.JSONDecodeError:
                continue
        return out
