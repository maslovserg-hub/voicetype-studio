#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod asr;
mod audio;
mod autostart;
mod config;
mod dl_splash;
mod downloader;
mod history;
mod hotkey;
mod live_subtitles;
mod logging;
mod model_dl;
mod overlay;
mod settings;
mod single_instance;
mod speechkit;
mod streaming;
mod summarizer;
mod text_clean;
mod transcribe_file;
mod updater;
mod win_input;

use serde::Serialize;
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicIsize, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::thread;
use std::time::{Duration, Instant};
use tauri::image::Image;
use tauri::menu::{CheckMenuItem, Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{Emitter, Manager, State, WindowEvent};
use windows::core::HSTRING;
use windows::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONERROR, MB_OK};

const ICON_PNG: &[u8] = include_bytes!("../../assets/icon_64.png");

fn show_error_dialog(title: &str, message: &str) {
    let t = HSTRING::from(title);
    let m = HSTRING::from(message);
    unsafe {
        let _ = MessageBoxW(None, &m, &t, MB_OK | MB_ICONERROR);
    }
}

struct AppState {
    cfg: config::AppConfig,
    asr: Arc<asr::AsrEngine>,
    settings: Arc<RwLock<settings::Settings>>,
    cancel_tr: Arc<std::sync::atomic::AtomicBool>,
    live_subs: Arc<live_subtitles::LiveSubtitlesController>,
    active_asr_model: settings::AsrModel,
    active_hotkey: Arc<RwLock<hotkey::HotkeyBinding>>,
}

#[derive(Serialize)]
struct FormattedTranscript {
    plain: String,
    timestamps: String,
    srt: String,
}

#[derive(Clone, Serialize)]
struct ProgressPayload {
    percent: u32,
    detail: String,
}

#[tauri::command]
fn cancel_transcription(state: State<'_, AppState>) {
    state.cancel_tr.store(true, Ordering::SeqCst);
}

#[tauri::command]
fn save_text_file(path: String, content: String) -> Result<(), String> {
    std::fs::write(&path, content).map_err(|e| format!("Не удалось сохранить файл: {e}"))
}

#[tauri::command]
fn open_external_url(url: String) -> Result<(), String> {
    if !url.starts_with("https://") {
        return Err("Only https URLs are allowed".into());
    }
    Command::new("rundll32")
        .args(["url.dll,FileProtocolHandler", &url])
        .creation_flags(0x0800_0000)
        .spawn()
        .map(|_| ())
        .map_err(|e| format!("Не удалось открыть ссылку: {e}"))
}

#[tauri::command]
async fn download_url(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    url: String,
) -> Result<String, String> {
    let cfg = state.cfg.clone();
    let dl_dir_setting = state.settings.read().unwrap().download_dir.trim().to_string();

    tauri::async_runtime::spawn_blocking(move || {
        let _ = app.emit(
            "transcribe-progress",
            ProgressPayload {
                percent: 20,
                detail: "Скачивание файла…".to_string(),
            },
        );
        let target_dir = if !dl_dir_setting.is_empty() {
            PathBuf::from(dl_dir_setting)
        } else {
            std::env::var("USERPROFILE")
                .map(|p| PathBuf::from(p).join("Downloads"))
                .unwrap_or_else(|_| cfg.data_dir.join("downloads"))
        };
        let (file_path, _title) = downloader::download_media_to_dir(&url, &cfg.data_dir, &target_dir)?;
        let path_str = file_path.to_string_lossy().into_owned();
        let _ = history::add_download(&cfg.history_db_path(), "desktop", &url, &path_str);
        let _ = app.emit(
            "transcribe-progress",
            ProgressPayload {
                percent: 100,
                detail: "Скачивание завершено".to_string(),
            },
        );
        Ok::<_, String>(path_str)
    })
    .await
    .map_err(|e| format!("task join error: {e}"))?
}

