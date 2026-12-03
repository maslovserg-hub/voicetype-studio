"""VoiceType Studio — entry point.

Wires together everything from ``core/`` and ``desktop/``:

* a single Tk root (customtkinter, DnD-aware via tkinterdnd2);
* an ``asyncio`` event loop running on a daemon thread (for the
  ``Downloader`` / ``AudioConverter`` / ``Transcriber`` async APIs);
* a ``ThreadPoolExecutor(max_workers=1)`` shared by dictation, the
  transcriptor window — guarantees that GigaAM sees at most
  one in-flight call at a time (the model is not reentrant);
* tray, overlay, dictation, transcriptor window, settings window;
* shutdown that joins every helper thread within a 5 s budget.

Architectural invariants kept here:

* customtkinter on the main thread; asyncio in its own daemon thread.
* GigaAM model lives in exactly one Python object across all UI surfaces
  — the ``Transcriber`` class-level singleton, used through the shared
  executor.
* Right-Ctrl dictation is **never** persisted — only the transcriptor
  window writes to ``history.db``.
"""

from __future__ import annotations

# --- subprocess console-flash suppression (Windows) ---------------------
#
# torch / soundfile / ffmpeg-python sometimes spawn helper processes that
# would briefly pop a black console window in front of the user. We patch
# subprocess.Popen BEFORE any heavy import does its own spawn, hence the
# "before everything else" placement.
import sys

if sys.platform == "win32":
    import subprocess as _sp

    # Guard: a second run of this module (importlib.reload in tests) would
    # make the wrapper call itself forever.
    if not getattr(_sp.Popen.__init__, "_no_window", False):
        _Popen_orig = _sp.Popen.__init__

        def _Popen_no_window(self, *a, creationflags=0, **kw):
            _Popen_orig(self, *a, creationflags=creationflags | 0x08000000, **kw)

        _Popen_no_window._no_window = True  # type: ignore[attr-defined]
        _sp.Popen.__init__ = _Popen_no_window  # type: ignore[method-assign]


import asyncio
import logging
import os
import threading
import time
from logging.handlers import RotatingFileHandler
from concurrent.futures import ThreadPoolExecutor
from typing import Optional

import customtkinter as ctk
from tkinterdnd2 import TkinterDnD

from core import Settings, Transcriber, config, settings_io
from desktop import single_instance
from desktop.about_window import open_about_window
from desktop.dictation import DictationListener
from desktop.overlay import Overlay
from desktop.transcriptor_window import TranscriptorWindow
from desktop.tray import build_tray

logger = logging.getLogger(__name__)


class CTkDnD(ctk.CTk, TkinterDnD.DnDWrapper):
    """``customtkinter`` root with ``tkinterdnd2`` capabilities mixed in.

    Without this mixin the transcriptor window's ``drop_target_register``
    silently no-ops — Toplevels inherit the DnD plumbing from the root.
    """

    def __init__(self, *args, **kwargs) -> None:
        super().__init__(*args, **kwargs)
        # ``_require`` makes Tk load the tkdnd C extension shipped with
        # tkinterdnd2; from then on widgets can call drop_target_register.
        self.TkdndVersion = TkinterDnD._require(self)


