"""Local capture, phrase boundaries, and timings for a coaching call."""

from __future__ import annotations

import itertools
import json
import threading
from collections import deque
from concurrent.futures import Executor, Future
from dataclasses import dataclass
from datetime import datetime, timezone
from pathlib import Path
from queue import Queue
from time import perf_counter
from uuid import uuid4

import numpy as np

SAMPLE_RATE = 16000
BLOCK_SIZE = 1600
PAUSE_BLOCKS = 7
MAX_PHRASE_BLOCKS = 120
CONVERSATION_PAUSE_BLOCKS = 11
CONVERSATION_MAX_PHRASE_BLOCKS = 600
MIN_VOICE_BLOCKS = 3
MAX_PENDING_PHRASES = 8
MIN_RMS = 0.004
ECHO_HOLD_SECONDS = 0.6

SPEAKER_NAMES = {"coach": "Коуч", "client": "Клиент"}


def milliseconds(seconds: float) -> float:
    return round(seconds * 1000, 1)


def _conversation_chunks(audio: np.ndarray):
    """Keep GigaAM inputs short and prefer a quiet cut near each limit."""
    limit = 22 * SAMPLE_RATE
    while len(audio) > limit:
        end = min(range(limit, limit - 2 * SAMPLE_RATE, -BLOCK_SIZE),
                  key=lambda cut: float(np.mean(np.square(audio[cut - BLOCK_SIZE:cut]))))
        yield audio[:end]
        audio = audio[end:]
    yield audio


@dataclass(frozen=True)
class Phrase:
    audio: np.ndarray
    start: float
    end: float
    reason: str


@dataclass(frozen=True)
class Turn:
    id: int
    speaker: str
    start: float
    end: float
    text: str
    ready_at: float = 0.0


class PhraseBuffer:
    """Keep 200 ms of lead-in and close a phrase after a pause."""

    def __init__(self, *, pause_blocks: int = PAUSE_BLOCKS,
                 max_phrase_blocks: int = MAX_PHRASE_BLOCKS) -> None:
        self._pause_blocks = pause_blocks
        self._max_phrase_blocks = max_phrase_blocks
        self._lead = deque(maxlen=2)
        self._blocks: list[np.ndarray] = []
        self._start = self._end = 0.0
        self._quiet = self._voiced = 0
        self.short_phrases = 0

    def feed(self, block: np.ndarray, *, voiced: bool, block_end: float) -> Phrase | None:
        if not self._blocks:
            if not voiced:
                self._lead.append(block)
                return None
            samples = len(block) + sum(len(item) for item in self._lead)
            self._start = block_end - samples / SAMPLE_RATE
            self._blocks.extend(self._lead)
            self._lead.clear()

        self._blocks.append(block)
        if voiced:
            self._end = block_end
            self._voiced += 1
            self._quiet = 0
        else:
            self._quiet += 1

        if self._quiet >= self._pause_blocks:
            return self.finish("pause")
        if len(self._blocks) >= self._max_phrase_blocks:
            return self.finish("limit")
        return None

    def finish(self, reason: str) -> Phrase | None:
        if not self._blocks:
            return None
        phrase = None
        if self._voiced >= MIN_VOICE_BLOCKS:
            # Retain up to 200 ms of trailing audio, not the entire pause.
            stop = len(self._blocks) - max(0, self._quiet - 2)
            phrase = Phrase(np.concatenate(self._blocks[:stop]), self._start, self._end, reason)
        else:
            self.short_phrases += 1
        self._blocks.clear()
        self._quiet = self._voiced = 0
        return phrase


