import asyncio
import json

import pytest


def test_coach_keeps_confirmed_goal_and_finishes_without_invented_commitment(tmp_path):
    from core.electronic_coach import ElectronicCoach

    requests = []

    async def model(prompt, context):
        requests.append((prompt, context))
        if context["finishing"]:
            return {
                "move": "finish", "text": "Спасибо за разговор.", "goal": None,
                "insights": [{"turn_id": 2, "quote": "Я пока не решил, уезжать ли."}],
                "next_step": None,
            }
        goal = {"turn_id": 1, "quote": "Хочу понять, стоит ли переезжать."} if len(requests) == 1 else None
        reply = "Ты хочешь разобраться с переездом." if goal else "Решение о переезде ещё открыто."
        return {
            "move": "reflect", "text": reply, "goal": goal,
            "insights": [], "next_step": None,
        }

    async def run():
        coach = ElectronicCoach(tmp_path, model)
        await coach.respond("Хочу понять, стоит ли переезжать.")
        reply = await coach.respond("Я пока не решил, уезжать ли.")
        assert reply.move == "reflect"
        assert requests[1][1]["goal"]["quote"] == "Хочу понять, стоит ли переезжать."
        assert "решение ещё не принято" in requests[1][0]
        reply = await coach.respond("Я хочу закончить разговор.")
        assert coach.finished and reply.move == "finish"
        assert reply.next_step is None
        assert reply.insights[0].quote == "Я пока не решил, уезжать ли."
        with pytest.raises(RuntimeError):
            await coach.respond("Ещё один вопрос")
        log = coach.trace.path.read_text(encoding="utf-8")
        assert "переезжать" not in log and "Спасибо за разговор" not in log
        rows = [json.loads(line) for line in log.splitlines()]
        completed = [row for row in rows if row["event"] == "coach_turn_ready"]
        assert [row["move"] for row in completed] == ["reflect", "reflect", "finish"]
        assert all(row["source"] and row["generation_ms"] >= 0 for row in completed)
        assert [row["request_id"] for row in completed] == [1, 2, 3]

    asyncio.run(run())


def test_coach_rejects_unspoken_step_and_can_retry(tmp_path):
    from core.electronic_coach import ElectronicCoach

    calls = 0

    async def model(prompt, context):
        nonlocal calls
        calls += 1
        assert len(context["client_turns"]) == 1
        return {
            "move": "finish", "text": "Спасибо за разговор.", "goal": None, "insights": [],
            "next_step": {"turn_id": 1, "quote": "Я перееду завтра."} if calls == 1 else None,
        }

    async def run():
        coach = ElectronicCoach(tmp_path, model)
        with pytest.raises(ValueError):
            await coach.respond("Я пока не решил. Давай закончим.")
        assert not coach.finished
        assert (await coach.respond("Я пока не решил. Давай закончим.")).next_step is None
        assert coach.finished

    asyncio.run(run())


def test_coach_keeps_talking_when_model_reuses_a_question_technique(tmp_path):
    from core.electronic_coach import ElectronicCoach

    replies = iter((
        ("Когда ты в последний раз всерьёз думал о переезде?", "episode"),
        ("Вспомни, когда идея сменить город казалась серьёзной?", "episode"),
        ("Что для тебя значит остаться?", "criterion"),
        ("Что могло бы говорить в пользу того, чтобы остаться?", "alternatives"),
    ))
    contexts = []

    async def model(prompt, context):
        contexts.append(context)
        question, technique = next(replies)
        return {
            "move": "question", "text": question, "technique": technique,
            "goal": None, "insights": [], "next_step": None,
        }

    async def run():
        coach = ElectronicCoach(tmp_path, model)
        assert (await coach.respond("Хочу решить, стоит ли переезжать.")).move == "question"
        fallback = await coach.respond("После поездки к друзьям.")
        assert fallback.move == "pause" and "?" not in fallback.text
        stock = await coach.respond("Но в моём городе сейчас интересная работа.")
        assert stock.move == "pause" and "?" not in stock.text
        fresh = await coach.respond("Мне важно найти время на свою музыку.")
        assert fresh.move == "question" and "остаться" in fresh.text
        assert "episode" in contexts[0]["question_techniques"]
        assert "episode" not in contexts[1]["question_techniques"]
        assert "alternatives" in contexts[1]["question_techniques"]
        assert [turn["turn_id"] for turn in contexts[3]["client_turns"]] == [1, 2, 3, 4]
        rows = [json.loads(line) for line in coach.trace.path.read_text(encoding="utf-8").splitlines()]
        assert [row["technique"] for row in rows if row["event"] == "coach_turn_ready"] == [
            "episode", "listening", "listening", "alternatives",
        ]
        assert [row["request_id"] for row in rows if row["event"] == "coach_question_filtered"] == [2, 3]

    asyncio.run(run())


