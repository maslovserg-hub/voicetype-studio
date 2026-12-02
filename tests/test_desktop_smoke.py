"""Smoke tests for the desktop UI layer.

Most desktop modules need a real Windows GUI environment to actually run
(tk root, system tray, audio device, global hotkey). These tests stay at
the import + pure-function level — anything heavier is verified manually
against the running app per the plan's Этап 3 acceptance.
"""

from __future__ import annotations

import sys

import pytest


def test_desktop_modules_import() -> None:
    """All desktop submodules import without instantiating GUI objects."""
    from desktop import autostart, dictation, overlay, single_instance, tray

    # Public symbols exist.
    assert callable(single_instance.acquire)
    assert callable(autostart.is_enabled)
    assert callable(autostart.set_enabled)
    assert callable(autostart.toggle)
    assert callable(tray.build_tray)
    assert callable(dictation.clean_dictation_text)
    assert overlay.Overlay is not None
    assert dictation.DictationListener is not None


def test_no_residual_bot_imports() -> None:
    """Same guard rail as core/: no leftover ``from bot.*``."""
    import desktop  # noqa: F401

    # Touch each submodule so it shows up in sys.modules.
    from desktop import autostart, dictation, overlay, single_instance, tray  # noqa: F401

    for name, module in list(sys.modules.items()):
        if not name.startswith("desktop"):
            continue
        src = getattr(module, "__file__", None)
        if not src:
            continue
        with open(src, "r", encoding="utf-8") as f:
            text = f.read()
        for forbidden in ("from bot.", "import bot."):
            assert forbidden not in text, f"{name} still references {forbidden!r}"


def test_clean_dictation_text_drops_short_latin() -> None:
    """Latin tokens shorter than 3 chars or vowel-poor are dropped.

    Behaviour copied verbatim from Voice Type — anything with fewer than 2
    vowels (like ``world`` or ``xyz``) is treated as ASR noise, while
    whitelist words (``and``, ``ok`` …) survive.
    """
    from desktop.dictation import clean_dictation_text

    # ``xyz`` (no vowels) dropped; ``and`` (whitelist) kept.
    assert clean_dictation_text("привет xyz и and мир") == "привет и and мир"
    # ``audio`` (4 vowels) and ``video`` (3 vowels) survive.
    assert clean_dictation_text("audio video") == "audio video"
    # Phantom 'ы' glued to the start of a Russian word gets stripped.
    # (The regex requires no space — ``"ы привет"`` would survive.)
    assert clean_dictation_text("ыпривет") == "привет"
    # Standalone 'ы' separated by space is left alone.
    assert clean_dictation_text("ну ы привет") == "ну ы привет"


def test_clean_dictation_text_collapses_whitespace() -> None:
    from desktop.dictation import clean_dictation_text

    assert clean_dictation_text("слово   ещё    одно") == "слово ещё одно"


def test_single_instance_idempotent() -> None:
    """Calling acquire() twice from the same process yields True both times."""
    from desktop import single_instance

    assert single_instance.acquire("VoiceTypeStudio_test_idempotent") is True
    assert single_instance.acquire("VoiceTypeStudio_test_idempotent") is True


def test_autostart_is_enabled_returns_bool() -> None:
    """Read-only check shouldn't raise even if the registry value is absent."""
    from desktop import autostart

    result = autostart.is_enabled()
    assert isinstance(result, bool)


@pytest.mark.skipif(sys.platform != "win32", reason="Windows-only smoke")
def test_dictation_constants_match_voice_type() -> None:
    """Audio-pipeline tunables must stay 1:1 with the standalone Voice Type."""
    from desktop import dictation

    assert dictation.SAMPLE_RATE == 16000
    assert dictation.BLOCKSIZE == 1600
    assert dictation.SILENCE_BLK == 15
    assert dictation.MAX_BLOCKS == 150