class SessionTrace:
    """One JSONL file per session. Callers pass only operational metadata."""

    def __init__(self, directory: Path) -> None:
        directory.mkdir(parents=True, exist_ok=True)
        stamp = datetime.now().strftime("%Y%m%d-%H%M%S")
        self.path = directory / f"{stamp}-{uuid4().hex[:8]}.jsonl"
        self.path.touch(exist_ok=False)
        self.start = perf_counter()
        self._lock = threading.Lock()
        self.failed = threading.Event()

    def write(self, event: str, **fields) -> None:
        with self._lock:
            try:
                with self.path.open("a", encoding="utf-8") as file:
                    row = {"event": event, "at_ms": milliseconds(perf_counter() - self.start), **fields}
                    file.write(json.dumps(row, ensure_ascii=False) + "\n")
            except OSError:
                self.failed.set()


class CoachSession:
    def __init__(self, log_dir: Path, executor: Executor, transcribe, *,
                 trace: SessionTrace | None = None, listen_gate: threading.Event | None = None) -> None:
        self.trace = trace if trace is not None else SessionTrace(log_dir)
        self._listen_gate = listen_gate
        self._pause_blocks = PAUSE_BLOCKS if listen_gate is None else CONVERSATION_PAUSE_BLOCKS
        self._max_phrase_blocks = MAX_PHRASE_BLOCKS if listen_gate is None else CONVERSATION_MAX_PHRASE_BLOCKS
        self.turns: Queue[Turn] = Queue()
        self.issues: Queue[str] = Queue()
        self._executor = executor
        self._transcribe = transcribe
        self._stop = threading.Event()
        self._closed = threading.Event()
        self._slots = threading.BoundedSemaphore(MAX_PENDING_PHRASES)
        self._lock = threading.Lock()
        self._futures: set[Future] = set()
        self._captures: list[threading.Thread] = []
        self._ids = itertools.count(1)
        self._client_loud_until = 0.0
        self.trace.write("session_started", sample_rate=SAMPLE_RATE, block_ms=100,
                         pause_ms=self._pause_blocks * 100, max_pending=MAX_PENDING_PHRASES)

    def start_capture(self, sources, *, speakers: bool) -> None:
        self.trace.write("capture_requested", echo_gate=speakers)
        self._captures = [
            threading.Thread(target=self._capture, args=(speaker, factory, speakers),
                             name=f"coach-capture-{speaker}", daemon=True)
            for speaker, factory in sources.items()
        ]
        for thread in self._captures:
            thread.start()

    def stop(self) -> None:
        if not self._stop.is_set():
            self._stop.set()
            self.trace.write("capture_stop_requested")

    def close(self) -> None:
        self._closed.set()
        self.stop()
        with self._lock:
            pending = list(self._futures)
        for future in pending:
            future.cancel()
        self.trace.write("session_closed")

    @property
    def finished(self) -> bool:
        with self._lock:
            return not any(thread.is_alive() for thread in self._captures) and not self._futures

    def submit(self, speaker: str, phrase: Phrase) -> None:
        ready = perf_counter()
        turn_id = next(self._ids)
        if not self._slots.acquire(blocking=False):
            self.trace.write("phrase_dropped", speaker=speaker, turn_id=turn_id, reason="queue_full")
            self.issues.put("Распознавание не успевает: пропущен фрагмент.")
            return
        self.trace.write("phrase_ready", turn_id=turn_id, speaker=speaker, reason=phrase.reason,
                         start_ms=milliseconds(phrase.start - self.trace.start),
                         end_ms=milliseconds(phrase.end - self.trace.start),
                         audio_ms=milliseconds(len(phrase.audio) / SAMPLE_RATE),
                         segmentation_ms=milliseconds(ready - phrase.end))
        with self._lock:
            if self._closed.is_set():
                self._slots.release()
                return
            try:
                future = self._executor.submit(self._recognize, speaker, phrase, turn_id, ready)
            except RuntimeError as exc:
                self._slots.release()
                self.trace.write("asr_error", turn_id=turn_id, error_type=type(exc).__name__)
                self.issues.put("Распознаватель недоступен.")
                return
            self._futures.add(future)
        future.add_done_callback(self._finished)

    def _finished(self, future: Future) -> None:
        with self._lock:
            self._futures.discard(future)
        self._slots.release()

    def _recognize(self, speaker: str, phrase: Phrase, turn_id: int, ready: float) -> None:
        started = perf_counter()
        self.trace.write("asr_started", turn_id=turn_id, queue_ms=milliseconds(started - ready))
        try:
            chunks = (phrase.audio,) if self._listen_gate is None else _conversation_chunks(phrase.audio)
            parts = (self._transcribe(chunk, SAMPLE_RATE).strip() for chunk in chunks)
            text = " ".join(part for part in parts if part)
        except Exception as exc:
            self.trace.write("asr_error", turn_id=turn_id, error_type=type(exc).__name__,
                             asr_ms=milliseconds(perf_counter() - started))
            self.issues.put(f"{SPEAKER_NAMES[speaker]}: ошибка распознавания.")
            return
        done = perf_counter()
        self.trace.write("asr_finished", turn_id=turn_id, asr_ms=milliseconds(done - started),
                         end_to_result_ms=milliseconds(done - phrase.end), chars=len(text))
        if (text or self._listen_gate is not None) and not self._closed.is_set():
            self.turns.put(Turn(turn_id, speaker, phrase.start, phrase.end, text, done))

    def mark_shown(self, turn: Turn) -> None:
        shown = perf_counter()
        self.trace.write("turn_shown", turn_id=turn.id,
                         ui_queue_ms=milliseconds(shown - turn.ready_at),
                         end_to_ui_ms=milliseconds(shown - turn.end))

    def _capture(self, speaker: str, factory, speakers: bool) -> None:
        buffer = PhraseBuffer(pause_blocks=self._pause_blocks, max_phrase_blocks=self._max_phrase_blocks)
        opening = perf_counter()
        last_report = opening
        blocks = suppressed = 0
        peak = 0.0
        try:
            with factory().recorder(samplerate=SAMPLE_RATE, channels=1) as recorder:
                self.trace.write("capture_opened", speaker=speaker,
                                 open_ms=milliseconds(perf_counter() - opening))
                while not self._stop.is_set():
                    block = np.asarray(recorder.record(numframes=BLOCK_SIZE), dtype=np.float32)
                    if block.ndim > 1:
                        block = block.mean(axis=1)
                    end = perf_counter()
                    if not block.size:
                        continue
                    if self._listen_gate is not None and not self._listen_gate.is_set():
                        continue
                    level = float(np.sqrt(np.mean(np.square(block))))
                    voiced = level >= MIN_RMS
                    blocks += 1
                    peak = max(peak, level)
                    if speakers and speaker == "client" and voiced:
                        self._client_loud_until = end + ECHO_HOLD_SECONDS
                    if speakers and speaker == "coach" and end < self._client_loud_until:
                        suppressed += 1
                        block = np.zeros_like(block)
                        voiced = False
                    phrase = buffer.feed(block, voiced=voiced, block_end=end)
                    if phrase is not None:
                        if self._listen_gate is not None:
                            self._listen_gate.clear()
                        self.submit(speaker, phrase)
                    if end - last_report >= 5:
                        self.trace.write("capture_stats", speaker=speaker, blocks=blocks,
                                         echo_suppressed=suppressed, peak_rms=round(peak, 5),
                                         short_phrases=buffer.short_phrases)
                        last_report = end
        except Exception as exc:
            self.trace.write("capture_error", speaker=speaker, error_type=type(exc).__name__)
            self.issues.put(f"{SPEAKER_NAMES[speaker]}: ошибка захвата звука.")
        finally:
            phrase = buffer.finish("stop")
            if phrase is not None and not self._closed.is_set():
                self.submit(speaker, phrase)
            self.trace.write("capture_closed", speaker=speaker, blocks=blocks,
                             echo_suppressed=suppressed, peak_rms=round(peak, 5),
                             short_phrases=buffer.short_phrases)
