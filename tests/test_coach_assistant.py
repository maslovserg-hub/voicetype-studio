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


def test_question_shows_actual_client_evidence_and_rejects_other_turns():
    from core.coach_session import Turn
    from core.coach_suggestions import format_question

    turns = [Turn(1, "coach", 0, 1, "Что важнее?"), Turn(2, "client", 1, 2, "Хочу делегировать.")]
    suggestion = format_question('{"question":"Что можно передать первым?","turn_id":2,"technique":"step"}', turns)
    assert suggestion.technique == "step"
    assert suggestion.display() == (
        "Что можно передать первым?\n\n[2] Клиент: Хочу делегировать."
    )
    for wrong_id in (1, 9):
        with pytest.raises(ValueError):
            format_question(json.dumps({"question": "Что дальше?", "turn_id": wrong_id, "technique": "step"}), turns)


def test_question_changes_technique_and_filters_a_repeated_wording():
    from core.coach_session import Turn
    from core.coach_suggestions import build_question_prompt, format_question

    turns = [Turn(1, "client", 0, 1, "Хочу делегировать.")]
    first = format_question('{"question":"Что можно передать первым?","turn_id":1,"technique":"step"}', turns)
    history = [first]
    prompt = build_question_prompt(history)
    assert "Что можно передать первым?" in prompt
    assert "конкретный эпизод" in prompt
    assert "- step:" not in prompt
    for payload in (
        '{"question":"Что ещё можно передать?","turn_id":1,"technique":"step"}',
        '{"question":"ЧТО МОЖНО ПЕРЕДАТЬ ПЕРВЫМ ?","turn_id":1,"technique":"alternatives"}',
        '{"question":"Что для тебя значит делегировать?","turn_id":1,"technique":"invented"}',
    ):
        with pytest.raises(ValueError):
            format_question(payload, turns, history)
    following = format_question(
        '{"question":"Вспомни последний случай. На каком этапе тебе захотелось вмешаться?",'
        '"turn_id":1,"technique":"episode"}',
        turns, history,
    )
    assert following.technique == "episode"


def test_recap_references_real_turns():
    from core.coach_session import Turn
    from core.coach_suggestions import format_recap

    turns = [Turn(1, "client", 0, 1, "На этой неделе передам подготовку отчёта коллеге.")]
    payload = {"focus": [], "open": [], "agreements": [{"text": "Передать подготовку отчёта", "turn_id": 1}]}
    assert "Договорённости\n• Передать подготовку отчёта [1]" in format_recap(json.dumps(payload), turns)
    payload["agreements"][0]["turn_id"] = 3
    with pytest.raises(ValueError):
        format_recap(json.dumps(payload), turns)


def test_request_filters_repeated_technique_and_logs_outcome(monkeypatch, tmp_path):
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
            reply = {"question": "Что можно попробовать завтра?", "turn_id": 1, "technique": "step"}
            return {"choices": [{"message": {"content": json.dumps(reply)}}]}

    def run_request(history):
        request = coach_suggestions.request_suggestion(
            "question", turns, "test-key", trace, len(prompt) + 1, perf_counter(),
            question_history=history,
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
    assert first.technique == "step"
    assert run_request((first,)) == coach_suggestions.NO_NEW_QUESTION
    assert first.question in prompt[1]
    assert "- step:" not in prompt[1]
    log = trace.path.read_text(encoding="utf-8")
    assert '"event": "question_rejected"' in log
    assert first.question not in log and turns[0].text not in log


def test_tray_shows_coach_only_when_callback_is_configured():
    from desktop.tray import build_tray

    def noop():
        pass

    arguments = dict(on_open_transcriptor=noop, on_quit=noop)
    old_menu = build_tray(**arguments).menu.items
    new_menu = build_tray(**arguments, on_open_coach=noop).menu.items
    assert "Помощник коуча" not in [item.text for item in old_menu]
    assert "Помощник коуча" in [item.text for item in new_menu]
