use crate::asr::AsrEngine;
use crate::audio::{compute_rms, normalize, trim_trailing_silence, BLOCKSIZE, SAMPLE_RATE, SILENCE_TH};
use crate::settings::Settings;
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::SampleFormat;
use serde::Serialize;
use serde_json::json;
use std::io::Write;
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const LIVE_SILENCE_BLK: usize = 8; // 0.8 s pause -> flush
const LIVE_MAX_BLOCKS: usize = 100; // 10 s max per subtitle chunk

#[derive(Clone, Serialize)]
pub struct SubtitleEvent {
    pub original: String,
    pub translated: Option<String>,
    pub timestamp: String,
}

pub struct LiveSubtitlesController {
    running: Arc<AtomicBool>,
}

impl LiveSubtitlesController {
    pub fn new() -> Self {
        Self {
            running: Arc::new(AtomicBool::new(false)),
        }
    }

    pub fn is_running(&self) -> bool {
        self.running.load(Ordering::SeqCst)
    }

    pub fn stop(&self) {
        self.running.store(false, Ordering::SeqCst);
    }

    pub fn start<F>(
        &self,
        mode: String, // "local" or "cloud"
        asr: Arc<AsrEngine>,
        settings: Settings,
        on_subtitle: F,
    ) -> Result<(), String>
    where
        F: Fn(SubtitleEvent) + Send + Sync + 'static,
    {
        if self.running.swap(true, Ordering::SeqCst) {
            return Ok(()); // already running
        }

        if mode == "cloud" && settings.deepgram_api_key.trim().is_empty() {
            self.running.store(false, Ordering::SeqCst);
            return Err("Для облачного режима укажите Deepgram API Key в Настройках.".to_string());
        }

        let running = self.running.clone();
        let on_sub = Arc::new(on_subtitle);

        thread::Builder::new()
            .name("live-subtitles-loopback".into())
            .spawn(move || {
                if let Err(e) = run_loopback_session(running.clone(), mode, asr, settings, on_sub) {
                    log::error!("Live subtitles error: {e}");
                }
                running.store(false, Ordering::SeqCst);
            })
            .map_err(|e| format!("Failed to spawn live-subtitles thread: {e}"))?;

        Ok(())
    }
}

fn run_loopback_session(
    running: Arc<AtomicBool>,
    mode: String,
    asr: Arc<AsrEngine>,
    settings: Settings,
    on_sub: Arc<dyn Fn(SubtitleEvent) + Send + Sync>,
) -> Result<(), String> {
    let host = cpal::default_host();
    // On Windows WASAPI, building an input stream on the default *output* device captures loopback audio.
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

    let flush_audio = {
        let blocks = blocks.clone();
        let silence_cnt = silence_cnt.clone();
        let asr = asr.clone();
        let settings = settings.clone();
        let on_sub = on_sub.clone();
        let mode = mode.clone();
        let worker_lock = worker_lock.clone();

        Arc::new(move || {
            let mut b = blocks.lock().unwrap();
            if b.is_empty() {
                return;
            }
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
            let mode = mode.clone();
            let worker_lock = worker_lock.clone();

            thread::spawn(move || {
                let trimmed = trim_trailing_silence(&audio);
                if trimmed.len() < (SAMPLE_RATE as f32 * 0.4) as usize {
                    return;
                }
                let norm = normalize(trimmed);
                let _guard = worker_lock.lock().unwrap();

                let (original, translated) = if mode == "cloud" {
                    match transcribe_deepgram(&norm, SAMPLE_RATE, settings.deepgram_api_key.trim()) {
                        Ok(orig) if !orig.is_empty() => {
                            let tr = if !settings.deepseek_api_key.trim().is_empty()
                                && !has_cyrillic(&orig)
                            {
                                translate_deepseek(&orig, settings.deepseek_api_key.trim()).ok()
                            } else {
                                None
                            };
                            (orig, tr)
                        }
                        Ok(_) => return,
                        Err(e) => {
                            log::warn!("Deepgram error: {e}");
                            return;
                        }
                    }
                } else {
                    let orig = asr.transcribe(&norm, SAMPLE_RATE);
                    if orig.is_empty() {
                        return;
                    }
                    (orig, None)
                };

                let ts = chrono::Local::now().format("%H:%M:%S").to_string();
                on_sub(SubtitleEvent {
                    original,
                    translated,
                    timestamp: ts,
                });
            });
        })
    };

    let mut accum: Vec<f32> = Vec::with_capacity(BLOCKSIZE * 2);
    let mut phase: f64 = 0.0;
    let step: f64 = src_rate as f64 / SAMPLE_RATE as f64;
    let blocks_cb = blocks.clone();
    let sil_cb = silence_cnt.clone();
    let flush_cb = flush_audio.clone();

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
            let rms = compute_rms(&blk);
            let should_flush = {
                let mut b = blocks_cb.lock().unwrap();
                let mut s = sil_cb.lock().unwrap();
                // Only buffer once speech starts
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

    let err_fn = |err| log::warn!("WASAPI loopback stream error: {err}");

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
        other => return Err(format!("Unsupported loopback format: {other:?}")),
    }
    .map_err(|e| format!("Failed to open WASAPI loopback stream: {e}"))?;

    stream
        .play()
        .map_err(|e| format!("Failed to start loopback stream: {e}"))?;
    log::info!(
        "WASAPI loopback started ({} Hz, {} ch, mode={})",
        src_rate,
        channels,
        mode
    );

    while running.load(Ordering::SeqCst) {
        thread::sleep(Duration::from_millis(100));
    }

    drop(stream);
    log::info!("WASAPI loopback stopped");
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

fn translate_deepseek(text: &str, api_key: &str) -> Result<String, String> {
    let body = json!({
        "model": "deepseek-chat",
        "messages": [
            {
                "role": "system",
                "content": "Переведи следующую реплику на естественный русский язык. Выведи только перевод, без пояснений."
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
