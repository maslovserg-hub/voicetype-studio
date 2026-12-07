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
    run_llm_prompt(
        settings,
        transcript,
        "Переведи следующий текст на естественный русский язык, сохраняя структуру и абзацы. Выведи только перевод, без вступлений и пояснений.",
    )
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
