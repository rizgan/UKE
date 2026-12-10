"""Shared admission control for the OpenRouter reader processes."""

import math
import os
import sqlite3
import time
import urllib.error
import uuid
from contextlib import closing
from email.utils import parsedate_to_datetime


class SharedGate:
    def __init__(self, path, *, spacing=0.95, concurrency=2):
        self.path = path
        self.spacing = spacing
        self.concurrency = concurrency
        with closing(self.connect()) as db:
            db.execute("CREATE TABLE IF NOT EXISTS schedule (id INTEGER PRIMARY KEY, next REAL)")
            db.execute("INSERT OR IGNORE INTO schedule VALUES (1, 0)")
            db.execute("CREATE TABLE IF NOT EXISTS leases (token TEXT PRIMARY KEY, until REAL)")

    def connect(self):
        return sqlite3.connect(self.path, isolation_level=None, timeout=1)

    def enter(self, deadline):
        token = uuid.uuid4().hex
        with closing(self.connect()) as db:
            while time.monotonic() < deadline:
                db.execute("BEGIN IMMEDIATE")
                now = time.time()
                db.execute("DELETE FROM leases WHERE until <= ?", (now,))
                (next_start,) = db.execute("SELECT next FROM schedule WHERE id = 1").fetchone()
                (active,) = db.execute("SELECT COUNT(*) FROM leases").fetchone()
                if now >= next_start and time.monotonic() < deadline and active < self.concurrency:
                    db.execute("INSERT INTO leases VALUES (?, ?)", (token, now + max(0, deadline - time.monotonic())))
                    db.execute("UPDATE schedule SET next = ? WHERE id = 1", (now + self.spacing,))
                    db.commit()
                    return token
                db.commit()
                time.sleep(max(0, min(0.1, deadline - time.monotonic())))
        raise TimeoutError("reader deadline expired in the request queue")

    def leave(self, token, cooldown):
        with closing(self.connect()) as db:
            db.execute("BEGIN IMMEDIATE")
            db.execute("DELETE FROM leases WHERE token = ?", (token,))
            if cooldown:
                db.execute("UPDATE schedule SET next = MAX(next, ?) WHERE id = 1",
                           (time.time() + cooldown,))
            db.commit()


def retry_delay(header, fallback):
    if not header:
        return fallback
    try:
        delay = float(header)
    except ValueError:
        try:
            delay = parsedate_to_datetime(header).timestamp() - time.time()
        except (ValueError, OverflowError, TypeError):
            return fallback
    return max(0, delay) if math.isfinite(delay) else fallback


def request(send, *, gate, deadline, emit, now=time.monotonic, max_attempts=1):
    for attempt in range(1, max_attempts + 1):
        queued = now()
        if queued >= deadline:
            raise TimeoutError("reader deadline expired before request")
        try:
            token = gate.enter(deadline) if gate else None
        except TimeoutError:
            emit({"attempt": None, "status": None, "error": "queue_timeout",
                  "queue_seconds": now() - queued})
            raise
        started = now()
        cooldown = 0
        status = None
        error = None
        header = None
        try:
            response = send(max(0.001, deadline - started))
            status = 200
            return response
        except (urllib.error.URLError, TimeoutError) as failure:
            error = type(failure).__name__
            status = getattr(failure, "code", None)
            retryable = status is None or status in {429, 502, 503, 504}
            if gate and retryable:
                header = (getattr(failure, "headers", None) or {}).get("Retry-After")
                cooldown = retry_delay(header, 1.0)
            if not retryable or attempt == max_attempts or now() + cooldown >= deadline:
                raise
        finally:
            finished = now()
            if gate:
                gate.leave(token, cooldown)
            emit({"attempt": attempt, "status": status, "error": error, "retry_after": header,
                  "queue_seconds": started - queued, "http_seconds": finished - started,
                  "cooldown_seconds": cooldown})