def test_coach_distinguishes_stop_request_from_mention():
    from core.electronic_coach import STOP_REQUEST

    assert STOP_REQUEST.search("Я не хочу продолжать.")
    assert STOP_REQUEST.search("Мне нужно подумать. Давай закончим.")
    assert not STOP_REQUEST.search("Я не хочу закончить разговор.")
    assert not STOP_REQUEST.search("Он сказал, что хочет остановиться.")
    assert not STOP_REQUEST.search("Хочу закончить ремонт до переезда.")


def test_voice_capture_accepts_one_turn_and_ignores_audio_during_reply(tmp_path):
    from concurrent.futures import ThreadPoolExecutor
    from threading import Event

    import numpy as np

    from core.coach_session import BLOCK_SIZE, CONVERSATION_PAUSE_BLOCKS, CoachSession, SessionTrace

    trace = SessionTrace(tmp_path)
    listen = Event()
    listen.set()
    voice = np.full(BLOCK_SIZE, 0.1, dtype=np.float32)
    silence = np.zeros_like(voice)
    segments = [voice] * 4 + [silence] * CONVERSATION_PAUSE_BLOCKS
    blocks = iter(segments + segments)
    consumed = Event()
    release = Event()

    class Recorder:
        def __enter__(self):
            return self

        def __exit__(self, *_):
            pass

        def record(self, **_):
            block = next(blocks, None)
            if block is None:
                consumed.set()
                assert release.wait(3)
                return silence
            return block

        def recorder(self, **_):
            return self

    with ThreadPoolExecutor(max_workers=1) as executor:
        session = CoachSession(tmp_path, executor, lambda *_: "Реплика клиента",
                               trace=trace, listen_gate=listen)
        session.start_capture({"client": Recorder}, speakers=False)
        try:
            assert consumed.wait(3)
            assert session.turns.get(timeout=3).text == "Реплика клиента"
            assert not listen.is_set()
            assert session.turns.empty()
            assert session.trace is trace
        finally:
            session.close()
            release.set()


def test_long_voice_turn_uses_short_asr_chunks_but_remains_one_turn(tmp_path):
    from concurrent.futures import ThreadPoolExecutor
    from threading import Event

    import numpy as np

    from core.coach_session import SAMPLE_RATE, CoachSession, Phrase

    lengths = []

    def recognize(audio, rate):
        assert rate == SAMPLE_RATE
        lengths.append(len(audio))
        return "Продолжение"

    with ThreadPoolExecutor(max_workers=1) as executor:
        session = CoachSession(tmp_path, executor, recognize, listen_gate=Event())
        session.submit("client", Phrase(np.zeros(47 * SAMPLE_RATE), 0, 47, "pause"))
        assert session.turns.get(timeout=3).text == "Продолжение Продолжение Продолжение"
    assert sum(lengths) == 47 * SAMPLE_RATE
    assert max(lengths) <= 22 * SAMPLE_RATE
