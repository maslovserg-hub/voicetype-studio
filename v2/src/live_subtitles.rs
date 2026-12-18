use crate::asr::AsrEngine;
use crate::audio::{
    compute_rms, has_speech_energy, max_block_rms, normalize, trim_trailing_silence, BLOCKSIZE,
    CONFIDENT_SPEECH_RMS_TH, SAMPLE_RATE, SILENCE_TH,
};
use crate::settings::{AsrModel, Settings};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::SampleFormat;
use serde::Serialize;
use serde_json::json;
use std::io::Write;
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const LIVE_SILENCE_BLK: usize = 8; // 0.8 s pause -> flush
const LIVE_MAX_BLOCKS: usize = 70; // 7 s max per subtitle chunk
const ECHO_GATE_MS: u64 = 1200; // mute mic for 1.2s after partner speaks

static NEXT_SUB_ID: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Serialize)]
pub struct SubtitleEvent {
    pub id: u64,
    pub speaker: String, // "partner" | "me"
    pub original: String,
    pub translated: Option<String>,
    pub translate_provider: Option<String>,
    pub translate_error: Option<String>,
    pub timestamp: String,
    pub is_partial: bool,
}

#[derive(Clone, Serialize)]
pub struct SubtitleLevels {
    pub partner: f32,
    pub me: f32,
}

pub struct LiveSubtitlesController {
    running: Arc<AtomicBool>,
    pub partner_enabled: Arc<AtomicBool>,
    pub me_enabled: Arc<AtomicBool>,
    pub speakers_mode: Arc<AtomicBool>,
    partner_level: Arc<AtomicU32>,
    me_level: Arc<AtomicU32>,
}

impl LiveSubtitlesController {
    pub fn new() -> Self {
        Self {
            running: Arc::new(AtomicBool::new(false)),
            partner_enabled: Arc::new(AtomicBool::new(true)),
            me_enabled: Arc::new(AtomicBool::new(true)),
            speakers_mode: Arc::new(AtomicBool::new(true)),
            partner_level: Arc::new(AtomicU32::new(0)),
            me_level: Arc::new(AtomicU32::new(0)),
        }
    }

    pub fn stop(&self) {
        self.running.store(false, Ordering::SeqCst);
        self.partner_level.store(0, Ordering::Relaxed);
        self.me_level.store(0, Ordering::Relaxed);
    }

    pub fn set_options(&self, partner: bool, me: bool, speakers: bool) {
        self.partner_enabled.store(partner, Ordering::SeqCst);
        self.me_enabled.store(me, Ordering::SeqCst);
        self.speakers_mode.store(speakers, Ordering::SeqCst);
    }

