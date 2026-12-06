"""Read-only view of locally saved coaching sessions."""

import logging
import sqlite3

import customtkinter as ctk

from core import history

from .history_panel import pretty_date, shorten

logger = logging.getLogger(__name__)


class CoachHistoryPanel(ctk.CTkFrame):
    def __init__(self, parent):
        super().__init__(parent, fg_color="transparent")
        self.grid_columnconfigure(1, weight=1)
        self.grid_rowconfigure(1, weight=1)
        ctk.CTkLabel(self, text="История сессий", anchor="w").grid(row=0, column=0, sticky="ew")
        self._title = ctk.CTkLabel(self, text="", anchor="w")
        self._title.grid(row=0, column=1, sticky="ew", padx=(10, 0))
        self._list = ctk.CTkScrollableFrame(self, width=250)
        self._list.grid(row=1, column=0, sticky="ns")
        self._details = ctk.CTkTextbox(self, wrap="word", state="disabled", width=1)
        self._details.grid(row=1, column=1, sticky="nsew", padx=(10, 0))

    def refresh(self) -> None:
        for widget in self._list.winfo_children():
            widget.destroy()
        try:
            sessions = history.recent_coach_sessions()
        except sqlite3.Error:
            logger.exception("Could not load coach session list")
            self._show("", "Не удалось открыть историю сессий.")
            return
        if not sessions:
            self._show("", "Здесь появятся сессии с распознанными репликами.")
            return
        for row in sessions:
            ctk.CTkButton(
                self._list, text=f"{shorten(row['label'], 29)}\n{pretty_date(row['created_at'])}",
                anchor="w", height=46, command=lambda session_id=row["id"]: self._open(session_id),
            ).pack(fill="x", padx=2, pady=2)
        self._open(sessions[0]["id"])

    def _open(self, session_id: str) -> None:
        try:
            record = history.get_coach_session(session_id)
        except sqlite3.Error:
            logger.exception("Could not load saved coach session")
            record = None
        if record is None:
            self._show("", "Не удалось открыть сохранённую сессию.")
            return
        recap = record["recap"]
        details = (f"Итоги сессии\n{recap}\n\n" if recap else "") + f"Реплики\n{record['transcript']}"
        self._show(pretty_date(record["created_at"]), details)

    def _show(self, title: str, text: str) -> None:
        self._title.configure(text=title)
        self._details.configure(state="normal")
        self._details.delete("1.0", "end")
        self._details.insert("1.0", text)
        self._details.see("1.0")
        self._details.configure(state="disabled")