#[tauri::command]
async fn transcribe_media(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    path: String,
    lang_mode: Option<String>,
) -> Result<FormattedTranscript, String> {
    state.cancel_tr.store(false, Ordering::SeqCst);
    let asr = state.asr.clone();
    let cfg = state.cfg.clone();
    let cancel = state.cancel_tr.clone();
    let mode = lang_mode.unwrap_or_else(|| "ru".to_string());
    let speechkit_key = state.settings.read().unwrap().speechkit_api_key.clone();
    let input_path = PathBuf::from(&path);
    let label = input_path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.clone());

    let segments = tauri::async_runtime::spawn_blocking(move || {
        let _ = app.emit(
            "transcribe-progress",
            ProgressPayload {
                percent: 5,
                detail: "Подготовка аудио…".to_string(),
            },
        );
        let temp_dir = cfg.data_dir.join("tmp");
        let segs = transcribe_file::transcribe_file(
            &asr,
            &input_path,
            &temp_dir,
            &mode,
            &speechkit_key,
            &cancel,
            |done, total| {
                let pct = 10 + ((done * 90) / total.max(1)) as u32;
                let _ = app.emit(
                    "transcribe-progress",
                    ProgressPayload {
                        percent: pct.min(100),
                        detail: format!("Распознавание: {done} из {total} ({pct}%)"),
                    },
                );
            },
        )?;
        let _ = history::add(&cfg.history_db_path(), "desktop", &label, &path, &segs);
        Ok::<_, String>(segs)
    })
    .await
    .map_err(|e| format!("task join error: {e}"))??;

    Ok(FormattedTranscript {
        plain: transcribe_file::format_plain(&segments),
        timestamps: transcribe_file::format_timestamps(&segments),
        srt: transcribe_file::format_srt(&segments),
    })
}

#[tauri::command]
async fn transcribe_url(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    url: String,
    lang_mode: Option<String>,
) -> Result<FormattedTranscript, String> {
    state.cancel_tr.store(false, Ordering::SeqCst);
    let asr = state.asr.clone();
    let cfg = state.cfg.clone();
    let cancel = state.cancel_tr.clone();
    let mode = lang_mode.unwrap_or_else(|| "ru".to_string());
    let speechkit_key = state.settings.read().unwrap().speechkit_api_key.clone();

    let segments = tauri::async_runtime::spawn_blocking(move || {
        let _ = app.emit(
            "transcribe-progress",
            ProgressPayload {
                percent: 10,
                detail: "Скачивание аудио по ссылке…".to_string(),
            },
        );
        let temp_dir = cfg.data_dir.join("tmp");
        let (downloaded, title) =
            downloader::download_audio_for_transcribe(&url, &cfg.data_dir, &temp_dir)?;
        let _ = app.emit(
            "transcribe-progress",
            ProgressPayload {
                percent: 25,
                detail: "Конвертация и распознавание…".to_string(),
            },
        );
        let res = transcribe_file::transcribe_file(
            &asr,
            &downloaded,
            &temp_dir,
            &mode,
            &speechkit_key,
            &cancel,
            |done, total| {
                let pct = 25 + ((done * 75) / total.max(1)) as u32;
                let _ = app.emit(
                    "transcribe-progress",
                    ProgressPayload {
                        percent: pct.min(100),
                        detail: format!("Распознавание: {done} из {total} ({pct}%)"),
                    },
                );
            },
        );
        let _ = std::fs::remove_file(&downloaded);
        let segs = res?;
        let _ = history::add(&cfg.history_db_path(), "desktop", &title, &url, &segs);
        Ok::<_, String>(segs)
    })
    .await
    .map_err(|e| format!("task join error: {e}"))??;

    Ok(FormattedTranscript {
        plain: transcribe_file::format_plain(&segments),
        timestamps: transcribe_file::format_timestamps(&segments),
        srt: transcribe_file::format_srt(&segments),
    })
}

#[tauri::command]
async fn translate_transcript(
    state: State<'_, AppState>,
    text: String,
) -> Result<String, String> {
    let s = state.settings.read().unwrap().clone();
    tauri::async_runtime::spawn_blocking(move || summarizer::translate_text(&s, &text))
        .await
        .map_err(|e| format!("task join error: {e}"))?
}

#[tauri::command]
async fn summarize_transcript(
    state: State<'_, AppState>,
    text: String,
) -> Result<String, String> {
    let s = state.settings.read().unwrap().clone();
    tauri::async_runtime::spawn_blocking(move || summarizer::summarize_text(&s, &text))
        .await
        .map_err(|e| format!("task join error: {e}"))?
}

#[derive(Serialize)]
struct UpdateCheckResult {
    current: String,
    latest: String,
    has_update: bool,
}

#[tauri::command]
async fn check_updates() -> Result<UpdateCheckResult, String> {
    tauri::async_runtime::spawn_blocking(|| {
        let (latest, has_update) = updater::check_latest_version()?;
        Ok(UpdateCheckResult {
            current: updater::CURRENT_VERSION.to_string(),
            latest,
            has_update,
        })
    })
    .await
    .map_err(|e| format!("task join error: {e}"))?
}