def test_overlay_class_attributes() -> None:
    """Overlay's geometry/colour constants survived the refactor."""
    from desktop.overlay import Overlay

    assert Overlay.W == 72 and Overlay.H == 38
    assert Overlay.N_BARS == 5
    assert Overlay.ACCENT.startswith("#")


def test_transcriber_has_transcribe_array() -> None:
    """The dictation path needs a sync entry into core.Transcriber."""
    from core import Transcriber

    assert callable(Transcriber.transcribe_array)


def test_tray_menu_has_single_transcriptor_entry() -> None:
    """История lives inside the Transcriptor window — the tray keeps one
    entry point for it. Without the optional callbacks, Настройки and
    О программе are simply absent (they're opt-in via ``build_tray``)."""
    from desktop.tray import build_tray

    noop = lambda: None  # noqa: E731
    icon = build_tray(on_open_transcriptor=noop, on_quit=noop)
    texts = [item.text for item in icon.menu.items if item.text]
    assert "Транскриптор" in texts
    for gone in ("Открыть транскриптор", "История…", "Настройки…"):
        assert gone not in texts


def test_tray_menu_full_shape() -> None:
    """With every callback wired (as main.py does), the tray menu matches
    the spec exactly: Транскриптор / Настройки / Автозапуск /
    О программе / Выход — and never «Папка с данными» or «Очистить
    временные файлы», which moved into Settings → Обслуживание."""
    from desktop.tray import build_tray

    noop = lambda: None  # noqa: E731
    icon = build_tray(
        on_open_transcriptor=noop,
        on_quit=noop,
        on_open_settings=noop,
        on_about=noop,
    )
    texts = [item.text for item in icon.menu.items if item.text]
    for expected in (
        "Транскриптор",
        "Настройки",
        "Запускать с Windows",
        "О программе",
        "Выход",
    ):
        assert expected in texts, texts
    for gone in ("VoiceType Studio", "Папка с данными", "Очистить временные файлы"):
        assert gone not in texts


def test_tray_menu_live_subtitles_right_after_transcriptor() -> None:
    """«Живые субтитры» — отдельный пункт сразу под «Транскриптором»;
    без колбэка пункта нет."""
    from desktop.tray import build_tray

    noop = lambda: None  # noqa: E731
    icon = build_tray(
        on_open_transcriptor=noop, on_quit=noop,
        on_open_settings=noop, on_open_live_subtitles=noop,
    )
    texts = [item.text for item in icon.menu.items if item.text]
    assert texts.index("Живые субтитры") == texts.index("Транскриптор") + 1, texts

    bare = build_tray(on_open_transcriptor=noop, on_quit=noop)
    assert "Живые субтитры" not in [i.text for i in bare.menu.items if i.text]


def test_dictation_watchdog_reopens_dead_stream() -> None:
    """Watchdog must reopen a stream whose ``.active`` flipped to False.

    Real failure mode this guards: Game Bar mic privacy toggle aborts the
    PortAudio stream silently — the app stays alive in tray with a dead
    stream until manually restarted. The watchdog should detect this and
    call ``_open_mic_stream`` to get audio flowing again.
    """
    from desktop.dictation import DictationListener

    class _FakeStream:
        def __init__(self) -> None:
            self.active = True

        def stop(self) -> None:
            self.active = False

        def close(self) -> None:
            self.active = False

    listener = DictationListener(transcribe_fn=lambda a, sr: "", overlay=None)
    listener._mic_stream = _FakeStream()

    # Liveness check matches what watchdog calls.
    assert listener._stream_alive() is True

    # Simulate PortAudio aborting the stream.
    listener._mic_stream.active = False
    assert listener._stream_alive() is False

    # _open_mic_stream is what the watchdog calls. Patch sounddevice import
    # so we don't touch real hardware in the test.
    import sys
    import types

    fake_sd = types.ModuleType("sounddevice")
    opened: list[_FakeStream] = []

    def _InputStream(**kwargs):  # noqa: ARG001 — match real signature loosely
        s = _FakeStream()
        opened.append(s)
        # Real sounddevice streams expose start() too.
        s.start = lambda: None  # type: ignore[attr-defined]
        return s

    fake_sd.InputStream = _InputStream  # type: ignore[attr-defined]
    saved = sys.modules.get("sounddevice")
    sys.modules["sounddevice"] = fake_sd
    try:
        assert listener._open_mic_stream() is True
    finally:
        if saved is not None:
            sys.modules["sounddevice"] = saved
        else:
            sys.modules.pop("sounddevice", None)

    assert opened, "watchdog reopen path must construct a fresh InputStream"
    assert listener._stream_alive() is True


