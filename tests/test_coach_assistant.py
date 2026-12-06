from __future__ import annotations

import json

import numpy as np
import pytest


def test_phrase_waits_for_pause_and_keeps_last_speech_timestamp():
    from core.coach_session import BLOCK_SIZE, PhraseBuffer

    buffer = PhraseBuffer()
    voice = np.full(BLOCK_SIZE, 0.1, dtype=np.float32)
    silence = np.zeros_like(voice)
    for index in range(3):
        assert buffer.feed(voice, voiced=True, block_end=(index + 1) / 10) is None
    for index in range(6):
        assert buffer.feed(silence, voiced=False, block_end=(index + 4) / 10) is None
    phrase = buffer.feed(silence, voiced=False, block_end=1.0)
    assert phrase is not None
    assert (phrase.start, phrase.end, phrase.reason) == (0.0, 0.3, "pause")
    assert len(phrase.audio) < BLOCK_SIZE * 10


def test_local_recognition_records_stages_without_transcript(tmp_path):
    from concurrent.futures import ThreadPoolExecutor
    from time import perf_counter

    from core.coach_session import CoachSession, Phrase

    secret = "На этой неделе передам подготовку отчёта коллеге."
    with ThreadPoolExecutor(max_workers=1) as executor:
        session = CoachSession(tmp_path, executor, lambda audio, rate: secret)
        end = perf_counter()
        session.submit("client", Phrase(np.ones(6400, dtype=np.float32), end - 0.4, end, "pause"))
        turn = session.turns.get(timeout=3)
        session.mark_shown(turn)

    raw_log = session.trace.path.read_text(encoding="utf-8")
    assert secret not in raw_log
    events = {entry["event"]: entry for entry in map(json.loads, raw_log.splitlines())}
    assert turn.speaker == "client" and turn.text == secret
    for event in ("phrase_ready", "asr_started", "asr_finished", "turn_shown"):
        assert events[event]["turn_id"] == turn.id
    assert events["asr_started"]["queue_ms"] >= 0
    assert events["asr_finished"]["asr_ms"] >= 0
    assert events["turn_shown"]["end_to_ui_ms"] >= events["asr_finished"]["end_to_result_ms"]


def test_coach_history_updates_one_session_and_preserves_transcriber_history(monkeypatch, tmp_path):
    from core import history

    monkeypatch.setattr(history, "_db_path", lambda: tmp_path / "history.db")
    assert history.recent_coach_sessions() == []
    assert history.get_coach_session("missing") is None

    history.save_coach_session("a", "2026-12-06T12:00:00", "Музыка", "[1] Клиент: Музыка", "")
    history.save_coach_session("b", "2026-12-06T12:05:00", "Работа", "[1] Клиент: Работа", "")
    history.save_coach_session("a", "2026-12-06T12:00:00", "Музыка",
                               "[1] Клиент: Музыка\n\n[2] Коуч: Что важно?", "Итоги сессии")
    assert [row["id"] for row in history.recent_coach_sessions()] == ["b", "a"]
    record = history.get_coach_session("a")
    assert record["label"] == "Музыка"
    assert record["transcript"].endswith("[2] Коуч: Что важно?")
    assert record["recap"] == "Итоги сессии"
    assert history.recent("desktop") == []


def test_recap_references_real_turns():
    from core.coach_session import Turn
    from core.coach_suggestions import format_recap

    turns = [Turn(1, "client", 0, 1, "На этой неделе передам подготовку отчёта коллеге.")]
    payload = {"focus": [], "open": [], "agreements": [{"text": "Передать подготовку отчёта", "turn_id": 1}]}
    assert "Договорённости\n• Передать подготовку отчёта [1]" in format_recap(json.dumps(payload), turns)
    payload["agreements"][0]["turn_id"] = 3
    with pytest.raises(ValueError):
        format_recap(json.dumps(payload), turns)


