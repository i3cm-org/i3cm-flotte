# SPDX-License-Identifier: Apache-2.0
"""Human sign-in, browser sessions, CSRF tokens and write approvals.

A write needs a session cookie, the CSRF token of that session, and a
one-time approval ticket bound to the browser session, the exact pane and
the exact input. This is a two-step confirmation: it keeps a single forged
or replayed request from writing, but it cannot prove that a human pressed
the button. Whoever holds the cookie can do both steps.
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
MAX_FAILURES_PER_SOURCE = 5
MAX_FAILURES_GLOBAL = 50
LOCKOUT = 60


class BadPasswordHash(ValueError):
    pass


def hash_password(password: str, iterations: int = PBKDF2_ITERATIONS) -> str:
    salt = secrets.token_bytes(16)
    digest = hashlib.pbkdf2_hmac("sha256", password.encode(), salt, iterations)
    return f"pbkdf2_sha256${iterations}${salt.hex()}${digest.hex()}"


def parse_hash(encoded: str) -> tuple[int, bytes, bytes]:
    try:
        scheme, iterations, salt, digest = encoded.strip().split("$")
        if scheme != "pbkdf2_sha256":
            raise ValueError
        return int(iterations), bytes.fromhex(salt), bytes.fromhex(digest)
    except ValueError as exc:
        raise BadPasswordHash("password file does not hold a pbkdf2_sha256 hash from 'hash-password'") from exc


def verify_password(password: str, encoded: str) -> bool:
    try:
        iterations, salt, digest = parse_hash(encoded)
        candidate = hashlib.pbkdf2_hmac("sha256", password.encode("utf-8"), salt, iterations)
    except (BadPasswordHash, UnicodeEncodeError):
        return False
    return hmac.compare_digest(candidate, digest)


def same(a: str, b: str) -> bool:
    """Constant-time comparison that accepts any str."""
    return hmac.compare_digest(a.encode("utf-8", "surrogatepass"), b.encode("utf-8", "surrogatepass"))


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
    _failures: dict[str, list[float]] = field(default_factory=dict)
    _lock: threading.Lock = field(default_factory=threading.Lock)
    _verify_lock: threading.Lock = field(default_factory=threading.Lock)

    def __post_init__(self):
        parse_hash(self.password_hash)  # fail at start, not at the first login

    def _recent(self, source: str, now: float) -> list[float]:
        recent = [t for t in self._failures.get(source, []) if now - t < LOCKOUT]
        self._failures[source] = recent
        return recent

    def locked(self, source: str) -> bool:
        with self._lock:
            now = self.clock()
            total = sum(len(self._recent(s, now)) for s in list(self._failures))
            return len(self._recent(source, now)) >= MAX_FAILURES_PER_SOURCE or total >= MAX_FAILURES_GLOBAL

    def login(self, user: str, password: str, source: str = "") -> BrowserSession | None:
        # One verification at a time: parallel requests cannot slip past the lock-out.
        with self._verify_lock:
            if self.locked(source):
                return None
            # Always run PBKDF2, so a wrong user name takes as long as a wrong password.
            pw_ok = verify_password(password, self.password_hash)
            ok = same(user, self.user) and pw_ok
            with self._lock:
                if not ok:
                    self._failures.setdefault(source, []).append(self.clock())
                    return None
                self._failures.pop(source, None)
                sess = BrowserSession(
                    sid=secrets.token_urlsafe(32), user=self.user,
                    csrf=secrets.token_urlsafe(32), expires=self.clock() + SESSION_TTL,
                )
                now = self.clock()
                for sid in [k for k, s in self._sessions.items() if s.expires <= now]:
                    del self._sessions[sid]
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
        return bool(token) and same(sess.csrf, token)

    @staticmethod
    def payload_hash(target: str, payload: str) -> str:
        return hashlib.sha256(f"{target}\0{payload}".encode("utf-8", "surrogatepass")).hexdigest()

    def issue_ticket(self, sess: BrowserSession, target: str, payload: str) -> str:
        ticket_id = secrets.token_urlsafe(24)
        with self._lock:
            now = self.clock()
            for key in [k for k, t in self._tickets.items() if t.expires <= now]:
                del self._tickets[key]
            self._tickets[ticket_id] = Ticket(
                session_sid=sess.sid, target=target,
                payload_hash=self.payload_hash(target, payload), expires=now + TICKET_TTL,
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
