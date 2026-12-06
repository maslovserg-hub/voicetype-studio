"""Persistent transcription history backed by SQLite.

Stores enough to rebuild the segment list (with words) on demand, so the user
can ask for any format/summary later without re-transcribing.

``user_id`` is stored as TEXT — ``"desktop"`` for transcriptor-window jobs
(older rows may hold a Telegram numeric id from the removed bot). Dictation
results are not saved (по плану — это «голосовая клавиатура»).
"""

from __future__ import annotations

import json
import logging
import sqlite3
from contextlib import closing
from datetime import datetime
from typing import Iterable, List, Optional, Union

UserScope = Union[str, Iterable[str]]

from .config import config
from .transcriber import Segment, Word

logger = logging.getLogger(__name__)


def _db_path():
    return config.history_db


def _connect() -> sqlite3.Connection:
    _db_path().parent.mkdir(parents=True, exist_ok=True)
    conn = sqlite3.connect(str(_db_path()))
    conn.execute("PRAGMA journal_mode=WAL")
    conn.execute(
        """
        CREATE TABLE IF NOT EXISTS transcriptions (
            id              INTEGER PRIMARY KEY AUTOINCREMENT,
            user_id         TEXT NOT NULL,
            source_label    TEXT NOT NULL,
            source          TEXT,
            created_at      TEXT NOT NULL,
            segments_json   TEXT NOT NULL
        )
        """
    )
    conn.execute(
        "CREATE INDEX IF NOT EXISTS idx_transcriptions_user "
        "ON transcriptions(user_id, id DESC)"
    )
    # «Скачать» in the transcriptor: source URL + where the file landed.
    conn.execute(
        """
        CREATE TABLE IF NOT EXISTS downloads (
            id          INTEGER PRIMARY KEY AUTOINCREMENT,
            user_id     TEXT NOT NULL,
            url         TEXT NOT NULL,
            file_path   TEXT NOT NULL,
            created_at  TEXT NOT NULL
        )
        """
    )
    conn.execute(
        """
        CREATE TABLE IF NOT EXISTS coach_sessions (
            id              TEXT PRIMARY KEY NOT NULL,
            created_at      TEXT NOT NULL,
            label           TEXT NOT NULL,
            transcript      TEXT NOT NULL,
            recap           TEXT NOT NULL
        )
        """
    )
    return conn


def save_coach_session(session_id: str, created_at: str, label: str, transcript: str, recap: str) -> None:
    """Keep the latest transcript and requested recap under one session ID."""
    with closing(_connect()) as conn, conn:
        conn.execute(
            """INSERT INTO coach_sessions (id, created_at, label, transcript, recap)
               VALUES (?, ?, ?, ?, ?)
               ON CONFLICT(id) DO UPDATE SET
                   label = excluded.label, transcript = excluded.transcript, recap = excluded.recap""",
            (session_id, created_at, label, transcript, recap),
        )


def recent_coach_sessions() -> list[dict]:
    with closing(_connect()) as conn:
        conn.row_factory = sqlite3.Row
        return [dict(row) for row in conn.execute(
            "SELECT id, created_at, label FROM coach_sessions ORDER BY created_at DESC, rowid DESC"
        )]


def get_coach_session(session_id: str) -> dict | None:
    with closing(_connect()) as conn:
        conn.row_factory = sqlite3.Row
        row = conn.execute("SELECT * FROM coach_sessions WHERE id = ?", (session_id,)).fetchone()
        return dict(row) if row is not None else None


def add(user_id: str, source_label: str, source: str, segments: List[Segment]) -> int:
    """Save a transcription. Returns the new row id."""
    payload = json.dumps([_seg_to_dict(s) for s in segments], ensure_ascii=False)
    with closing(_connect()) as conn:
        cur = conn.execute(
            """INSERT INTO transcriptions
               (user_id, source_label, source, created_at, segments_json)
               VALUES (?, ?, ?, ?, ?)""",
            (
                user_id,
                source_label,
                source,
                datetime.now().isoformat(timespec="seconds"),
                payload,
            ),
        )
        conn.commit()
        new_id = cur.lastrowid
        logger.info("history.add user=%s id=%d label=%s", user_id, new_id, source_label)
        return new_id