def test_fork_shows_direction_and_only_supported_distinct_moves():
    from core.coach_session import Turn
    from core.coach_suggestions import format_fork

    turns = [
        Turn(1, "client", 0, 1, "Хочу больше времени на музыку."),
        Turn(2, "coach", 1, 2, "Как будешь обустраиваться?"),
        Turn(3, "client", 2, 3, "Я ещё не решил, уезжать ли."),
    ]
    payload = {
        "stage": "plan",
        "focus": {"text": "Решает, стоит ли переезжать", "turn_id": 3, "quote": "не решил, уезжать ли"},
        "options": [
            {"move": "step", "text": "Что перевезёшь первым?", "turn_id": 3, "quote": "уезжать ли"},
            {"move": "return", "text": "Как время на музыку влияет на выбор?",
             "turn_id": 1, "quote": "больше времени на музыку"},
            {"move": "develop", "text": "Что удерживает тебя здесь?",
             "turn_id": 3, "quote": "не решил, уезжать ли"},
            {"move": "develop", "text": "Что говорит в пользу переезда?",
             "turn_id": 3, "quote": "уезжать ли"},
            {"move": "clarify", "text": "Как будешь обустраиваться?", "turn_id": 2, "quote": "обустраиваться"},
            {"move": "reflect", "text": "Переезд тебя пугает.", "turn_id": 3, "quote": "Переезд тебя пугает."},
            {"move": "clarify", "text": "Что для тебя значит переезд?", "turn_id": 3, "quote": "уезжать ли"},
        ],
    }
    fork = format_fork(json.dumps(payload), turns)
    assert fork.stage == "explore"
    assert [option.move for option in fork.options] == ["return", "develop"]
    assert "Решает, стоит ли переезжать" in fork.display()
    assert "больше времени на музыку» [1]" in fork.display()
    assert "перевезёшь" not in fork.display()
    refreshed = format_fork(json.dumps(payload), turns, fork.options)
    assert [option.text for option in refreshed.options] == ["Что говорит в пользу переезда?"]
    payload["focus"]["quote"] = "Я уже решил."
    with pytest.raises(ValueError):
        format_fork(json.dumps(payload), turns)


def test_request_shows_a_fork_in_one_call_and_logs_no_transcript(monkeypatch, tmp_path):
    from time import perf_counter

    from core import coach_suggestions
    from core.coach_session import SessionTrace, Turn

    prompt = []

    class FakeResponse:
        async def __aenter__(self):
            return self

        async def __aexit__(self, *_):
            pass

        def post(self, url, *, headers, json):
            prompt.append(json["messages"][1]["content"])
            return self

        def raise_for_status(self):
            pass

        async def json(self):
            reply = {
                "stage": "explore",
                "focus": {"text": "Хочет раньше начинать отчёт", "turn_id": 1, "quote": "откладывать отчёт"},
                "options": [{"move": "develop", "text": "Когда начинать было проще?",
                             "turn_id": 1, "quote": "откладывать отчёт"}],
            }
            return {"choices": [{"message": {"content": json.dumps(reply)}}]}

    def run_request(history):
        request = coach_suggestions.request_suggestion(
            "question", turns, "test-key", trace, len(prompt) + 1, perf_counter(),
            option_history=history,
        )
        # Every await is backed by an immediate local double. No sockets or
        # Windows event loop are needed to exercise the request path.
        with pytest.raises(StopIteration) as done:
            request.send(None)
        return done.value.value

    monkeypatch.setattr(coach_suggestions, "client_session", lambda **_: FakeResponse())
    turns = [Turn(1, "client", 0, 1, "Хочу меньше откладывать отчёт.")]
    trace = SessionTrace(tmp_path)

    first = run_request(())
    assert first.options[0].move == "develop"
    assert len(prompt) == 1
    assert not run_request(first.options).options
    assert first.options[0].text in prompt[1]
    log = trace.path.read_text(encoding="utf-8")
    assert first.options[0].text not in log and turns[0].text not in log


def test_tray_shows_coach_only_when_callback_is_configured():
    from desktop.tray import build_tray

    def noop():
        pass

    arguments = dict(on_open_transcriptor=noop, on_quit=noop)
    old_menu = build_tray(**arguments).menu.items
    new_menu = build_tray(**arguments, on_open_coach=noop).menu.items
    assert "Помощник коуча" not in [item.text for item in old_menu]
    assert "Помощник коуча" in [item.text for item in new_menu]
    assert "Электронный коуч" not in [item.text for item in new_menu]


@pytest.mark.parametrize(("key", "speaker", "fork", "recap"), [
    ("key", "client", "normal", "normal"),
    ("key", "coach", "disabled", "normal"),
    ("key", None, "disabled", "disabled"),
    ("", "client", "disabled", "disabled"),
])
def test_coach_actions_need_turns_and_key_without_a_separate_toggle(key, speaker, fork, recap):
    from types import SimpleNamespace
    from unittest.mock import Mock

    from core.coach_session import Turn
    from desktop.coach_window import CoachWindow

    window = SimpleNamespace(
        _key=key, _turns=[Turn(1, speaker, 0, 1, "Реплика")] if speaker else [],
        _capture_state="idle", _request=None, _history_visible=False,
        _start=Mock(), _stop=Mock(), _speakers=Mock(), _question=Mock(), _recap=Mock(),
    )
    CoachWindow._update_controls(window)
    window._question.configure.assert_called_once_with(state=fork)
    window._recap.configure.assert_called_once_with(state=recap)
