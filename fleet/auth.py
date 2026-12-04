# SPDX-License-Identifier: Apache-2.0
"""Human sign-in, browser sessions, CSRF tokens and write approvals.

Only a signed-in human in a browser can write to a pane. There are no
bearer tokens: a write needs a session cookie, the CSRF token of that
session, and a one-time approval ticket bound to the exact input.
"""

from __future__ import annotations

import hashlib
import hmac
import secrets
import threading
import time
from dataclasses import dataclass, field

PBKDF2_ITERATIONS = 600_000
SESSION_TTL = 8 * 3600
TICKET_TTL = 120
MAX_FAILURES = 5
LOCKOUT = 60


def hash_password(password: str, iterations: int = PBKDF2_ITERATIONS) -> str:
    salt = secrets.token_bytes(16)
    digest = hashlib.pbkdf2_hmac("sha256", password.encode(), salt, iterations)
    return f"pbkdf2_sha256${iterations}${salt.hex()}${digest.hex()}"


def verify_password(password: str, encoded: str) -> bool:
    try:
        scheme, iterations, salt, digest = encoded.strip().split("$")
    except ValueError:
        return False
    if scheme != "pbkdf2_sha256":
        return False
    candidate = hashlib.pbkdf2_hmac("sha256", password.encode(), bytes.fromhex(salt), int(iterations))
    return hmac.compare_digest(candidate.hex(), digest)


@dataclass
class BrowserSession:
    sid: str
    user: str
    csrf: str
    expires: float


@dataclass
class Ticket:
    session_sid: str
    target: str
    payload_hash: str
    expires: float


@dataclass
class Auth:
    user: str
    password_hash: str
    clock: callable = time.monotonic
    _sessions: dict[str, BrowserSession] = field(default_factory=dict)
    _tickets: dict[str, Ticket] = field(default_factory=dict)
    _failures: int = 0
    _locked_until: float = 0.0
    _lock: threading.Lock = field(default_factory=threading.Lock)

    def login(self, user: str, password: str) -> BrowserSession | None:
        with self._lock:
            now = self.clock()
            if now < self._locked_until:
                return None
        ok = hmac.compare_digest(user, self.user) and verify_password(password, self.password_hash)
        with self._lock:
            if not ok:
                self._failures += 1
                if self._failures >= MAX_FAILURES:
                    self._locked_until = self.clock() + LOCKOUT
                    self._failures = 0
                return None
            self._failures = 0
            sess = BrowserSession(
                sid=secrets.token_urlsafe(32),
                user=user,
                csrf=secrets.token_urlsafe(32),
                expires=self.clock() + SESSION_TTL,
            )
            self._sessions[sess.sid] = sess
            return sess

    def session(self, sid: str | None) -> BrowserSession | None:
        if not sid:
            return None
        with self._lock:
            sess = self._sessions.get(sid)
            if sess is None:
                return None
            if self.clock() >= sess.expires:
                del self._sessions[sid]
                return None
            return sess

    def logout(self, sid: str | None) -> None:
        with self._lock:
            self._sessions.pop(sid or "", None)
            for key in [k for k, t in self._tickets.items() if t.session_sid == sid]:
                del self._tickets[key]

    @staticmethod
    def check_csrf(sess: BrowserSession, token: str | None) -> bool:
        return bool(token) and hmac.compare_digest(sess.csrf, token)

    @staticmethod
    def payload_hash(target: str, payload: str) -> str:
        return hashlib.sha256(f"{target}\0{payload}".encode()).hexdigest()

    def issue_ticket(self, sess: BrowserSession, target: str, payload: str) -> str:
        ticket_id = secrets.token_urlsafe(24)
        with self._lock:
            now = self.clock()
            for key in [k for k, t in self._tickets.items() if t.expires <= now]:
                del self._tickets[key]
            self._tickets[ticket_id] = Ticket(
                session_sid=sess.sid,
                target=target,
                payload_hash=self.payload_hash(target, payload),
                expires=now + TICKET_TTL,
            )
        return ticket_id

    def redeem_ticket(self, sess: BrowserSession, ticket_id: str, target: str, payload: str) -> bool:
        """One-time: a ticket is gone after the first attempt, valid or not."""
        with self._lock:
            ticket = self._tickets.pop(ticket_id or "", None)
            if ticket is None:
                return False
            return (
                ticket.session_sid == sess.sid
                and ticket.target == target
                and self.clock() < ticket.expires
                and hmac.compare_digest(ticket.payload_hash, self.payload_hash(target, payload))
            )
