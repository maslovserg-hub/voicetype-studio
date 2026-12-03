"""Client-facing conversation with microphone input and text replies."""

from __future__ import annotations

import asyncio
import os
from functools import partial
from queue import Empty
from threading import Event
from time import perf_counter

import customtkinter as ctk

from core.coach_session import CoachSession, Turn, milliseconds
from core.electronic_coach import MAX_MESSAGE_CHARS, MODELS, OPENING, ElectronicCoach, generate_reply
from core.transcriber import Transcriber

from ._icons import apply_app_icon


class ElectronicCoachWindow(ctk.CTkToplevel):
    def __init__(self, parent, *, asr_executor, bot_loop, deepseek_key: str, log_dir):
        super().__init__(parent)
        apply_app_icon(self)
        self.title("Электронный коуч")
        self.geometry("760x610")
        self.minsize(720, 490)
        self.protocol("WM_DELETE_WINDOW", self.close)
        self._loop = bot_loop
        self._executor = asr_executor
        self._key = deepseek_key.strip()
        self._log_dir = log_dir
        self._session = None
        self._pending = None
        self._poll_id = None
        self._capture = None
        self._listen = Event()

        self.grid_columnconfigure(0, weight=1)
        self.grid_rowconfigure(2, weight=1)
        toolbar = ctk.CTkFrame(self, fg_color="transparent")
        toolbar.grid(row=0, column=0, sticky="ew", padx=16, pady=(16, 8))
        ctk.CTkLabel(toolbar, text="Модель").pack(side="left")
        self._model = ctk.CTkOptionMenu(toolbar, values=list(MODELS), width=110)
        self._model.pack(side="left", padx=(8, 14))
        self._cloud = ctk.CTkCheckBox(
            toolbar, text="Отправлять текст сессии в DeepSeek", command=self._update_controls,
        )
        self._cloud.pack(side="left")
        ctk.CTkButton(toolbar, text="Папка журналов", width=123, command=self._open_logs).pack(side="right")

        self._goal_label = ctk.CTkLabel(self, text="Цель встречи ещё не согласована", anchor="w", wraplength=590)
        self._goal_label.grid(row=1, column=0, sticky="ew", padx=16, pady=(0, 7))
        self._chat = ctk.CTkTextbox(self, wrap="word", state="disabled", width=1, height=1)
        self._chat.grid(row=2, column=0, sticky="nsew", padx=16)
        composer = ctk.CTkFrame(self, fg_color="transparent")
        composer.grid(row=3, column=0, sticky="ew", padx=16, pady=(12, 4))
        composer.grid_columnconfigure(0, weight=1)
        self._message = ctk.CTkEntry(composer, placeholder_text="Твоя реплика")
        self._message.grid(row=0, column=0, sticky="ew", padx=(0, 8))
        self._message.bind("<Return>", self._on_return)
        self._send = ctk.CTkButton(composer, text="Отправить", width=105, command=self._submit)
        self._send.grid(row=0, column=1)
        self._voice = ctk.CTkButton(composer, text="Начать беседу", width=130, command=self._start_voice)
        self._voice.grid(row=0, column=2, padx=(8, 0))
        self._finish = ctk.CTkButton(composer, text="Завершить", width=105, command=lambda: self._submit(finish=True))
        self._finish.grid(row=0, column=3, padx=(8, 0))
        self._new = ctk.CTkButton(composer, text="Новая сессия", width=115, command=self._reset)
        self._new.grid(row=0, column=4, padx=(8, 0))
        self._initial_status = (
            "Включи отправку текста, чтобы начать." if self._key
            else "Добавь ключ DeepSeek в настройках VoiceType и открой окно заново."
        )
        self._status = ctk.CTkLabel(self, text=self._initial_status, anchor="w", wraplength=590)
        self._status.grid(row=4, column=0, sticky="ew", padx=16, pady=(0, 10))
        self._reset()

    def _append(self, text: str) -> None:
        self._chat.configure(state="normal")
        self._chat.insert("end", text + "\n\n")
        self._chat.see("end")
        self._chat.configure(state="disabled")

    def _reset(self) -> None:
        if self._pending is not None:
            return
        self.stop_session()
        self._chat.configure(state="normal")
        self._chat.delete("1.0", "end")
        self._append(f"Коуч\n{OPENING}")
        self._message.configure(state="normal")
        self._message.delete(0, "end")
        self._cloud.deselect()
        self._goal_label.configure(text="Цель встречи ещё не согласована")
        self._status.configure(text=self._initial_status)
        self._update_controls()

    def _consent(self) -> bool:
        return bool(self._key and self._cloud.get())

    def _update_controls(self) -> None:
        busy = self._pending is not None
        voice_active = self._capture is not None
        finished = self._session is not None and self._session.finished
        ready = self._consent() and not busy and not finished
        typing = ready and not voice_active
        self._send.configure(state="normal" if typing else "disabled")
        self._message.configure(state="normal" if typing else "disabled")
        self._voice.configure(state="normal" if typing else "disabled")
        self._finish.configure(state="normal" if ready and self._session else "disabled")
        self._model.configure(state="normal" if self._session is None else "disabled")
        self._cloud.configure(state="normal" if self._key and not busy and not finished and not voice_active else "disabled")
        self._new.configure(state="normal" if self._session and not busy and not voice_active else "disabled")
        if self._session is None:
            self._status.configure(text="Нажми «Начать беседу» или напиши реплику." if self._consent() else self._initial_status)

    def _ensure_session(self) -> bool:
        if self._session is None:
            model = MODELS[self._model.get()]
            generate = partial(generate_reply, api_key=self._key, model=model)
            try:
                self._session = ElectronicCoach(self._log_dir, generate, model_name=model)
            except OSError:
                self._status.configure(text="Не удалось создать журнал сессии.")
                return False
        return not self._session.finished

    def _start_voice(self) -> None:
        import soundcard

        if not self._consent() or self._capture is not None or self._pending is not None:
            return
        if self._message.get().strip():
            self._status.configure(text="Отправь черновик или очисти поле перед запуском беседы.")
            return
        if not self._ensure_session():
            return
        self._listen = Event()
        self._capture = CoachSession(self._log_dir, self._executor, Transcriber.transcribe_array,
                                     trace=self._session.trace, listen_gate=self._listen)
        self._listen.set()
        self._capture.start_capture({"client": soundcard.default_microphone}, speakers=False)
        self._status.configure(text="Коуч слушает…")
        self._update_controls()
        self._schedule_poll()

    def _close_capture(self) -> None:
        self._listen.clear()
        if self._capture is not None:
            self._capture.close()
            self._capture = None

    def _on_return(self, _event):
        self._submit()
        return "break"

    def _submit(self, *, finish: bool = False, turn: Turn | None = None) -> None:
        if not self._consent() or self._pending:
            return
        if self._session is not None and self._session.finished:
            return
        text = turn.text if turn is not None else self._message.get().strip()
        if not text and not finish:
            return
        if len(text) > MAX_MESSAGE_CHARS:
            self._status.configure(text=f"Сократи реплику до {MAX_MESSAGE_CHARS} символов.")
            if turn is not None:
                self._listen.set()
            return
        if not self._ensure_session():
            return
        self._listen.clear()
        started = perf_counter()
        request = self._session.respond(text, finish=finish)
        try:
            future = asyncio.run_coroutine_threadsafe(request, self._loop)
        except RuntimeError:
            request.close()
            self._close_capture()
            self._status.configure(text="Сервис коучинга недоступен.")
            self._update_controls()
            return
        self._pending = (future, text, started, turn)
        self._status.configure(text="Подвожу итог…" if finish else "Коуч готовит ответ…")
        self._update_controls()
        self._schedule_poll()

    def _schedule_poll(self) -> None:
        if self._poll_id is None:
            self._poll_id = self.after(60, self._poll)

    def _poll(self) -> None:
        self._poll_id = None
        if self._pending and self._pending[0].done():
            self._poll_reply()
        if self._capture is not None:
            self._poll_voice()
        if self._pending or self._capture:
            self._schedule_poll()

    def _poll_voice(self) -> None:
        if self._pending is not None:
            return
        try:
            issue = self._capture.issues.get_nowait()
        except Empty:
            pass
        else:
            if self._capture.finished:
                self._close_capture()
                self._update_controls()
            else:
                self._listen.set()
            self._status.configure(text=issue)
            return
        if self._capture.finished:
            self._close_capture()
            self._status.configure(text="Захват микрофона остановился.")
            self._update_controls()
            return
        try:
            turn = self._capture.turns.get_nowait()
        except Empty:
            return
        if not turn.text:
            self._listen.set()
            self._status.configure(text="Не расслышал. Повтори реплику.")
            return
        self._capture.mark_shown(turn)
        self._submit(turn=turn)

    def _poll_reply(self) -> None:
        future, text, started, turn = self._pending
        self._pending = None
        try:
            answer = future.result()
        except Exception as exc:
            self._close_capture()
            if turn is not None:
                self._message.configure(state="normal")
                self._message.delete(0, "end")
                self._message.insert(0, text)
            status = getattr(exc, "status", None)
            self._status.configure(text=(
                f"DeepSeek вернул ошибку {status}. Реплика осталась в поле."
                if status else "Ответ не получен или не прошёл проверку. Реплика осталась в поле."
            ))
        else:
            self._message.configure(state="normal")
            self._message.delete(0, "end")
            if text:
                self._append(f"Ты\n{text}")
            self._append(f"Коуч\n{answer.text}")
            if self._session.goal:
                self._goal_label.configure(text=f"Цель встречи: {self._session.goal.quote}")
            if self._session.finished:
                if answer.insights:
                    self._append("Что прояснилось\n" + "\n".join(f"• {item.quote}" for item in answer.insights))
                step = answer.next_step.quote if answer.next_step else "Шаг не зафиксирован."
                self._append(f"Следующий шаг\n{step}")
            self._session.trace.write("coach_reply_shown", request_id=answer.request_id, move=answer.move,
                                      audio_turn_id=turn.id if turn else None,
                                      speech_to_ui_ms=milliseconds(perf_counter() - turn.end) if turn else None,
                                      response_to_ui_ms=milliseconds(perf_counter() - started))
            if self._session.finished:
                self._close_capture()
                self._status.configure(text="Сессия завершена.")
            elif self._capture is not None:
                self._listen.set()
                self._status.configure(text=f"Коуч слушает… · {answer.source}")
            else:
                self._status.configure(text=f"Опора: {answer.source}")
            if self._session.trace.failed.is_set():
                self._status.configure(text="Не удаётся записывать журнал замеров.")
        self._update_controls()

    def _open_logs(self) -> None:
        try:
            self._log_dir.mkdir(parents=True, exist_ok=True)
            os.startfile(str(self._log_dir))
        except (AttributeError, OSError):
            self._status.configure(text=f"Журналы: {self._log_dir}")

    def stop_session(self) -> None:
        if self._poll_id is not None:
            self.after_cancel(self._poll_id)
            self._poll_id = None
        self._close_capture()
        if self._pending is not None:
            self._pending[0].cancel()
            self._pending = None
        if self._session is not None:
            self._session.trace.write("coach_session_closed", finished=self._session.finished)
            self._session = None

    def close(self) -> None:
        self.stop_session()
        self.destroy()
