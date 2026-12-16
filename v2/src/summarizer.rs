use crate::settings::Settings;
use serde_json::json;
use std::io::Write;
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::{Command, Stdio};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Summarizes a transcript using the configured LLM provider from `settings.json`
/// (supports `perplexity`, `openai`, `deepseek` via OpenAI-compatible chat completions).
pub fn summarize_text(settings: &Settings, transcript: &str) -> Result<String, String> {
    run_llm_prompt(
        settings,
        transcript,
        "Ты — опытный редактор. Сделай структурированный конспект расшифровки на русском языке: 1) Главная суть (2-3 предложения), 2) Ключевые тезисы списком, 3) Договорённости и задачи (если есть). Пиши чётко и без воды.",
    )
}

pub fn translate_text(settings: &Settings, transcript: &str) -> Result<String, String> {
    if settings.deepseek_api_key.trim().is_empty() {
        return translate_free(transcript, "русский").map(|(t, _)| t);
    }
    run_llm_prompt(
        settings,
        transcript,
        "Переведи следующий текст на естественный русский язык, сохраняя структуру и абзацы. Выведи только перевод, без вступлений и пояснений.",
    )
}

fn map_google_lang(lang: &str) -> &'static str {
    match lang {
        "русский" => "ru",
        "английский" => "en",
        "немецкий" => "de",
        "испанский" => "es",
        "французский" => "fr",
        "китайский" => "zh-CN",
        _ => "ru",
    }
}

fn parse_google_translate_json(raw: &str) -> Result<String, String> {
    let val: serde_json::Value =
        serde_json::from_str(raw).map_err(|e| format!("Некорректный ответ Google Translate: {e}"))?;
    let segs = val
        .get(0)
        .and_then(|v| v.as_array())
        .ok_or_else(|| "Пустой ответ Google Translate".to_string())?;
    let mut out = String::new();
    for seg in segs {
        if let Some(s) = seg.get(0).and_then(|s| s.as_str()) {
            out.push_str(s);
        }
    }
    Ok(out)
}

fn split_text_chunks(text: &str, max_chars: usize) -> Vec<String> {
    let mut chunks = Vec::new();
    let mut rest = text;
    while !rest.is_empty() {
        if rest.chars().count() <= max_chars {
            chunks.push(rest.to_string());
            break;
        }
        let cut = rest
            .char_indices()
            .nth(max_chars)
            .map(|(idx, _)| idx)
            .unwrap_or(rest.len());
        let prefix = &rest[..cut];
        // Prefer a paragraph or line boundary inside the prefix.
        let split_at = if let Some(pos) = prefix.rfind("\n\n") {
            pos + 2
        } else if let Some(pos) = prefix.rfind('\n') {
            pos + 1
        } else {
            cut
        };
        chunks.push(rest[..split_at].to_string());
        rest = &rest[split_at..];
    }
    chunks
}

pub fn translate_google(text: &str, target_lang: &str) -> Result<String, String> {
    let tl = map_google_lang(target_lang);
    let sys_root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".to_string());
    let curl = PathBuf::from(&sys_root).join(r"System32\curl.exe");
    let mut translated = Vec::new();
    for chunk in split_text_chunks(text, 3000) {
        if chunk.trim().is_empty() {
            continue;
        }
        let output = Command::new(&curl)
            .args([
                "-sS",
                "--max-time",
                "15",
                "-G",
                "https://translate.googleapis.com/translate_a/single",
                "--data-urlencode",
                "client=gtx",
                "--data-urlencode",
                "sl=auto",
                "--data-urlencode",
                &format!("tl={tl}"),
                "--data-urlencode",
                "dt=t",
                "--data-urlencode",
                &format!("q={chunk}"),
            ])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .map_err(|e| format!("Failed to spawn curl.exe: {e}"))?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            return Err(format!("Ошибка запроса к Google Translate: {stderr}"));
        }
        let raw = String::from_utf8_lossy(&output.stdout);
        translated.push(parse_google_translate_json(&raw)?);
    }
    Ok(translated.join(""))
}

