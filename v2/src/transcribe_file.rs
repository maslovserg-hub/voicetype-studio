use crate::asr::AsrEngine;
use crate::history::Segment;
use std::fs;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const TARGET_SR: u32 = 16_000;
const CHUNK_SECONDS: usize = 25;

/// Transcribe any audio/video file into timestamped `Segment`s using `AsrEngine`.
/// Converts non-16kHz-mono-WAV files via `ffmpeg`.
pub fn transcribe_file<F>(
    asr: &AsrEngine,
    input_path: &Path,
    temp_dir: &Path,
    lang_mode: &str, // "ru" (GigaAM) | "other" (Yandex SpeechKit)
    speechkit_key: &str,
    cancel_flag: &AtomicBool,
    mut on_progress: F,
) -> Result<Vec<Segment>, String>
where
    F: FnMut(usize, usize),
{
    if !input_path.is_file() {
        return Err(format!("Файл не найден: {}", input_path.display()));
    }
    if lang_mode == "other" && speechkit_key.trim().is_empty() {
        return Err(
            "Чтобы расшифровывать иностранную речь, укажите ключ Yandex SpeechKit в Настройках (значок шестерёнки справа вверху)."
                .to_string(),
        );
    }
    if cancel_flag.load(Ordering::SeqCst) {
        return Err("Остановлено пользователем".to_string());
    }

    let (samples, sr, cleanup_wav) = load_or_convert_wav(input_path, temp_dir)?;
    let res = transcribe_samples(
        asr,
        &samples,
        sr,
        lang_mode,
        speechkit_key,
        cancel_flag,
        &mut on_progress,
    );

    if let Some(tmp) = cleanup_wav {
        let _ = fs::remove_file(tmp);
    }
    res
}

fn load_or_convert_wav(
    input_path: &Path,
    temp_dir: &Path,
) -> Result<(Vec<f32>, u32, Option<PathBuf>), String> {
    let is_wav = input_path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.eq_ignore_ascii_case("wav"))
        .unwrap_or(false);

    if is_wav {
        if let Ok((samples, sr)) = read_wav_mono(input_path) {
            if sr == TARGET_SR {
                return Ok((samples, sr, None));
            }
        }
    }

    // Convert via ffmpeg to 16 kHz mono 16-bit PCM WAV
    fs::create_dir_all(temp_dir).map_err(|e| format!("create temp_dir failed: {e}"))?;
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let tmp_wav = temp_dir.join(format!("vt_conv_{stamp}.wav"));

    let ffmpeg = find_ffmpeg();
    let output = Command::new(&ffmpeg)
        .args(["-y", "-i"])
        .arg(input_path)
        .args(["-ar", "16000", "-ac", "1", "-c:a", "pcm_s16le"])
        .arg(&tmp_wav)
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map_err(|e| {
            format!(
                "Не удалось запустить ffmpeg ({}). Убедитесь, что ffmpeg установлен: {e}",
                ffmpeg.display()
            )
        })?;

    if !output.status.success() {
        let _ = fs::remove_file(&tmp_wav);
        let stderr = String::from_utf8_lossy(&output.stderr);
        let tail: String = stderr.chars().rev().take(300).collect::<String>().chars().rev().collect();
        return Err(format!("ffmpeg завершился с ошибкой: {tail}"));
    }

    let (samples, sr) = read_wav_mono(&tmp_wav)?;
    Ok((samples, sr, Some(tmp_wav)))
}

fn find_ffmpeg() -> PathBuf {
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let local = dir.join("ffmpeg.exe");
            if local.is_file() {
                return local;
            }
        }
    }
    PathBuf::from("ffmpeg")
}

