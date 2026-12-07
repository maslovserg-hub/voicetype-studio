use std::io::Write;
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::{Command, Stdio};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Transcribes a short (<= 30 s) 16 kHz mono f32 chunk via Yandex SpeechKit v1 REST (`lang=auto`).
pub fn transcribe_chunk(samples: &[f32], sample_rate: u32, api_key: &str) -> Result<String, String> {
    let key = api_key.trim();
    if key.is_empty() {
        return Err(
            "Чтобы расшифровывать иностранную речь, укажите ключ Yandex SpeechKit в Настройках (значок шестерёнки справа вверху)."
                .to_string(),
        );
    }

    // Encode to raw 16-bit signed little-endian PCM (lpcm)
    let mut pcm = Vec::with_capacity(samples.len() * 2);
    for &s in samples {
        let v = (s.clamp(-1.0, 1.0) * 32767.0) as i16;
        pcm.extend_from_slice(&v.to_le_bytes());
    }

    let url = format!(
        "https://stt.api.cloud.yandex.net/speech/v1/stt:recognize?lang=auto&format=lpcm&sampleRateHertz={sample_rate}"
    );
    let sys_root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".to_string());
    let curl = PathBuf::from(&sys_root).join(r"System32\curl.exe");

    let mut child = Command::new(&curl)
        .args([
            "-sS",
            "--max-time",
            "30",
            "-X",
            "POST",
            "-H",
            &format!("Authorization: Api-Key {key}"),
            "--data-binary",
            "@-",
            &url,
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .map_err(|e| format!("Не удалось отправить запрос в Yandex SpeechKit: {e}"))?;

    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(&pcm);
    }

    let out = child
        .wait_with_output()
        .map_err(|e| format!("Ошибка ожидания ответа Yandex SpeechKit: {e}"))?;

    let val: serde_json::Value = serde_json::from_slice(&out.stdout)
        .map_err(|_| "Не удалось разобрать ответ Yandex SpeechKit. Проверьте ключ в Настройках.".to_string())?;

    if let Some(err_msg) = val.get("error_message").and_then(|v| v.as_str()) {
        return Err(format!("Yandex SpeechKit: {err_msg}"));
    }

    Ok(val
        .get("result")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string())
}