#[tauri::command]
fn run_update(app: tauri::AppHandle) -> Result<(), String> {
    updater::start_update()?;
    app.exit(0);
    Ok(())
}

#[tauri::command]
fn get_app_version() -> String {
    updater::CURRENT_VERSION.to_string()
}

#[tauri::command]
fn set_always_on_top(window: tauri::WebviewWindow, enabled: bool) -> Result<(), String> {
    window
        .set_always_on_top(enabled)
        .map_err(|e| format!("set_always_on_top failed: {e}"))
}

#[tauri::command]
fn set_subtitles_always_on_top(app: tauri::AppHandle, on: bool) -> Result<(), String> {
    if let Some(window) = app.get_webview_window("subtitles") {
        window
            .set_always_on_top(on)
            .map_err(|e| format!("set_subtitles_always_on_top failed: {e}"))?;
    }
    Ok(())
}

#[tauri::command]
fn open_settings_window(app: tauri::AppHandle) {
    if let Some(win) = app.get_webview_window("main") {
        let _ = win.show();
        let _ = win.set_focus();
        let _ = app.emit("switch-tab", "settings");
    }
}

#[tauri::command]
fn set_live_options(state: State<'_, AppState>, partner: bool, me: bool, speakers: bool) {
    state.live_subs.set_options(partner, me, speakers);
}

#[tauri::command]
fn start_live_subtitles(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    mode: String,
    partner_asr: Option<String>,
) -> Result<(), String> {
    let asr = state.asr.clone();
    let s = state.settings.read().unwrap().clone();
    let app_sub = app.clone();
    let app_lvl = app.clone();
    let use_local = partner_asr.as_deref().unwrap_or("local") == "local";
    state.live_subs.start(
        mode,
        asr,
        s,
        use_local,
        state.active_asr_model.clone(),
        move |ev| {
            let _ = app_sub.emit("live-subtitle", ev);
        },
        move |lvl| {
            let _ = app_lvl.emit("live-levels", lvl);
        },
    )
}

#[tauri::command]
fn stop_live_subtitles(state: State<'_, AppState>) {
    state.live_subs.stop();
}

#[tauri::command]
fn get_history(state: State<'_, AppState>, limit: usize) -> Result<Vec<history::HistoryItem>, String> {
    history::recent(&state.cfg.history_db_path(), "desktop", limit)
}

#[tauri::command]
fn get_history_formatted(
    state: State<'_, AppState>,
    id: i64,
) -> Result<FormattedTranscript, String> {
    let segs = history::get_segments(&state.cfg.history_db_path(), id)?
        .ok_or_else(|| format!("Запись #{id} не найдена"))?;
    Ok(FormattedTranscript {
        plain: transcribe_file::format_plain(&segs),
        timestamps: transcribe_file::format_timestamps(&segs),
        srt: transcribe_file::format_srt(&segs),
    })
}

#[tauri::command]
fn delete_history_entry(state: State<'_, AppState>, id: i64) -> Result<(), String> {
    history::delete(&state.cfg.history_db_path(), id)
}

#[tauri::command]
fn save_subtitle_dialog(
    state: State<'_, AppState>,
    title: String,
    messages: Vec<history::SubtitleMessage>,
) -> Result<i64, String> {
    history::save_subtitle_dialog(&state.cfg.history_db_path(), &title, &messages)
}

#[tauri::command]
fn get_subtitle_dialogs(
    state: State<'_, AppState>,
    limit: usize,
) -> Result<Vec<history::SubtitleDialogItem>, String> {
    history::recent_subtitle_dialogs(&state.cfg.history_db_path(), limit)
}

#[tauri::command]
fn get_subtitle_dialog_messages(
    state: State<'_, AppState>,
    id: i64,
) -> Result<Vec<history::SubtitleMessage>, String> {
    Ok(
        history::get_subtitle_dialog_messages(&state.cfg.history_db_path(), id)?
            .unwrap_or_default(),
    )
}

#[tauri::command]
fn delete_subtitle_dialog(state: State<'_, AppState>, id: i64) -> Result<(), String> {
    history::delete_subtitle_dialog(&state.cfg.history_db_path(), id)
}

#[tauri::command]
fn get_settings(state: State<'_, AppState>) -> settings::Settings {
    state.settings.read().unwrap().clone()
}