class App:
    """Top-level lifecycle holder."""

    SHUTDOWN_TIMEOUT_S: float = 5.0

    def __init__(self) -> None:
        self.settings: Settings = settings_io.load()
        config.ensure_dirs()

        # --- Tk root ----------------------------------------------------
        self.root: CTkDnD = CTkDnD()
        self.root.withdraw()  # only the tray icon is meant to be visible
        self.root.title("VoiceType Studio")
        # Bundled .ico drives the taskbar / Alt+Tab / Проводник icon for
        # every Toplevel that doesn't override it. Path lookup handles
        # both frozen and source-mode runs.
        from core.assets import icon_ico_path

        ico = icon_ico_path()
        if ico:
            try:
                self.root.iconbitmap(default=ico)
            except Exception:
                logger.exception("Failed to apply app icon")

        # --- shared ASR executor ---------------------------------------
        self.asr_executor: ThreadPoolExecutor = ThreadPoolExecutor(
            max_workers=1, thread_name_prefix="asr",
        )
        # Route every async call into Transcriber through this same executor
        # — guarantees serial GigaAM access from dictation + window.
        Transcriber.set_executor(self.asr_executor)
        # Load GigaAM now rather than on the first dictation, which otherwise
        # waits 20-30 s after a reboot. Same executor, so an early dictation
        # just queues behind the warm-up.
        self._model_cached = all(
            (config.gigaam_cache_dir / f"{config.gigaam_model}{suffix}").is_file()
            for suffix in (".ckpt", "_tokenizer.model")
        )
        self._quitting = False
        self._warm_up = self.asr_executor.submit(self._warm_up_asr)

        # --- asyncio loop on a daemon thread ---------------------------
        self.bot_loop: asyncio.AbstractEventLoop = asyncio.new_event_loop()
        self._bot_thread = threading.Thread(
            target=self._run_loop, daemon=True, name="asyncio-loop",
        )
        self._bot_thread.start()

        # --- subcomponents ---------------------------------------------
        self.overlay = Overlay(self.root)
        self.dictation = DictationListener(
            transcribe_fn=self._transcribe_for_dictation,
            overlay=self.overlay,
        )
        self.dictation.start()

        self._transcriptor: Optional[TranscriptorWindow] = None
        self._about_window = None  # CTkToplevel | None
        self._live_keys_dialog = None  # CTkToplevel | None
        self._coach_window = None
        self._electronic_coach_window = None

        self.tray = build_tray(
            on_open_transcriptor=self._open_transcriptor_safe,
            on_quit=self._quit_safe,
            on_open_settings=self._open_settings_safe,
            on_open_live_subtitles=self._open_live_subtitles_safe,
            on_open_coach=self._open_coach_safe,
            on_open_electronic_coach=self._open_electronic_coach_safe,
            on_about=self._open_about_safe,
        )

        # When the (hidden) root receives a "destroy", shut down too.
        self.root.protocol("WM_DELETE_WINDOW", self._quit_safe)

        logger.info("App initialized")

    # ----- run / event loop --------------------------------------------

    def run(self) -> None:
        # Tray runs in its own thread; pystray.Icon.run() is blocking.
        threading.Thread(
            target=self.tray.run, daemon=True, name="tray",
        ).start()
        try:
            self.root.mainloop()
        finally:
            self.shutdown()

    def _run_loop(self) -> None:
        asyncio.set_event_loop(self.bot_loop)
        try:
            self.bot_loop.run_forever()
        finally:
            try:
                self.bot_loop.close()
            except Exception:
                pass

    # ----- transcribe path used by dictation ---------------------------

    @staticmethod
    def _warm_up_asr() -> None:
        """Load the model and run half a second of silence through it —
        the first pass through torch is slow too."""
        import numpy as np

        started = time.monotonic()
        try:
            Transcriber.transcribe_array(np.zeros(8000, dtype=np.float32), 16000)
        except Exception:
            logger.exception("ASR warm-up failed")
            return
        logger.info("ASR warmed up in %.1f s", time.monotonic() - started)

    def _transcribe_for_dictation(self, audio, sample_rate: int) -> str:
        """Sync wrapper. Routes through ``asr_executor`` so the GigaAM
        model never sees overlapping calls from dictation + window."""
        future = self.asr_executor.submit(
            Transcriber.transcribe_array, audio, sample_rate,
        )
        return future.result(timeout=120)

    # ----- tray callbacks (run on the pystray thread) ------------------

    def _open_transcriptor_safe(self) -> None:
        self.root.after(0, self._open_transcriptor)

    def _open_settings_safe(self) -> None:
        self.root.after(0, self._open_settings)

    def _open_live_subtitles_safe(self) -> None:
        self.root.after(0, self._open_live_subtitles)

    def _open_coach_safe(self) -> None:
        self.root.after(0, self._open_coach)

    def _open_electronic_coach_safe(self) -> None:
        self.root.after(0, self._open_electronic_coach)

    def _open_about_safe(self) -> None:
        self.root.after(0, self._open_about)

    def _quit_safe(self) -> None:
        self.root.after(0, self._quit)

    # ----- Tk-thread handlers ------------------------------------------

    def _open_transcriptor(self) -> None:
        existing = self._transcriptor
        if existing is None or not _winfo_alive(existing):
            self._transcriptor = TranscriptorWindow(
                self.root,
                bot_loop=self.bot_loop,
                asr_executor=self.asr_executor,
                settings=self.settings,
                on_open_settings=self._open_settings,
            )
        else:
            # Re-syncs settings in case they changed since last open.
            existing.settings = self.settings
        self._transcriptor.show()

    def _open_settings(self) -> None:
        # Settings is a panel inside the Transcriptor — open that first.
        self._open_transcriptor()
        self._transcriptor.open_settings(
            settings=self.settings,
            on_save=self._on_settings_saved,
            on_open_data_folder=self._open_data_folder,
            on_clean_temp=self._clean_temp_files,
        )

    def _open_live_subtitles(self) -> None:
        if not (self.settings.deepgram_api_key.strip()
                and self.settings.deepseek_api_key.strip()):
            self._show_live_keys_dialog()
            return
        try:
            # Imported lazily: soundcard / deepgram are only needed here and
            # soundcard initialises COM at import time.
            from desktop import live_subtitles

            live_subtitles.open_window(
                self.root,
                deepgram_key=self.settings.deepgram_api_key,
                deepseek_key=self.settings.deepseek_api_key,
            )
        except Exception:
            logger.exception("Failed to open live subtitles")

    def _open_coach(self) -> None:
        if self._coach_window is not None and _winfo_alive(self._coach_window):
            self._coach_window.lift()
            return
        from desktop.coach_window import CoachWindow

        self._coach_window = CoachWindow(
            self.root, asr_executor=self.asr_executor, bot_loop=self.bot_loop,
            deepseek_key=self.settings.deepseek_api_key,
            log_dir=config.data_dir / "logs" / "coach",
        )
        self._coach_window.lift()

    def _open_electronic_coach(self) -> None:
        if self._electronic_coach_window is not None and _winfo_alive(self._electronic_coach_window):
            self._electronic_coach_window.lift()
            return
        from desktop.electronic_coach_window import ElectronicCoachWindow

        self._electronic_coach_window = ElectronicCoachWindow(
            self.root, asr_executor=self.asr_executor, bot_loop=self.bot_loop,
            deepseek_key=self.settings.deepseek_api_key,
            log_dir=config.data_dir / "logs" / "electronic-coach",
        )
        self._electronic_coach_window.lift()

    def _show_live_keys_dialog(self) -> None:
        existing = self._live_keys_dialog
        if existing is not None and _winfo_alive(existing):
            existing.lift()
            existing.focus_force()
            return
        from desktop._icons import apply_app_icon

        dialog = ctk.CTkToplevel(self.root)
        dialog.title("Живые субтитры")
        dialog.geometry("380x150")
        dialog.resizable(False, False)
        apply_app_icon(dialog)
        ctk.CTkLabel(
            dialog, text="Нужны ключи Deepgram и DeepSeek",
            font=ctk.CTkFont(size=15, weight="bold"),
        ).pack(padx=20, pady=(24, 4))
        ctk.CTkLabel(
            dialog, text="Вставьте их в Настройках.", text_color="gray70",
        ).pack(padx=20)
        buttons = ctk.CTkFrame(dialog, fg_color="transparent")
        buttons.pack(pady=(18, 0))

        def _to_settings() -> None:
            dialog.destroy()
            self._open_settings()

        ctk.CTkButton(
            buttons, text="Открыть Настройки", width=150, command=_to_settings,
        ).pack(side="left", padx=4)
        ctk.CTkButton(
            buttons, text="Закрыть", width=90, fg_color="gray30",
            hover_color="gray25", command=dialog.destroy,
        ).pack(side="left", padx=4)
        self._live_keys_dialog = dialog
        dialog.lift()
        dialog.focus_force()

    def _open_about(self) -> None:
        if self._about_window is not None and _winfo_alive(self._about_window):
            self._about_window.lift()
            self._about_window.focus_force()
            return
        parent = self._transcriptor
        if parent is None or not _winfo_alive(parent):
            parent = self.root
        self._about_window = open_about_window(
            parent,
            bot_loop=self.bot_loop,
            on_start_update=self._quit,
        )

    def _on_settings_saved(self, new_settings: Settings) -> None:
        try:
            settings_io.save(new_settings)
        except Exception:
            logger.exception("Failed to write settings.json")
        self.settings = new_settings

        # Push the new settings into a live transcriptor window if open.
        if self._transcriptor is not None and _winfo_alive(self._transcriptor):
            self._transcriptor.settings = new_settings

    def _open_data_folder(self) -> None:
        """Open Windows Explorer at ``data_dir`` so the user can see what's
        stored (history.db, tmp/)."""
        import subprocess

        path = config.data_dir
        path.mkdir(parents=True, exist_ok=True)
        try:
            if sys.platform == "win32":
                subprocess.Popen(["explorer", str(path)])
            else:
                subprocess.Popen(["xdg-open", str(path)])
        except Exception:
            logger.exception("Failed to open data folder")

    def _clean_temp_files(self) -> None:
        """Wipe ``data/tmp/`` (downloads, intermediate WAVs, chunk dirs).

        Safe to call any time — running tasks write into per-uuid subpaths
        that we recreate on next download. ``history.db`` is
        deliberately spared.
        """
        import shutil

        tmp = config.temp_dir
        if not tmp.exists():
            logger.info("temp dir doesn't exist, nothing to clean")
            return
        bytes_freed = 0
        for entry in tmp.iterdir():
            try:
                if entry.is_dir():
                    bytes_freed += sum(
                        f.stat().st_size for f in entry.rglob("*") if f.is_file()
                    )
                    shutil.rmtree(entry, ignore_errors=True)
                elif entry.is_file():
                    bytes_freed += entry.stat().st_size
                    entry.unlink(missing_ok=True)
            except OSError:
                logger.debug("could not remove %s", entry, exc_info=True)
        logger.info("Freed %.1f MB from %s", bytes_freed / 1024 / 1024, tmp)

    def _quit(self) -> None:
        self._quitting = True
        if self._coach_window is not None and _winfo_alive(self._coach_window):
            self._coach_window.close()
        electronic = getattr(self, "_electronic_coach_window", None)
        if electronic is not None and _winfo_alive(electronic):
            electronic.close()
        # Tearing the root down here triggers the ``finally`` in ``run``.
        try:
            self.root.quit()
        except Exception:
            pass
        try:
            self.root.destroy()
        except Exception:
            pass

    # ----- shutdown -----------------------------------------------------

    def shutdown(self) -> None:
        """Best-effort tear-down with hard timeouts.

        Order matters: stop external callers (dictation, tray) before
        joining the asyncio thread; destroy the Tk root last so anything
        still calling ``root.after`` from a daemon thread doesn't blow up.
        """
        logger.info("Shutting down VoiceType Studio")

        # 1. stop accepting external triggers
        try:
            self.dictation.stop()
        except Exception:
            pass
        try:
            self.tray.stop()
        except Exception:
            pass

        # 1b. close the live-subtitles window (if it was ever opened) so its
        # capture threads and paid Deepgram sockets stop cleanly
        live = sys.modules.get("desktop.live_subtitles")
        if live is not None:
            try:
                live.shutdown()
            except Exception:
                pass
        coach = getattr(self, "_coach_window", None)
        if coach is not None:
            coach.stop_session()
        electronic = getattr(self, "_electronic_coach_window", None)
        if electronic is not None:
            electronic.stop_session()

        # 2. drain the asyncio loop
        try:
            self.bot_loop.call_soon_threadsafe(self.bot_loop.stop)
            self._bot_thread.join(timeout=self.SHUTDOWN_TIMEOUT_S)
        except Exception:
            pass

        # 3. cancel pending GigaAM calls
        try:
            self.asr_executor.shutdown(wait=False, cancel_futures=True)
        except Exception:
            pass

        # 4. destroy windows + root
        try:
            self.overlay.destroy()
        except Exception:
            pass
        try:
            self.root.destroy()
        except Exception:
            pass

        logger.info("Shutdown complete")

        # 5. The executor's worker isn't a daemon, so Python would wait for
        # a running warm-up (up to ~30 s) before exiting. Nothing else is
        # in it — queued calls were cancelled above — so don't wait. Only
        # on a normal quit (a crash must still surface) and only with the
        # model already cached: gigaam downloads straight into the final
        # .ckpt, and killing that leaves a truncated file that fails the
        # checksum on every later launch.
        if self._quitting and self._model_cached and not self._warm_up.done():
            logging.shutdown()
            os._exit(0)


# --- helpers ---------------------------------------------------------------


def _winfo_alive(widget) -> bool:
    """``winfo_exists`` returns truthy/falsy ints; wrap with try in case the
    widget is half-destroyed and the call itself raises."""
    try:
        return bool(widget.winfo_exists())
    except Exception:
        return False


def main() -> None:
    # Console is invisible in the packaged app — keep a rotating file log so
    # paid calls (SpeechKit, LLM) can be audited afterwards.
    config.ensure_dirs()
    log_dir = config.data_dir / "logs"
    log_dir.mkdir(parents=True, exist_ok=True)
    logging.basicConfig(
        level=logging.INFO,
        format="%(asctime)s %(levelname)s %(name)s: %(message)s",
        handlers=[
            logging.StreamHandler(),
            RotatingFileHandler(
                log_dir / "app.log", maxBytes=2_000_000, backupCount=3, encoding="utf-8",
            ),
        ],
    )
    if not single_instance.acquire():
        single_instance.show_already_running_dialog()
        return
    App().run()


if __name__ == "__main__":
    main()
