use std::env;
use std::path::{Path, PathBuf};

use crate::settings::AsrModel;

const GIGAAM_POINTER_FILE: &str = "gigaam_cache_path.txt";
const V3_DIR: &str = "sherpa-onnx-nemo-ctc-punct-giga-am-v3-russian-2025-12-16";
const V4_DIR: &str = "sherpa-onnx-nemo-transducer-punct-giga-am-v4-ru-en-2026-11-28";

#[derive(Debug, Clone)]
pub enum OnnxModelFiles {
    Ctc { model: PathBuf, tokens: PathBuf },
    Transducer {
        encoder: PathBuf,
        decoder: PathBuf,
        joiner: PathBuf,
        tokens: PathBuf,
    },
}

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

    pub fn find_onnx_model(&self, asr_model: &AsrModel) -> Option<OnnxModelFiles> {
        let exe_dir = env::current_exe()
            .ok()
            .and_then(|exe| exe.parent().map(Path::to_path_buf));

        match asr_model {
            AsrModel::V3 => {
                let mut candidates = vec![
                    self.gigaam_cache_dir.clone(),
                    self.gigaam_cache_dir.join(V3_DIR),
                ];
                if let Some(dir) = &exe_dir {
                    candidates.push(dir.join("models"));
                    candidates.push(dir.join("models").join(V3_DIR));
                }
                // Dev fallback: poc-rust/models
                candidates.push(
                    PathBuf::from(r"c:\Projects\voicetype-studio\poc-rust\models").join(V3_DIR),
                );

                for dir in candidates {
                    if let Some(files) = check_ctc_dir(&dir) {
                        return Some(files);
                    }
                }
                None
            }
            AsrModel::V4 => {
                let mut candidates = vec![self.gigaam_cache_dir.join(V4_DIR)];
                if let Some(dir) = &exe_dir {
                    candidates.push(dir.join("models").join(V4_DIR));
                }
                // Dev fallback: poc-rust/models
                candidates.push(
                    PathBuf::from(r"c:\Projects\voicetype-studio\poc-rust\models").join(V4_DIR),
                );

                for dir in candidates {
                    if let Some(files) = check_transducer_dir(&dir) {
                        return Some(files);
                    }
                }
                None
            }
        }
    }
}

fn existing_first(dir: &Path, names: &[&str]) -> Option<PathBuf> {
    names
        .iter()
        .map(|name| dir.join(name))
        .find(|path| path.is_file())
}

fn check_ctc_dir(dir: &Path) -> Option<OnnxModelFiles> {
    let tokens = dir.join("tokens.txt");
    if !tokens.is_file() {
        return None;
    }
    let model = existing_first(dir, &["model.int8.onnx", "model.onnx"])?;
    Some(OnnxModelFiles::Ctc { model, tokens })
}

fn check_transducer_dir(dir: &Path) -> Option<OnnxModelFiles> {
    let tokens = dir.join("tokens.txt");
    if !tokens.is_file() {
        return None;
    }
    let encoder = existing_first(dir, &["encoder.int8.onnx", "encoder.onnx"])?;
    let decoder = existing_first(dir, &["decoder.onnx", "decoder.int8.onnx"])?;
    let joiner = existing_first(dir, &["joiner.onnx", "joiner.int8.onnx"])?;
    Some(OnnxModelFiles::Transducer {
        encoder,
        decoder,
        joiner,
        tokens,
    })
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