fn parse_mymemory_json(raw: &str) -> Result<String, String> {
    let val: serde_json::Value = serde_json::from_str(raw)
        .map_err(|e| format!("Некорректный ответ MyMemory: {e}"))?;
    if val
        .get("quotaFinished")
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
    {
        return Err("Дневной лимит MyMemory исчерпан".to_string());
    }
    let status_ok = match val.get("responseStatus") {
        Some(v) if v.is_number() => v.as_i64() == Some(200),
        Some(v) if v.is_string() => v.as_str() == Some("200"),
        _ => false,
    };
    if !status_ok {
        let details = val
            .get("responseDetails")
            .and_then(|v| v.as_str())
            .unwrap_or("неизвестная ошибка");
        return Err(format!("Ошибка MyMemory: {details}"));
    }
    let translated = val
        .pointer("/responseData/translatedText")
        .and_then(|v| v.as_str())
        .ok_or_else(|| "Пустой ответ MyMemory".to_string())?;
    Ok(translated.trim().to_string())
}

pub fn translate_mymemory(text: &str, target_lang: &str) -> Result<String, String> {
    let tl = map_google_lang(target_lang);
    let sl = if text.chars().any(|c| ('\u{0400}'..='\u{04FF}').contains(&c)) {
        "ru"
    } else {
        "en"
    };
    if sl == tl {
        return Ok(text.to_string());
    }
    let sys_root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".to_string());
    let curl = PathBuf::from(&sys_root).join(r"System32\curl.exe");
    let mut translated = Vec::new();
    for chunk in split_text_chunks(text, 420) {
        if chunk.trim().is_empty() {
            continue;
        }
        let output = Command::new(&curl)
            .args([
                "-sS",
                "--max-time",
                "12",
                "-G",
                "https://api.mymemory.translated.net/get",
                "--data-urlencode",
                &format!("q={chunk}"),
                "--data-urlencode",
                &format!("langpair={sl}|{tl}"),
            ])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .map_err(|e| format!("Failed to spawn curl.exe: {e}"))?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            return Err(format!("Ошибка запроса к MyMemory: {stderr}"));
        }
        let raw = String::from_utf8_lossy(&output.stdout);
        translated.push(parse_mymemory_json(&raw)?);
    }
    Ok(translated.join("\n"))
}

pub fn translate_free(text: &str, target_lang: &str) -> Result<(String, &'static str), String> {
    match translate_mymemory(text, target_lang) {
        Ok(res) => Ok((res, "MyMemory")),
        Err(e1) => {
            log::warn!("MyMemory перевод не удался: {e1}; пробуем Google");
            match translate_google(text, target_lang) {
                Ok(res) => Ok((res, "Google")),
                Err(e2) => Err(format!(
                    "Перевод недоступен (MyMemory: {e1}; Google: {e2})"
                )),
            }
        }
    }
}

fn run_llm_prompt(settings: &Settings, transcript: &str, system_prompt: &str) -> Result<String, String> {
    let text = transcript.trim();
    if text.is_empty() {
        return Err("Сначала расшифруйте файл или выберите запись из истории.".to_string());
    }

    let provider = settings.default_provider.trim().to_lowercase();
    let (endpoint, model, api_key) = resolve_provider(settings, &provider)?;

    let body = json!({
        "model": model,
        "messages": [
            {
                "role": "system",
                "content": system_prompt
            },
            {
                "role": "user",
                "content": text
            }
        ],
        "temperature": 0.2
    })
    .to_string();

    let sys_root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".to_string());
    let curl = PathBuf::from(&sys_root).join(r"System32\curl.exe");

    let mut child = Command::new(&curl)
        .args([
            "-sS",
            "-L",
            "--max-time",
            "90",
            "-X",
            "POST",
            "-H",
            "Content-Type: application/json",
            "-H",
            &format!("Authorization: Bearer {api_key}"),
            "--data-binary",
            "@-",
            endpoint,
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .map_err(|e| format!("Failed to spawn curl.exe: {e}"))?;

    if let Some(mut stdin) = child.stdin.take() {
        stdin
            .write_all(body.as_bytes())
            .map_err(|e| format!("Failed to write request body: {e}"))?;
    }

    let output = child
        .wait_with_output()
        .map_err(|e| format!("curl.exe wait failed: {e}"))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!("Ошибка запроса к {provider}: {stderr}"));
    }

    let val: serde_json::Value = serde_json::from_slice(&output.stdout)
        .map_err(|e| format!("Некорректный ответ от {provider}: {e}"))?;

    if let Some(err_msg) = val
        .pointer("/error/message")
        .and_then(|v| v.as_str())
    {
        return Err(format!("Ошибка {provider}: {err_msg}"));
    }

    val.pointer("/choices/0/message/content")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| format!("Пустой ответ от {provider}"))
}

