#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod asr;
mod audio;
mod autostart;
mod config;
mod hotkey;
mod logging;
mod model_dl;
mod overlay;
mod single_instance;
#[allow(dead_code)]
mod streaming;
mod text_clean;
mod tray;
mod win_input;

use std::sync::atomic::{AtomicIsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

struct StreamSession {
    utterance_id: u64,
    agreement: streaming::LocalAgreement,
}

impl StreamSession {
    fn new() -> Self {
        Self {
            utterance_id: 0,
            agreement: streaming::LocalAgreement::new(),
        }
    }

    fn ensure_utterance(&mut self, utt_id: u64) {
        if self.utterance_id != utt_id {
            self.utterance_id = utt_id;
            self.agreement.reset();
        }
    }
}

/// The app has no console and no window at startup, so fatal errors must be
/// shown in a dialog; otherwise the process just silently disappears.
fn show_fatal_error(text: &str) {
    use windows::core::{w, HSTRING};
    use windows::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONERROR, MB_OK};
    unsafe {
        MessageBoxW(None, &HSTRING::from(text), w!("VoiceType Studio"), MB_OK | MB_ICONERROR);
    }
}

fn main() {
    let cfg = config::AppConfig::load();
    logging::init(&cfg.data_dir.join("voicetype.log"));

    if !single_instance::acquire() {
        log::info!("Already running, exiting.");
        return;
    }

    let (model_path, tokens_path) = match cfg.find_onnx_model() {
        Some(pair) => pair,
        None => match model_dl::ensure_model_downloaded(&cfg.gigaam_cache_dir) {
            Ok(pair) => pair,
            Err(e) => {
                log::error!("Failed to download GigaAM ONNX model: {e}");
                show_fatal_error(&format!("Не удалось подготовить модель распознавания.\n\n{e}\n\nЛог: {}", cfg.data_dir.join("voicetype.log").display()));
                std::process::exit(1);
            }
        },
    };

    log::info!("Loading GigaAM ONNX from {:?}", model_path);
    let asr_engine = Arc::new(
        match asr::AsrEngine::load(&model_path, &tokens_path) {
            Ok(engine) => engine,
            Err(e) => {
                log::error!("Failed to initialize ASR engine: {e:?}");
                show_fatal_error(&format!("Не удалось загрузить модель распознавания из\n{}\n\n{e:?}", model_path.display()));
                std::process::exit(1);
            }
        },
    );

    let target_hwnd = Arc::new(AtomicIsize::new(0));
    let type_lock = Arc::new(Mutex::new(()));
    let audio_state_holder: Arc<std::sync::OnceLock<Arc<audio::SharedAudioState>>> =
        Arc::new(std::sync::OnceLock::new());

    // Smooth phrase flush callback (on 1.2s pause, 15s max, or Right Ctrl stop)
    let asr_for_flush = asr_engine.clone();
    let hwnd_for_flush = target_hwnd.clone();
    let state_for_flush = audio_state_holder.clone();
    let lock_for_flush = type_lock.clone();

    let flush_cb: audio::FlushCallback = Arc::new(move |_utt_id: u64, raw_audio: Vec<f32>| {
        let trimmed = audio::trim_trailing_silence(&raw_audio);
        if trimmed.len() < (audio::SAMPLE_RATE as f32 * 0.3) as usize {
            return;
        }
        let norm = audio::normalize(trimmed);
        let _guard = lock_for_flush.lock().unwrap();

        let raw_text = asr_for_flush.transcribe(&norm, audio::SAMPLE_RATE);
        let cleaned = text_clean::clean_dictation_text(&raw_text);
        let cancelled = state_for_flush
            .get()
            .map(|s| s.cancelled.load(Ordering::SeqCst))
            .unwrap_or(false);
        let hwnd = hwnd_for_flush.load(Ordering::SeqCst);

        log::info!(
            "dictation clean={:?} cancelled={} hwnd={}",
            cleaned,
            cancelled,
            hwnd
        );
        if !cleaned.is_empty() && !cancelled {
            win_input::type_text(&cleaned, hwnd);
        }
    });

    let audio_state = Arc::new(audio::SharedAudioState::new(flush_cb));
    let _ = audio_state_holder.set(audio_state.clone());

    let level_bits = Arc::new(std::sync::atomic::AtomicU32::new(0));
    let overlay = Arc::new(overlay::spawn_overlay(level_bits.clone()));
    {
        let st = audio_state.clone();
        let lb = level_bits.clone();
        thread::spawn(move || loop {
            lb.store(st.get_level().to_bits(), Ordering::Relaxed);
            thread::sleep(Duration::from_millis(30));
        });
    }

    audio::spawn_mic_watchdog(audio_state.clone());

    let st_hk = audio_state.clone();
    let ov_hk = overlay.clone();
    let hwnd_hk = target_hwnd.clone();
    hotkey::spawn_hotkey_listener(Arc::new(move |ev| match ev {
        hotkey::HotkeyEvent::RightCtrlPressed => {
            if !st_hk.recording.load(Ordering::SeqCst) {
                hwnd_hk.store(win_input::get_foreground_hwnd(), Ordering::SeqCst);
                st_hk.begin_recording();
                ov_hk.show();
                log::info!("Recording STARTED (Right Ctrl)");
            } else {
                st_hk.end_recording(false);
                let st2 = st_hk.clone();
                let ov2 = ov_hk.clone();
                thread::spawn(move || {
                    thread::sleep(Duration::from_millis(150));
                    if !st2.cancelled.load(Ordering::SeqCst) {
                        st2.flush();
                    } else {
                        st2.clear_buffer();
                    }
                    ov2.hide();
                });
                log::info!("Recording STOPPED (Right Ctrl)");
            }
        }
        hotkey::HotkeyEvent::EscPressed => {
            if st_hk.recording.load(Ordering::SeqCst) {
                st_hk.end_recording(true);
                st_hk.clear_buffer();
                ov_hk.hide();
                log::info!("Recording CANCELLED (Esc)");
            }
        }
    }));

    log::info!("VoiceType Studio v2 (Live Streaming Dictation) ready in system tray.");
    tray::run_tray_loop();
}
