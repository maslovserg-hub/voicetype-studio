use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::path::Path;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum DictationMode {
    Smooth,
    Instant,
    Streaming,
}

impl Default for DictationMode {
    fn default() -> Self {
        Self::Smooth
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum AsrModel {
    V3,
    V4,
}

impl Default for AsrModel {
    fn default() -> Self {
        Self::V4
    }
}

fn default_provider() -> String {
    "perplexity".to_string()
}

fn default_favorites() -> Vec<String> {
    vec!["openai".to_string(), "anthropic".to_string()]
}

fn default_typing_delay_ms() -> u64 {
    14
}

fn default_hotkey() -> String {
    "rctrl".to_string()
}

fn default_true() -> bool {
    true
}

/// 1-to-1 compatible with v1 `core/settings.py` (`settings.json`),
/// plus v2 dictation preferences with safe defaults.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Settings {
    #[serde(default = "default_provider")]
    pub default_provider: String,
    #[serde(default = "default_favorites")]
    pub favorites: Vec<String>,
    #[serde(default)]
    pub api_keys: HashMap<String, String>,
    #[serde(default)]
    pub download_dir: String,
    #[serde(default)]
    pub speechkit_api_key: String,
    #[serde(default)]
    pub deepgram_api_key: String,
    #[serde(default)]
    pub deepseek_api_key: String,
    // v2 additions (ignored by v1 on load)
    #[serde(default)]
    pub dictation_mode: DictationMode,
    #[serde(default = "default_typing_delay_ms")]
    pub typing_delay_ms: u64,
    #[serde(default)]
    pub asr_model: AsrModel,
    #[serde(default = "default_true")]
    pub it_replacements: bool,
    #[serde(default = "default_true")]
    pub remove_fillers: bool,
    #[serde(default = "default_hotkey")]
    pub dictation_hotkey: String,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            default_provider: default_provider(),
            favorites: default_favorites(),
            api_keys: HashMap::new(),
            download_dir: String::new(),
            speechkit_api_key: String::new(),
            deepgram_api_key: String::new(),
            deepseek_api_key: String::new(),
            dictation_mode: DictationMode::default(),
            typing_delay_ms: default_typing_delay_ms(),
            asr_model: AsrModel::default(),
            it_replacements: true,
            remove_fillers: true,
            dictation_hotkey: default_hotkey(),
        }
    }
}

pub fn load(path: &Path) -> Settings {
    if !path.is_file() {
        return Settings::default();
    }
    match fs::read_to_string(path) {
        Ok(raw) => serde_json::from_str(&raw).unwrap_or_else(|e| {
            log::warn!("Failed to parse {:?}: {e}; using defaults", path);
            Settings::default()
        }),
        Err(e) => {
            log::warn!("Failed to read {:?}: {e}; using defaults", path);
            Settings::default()
        }
    }
}

pub fn save(settings: &Settings, path: &Path) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("create_dir_all failed: {e}"))?;
    }
    let payload = serde_json::to_string_pretty(settings)
        .map_err(|e| format!("serialize settings failed: {e}"))?;
    fs::write(path, payload).map_err(|e| format!("write settings failed: {e}"))?;
    log::info!("Settings saved to {:?}", path);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loads_v1_settings_json_with_v2_defaults() {
        let v1_json = r#"{
            "default_provider": "openai",
            "favorites": ["anthropic"],
            "api_keys": {"openai": "sk-test"},
            "download_dir": "D:\\Downloads",
            "speechkit_api_key": "",
            "deepgram_api_key": "dg-1",
            "deepseek_api_key": "ds-1",
            "unknown_old_field": 123
        }"#;
        let parsed: Settings = serde_json::from_str(v1_json).unwrap();
        assert_eq!(parsed.default_provider, "openai");
        assert_eq!(parsed.api_keys.get("openai").map(String::as_str), Some("sk-test"));
        assert_eq!(parsed.dictation_mode, DictationMode::Smooth);
        assert_eq!(parsed.typing_delay_ms, 14);
        assert_eq!(parsed.asr_model, AsrModel::V4);
        assert!(parsed.it_replacements);
        assert!(parsed.remove_fillers);
        assert_eq!(parsed.dictation_hotkey, "rctrl");
    }
}
