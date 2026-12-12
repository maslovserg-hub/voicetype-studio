use std::fs;
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::Command;

const LATEST_API: &str =
    "https://api.github.com/repos/maslovserg-hub/voicetype-studio-releases/releases/latest";
const SCRIPT_NAME: &str = "VoiceTypeStudio-Update.bat";
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

pub const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");

pub fn parse_version(raw: &str) -> Vec<u32> {
    let cleaned = raw.trim().trim_start_matches(['v', 'V']);
    let mut parts = Vec::new();
    for chunk in cleaned.split('.') {
        let digits: String = chunk.chars().take_while(|c| c.is_ascii_digit()).collect();
        if digits.is_empty() {
            break;
        }
        if let Ok(n) = digits.parse::<u32>() {
            parts.push(n);
        }
    }
    parts
}

pub fn is_newer(latest: &str, current: &str) -> bool {
    parse_version(latest) > parse_version(current)
}

/// Checks GitHub Releases for the latest tag using Windows built-in `curl.exe`.
pub fn check_latest_version() -> Result<(String, bool), String> {
    let sys_root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".to_string());
    let curl = PathBuf::from(&sys_root).join(r"System32\curl.exe");

    let output = Command::new(&curl)
        .args([
            "-sS",
            "-L",
            "--max-time",
            "15",
            "-H",
            "Accept: application/vnd.github+json",
            "-H",
            "User-Agent: VoiceTypeStudio",
            LATEST_API,
        ])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map_err(|e| format!("curl.exe error: {e}"))?;

    if !output.status.success() {
        return Err("Не удалось проверить обновления на GitHub".to_string());
    }

    let val: serde_json::Value =
        serde_json::from_slice(&output.stdout).map_err(|e| format!("Invalid GitHub JSON: {e}"))?;
    let tag = val
        .get("tag_name")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim_start_matches(['v', 'V'])
        .to_string();

    if tag.is_empty() {
        return Err("GitHub не вернул tag_name".to_string());
    }
    let newer = is_newer(&tag, CURRENT_VERSION);
    Ok((tag, newer))
}

/// Copies `tools\VoiceTypeStudio-Update.bat` to `%TEMP%` and launches it in a visible console.
pub fn start_update() -> Result<(), String> {
    let mut candidates = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            candidates.push(dir.join("tools").join(SCRIPT_NAME));
        }
    }
    candidates.push(PathBuf::from("tools").join(SCRIPT_NAME));

    let src = candidates
        .into_iter()
        .find(|p| p.is_file())
        .ok_or_else(|| "Скрипт обновления VoiceTypeStudio-Update.bat не найден".to_string())?;

    let dst = std::env::temp_dir().join(SCRIPT_NAME);
    fs::copy(&src, &dst).map_err(|e| format!("Не удалось скопировать скрипт обновления: {e}"))?;

    Command::new("cmd")
        .args(["/C", "start", ""])
        .arg(&dst)
        .spawn()
        .map_err(|e| format!("Не удалось запустить скрипт обновления: {e}"))?;

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compares_semver_tags() {
        assert!(is_newer("v2.0.1", "2.0.0-alpha.2"));
        assert!(!is_newer("v1.0.9", "2.0.0-alpha.2"));
    }
}