def _normalize_scope(scope: UserScope) -> tuple[str, ...]:
    """Accept either a single ``user_id`` (back-compat) or an iterable of them
    (owner-mode where desktop + a Telegram id share a view) and return a
    deduplicated tuple safe for parameter substitution."""
    if isinstance(scope, str):
        return (scope,) if scope else ()
    seen: list[str] = []
    for u in scope:
        if u and u not in seen:
            seen.append(u)
    return tuple(seen)


def recent(scope: UserScope, limit: int = 10) -> List[dict]:
    """Return up to ``limit`` most recent history rows visible to ``scope``.

    ``scope`` may be a single ``user_id`` or an iterable of ids — pass
    ``["desktop", str(telegram_id)]`` for an owner view that pools desktop
    and personal bot history together.
    """
    ids = _normalize_scope(scope)
    if not ids:
        return []
    placeholders = ",".join("?" * len(ids))
    with closing(_connect()) as conn:
        rows = conn.execute(
            f"""SELECT id, user_id, source_label, source, created_at
                FROM transcriptions
                WHERE user_id IN ({placeholders})
                ORDER BY id DESC
                LIMIT ?""",
            (*ids, limit),
        ).fetchall()
    return [
        {
            "id": r[0],
            "user_id": r[1],
            "label": r[2],
            "source": r[3],
            "created_at": r[4],
        }
        for r in rows
    ]


def add_download(user_id: str, url: str, file_path: str) -> int:
    """Save a finished «Скачать» job. Returns the new row id."""
    with closing(_connect()) as conn:
        cur = conn.execute(
            """INSERT INTO downloads (user_id, url, file_path, created_at)
               VALUES (?, ?, ?, ?)""",
            (user_id, url, file_path, datetime.now().isoformat(timespec="seconds")),
        )
        conn.commit()
        new_id = cur.lastrowid
        logger.info("history.add_download user=%s id=%d", user_id, new_id)
        return new_id


def recent_downloads(user_id: str, limit: int = 10) -> List[dict]:
    """Most recent downloads of ``user_id``, newest first."""
    with closing(_connect()) as conn:
        rows = conn.execute(
            """SELECT id, url, file_path, created_at FROM downloads
               WHERE user_id = ? ORDER BY id DESC LIMIT ?""",
            (user_id, limit),
        ).fetchall()
    return [
        {"id": r[0], "url": r[1], "file_path": r[2], "created_at": r[3]}
        for r in rows
    ]


def get_segments(transcript_id: int, scope: UserScope) -> Optional[List[Segment]]:
    """Return segments for the given history row, only if it belongs to one
    of the user-ids in ``scope`` (or matches ``scope`` directly when a single
    string is passed)."""
    ids = _normalize_scope(scope)
    if not ids:
        return None
    placeholders = ",".join("?" * len(ids))
    with closing(_connect()) as conn:
        row = conn.execute(
            f"SELECT segments_json FROM transcriptions "
            f"WHERE id = ? AND user_id IN ({placeholders})",
            (transcript_id, *ids),
        ).fetchone()
    if not row:
        return None
    try:
        data = json.loads(row[0])
        return [_seg_from_dict(d) for d in data]
    except Exception:
        logger.exception("Failed to deserialize history row %d", transcript_id)
        return None


def _seg_to_dict(s: Segment) -> dict:
    return {
        "start": s.start,
        "end": s.end,
        "text": s.text,
        "words": [{"start": w.start, "end": w.end, "text": w.text} for w in s.words],
    }


def _seg_from_dict(d: dict) -> Segment:
    return Segment(
        start=d["start"],
        end=d["end"],
        text=d["text"],
        words=[Word(**w) for w in d.get("words", [])],
    )