fn resolve_provider(
    settings: &Settings,
    provider: &str,
) -> Result<(&'static str, &'static str, String), String> {
    let key_from_map = |name: &str| -> String {
        settings
            .api_keys
            .get(name)
            .map(|s| s.trim().to_string())
            .unwrap_or_default()
    };

    let deepseek_key = if !settings.deepseek_api_key.trim().is_empty() {
        settings.deepseek_api_key.trim().to_string()
    } else {
        key_from_map("deepseek")
    };

    let (ep, model, key) = match provider {
        "openai" => (
            "https://api.openai.com/v1/chat/completions",
            "gpt-4o-mini",
            key_from_map("openai"),
        ),
        "deepseek" => (
            "https://api.deepseek.com/chat/completions",
            "deepseek-chat",
            deepseek_key.clone(),
        ),
        _ => (
            "https://api.perplexity.ai/chat/completions",
            "sonar",
            key_from_map("perplexity"),
        ),
    };

    if key.is_empty() && !deepseek_key.is_empty() {
        return Ok((
            "https://api.deepseek.com/chat/completions",
            "deepseek-chat",
            deepseek_key,
        ));
    }

    if key.is_empty() {
        return Err(format!(
            "Нет API-ключа ни для «{provider}», ни для DeepSeek. Добавьте ключ выбранного провайдера или DeepSeek в Настройках (значок шестерёнки справа вверху)."
        ));
    }
    Ok((ep, model, key))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_google_language_codes() {
        assert_eq!(map_google_lang("русский"), "ru");
        assert_eq!(map_google_lang("английский"), "en");
        assert_eq!(map_google_lang("немецкий"), "de");
        assert_eq!(map_google_lang("испанский"), "es");
        assert_eq!(map_google_lang("французский"), "fr");
        assert_eq!(map_google_lang("китайский"), "zh-CN");
        assert_eq!(map_google_lang("unknown"), "ru");
    }

    #[test]
    fn parses_mymemory_json() {
        let ok = r#"{"responseData":{"translatedText":" Привет, мир! "},"responseStatus":200,"quotaFinished":false}"#;
        assert_eq!(parse_mymemory_json(ok).unwrap(), "Привет, мир!");
        let ok_str = r#"{"responseData":{"translatedText":"Hello"},"responseStatus":"200"}"#;
        assert_eq!(parse_mymemory_json(ok_str).unwrap(), "Hello");
        let quota = r#"{"responseData":{"translatedText":""},"responseStatus":200,"quotaFinished":true}"#;
        assert_eq!(
            parse_mymemory_json(quota).unwrap_err(),
            "Дневной лимит MyMemory исчерпан"
        );
    }

    #[test]
    fn parses_google_translate_json() {
        let raw = r#"[[["Привет, ","Hello, ",null,null,10],["мир!","world!",null,null,10]],null,"en"]"#;
        assert_eq!(parse_google_translate_json(raw).unwrap(), "Привет, мир!");
        assert!(parse_google_translate_json("not json").is_err());
        assert!(parse_google_translate_json("{}").is_err());
    }
}