    pub fn start<F, L>(
        &self,
        partner_lang: String,
        asr: Arc<AsrEngine>,
        settings: Settings,
        use_local_partner: bool,
        active_asr_model: AsrModel,
        on_subtitle: F,
        on_levels: L,
    ) -> Result<(), String>
    where
        F: Fn(SubtitleEvent) + Send + Sync + 'static,
        L: Fn(SubtitleLevels) + Send + Sync + 'static,
    {
        if self.running.swap(true, Ordering::SeqCst) {
            return Ok(());
        }

        let lang_supported_locally = matches!(partner_lang.as_str(), "английский" | "русский");
        let run_local_partner =
            use_local_partner && active_asr_model == AsrModel::V4 && lang_supported_locally;
        if use_local_partner && !run_local_partner && settings.deepgram_api_key.trim().is_empty() {
            self.running.store(false, Ordering::SeqCst);
            if active_asr_model != AsrModel::V4 {
                return Err("Локальное распознавание собеседника требует модель GigaAM v4. Выберите GigaAM v4 в Настройках и перезапустите приложение, либо переключитесь на Deepgram.".to_string());
            } else {
                return Err("Локально (GigaAM v4) поддерживаются только русский и английский. Для других языков переключитесь на Deepgram и укажите ключ в Настройках.".to_string());
            }
        }
        if !run_local_partner && settings.deepgram_api_key.trim().is_empty() {
            self.running.store(false, Ordering::SeqCst);
            return Err("Чтобы работали Живые субтитры, укажите ключ Deepgram в Настройках (значок шестерёнки в главном окне).".to_string());
        }

        let running = self.running.clone();
        let on_sub = Arc::new(on_subtitle);
        let last_partner_ms = Arc::new(AtomicU64::new(0));

        // Levels emitter thread (60 ms cadence)
        {
            let running = running.clone();
            let pl = self.partner_level.clone();
            let ml = self.me_level.clone();
            thread::spawn(move || {
                while running.load(Ordering::Relaxed) {
                    on_levels(SubtitleLevels {
                        partner: f32::from_bits(pl.load(Ordering::Relaxed)),
                        me: f32::from_bits(ml.load(Ordering::Relaxed)),
                    });
                    thread::sleep(Duration::from_millis(60));
                }
                on_levels(SubtitleLevels {
                    partner: 0.0,
                    me: 0.0,
                });
            });
        }

        // Thread 1: Partner (WASAPI loopback -> Deepgram -> DeepSeek to Russian)
        {
            let running = running.clone();
            let enabled = self.partner_enabled.clone();
            let level = self.partner_level.clone();
            let settings = settings.clone();
            let on_sub = on_sub.clone();
            let last_partner_ms = last_partner_ms.clone();
            let partner_lang = partner_lang.clone();
            let partner_asr = if run_local_partner {
                Some(asr.clone())
            } else {
                None
            };
            thread::Builder::new()
                .name("live-subs-partner".into())
                .spawn(move || {
                    if let Err(e) = run_partner_loopback(
                        running.clone(),
                        enabled,
                        level,
                        partner_lang,
                        settings,
                        on_sub,
                        last_partner_ms,
                        partner_asr,
                    ) {
                        log::error!("Partner loopback error: {e}");
                    }
                    running.store(false, Ordering::SeqCst);
                })
                .map_err(|e| format!("Failed to spawn partner thread: {e}"))?;
        }

        // Thread 2: Me (Microphone with EchoGate -> local GigaAM RU -> DeepSeek to partner_lang)
        {
            let running = running.clone();
            let enabled = self.me_enabled.clone();
            let speakers = self.speakers_mode.clone();
            let level = self.me_level.clone();
            let settings = settings.clone();
            let on_sub = on_sub.clone();
            let last_partner_ms = last_partner_ms.clone();
            thread::Builder::new()
                .name("live-subs-me".into())
                .spawn(move || {
                    if let Err(e) = run_me_mic(
                        running.clone(),
                        enabled,
                        speakers,
                        level,
                        partner_lang,
                        asr,
                        settings,
                        on_sub,
                        last_partner_ms,
                    ) {
                        log::error!("Me mic error: {e}");
                    }
                })
                .map_err(|e| format!("Failed to spawn mic thread: {e}"))?;
        }

        Ok(())
    }
}

