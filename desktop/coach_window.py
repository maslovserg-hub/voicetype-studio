"""Coaching prototype for online one-to-one calls."""

from __future__ import annotations

import asyncio
import itertools
import logging
import sqlite3
from collections import deque
from datetime import datetime
from pathlib import Path
from queue import Empty
from time import perf_counter

import customtkinter as ctk

from core import history
from core.coach_session import CoachSession, SPEAKER_NAMES, Turn, milliseconds
from core.coach_suggestions import FORK_CONTEXT_TURNS, CoachFork, CoachOption, request_suggestion
from core.transcriber import Transcriber

from ._icons import apply_app_icon
from .coach_history_panel import CoachHistoryPanel

logger = logging.getLogger(__name__)


def _format_turns(turns: list[Turn]) -> str:
    return "\n\n".join(f"[{turn.id}] {SPEAKER_NAMES[turn.speaker]}: {turn.text}" for turn in turns)


def _audio_sources():
    import soundcard

    return {
        "coach": soundcard.default_microphone,
        "client": lambda: soundcard.get_microphone(
            id=str(soundcard.default_speaker().name), include_loopback=True,
        ),
    }


class CoachWindow(ctk.CTkToplevel):
    def __init__(self, parent, *, asr_executor, bot_loop, deepseek_key: str, log_dir: Path):
        super().__init__(parent)
        apply_app_icon(self)
        self.title("Помощник коуча")
        self.geometry("880x550")
        self.minsize(720, 440)
        self.protocol("WM_DELETE_WINDOW", self.close)
        self._executor = asr_executor
        self._loop = bot_loop
        self._key = deepseek_key.strip()
        self._log_dir = log_dir
        self._session: CoachSession | None = None
        self._session_started = ""
        self._turns: list[Turn] = []
        self._saved_recap = ""
        self._history_panel: CoachHistoryPanel | None = None
        self._history_visible = False
        self._history_save_failed = False
        self._option_history: deque[CoachOption] = deque(maxlen=6)
        self._request = None
        self._request_ids = itertools.count(1)
        self._capture_state = "idle"
        self._issue = ""

        self.grid_columnconfigure(0, weight=1)
        self.grid_rowconfigure(1, weight=1)
        controls = ctk.CTkFrame(self, fg_color="transparent")
        controls.grid(row=0, column=0, sticky="ew", padx=16, pady=(16, 8))
        self._start = ctk.CTkButton(controls, text="Начать сессию", width=120, command=self._start_session)
        self._start.pack(side="left", padx=(0, 8))
        self._stop = ctk.CTkButton(controls, text="Остановить", width=110, command=self._stop_capture)
        self._stop.pack(side="left", padx=(0, 16))
        self._speakers = ctk.CTkCheckBox(controls, text="Динамики · подавлять эхо")
        self._speakers.pack(side="left")
        self._speakers.select()

        self._panels = panels = ctk.CTkFrame(self, fg_color="transparent")
        panels.grid(row=1, column=0, sticky="nsew", padx=16)
        panels.grid_columnconfigure((0, 1), weight=1, uniform="coach-panels")
        panels.grid_rowconfigure(1, weight=1)
        ctk.CTkLabel(panels, text="Реплики", anchor="w").grid(row=0, column=0, sticky="ew")
        ctk.CTkLabel(panels, text="Подсказка и итоги", anchor="w").grid(row=0, column=1, sticky="ew", padx=(10, 0))
        self._feed = ctk.CTkTextbox(panels, wrap="word", state="disabled", width=1, height=1)
        self._feed.grid(row=1, column=0, sticky="nsew")
        self._answer = ctk.CTkTextbox(panels, wrap="word", state="disabled", width=1, height=1)
        self._answer.grid(row=1, column=1, sticky="nsew", padx=(10, 0))

        actions = ctk.CTkFrame(self, fg_color="transparent")
        actions.grid(row=2, column=0, sticky="ew", padx=16, pady=(10, 4))
        self._question = ctk.CTkButton(actions, text="Развилка", command=lambda: self._ask("question"))
        self._question.pack(side="left", padx=(0, 8))
        self._recap = ctk.CTkButton(actions, text="Итоги сессии", command=lambda: self._ask("recap"))
        self._recap.pack(side="left")
        self._history_button = ctk.CTkButton(actions, text="История сессий", command=self._toggle_history)
        self._history_button.pack(side="right")
        note = ("«Развилка» и «Итоги сессии» отправляют текст в DeepSeek."
                if self._key else "Добавьте ключ DeepSeek в настройках.")
        ctk.CTkLabel(actions, text=note, wraplength=210, justify="left").pack(side="left", padx=10)

        self._status = ctk.CTkLabel(self, text="Нажмите «Начать сессию».", anchor="w", justify="left")
        self._status.grid(row=3, column=0, sticky="ew", padx=16, pady=(0, 10))
        self._update_controls()
        self._poll_id = self.after(80, self._poll)

    @staticmethod
    def _set_text(widget, text: str, *, end: bool = False) -> None:
        widget.configure(state="normal")
        widget.delete("1.0", "end")
        widget.insert("1.0", text)
        widget.see("end" if end else "1.0")
        widget.configure(state="disabled")

    def _toggle_history(self) -> None:
        if self._history_visible:
            self._history_panel.grid_remove()
            self._panels.grid()
        else:
            if self._history_panel is None:
                self._history_panel = CoachHistoryPanel(self)
            self._history_panel.refresh()
            self._panels.grid_remove()
            self._history_panel.grid(row=1, column=0, sticky="nsew", padx=16)
        self._history_visible = not self._history_visible
        self._history_button.configure(text="К сессии" if self._history_visible else "История сессий")
        self._update_controls()

    def _save_history(self, session: CoachSession) -> None:
        if not self._turns:
            return
        first_client = next((turn for turn in self._turns if turn.speaker == "client"), self._turns[0])
        try:
            history.save_coach_session(session.trace.path.stem, self._session_started, first_client.text,
                                       _format_turns(self._turns), self._saved_recap)
        except (OSError, sqlite3.Error):
            if not self._history_save_failed:
                logger.exception("Could not save coach session")
            self._history_save_failed = True
        else:
            self._history_save_failed = False

    def _start_session(self) -> None:
        if self._capture_state != "idle" or self._request is not None:
            return
        try:
            sources = _audio_sources()
            session = CoachSession(self._log_dir, self._executor, Transcriber.transcribe_array)
        except (ImportError, OSError):
            self._status.configure(text="Не удалось подготовить захват звука или журнал.")
            return
        if self._session is not None:
            self._session.close()
        self._session = session
        self._session_started = datetime.now().isoformat(timespec="seconds")
        self._capture_state = "capturing"
        self._issue = ""
        self._saved_recap = ""
        self._history_save_failed = False
        self._turns.clear()
        self._option_history.clear()
        self._set_text(self._feed, "")
        self._set_text(self._answer, "")
        self._status.configure(text="Сессия идёт.")
        if self._history_visible:
            self._toggle_history()
        session.start_capture(sources, speakers=bool(self._speakers.get()))
        self._update_controls()

    def _stop_capture(self) -> None:
        if self._capture_state == "capturing":
            self._capture_state = "stopping"
            self._session.stop()
            self._status.configure(text="Дораспознаю последние реплики…")
            self._update_controls()

    def _update_controls(self) -> None:
        idle = self._capture_state == "idle"
        ready = bool(self._key) and self._request is None and not self._history_visible
        self._start.configure(state="normal" if idle and self._request is None else "disabled")
        self._stop.configure(state="normal" if self._capture_state == "capturing" else "disabled")
        self._speakers.configure(state="normal" if idle else "disabled")
        self._question.configure(
            state="normal" if ready and any(turn.speaker == "client" for turn in self._turns[-FORK_CONTEXT_TURNS:])
            else "disabled",
        )
        self._recap.configure(state="normal" if ready and self._turns else "disabled")

    def _ask(self, mode: str) -> None:
        if not (self._key and self._session and self._turns) or self._request or self._history_visible:
            return
        turns = self._turns.copy()
        if mode == "question" and not any(turn.speaker == "client" for turn in turns[-FORK_CONTEXT_TURNS:]):
            self._set_text(self._answer, "В последних репликах пока нет текста клиента.")
            return
        clicked = perf_counter()
        request_id = next(self._request_ids)
        trace = self._session.trace
        trace.write("request_clicked", request_id=request_id, mode=mode, turns=len(turns),
                    last_turn_age_ms=milliseconds(clicked - max(turn.end for turn in turns)))
        coroutine = request_suggestion(
            mode, turns, self._key, trace, request_id, clicked, option_history=tuple(self._option_history),
        )
        try:
            future = asyncio.run_coroutine_threadsafe(coroutine, self._loop)
        except RuntimeError as exc:
            coroutine.close()
            trace.write("llm_error", request_id=request_id, error_type=type(exc).__name__)
            self._set_text(self._answer, "Сервис подсказок недоступен.")
            return
        self._request = (future, request_id, clicked, max(turn.end for turn in turns), mode)
        self._set_text(self._answer, "Определяю фокус и подбираю ходы…" if mode == "question" else "Собираю итоги…")
        self._update_controls()

    def _poll(self) -> None:
        session = self._session
        if session is not None:
            self._poll_session(session)
        self._poll_id = self.after(80, self._poll)

    def _collect_turns(self, session: CoachSession) -> list[Turn]:
        new_turns: list[Turn] = []
        while True:
            try:
                new_turns.append(session.turns.get_nowait())
            except Empty:
                break
        if new_turns:
            self._turns.extend(new_turns)
            self._turns.sort(key=lambda turn: (turn.start, turn.id))
        return new_turns

    def _poll_session(self, session: CoachSession) -> None:
        previous_last = (self._turns[-1].start, self._turns[-1].id) if self._turns else None
        new_turns = self._collect_turns(session)
        if new_turns:
            redraw = previous_last is None or any((turn.start, turn.id) < previous_last for turn in new_turns)
            visible = self._turns if redraw else sorted(new_turns, key=lambda turn: (turn.start, turn.id))
            text = _format_turns(visible)
            if redraw:
                self._set_text(self._feed, text, end=True)
            else:
                self._feed.configure(state="normal")
                self._feed.insert("end", "\n\n" + text)
                self._feed.see("end")
                self._feed.configure(state="disabled")
            for turn in new_turns:
                session.mark_shown(turn)
        while True:
            try:
                self._issue = session.issues.get_nowait()
            except Empty:
                break
        changed = bool(new_turns)
        if self._capture_state != "idle" and session.finished and session.turns.empty():
            self._capture_state = "idle"
            self._status.configure(text=f"Захват завершён · {len(self._turns)} реплик")
            session.trace.write("capture_drained", turns=len(self._turns))
            changed = True
        if self._issue:
            self._status.configure(text=self._issue)
        if session.trace.failed.is_set():
            self._status.configure(text="Не удаётся записывать журнал замеров.")
        if self._request and self._request[0].done():
            future, request_id, clicked, last_end, mode = self._request
            try:
                reply = future.result()
                stage = None
                moves = []
                if isinstance(reply, CoachFork):
                    self._option_history.extend(reply.options)
                    stage = reply.stage
                    moves = [option.move for option in reply.options]
                    reply = reply.display()
                self._set_text(self._answer, reply)
                if mode == "recap":
                    self._saved_recap = reply
                    self._save_history(session)
                shown = perf_counter()
                session.trace.write("suggestion_shown", request_id=request_id,
                                    stage=stage, moves=moves,
                                    click_to_ui_ms=milliseconds(shown - clicked),
                                    last_turn_to_ui_ms=milliseconds(shown - last_end))
            except Exception:
                self._set_text(self._answer, "Не удалось получить подтверждённый ответ.")
                session.trace.write("suggestion_failed", request_id=request_id,
                                    click_to_ui_ms=milliseconds(perf_counter() - clicked))
            self._request = None
            changed = True
        if new_turns:
            self._save_history(session)
        if self._history_save_failed:
            self._status.configure(text="Не удалось сохранить сессию в истории.")
        if changed:
            self._update_controls()

    def close(self) -> None:
        self.after_cancel(self._poll_id)
        self.stop_session()
        self.destroy()

    def stop_session(self) -> None:
        if self._request:
            self._request[0].cancel()
            self._request = None
        if self._session is not None:
            self._session.close()
            if self._collect_turns(self._session) or self._history_save_failed:
                self._save_history(self._session)
            self._session = None
