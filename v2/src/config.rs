use std::env;
use std::path::{Path, PathBuf};

const GIGAAM_POINTER_FILE: &str = "gigaam_cache_path.txt";

#[derive(Debug, Clone)]
pub struct AppConfig {
    pub data_dir: PathBuf,
    pub gigaam_cache_dir: PathBuf,
}

impl AppConfig {
    pub fn load() -> Self {
        let data_dir = env_path("DATA_DIR", PathBuf::from(r"C:\VoiceTypeStudio\data"));
        let gigaam_cache_dir = resolve_gigaam_cache();
        Self {
            data_dir,
            gigaam_cache_dir,
        }
    }

    pub fn settings_path(&self) -> PathBuf {
        self.data_dir.join("settings.json")
    }

    pub fn history_db_path(&self) -> PathBuf {
        self.data_dir.join("history.db")
    }

    /// Find `model.int8.onnx` (or `model.onnx`) and `tokens.txt` for GigaAM v3_e2e_ctc.
    pub fn find_onnx_model(&self) -> Option<(PathBuf, PathBuf)> {
        let mut candidates = vec![
            self.gigaam_cache_dir.clone(),
            self.gigaam_cache_dir
                .join("sherpa-onnx-nemo-ctc-punct-giga-am-v3-russian-2025-12-16"),
        ];
        if let Ok(exe) = env::current_exe() {
            if let Some(dir) = exe.parent() {
                candidates.push(dir.join("models"));
                candidates.push(
                    dir.join("models")
                        .join("sherpa-onnx-nemo-ctc-punct-giga-am-v3-russian-2025-12-16"),
                );
            }
        }
        // Dev fallback: poc-rust/models
        candidates.push(PathBuf::from(
            r"c:\Projects\voicetype-studio\poc-rust\models\sherpa-onnx-nemo-ctc-punct-giga-am-v3-russian-2025-12-16",
        ));

        for dir in candidates {
            if let Some(pair) = check_model_dir(&dir) {
                return Some(pair);
            }
        }
        None
    }
}

fn check_model_dir(dir: &Path) -> Option<(PathBuf, PathBuf)> {
    let tokens = dir.join("tokens.txt");
    if !tokens.is_file() {
        return None;
    }
    let int8 = dir.join("model.int8.onnx");
    if int8.is_file() {
        return Some((int8, tokens));
    }
    let fp32 = dir.join("model.onnx");
    if fp32.is_file() {
        return Some((fp32, tokens));
    }
    None
}

fn env_path(name: &str, default: PathBuf) -> PathBuf {
    match env::var(name) {
        Ok(val) if !val.trim().is_empty() => PathBuf::from(val.trim()),
        _ => default,
    }
}

fn resolve_gigaam_cache() -> PathBuf {
    if let Ok(val) = env::var("GIGAAM_CACHE_DIR") {
        let trimmed = val.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed);
        }
    }
    if let Some(ptr) = read_gigaam_pointer() {
        return ptr;
    }
    PathBuf::from(r"C:\gigaam_cache")
}

fn read_gigaam_pointer() -> Option<PathBuf> {
    let mut candidates = Vec::new();
    if let Ok(exe) = env::current_exe() {
        if let Some(parent) = exe.parent() {
            candidates.push(parent.join(GIGAAM_POINTER_FILE));
        }
    }
    candidates.push(PathBuf::from(GIGAAM_POINTER_FILE));

    for c in candidates {
        if let Ok(raw) = std::fs::read_to_string(&c) {
            let p = PathBuf::from(raw.trim());
            if !raw.trim().is_empty() && p.is_dir() {
                return Some(p);
            }
        }
    }
    None
}