fn emit_finalize_only(
    on_sub: &Arc<dyn Fn(SubtitleEvent) + Send + Sync>,
    existing_id: u64,
    speaker: &str,
) {
    if existing_id != 0 {
        on_sub(SubtitleEvent {
            id: existing_id,
            speaker: speaker.to_string(),
            original: String::new(),
            translated: None,
            translate_provider: None,
            translate_error: None,
            timestamp: chrono::Local::now().format("%H:%M:%S").to_string(),
            is_partial: false,
        });
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn run_partner_loopback(
    running: Arc<AtomicBool>,
    enabled: Arc<AtomicBool>,
    level: Arc<AtomicU32>,
    partner_lang: String,
    settings: Settings,
    on_sub: Arc<dyn Fn(SubtitleEvent) + Send + Sync>,
    last_partner_ms: Arc<AtomicU64>,
    partner_asr: Option<Arc<AsrEngine>>,
) -> Result<(), String> {
    let partner_target_lang = if partner_lang == "русский" {
        "английский".to_string()
    } else {
        "русский".to_string()
    };
    let host = cpal::default_host();
    let device = host
        .default_output_device()
        .ok_or_else(|| "Не найдено системное аудиоустройство вывода".to_string())?;
    let default_cfg = device
        .default_output_config()
        .map_err(|e| format!("Не удалось получить конфиг системного звука: {e}"))?;

    let channels = default_cfg.channels() as usize;
    let src_rate = default_cfg.sample_rate().0;
    let sample_format = default_cfg.sample_format();
    let config: cpal::StreamConfig = default_cfg.into();

    let blocks: Arc<Mutex<Vec<Vec<f32>>>> = Arc::new(Mutex::new(Vec::new()));
    let silence_cnt: Arc<Mutex<usize>> = Arc::new(Mutex::new(0));
    let worker_lock: Arc<Mutex<()>> = Arc::new(Mutex::new(()));
    let current_sub_id = Arc::new(AtomicU64::new(0));

    let flush_audio = {
        let blocks = blocks.clone();
        let silence_cnt = silence_cnt.clone();
        let settings = settings.clone();
        let on_sub = on_sub.clone();
        let worker_lock = worker_lock.clone();
        let partner_asr = partner_asr.clone();
        let current_sub_id = current_sub_id.clone();
        let partner_target_lang = partner_target_lang.clone();

        Arc::new(move || {
            let mut b = blocks.lock().unwrap();
            if b.is_empty() {
                return;
            }
            let existing_id = current_sub_id.swap(0, Ordering::SeqCst);
            let total: usize = b.iter().map(|x| x.len()).sum();
            let mut audio = Vec::with_capacity(total);
            for chunk in b.drain(..) {
                audio.extend_from_slice(&chunk);
            }
            *silence_cnt.lock().unwrap() = 0;
            drop(b);

            let settings = settings.clone();
            let on_sub = on_sub.clone();
            let worker_lock = worker_lock.clone();
            let partner_asr = partner_asr.clone();
            let partner_target_lang = partner_target_lang.clone();

            thread::spawn(move || {
                let trimmed = trim_trailing_silence(&audio);
                let duration_sec = trimmed.len() as f32 / SAMPLE_RATE as f32;
                if duration_sec < 0.4 {
                    emit_finalize_only(&on_sub, existing_id, "partner");
                    return;
                }
                if !has_speech_energy(&trimmed) {
                    emit_finalize_only(&on_sub, existing_id, "partner");
                    return;
                }
                let peak_rms = max_block_rms(&trimmed);
                let norm = normalize(trimmed);
                let res: Result<String, String> = {
                    let guard = worker_lock.lock().unwrap();
                    let res = if let Some(ref local_asr) = partner_asr {
                        Ok::<String, String>(local_asr.transcribe(&norm, SAMPLE_RATE))
                    } else {
                        transcribe_deepgram(&norm, SAMPLE_RATE, settings.deepgram_api_key.trim())
                    };
                    drop(guard);
                    res
                };
                match res {
                    Ok(orig) if !orig.is_empty() => {
                        if crate::text_clean::is_ghost_hallucination(&orig)
                            || (duration_sec < 2.0
                                && crate::text_clean::is_soft_ghost_word(&orig)
                                && peak_rms < CONFIDENT_SPEECH_RMS_TH)
                        {
                            log::debug!("Live subtitles (partner): dropped ghost {:?}", orig);
                            emit_finalize_only(&on_sub, existing_id, "partner");
                            return;
                        }
                        let id = if existing_id != 0 {
                            existing_id
                        } else {
                            NEXT_SUB_ID.fetch_add(1, Ordering::Relaxed)
                        };
                        let ts = chrono::Local::now().format("%H:%M:%S").to_string();
                        on_sub(SubtitleEvent {
                            id,
                            speaker: "partner".to_string(),
                            original: orig.clone(),
                            translated: None,
                            translate_provider: None,
                            translate_error: None,
                            timestamp: ts.clone(),
                            is_partial: false,
                        });
                        if partner_target_lang == "русский" && has_cyrillic(&orig) {
                            return;
                        }
                        let (translated, translate_provider, translate_error) =
                            if !settings.deepseek_api_key.trim().is_empty() {
                                match translate_deepseek(
                                    &orig,
                                    &partner_target_lang,
                                    settings.deepseek_api_key.trim(),
                                ) {
                                    Ok(t) => {
                                        (Some(t), Some("DeepSeek".to_string()), None)
                                    }
                                    Err(e) => (None, None, Some(e)),
                                }
                            } else {
                                match crate::summarizer::translate_free(
                                    &orig,
                                    &partner_target_lang,
                                ) {
                                    Ok((t, prov)) => {
                                        (Some(t), Some(prov.to_string()), None)
                                    }
                                    Err(e) => (None, None, Some(e)),
                                }
                            };
                        on_sub(SubtitleEvent {
                            id,
                            speaker: "partner".to_string(),
                            original: orig,
                            translated,
                            translate_provider,
                            translate_error,
                            timestamp: ts,
                            is_partial: false,
                        });
                    }
                    Ok(_) => {
                        emit_finalize_only(&on_sub, existing_id, "partner");
                    }
                    Err(e) => {
                        log::warn!("Deepgram error: {e}");
                        emit_finalize_only(&on_sub, existing_id, "partner");
                    }
                }
            });
        })
    };

    if let Some(ref asr) = partner_asr {
        spawn_partial_worker(
            running.clone(),
            enabled.clone(),
            blocks.clone(),
            worker_lock.clone(),
            current_sub_id.clone(),
            asr.clone(),
            "partner",
            on_sub.clone(),
        );
    }

    run_capture_loop(
        device,
        config,
        channels,
        src_rate,
        sample_format,
        running,
        enabled,
        level,
        blocks,
        silence_cnt,
        flush_audio,
        Some(last_partner_ms),
        None,
        None,
    )
}

#[allow(clippy::too_many_arguments)]
fn run_me_mic(
    running: Arc<AtomicBool>,
    enabled: Arc<AtomicBool>,
    speakers_mode: Arc<AtomicBool>,
    level: Arc<AtomicU32>,
    partner_lang: String,
    asr: Arc<AsrEngine>,
    settings: Settings,
    on_sub: Arc<dyn Fn(SubtitleEvent) + Send + Sync>,
    last_partner_ms: Arc<AtomicU64>,
) -> Result<(), String> {
    let host = cpal::default_host();
    let device = host
        .default_input_device()
        .ok_or_else(|| "Не найден микрофон".to_string())?;
    let default_cfg = device
        .default_input_config()
        .map_err(|e| format!("Не удалось получить конфиг микрофона: {e}"))?;

    let channels = default_cfg.channels() as usize;
    let src_rate = default_cfg.sample_rate().0;
    let sample_format = default_cfg.sample_format();
    let config: cpal::StreamConfig = default_cfg.into();

    let blocks: Arc<Mutex<Vec<Vec<f32>>>> = Arc::new(Mutex::new(Vec::new()));
    let silence_cnt: Arc<Mutex<usize>> = Arc::new(Mutex::new(0));
    let worker_lock: Arc<Mutex<()>> = Arc::new(Mutex::new(()));
    let current_sub_id = Arc::new(AtomicU64::new(0));

    let flush_audio = {
        let blocks = blocks.clone();
        let silence_cnt = silence_cnt.clone();
        let asr = asr.clone();
        let settings = settings.clone();
        let on_sub = on_sub.clone();
        let partner_lang = partner_lang.clone();
        let worker_lock = worker_lock.clone();
        let current_sub_id = current_sub_id.clone();

        Arc::new(move || {
            let mut b = blocks.lock().unwrap();
            if b.is_empty() {
                return;
            }
            let existing_id = current_sub_id.swap(0, Ordering::SeqCst);
            let total: usize = b.iter().map(|x| x.len()).sum();
            let mut audio = Vec::with_capacity(total);
            for chunk in b.drain(..) {
                audio.extend_from_slice(&chunk);
            }
            *silence_cnt.lock().unwrap() = 0;
            drop(b);

            let asr = asr.clone();
            let settings = settings.clone();
            let on_sub = on_sub.clone();
            let partner_lang = partner_lang.clone();
            let worker_lock = worker_lock.clone();

            thread::spawn(move || {
                let trimmed = trim_trailing_silence(&audio);
                let duration_sec = trimmed.len() as f32 / SAMPLE_RATE as f32;
                if duration_sec < 0.4 {
                    emit_finalize_only(&on_sub, existing_id, "me");
                    return;
                }
                if !has_speech_energy(&trimmed) {
                    emit_finalize_only(&on_sub, existing_id, "me");
                    return;
                }
                let peak_rms = max_block_rms(&trimmed);
                let norm = normalize(trimmed);
                let orig = {
                    let guard = worker_lock.lock().unwrap();
                    let orig = asr.transcribe(&norm, SAMPLE_RATE);
                    drop(guard);
                    orig
                };
                if orig.is_empty() {
                    emit_finalize_only(&on_sub, existing_id, "me");
                    return;
                }
                if crate::text_clean::is_ghost_hallucination(&orig)
                    || (duration_sec < 2.0
                        && crate::text_clean::is_soft_ghost_word(&orig)
                        && peak_rms < CONFIDENT_SPEECH_RMS_TH)
                {
                    log::debug!("Live subtitles (me): dropped ghost {:?}", orig);
                    emit_finalize_only(&on_sub, existing_id, "me");
                    return;
                }
                let id = if existing_id != 0 {
                    existing_id
                } else {
                    NEXT_SUB_ID.fetch_add(1, Ordering::Relaxed)
                };
                let ts = chrono::Local::now().format("%H:%M:%S").to_string();
                on_sub(SubtitleEvent {
                    id,
                    speaker: "me".to_string(),
                    original: orig.clone(),
                    translated: None,
                    translate_provider: None,
                    translate_error: None,
                    timestamp: ts.clone(),
                    is_partial: false,
                });
                let (translated, translate_provider, translate_error) =
                    if !settings.deepseek_api_key.trim().is_empty() {
                        match translate_deepseek(
                            &orig,
                            &partner_lang,
                            settings.deepseek_api_key.trim(),
                        ) {
                            Ok(t) => (Some(t), Some("DeepSeek".to_string()), None),
                            Err(e) => (None, None, Some(e)),
                        }
                    } else {
                        match crate::summarizer::translate_free(&orig, &partner_lang) {
                            Ok((t, prov)) => (Some(t), Some(prov.to_string()), None),
                            Err(e) => (None, None, Some(e)),
                        }
                    };
                on_sub(SubtitleEvent {
                    id,
                    speaker: "me".to_string(),
                    original: orig,
                    translated,
                    translate_provider,
                    translate_error,
                    timestamp: ts,
                    is_partial: false,
                });
            });
        })
    };

    spawn_partial_worker(
        running.clone(),
        enabled.clone(),
        blocks.clone(),
        worker_lock.clone(),
        current_sub_id.clone(),
        asr.clone(),
        "me",
        on_sub.clone(),
    );

    run_capture_loop(
        device,
        config,
        channels,
        src_rate,
        sample_format,
        running,
        enabled,
        level,
        blocks,
        silence_cnt,
        flush_audio,
        None,
        Some(last_partner_ms),
        Some(speakers_mode),
    )
}

#[allow(clippy::too_many_arguments)]
fn spawn_partial_worker(
    running: Arc<AtomicBool>,
    enabled: Arc<AtomicBool>,
    blocks: Arc<Mutex<Vec<Vec<f32>>>>,
    worker_lock: Arc<Mutex<()>>,
    current_sub_id: Arc<AtomicU64>,
    asr: Arc<AsrEngine>,
    speaker: &'static str,
    on_sub: Arc<dyn Fn(SubtitleEvent) + Send + Sync>,
) {
    thread::spawn(move || {
        let mut last_text = String::new();
        while running.load(Ordering::Relaxed) {
            thread::sleep(Duration::from_millis(1100));
            if !running.load(Ordering::Relaxed) {
                break;
            }
            if !enabled.load(Ordering::Relaxed) {
                continue;
            }
            let audio: Vec<f32> = {
                let b = blocks.lock().unwrap();
                if b.len() < 10 {
                    last_text.clear();
                    continue;
                }
                b.iter().flat_map(|chunk| chunk.iter().copied()).collect()
            };
            let trimmed = trim_trailing_silence(&audio);
            if trimmed.len() < (SAMPLE_RATE as f32 * 0.5) as usize
                || !has_speech_energy(&trimmed)
            {
                continue;
            }
            let Ok(guard) = worker_lock.try_lock() else {
                continue;
            };
            let orig = asr.transcribe(&normalize(trimmed), SAMPLE_RATE);
            drop(guard);
            if orig.is_empty()
                || crate::text_clean::is_ghost_hallucination(&orig)
                || orig == last_text
            {
                continue;
            }
            if blocks.lock().unwrap().is_empty() {
                continue;
            }
            let sub_id = {
                let cur = current_sub_id.load(Ordering::SeqCst);
                if cur != 0 {
                    cur
                } else {
                    let fresh = NEXT_SUB_ID.fetch_add(1, Ordering::Relaxed);
                    match current_sub_id.compare_exchange(
                        0,
                        fresh,
                        Ordering::SeqCst,
                        Ordering::SeqCst,
                    ) {
                        Ok(_) => fresh,
                        Err(actual) => actual,
                    }
                }
            };
            last_text = orig.clone();
            let ts = chrono::Local::now().format("%H:%M:%S").to_string();
            on_sub(SubtitleEvent {
                id: sub_id,
                speaker: speaker.to_string(),
                original: orig,
                translated: None,
                translate_provider: None,
                translate_error: None,
                timestamp: ts,
                is_partial: true,
            });
        }
    });
}

#[allow(clippy::too_many_arguments)]
fn run_capture_loop(
    device: cpal::Device,
    config: cpal::StreamConfig,
    channels: usize,
    src_rate: u32,
    sample_format: SampleFormat,
    running: Arc<AtomicBool>,
    enabled: Arc<AtomicBool>,
    level: Arc<AtomicU32>,
    blocks: Arc<Mutex<Vec<Vec<f32>>>>,
    silence_cnt: Arc<Mutex<usize>>,
    flush_cb: Arc<dyn Fn() + Send + Sync>,
    update_partner_ts: Option<Arc<AtomicU64>>,
    echo_gate_partner_ts: Option<Arc<AtomicU64>>,
    speakers_mode: Option<Arc<AtomicBool>>,
) -> Result<(), String> {
    let mut accum: Vec<f32> = Vec::with_capacity(BLOCKSIZE * 2);
    let mut phase: f64 = 0.0;
    let step: f64 = src_rate as f64 / SAMPLE_RATE as f64;

    let mut process_mono = move |mono: &[f32]| {
        if src_rate == SAMPLE_RATE {
            accum.extend_from_slice(mono);
        } else {
            while (phase as usize) < mono.len() {
                let idx = phase as usize;
                let frac = (phase - idx as f64) as f32;
                let s0 = mono[idx];
                let s1 = mono.get(idx + 1).copied().unwrap_or(s0);
                accum.push(s0 + (s1 - s0) * frac);
                phase += step;
            }
            phase -= mono.len() as f64;
            if phase < 0.0 {
                phase = 0.0;
            }
        }
        while accum.len() >= BLOCKSIZE {
            let blk: Vec<f32> = accum.drain(..BLOCKSIZE).collect();
            if !enabled.load(Ordering::Relaxed) {
                level.store(0, Ordering::Relaxed);
                continue;
            }
            let rms = compute_rms(&blk);
            level.store(rms.to_bits(), Ordering::Relaxed);

            if let Some(ref ts) = update_partner_ts {
                if rms >= SILENCE_TH {
                    ts.store(now_ms(), Ordering::Relaxed);
                }
            }
            if let Some(ref ts) = echo_gate_partner_ts {
                let gate_on = speakers_mode
                    .as_ref()
                    .map(|m| m.load(Ordering::Relaxed))
                    .unwrap_or(true);
                if gate_on {
                    let last = ts.load(Ordering::Relaxed);
                    if last > 0 && now_ms().saturating_sub(last) < ECHO_GATE_MS {
                        continue; // EchoGate: ignore mic while partner is speaking on speakers
                    }
                }
            }

            let should_flush = {
                let mut b = blocks.lock().unwrap();
                let mut s = silence_cnt.lock().unwrap();
                if b.is_empty() && rms < SILENCE_TH {
                    false
                } else {
                    b.push(blk);
                    if rms < SILENCE_TH {
                        *s += 1;
                    } else {
                        *s = 0;
                    }
                    *s >= LIVE_SILENCE_BLK || b.len() >= LIVE_MAX_BLOCKS
                }
            };
            if should_flush {
                flush_cb();
            }
        }
    };

    let err_fn = |err| log::warn!("Live capture stream error: {err}");

    let stream = match sample_format {
        SampleFormat::F32 => device.build_input_stream(
            &config,
            move |data: &[f32], _| {
                let mono: Vec<f32> = if channels == 1 {
                    data.to_vec()
                } else {
                    data.chunks(channels)
                        .map(|f| f.iter().sum::<f32>() / channels as f32)
                        .collect()
                };
                process_mono(&mono);
            },
            err_fn,
            None,
        ),
        SampleFormat::I16 => device.build_input_stream(
            &config,
            move |data: &[i16], _| {
                let mono: Vec<f32> = data
                    .chunks(channels)
                    .map(|f| {
                        let sum: f32 = f.iter().map(|&s| s as f32 / 32768.0).sum();
                        sum / channels as f32
                    })
                    .collect();
                process_mono(&mono);
            },
            err_fn,
            None,
        ),
        other => return Err(format!("Unsupported format: {other:?}")),
    }
    .map_err(|e| format!("Failed to open audio stream: {e}"))?;

    stream
        .play()
        .map_err(|e| format!("Failed to start audio stream: {e}"))?;

    while running.load(Ordering::SeqCst) {
        thread::sleep(Duration::from_millis(100));
    }

    drop(stream);
    Ok(())
}

fn has_cyrillic(text: &str) -> bool {
    text.chars().any(|c| ('\u{0400}'..='\u{04FF}').contains(&c))
}

fn encode_pcm16_wav(samples: &[f32], sr: u32) -> Vec<u8> {
    let mut cursor = std::io::Cursor::new(Vec::new());
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate: sr,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    if let Ok(mut writer) = hound::WavWriter::new(&mut cursor, spec) {
        for &s in samples {
            let v = (s.clamp(-1.0, 1.0) * 32767.0) as i16;
            let _ = writer.write_sample(v);
        }
        let _ = writer.finalize();
    }
    cursor.into_inner()
}

fn transcribe_deepgram(samples: &[f32], sr: u32, api_key: &str) -> Result<String, String> {
    let wav_bytes = encode_pcm16_wav(samples, sr);
    let sys_root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".to_string());
    let curl = PathBuf::from(&sys_root).join(r"System32\curl.exe");

    let mut child = Command::new(&curl)
        .args([
            "-sS",
            "--max-time",
            "15",
            "-X",
            "POST",
            "-H",
            &format!("Authorization: Token {api_key}"),
            "-H",
            "Content-Type: audio/wav",
            "--data-binary",
            "@-",
            "https://api.deepgram.com/v1/listen?model=nova-3&language=multi&smart_format=true",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .map_err(|e| format!("curl spawn failed: {e}"))?;

    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(&wav_bytes);
    }
    let out = child
        .wait_with_output()
        .map_err(|e| format!("curl wait failed: {e}"))?;
    let val: serde_json::Value =
        serde_json::from_slice(&out.stdout).map_err(|e| format!("Deepgram JSON error: {e}"))?;
    Ok(val
        .pointer("/results/channels/0/alternatives/0/transcript")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string())
}

fn translate_deepseek(text: &str, target_lang: &str, api_key: &str) -> Result<String, String> {
    let body = json!({
        "model": "deepseek-chat",
        "messages": [
            {
                "role": "system",
                "content": format!("Переведи следующую реплику на естественный {target_lang} язык. Выведи только перевод, без пояснений.")
            },
            { "role": "user", "content": text }
        ],
        "temperature": 0.1
    })
    .to_string();

    let sys_root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".to_string());
    let curl = PathBuf::from(&sys_root).join(r"System32\curl.exe");

    let mut child = Command::new(&curl)
        .args([
            "-sS",
            "--max-time",
            "15",
            "-X",
            "POST",
            "-H",
            "Content-Type: application/json",
            "-H",
            &format!("Authorization: Bearer {api_key}"),
            "--data-binary",
            "@-",
            "https://api.deepseek.com/chat/completions",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .map_err(|e| format!("curl spawn failed: {e}"))?;

    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(body.as_bytes());
    }
    let out = child
        .wait_with_output()
        .map_err(|e| format!("curl wait failed: {e}"))?;
    let val: serde_json::Value =
        serde_json::from_slice(&out.stdout).map_err(|e| format!("DeepSeek JSON error: {e}"))?;
    val.pointer("/choices/0/message/content")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "Empty DeepSeek translation".to_string())
}