def test_dictation_open_mic_stream_swallows_failure() -> None:
    """If sounddevice raises (no device, blocked by privacy), return False.

    The watchdog backs off and keeps trying — but only if ``_open_mic_stream``
    doesn't propagate the exception out of the watchdog thread.
    """
    import sys
    import types

    from desktop.dictation import DictationListener

    fake_sd = types.ModuleType("sounddevice")

    def _InputStream(**kwargs):  # noqa: ARG001
        raise RuntimeError("Error opening InputStream: Device unavailable")

    fake_sd.InputStream = _InputStream  # type: ignore[attr-defined]

    listener = DictationListener(transcribe_fn=lambda a, sr: "", overlay=None)
    saved = sys.modules.get("sounddevice")
    sys.modules["sounddevice"] = fake_sd
    try:
        assert listener._open_mic_stream() is False
    finally:
        if saved is not None:
            sys.modules["sounddevice"] = saved
        else:
            sys.modules.pop("sounddevice", None)
    assert listener._mic_stream is None


def test_clean_dictation_text_drops_hesitations() -> None:
    from desktop.dictation import clean_dictation_text

    assert clean_dictation_text(
        "Так, послушай меня. Э-э-э, как сделать так? Чтобы много всяких, "
        "получается, э-э-. вот этих вот."
    ) == (
        "Так, послушай меня. Как сделать так? Чтобы много всяких, "
        "получается, вот этих вот."
    )
    assert clean_dictation_text("ну ээ давай мм сделаем эм это") == "ну давай сделаем это"
    assert clean_dictation_text("Фильтр по э.") == "Фильтр по."
    assert clean_dictation_text("а-а-а, понял") == "понял"
    # Real words that merely start with these letters survive.
    assert clean_dictation_text("а это эхо, мама") == "а это эхо, мама"


def test_dictation_types_words_in_order_without_using_clipboard(monkeypatch) -> None:
    import struct
    from types import SimpleNamespace

    import pytest

    from desktop import dictation

    api = dictation._win32()
    if api is None:
        pytest.skip("Win32 SendInput structures are only available on Windows")
    events = []

    def send_input(count, inputs, size):
        assert size == api["ctypes"].sizeof(api["INPUT"])
        pressed, released = inputs[::2], inputs[1::2]
        for down, up in zip(pressed, released, strict=True):
            assert down.type == up.type == 1
            assert down.u.ki.wVk == up.u.ki.wVk == 0
            assert down.u.ki.wScan == up.u.ki.wScan
            assert (down.u.ki.dwFlags, up.u.ki.dwFlags) == (0x0004, 0x0006)
        text = b"".join(struct.pack("<H", key.u.ki.wScan) for key in pressed)
        events.append(text.decode("utf-16-le"))
        return count

    api["u32"] = SimpleNamespace(GetForegroundWindow=lambda: 1, SendInput=send_input)
    monkeypatch.setattr(dictation, "time", SimpleNamespace(sleep=events.append))

    dictation._type_text(api, "Так, отделяй. Да 🙂", target_hwnd=1)

    assert events == ["Так, ", 0.05, "отделяй. ", 0.05, "Да ", 0.05, "🙂 "]