#[tauri::command]
fn save_settings(
    state: State<'_, AppState>,
    new_settings: settings::Settings,
) -> Result<(), String> {
    settings::save(&new_settings, &state.cfg.settings_path())?;
    *state.active_hotkey.write().unwrap() =
        hotkey::parse_hotkey(&new_settings.dictation_hotkey);
    *state.settings.write().unwrap() = new_settings;
    Ok(())
}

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

fn start_dictation_engine(
    asr_engine: Arc<asr::AsrEngine>,
    shared_settings: Arc<RwLock<settings::Settings>>,
    active_asr_model: settings::AsrModel,
    active_hotkey: Arc<RwLock<hotkey::HotkeyBinding>>,
) {
    let target_hwnd = Arc::new(AtomicIsize::new(0));
    let last_dictation: Arc<Mutex<Option<(isize, Instant, bool)>>> = Arc::new(Mutex::new(None));
    let stream_session = Arc::new(Mutex::new(StreamSession::new()));
    let audio_state_holder: Arc<std::sync::OnceLock<Arc<audio::SharedAudioState>>> =
        Arc::new(std::sync::OnceLock::new());

    let asr_for_flush = asr_engine.clone();
    let hwnd_for_flush = target_hwnd.clone();
    let state_for_flush = audio_state_holder.clone();
    let session_for_flush = stream_session.clone();
    let settings_for_flush = shared_settings.clone();
    let last_dictation_for_flush = last_dictation.clone();
    let active_asr_model_for_flush = active_asr_model.clone();

    let flush_cb: audio::FlushCallback = Arc::new(move |utt_id: u64, raw_audio: Vec<f32>| {
        let trimmed = audio::trim_trailing_silence(&raw_audio);
        if trimmed.len() < (audio::SAMPLE_RATE as f32 * 0.3) as usize {
            return;
        }
        if !audio::has_speech_energy(&trimmed) {
            return;
        }
        let trimmed_len = trimmed.len();
        let peak_rms = audio::max_block_rms(&trimmed);
        let norm = audio::normalize(trimmed);
        let mut sess = session_for_flush.lock().unwrap();
        sess.ensure_utterance(utt_id);

        let raw_text = asr_for_flush.transcribe(&norm, audio::SAMPLE_RATE);
        let cancelled = state_for_flush
            .get()
            .map(|s| s.cancelled.load(Ordering::SeqCst))
            .unwrap_or(false);
        let hwnd = hwnd_for_flush.load(Ordering::SeqCst);

        let (mode, delay_ms, it_replacements, remove_fillers) = {
            let s = settings_for_flush.read().unwrap();
            (
                s.dictation_mode.clone(),
                s.typing_delay_ms,
                s.it_replacements,
                s.remove_fillers,
            )
        };
        let cleaned = text_clean::clean_dictation_text_with_options(
            &raw_text,
            active_asr_model_for_flush == settings::AsrModel::V4,
            it_replacements,
            remove_fillers,
        );

        if remove_fillers
            && trimmed_len < (audio::SAMPLE_RATE as f32 * 2.0) as usize
            && (text_clean::is_ghost_hallucination(&cleaned)
                || (text_clean::is_soft_ghost_word(&cleaned)
                    && peak_rms < audio::CONFIDENT_SPEECH_RMS_TH))
        {
            return;
        }

        let to_type = if mode == settings::DictationMode::Streaming {
            sess.agreement.finalize(&cleaned)
        } else {
            sess.agreement.reset();
            if cleaned.is_empty() {
                None
            } else {
                Some(cleaned)
            }
        };

        if let Some(text) = to_type {
            log::info!("dictation emit={:?} mode={:?} cancelled={}", text, mode, cancelled);
            if !text.is_empty() && !cancelled {
                let mut text = text;
                let is_streaming = mode == settings::DictationMode::Streaming;
                if !is_streaming {
                    let tracker = last_dictation_for_flush.lock().unwrap();
                    if let Some((last_hwnd, last_time, last_ended_with_space)) = *tracker {
                        if last_hwnd == hwnd
                            && last_time.elapsed() < Duration::from_secs(60)
                            && !last_ended_with_space
                            && !text.starts_with(char::is_whitespace)
                        {
                            text.insert(0, ' ');
                        }
                    }
                }
                let cadence = match mode {
                    settings::DictationMode::Instant => None,
                    settings::DictationMode::Smooth | settings::DictationMode::Streaming => {
                        Some(delay_ms)
                    }
                };
                win_input::type_text(&text, hwnd, cadence);
                if !is_streaming {
                    *last_dictation_for_flush.lock().unwrap() = Some((
                        hwnd,
                        Instant::now(),
                        text.ends_with(char::is_whitespace),
                    ));
                }
            }
        }
    });

    let audio_state = Arc::new(audio::SharedAudioState::new(flush_cb));
    let _ = audio_state_holder.set(audio_state.clone());

    // Live streaming worker (active only when dictation_mode == Streaming)
    {
        let st = audio_state.clone();
        let asr_live = asr_engine.clone();
        let sess_live = stream_session.clone();
        let hwnd_live = target_hwnd.clone();
        let settings_live = shared_settings.clone();
        let active_asr_model_for_live = active_asr_model.clone();
        thread::Builder::new()
            .name("live-streaming".into())
            .spawn(move || loop {
                thread::sleep(Duration::from_millis(750));
                let (is_streaming, delay_ms) = {
                    let s = settings_live.read().unwrap();
                    (
                        s.dictation_mode == settings::DictationMode::Streaming,
                        s.typing_delay_ms,
                    )
                };
                if !is_streaming {
                    continue;
                }
                let Some((utt_id, raw_audio)) = st.snapshot_audio() else {
                    continue;
                };
                if st.cancelled.load(Ordering::SeqCst) {
                    continue;
                }
                let norm = audio::normalize(raw_audio);
                let mut sess = sess_live.lock().unwrap();
                if st.utterance_id.load(Ordering::SeqCst) != utt_id
                    || !st.recording.load(Ordering::SeqCst)
                {
                    continue;
                }
                sess.ensure_utterance(utt_id);
                let raw_text = asr_live.transcribe(&norm, audio::SAMPLE_RATE);
                let (it_replacements, remove_fillers) = {
                    let s = settings_live.read().unwrap();
                    (s.it_replacements, s.remove_fillers)
                };
                let cleaned = text_clean::clean_dictation_text_with_options(
                    &raw_text,
                    active_asr_model_for_live == settings::AsrModel::V4,
                    it_replacements,
                    remove_fillers,
                );
                if st.cancelled.load(Ordering::SeqCst) {
                    continue;
                }
                if let Some(chunk) = sess.agreement.update_partial(&cleaned) {
                    let hwnd = hwnd_live.load(Ordering::SeqCst);
                    win_input::type_text(&chunk, hwnd, Some(delay_ms));
                }
            })
            .expect("Failed to spawn live-streaming thread");
    }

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
    hotkey::spawn_hotkey_listener(active_hotkey, Arc::new(move |ev| match ev {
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
}

fn main() {
    let cfg = config::AppConfig::load();
    logging::init(&cfg.data_dir.join("voicetype.log"));

    if !single_instance::acquire() {
        log::info!("Already running, exiting.");
        return;
    }

    let initial_settings = settings::load(&cfg.settings_path());

    let model_files = match cfg.find_onnx_model(&initial_settings.asr_model) {
        Some(files) => files,
        None => match model_dl::ensure_model_downloaded(&cfg.gigaam_cache_dir, &initial_settings.asr_model) {
            Ok(files) => files,
            Err(e) => {
                log::error!("Failed to download GigaAM ONNX model: {e}");
                show_error_dialog(
                    "VoiceType Studio — ошибка загрузки модели",
                    &format!(
                        "Не удалось скачать или распаковать модель GigaAM:\n\n{e}\n\nПодробности в логе: {}",
                        cfg.data_dir.join("voicetype.log").display()
                    ),
                );
                std::process::exit(1);
            }
        },
    };

    log::info!("Loading GigaAM ONNX from {:?}", model_files);
    let asr_engine = match asr::AsrEngine::load(&model_files) {
        Ok(engine) => Arc::new(engine),
        Err(e) => {
            log::error!("Failed to initialize ASR engine: {e}");
            show_error_dialog("VoiceType Studio — ошибка запуска", &e);
            std::process::exit(1);
        }
    };

    let active_asr_model = initial_settings.asr_model.clone();
    let active_hotkey = Arc::new(RwLock::new(hotkey::parse_hotkey(
        &initial_settings.dictation_hotkey,
    )));
    let loaded_settings = Arc::new(RwLock::new(initial_settings));

    // Start background dictation engine (Right Ctrl + overlay + mic watchdog)
    start_dictation_engine(
        asr_engine.clone(),
        loaded_settings.clone(),
        active_asr_model.clone(),
        active_hotkey.clone(),
    );

    let app_state = AppState {
        cfg,
        asr: asr_engine,
        settings: loaded_settings,
        cancel_tr: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        live_subs: Arc::new(live_subtitles::LiveSubtitlesController::new()),
        active_asr_model,
        active_hotkey,
    };

    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .manage(app_state)
        .invoke_handler(tauri::generate_handler![
            transcribe_media,
            transcribe_url,
            download_url,
            cancel_transcription,
            save_text_file,
            summarize_transcript,
            translate_transcript,
            check_updates,
            run_update,
            get_app_version,
            set_always_on_top,
            set_subtitles_always_on_top,
            open_settings_window,
            set_live_options,
            start_live_subtitles,
            stop_live_subtitles,
            get_history,
            get_history_formatted,
            delete_history_entry,
            save_subtitle_dialog,
            get_subtitle_dialogs,
            get_subtitle_dialog_messages,
            delete_subtitle_dialog,
            get_settings,
            save_settings,
            open_external_url
        ])
        .setup(|app| {
            let open_item = MenuItem::with_id(app, "open", "Транскриптор", true, None::<&str>)?;
            let subs_item = MenuItem::with_id(app, "subtitles", "Живые субтитры", true, None::<&str>)?;
            let autostart_item = CheckMenuItem::with_id(
                app,
                "autostart",
                "Автозапуск с Windows",
                true,
                autostart::is_enabled(),
                None::<&str>,
            )?;
            let about_item = MenuItem::with_id(app, "about", "О программе", true, None::<&str>)?;
            let quit_item = MenuItem::with_id(app, "quit", "Выход", true, None::<&str>)?;
            let sep1 = PredefinedMenuItem::separator(app)?;
            let sep2 = PredefinedMenuItem::separator(app)?;

            let menu = Menu::with_items(
                app,
                &[&open_item, &subs_item, &sep1, &autostart_item, &about_item, &sep2, &quit_item],
            )?;
            let icon = Image::from_bytes(ICON_PNG)?;

            let autostart_clone = autostart_item.clone();
            let first_show = Arc::new(std::sync::atomic::AtomicBool::new(true));
            let first_show_menu = first_show.clone();
            let first_show_click = first_show.clone();
            TrayIconBuilder::new()
                .icon(icon)
                .tooltip("VoiceType Studio")
                .menu(&menu)
                .show_menu_on_left_click(false)
                .on_menu_event(move |app, event| match event.id.as_ref() {
                    "subtitles" => {
                        if let Some(win) = app.get_webview_window("subtitles") {
                            let _ = win.show();
                            let _ = win.set_focus();
                        }
                    }
                    "open" | "about" => {
                        let tab = if event.id.as_ref() == "about" {
                            "about"
                        } else {
                            "transcriptor"
                        };
                        if let Some(win) = app.get_webview_window("main") {
                            if first_show_menu.swap(false, Ordering::SeqCst) {
                                let _ = win.center();
                            }
                            let _ = win.show();
                            let _ = win.set_focus();
                            let _ = app.emit("switch-tab", tab);
                        }
                    }
                    "autostart" => {
                        let enabled = autostart::toggle();
                        let _ = autostart_clone.set_checked(enabled);
                    }
                    "quit" => {
                        app.exit(0);
                    }
                    _ => {}
                })
                .on_tray_icon_event(move |tray, event| {
                    if let TrayIconEvent::Click {
                        button: MouseButton::Left,
                        button_state: MouseButtonState::Up,
                        ..
                    } = event
                    {
                        let app = tray.app_handle();
                        if let Some(win) = app.get_webview_window("main") {
                            if first_show_click.swap(false, Ordering::SeqCst) {
                                let _ = win.center();
                            }
                            let _ = win.show();
                            let _ = win.set_focus();
                        }
                    }
                })
                .build(app)?;

            if let Some(sub_win) = app.get_webview_window("subtitles") {
                if let Ok(icon) = tauri::image::Image::from_bytes(include_bytes!("../icons/live_subtitles.png")) {
                    let _ = sub_win.set_icon(icon);
                }
            }

            Ok(())
        })
        .on_window_event(|window, event| {
            if let WindowEvent::CloseRequested { api, .. } = event {
                // Hide to tray instead of quitting so dictation keeps running
                api.prevent_close();
                let _ = window.hide();
            }
        })
        .run(tauri::generate_context!())
        .expect("error while running VoiceType Studio");
}