fn read_wav_mono(path: &Path) -> Result<(Vec<f32>, u32), String> {
    let mut reader =
        hound::WavReader::open(path).map_err(|e| format!("Не удалось открыть WAV: {e}"))?;
    let spec = reader.spec();
    let samples: Vec<f32> = match spec.sample_format {
        hound::SampleFormat::Int => {
            let max_val = (1i64 << (spec.bits_per_sample - 1)) as f32;
            reader
                .samples::<i32>()
                .map(|s| s.unwrap_or(0) as f32 / max_val)
                .collect()
        }
        hound::SampleFormat::Float => reader.samples::<f32>().map(|s| s.unwrap_or(0.0)).collect(),
    };
    let mono = if spec.channels > 1 {
        let ch = spec.channels as usize;
        samples
            .chunks(ch)
            .map(|frame| frame.iter().sum::<f32>() / ch as f32)
            .collect()
    } else {
        samples
    };
    Ok((mono, spec.sample_rate))
}

fn transcribe_samples<F>(
    asr: &AsrEngine,
    samples: &[f32],
    sr: u32,
    lang_mode: &str,
    speechkit_key: &str,
    cancel_flag: &AtomicBool,
    on_progress: &mut F,
) -> Result<Vec<Segment>, String>
where
    F: FnMut(usize, usize),
{
    if samples.is_empty() {
        return Ok(Vec::new());
    }
    let chunk_len = (sr as usize) * CHUNK_SECONDS;
    let total_chunks = samples.len().div_ceil(chunk_len);
    let mut segments = Vec::with_capacity(total_chunks);

    for (idx, chunk) in samples.chunks(chunk_len).enumerate() {
        if cancel_flag.load(Ordering::SeqCst) {
            return Err("Остановлено пользователем".to_string());
        }
        let start = (idx * chunk_len) as f64 / sr as f64;
        let end = (idx * chunk_len + chunk.len()) as f64 / sr as f64;
        let text = if lang_mode == "other" {
            crate::speechkit::transcribe_chunk(chunk, sr, speechkit_key)?
        } else {
            asr.transcribe(chunk, sr)
        };
        if !text.is_empty() {
            segments.push(Segment {
                start,
                end,
                text,
                words: Vec::new(),
            });
        }
        on_progress(idx + 1, total_chunks);
    }

    Ok(segments)
}

pub fn format_plain(segments: &[Segment]) -> String {
    segments
        .iter()
        .map(|s| s.text.trim())
        .filter(|t| !t.is_empty())
        .collect::<Vec<_>>()
        .join("\n\n")
}

pub fn format_timestamps(segments: &[Segment]) -> String {
    segments
        .iter()
        .filter(|s| !s.text.trim().is_empty())
        .map(|s| {
            let total_sec = s.start.max(0.0) as u64;
            let mins = total_sec / 60;
            let secs = total_sec % 60;
            format!("[{:02}:{:02}] {}", mins, secs, s.text.trim())
        })
        .collect::<Vec<_>>()
        .join("\n")
}

pub fn format_srt(segments: &[Segment]) -> String {
    segments
        .iter()
        .filter(|s| !s.text.trim().is_empty())
        .enumerate()
        .map(|(i, s)| {
            format!(
                "{}\n{} --> {}\n{}",
                i + 1,
                srt_time(s.start),
                srt_time(s.end),
                s.text.trim()
            )
        })
        .collect::<Vec<_>>()
        .join("\n\n")
}

fn srt_time(sec: f64) -> String {
    let ms_total = (sec.max(0.0) * 1000.0).round() as u64;
    let hours = ms_total / 3_600_000;
    let mins = (ms_total % 3_600_000) / 60_000;
    let secs = (ms_total % 60_000) / 1000;
    let ms = ms_total % 1000;
    format!("{hours:02}:{mins:02}:{secs:02},{ms:03}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_plain_timestamps_and_srt() {
        let segs = vec![
            Segment {
                start: 0.0,
                end: 12.5,
                text: "Первая фраза.".into(),
                words: vec![],
            },
            Segment {
                start: 65.25,
                end: 70.0,
                text: "Вторая фраза.".into(),
                words: vec![],
            },
        ];
        assert_eq!(format_plain(&segs), "Первая фраза.\n\nВторая фраза.");
        assert_eq!(
            format_timestamps(&segs),
            "[00:00] Первая фраза.\n[01:05] Вторая фраза."
        );
        assert!(format_srt(&segs).contains("00:01:05,250 --> 00:01:10,000"));
    }
}
