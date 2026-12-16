use std::fs::{self, File};
use std::io::BufReader;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::thread;
use std::time::Duration;

use crate::config::OnnxModelFiles;
use crate::settings::AsrModel;

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const MODEL_URL: &str = "https://github.com/k2-fsa/sherpa-onnx/releases/download/asr-models/sherpa-onnx-nemo-ctc-punct-giga-am-v3-russian-2025-12-16.tar.bz2";
const ARCHIVE_DIR: &str = "sherpa-onnx-nemo-ctc-punct-giga-am-v3-russian-2025-12-16";
const MODEL_URL_V4: &str = "https://github.com/k2-fsa/sherpa-onnx/releases/download/asr-models/sherpa-onnx-nemo-transducer-punct-giga-am-v4-ru-en-2026-11-28.tar.bz2";
const ARCHIVE_DIR_V4: &str = "sherpa-onnx-nemo-transducer-punct-giga-am-v4-ru-en-2026-11-28";
const MODEL_SHA256_V3: &str = "20e41e160efa6f2460a7ef6554cdbbb9e8fffb2b92e6bc708e9406bd8b9256ea";
const MODEL_SHA256_V4: &str = "e4221f872c942dd8b552df3c855eb7a7a01ab11893a0aceae7578bef2b5b2b23";

/// Downloads GigaAM ONNX into `cache_dir` with Windows built-in `curl.exe` and
/// extracts it in-process (pure Rust bzip2 + tar), so it works on machines
/// where `tar.exe` has no bzip2 filter.
pub fn ensure_model_downloaded(
    cache_dir: &Path,
    asr_model: &AsrModel,
) -> Result<OnnxModelFiles, String> {
    fs::create_dir_all(cache_dir).map_err(|e| format!("Не удалось создать папку {cache_dir:?}: {e}"))?;

    let sys_root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".to_string());
    let curl = PathBuf::from(&sys_root).join(r"System32\curl.exe");
    let certutil = PathBuf::from(&sys_root).join(r"System32\certutil.exe");

    let (url, archive_name, archive_dir, label, expected_sha256, expected_bytes, subtitle) =
        match asr_model {
            AsrModel::V3 => (
                MODEL_URL,
                "gigaam-v3-e2e-ctc.tar.bz2",
                ARCHIVE_DIR,
                "GigaAM v3_e2e_ctc",
                MODEL_SHA256_V3,
                148_000_000u64,
                "GigaAM v3 (RU) · ~140 МБ",
            ),
            AsrModel::V4 => (
                MODEL_URL_V4,
                "gigaam-v4-rnnt.tar.bz2",
                ARCHIVE_DIR_V4,
                "GigaAM v4 ru-en transducer",
                MODEL_SHA256_V4,
                175_000_000u64,
                "GigaAM v4 (RU + EN) · ~167 МБ",
            ),
        };

    let archive = cache_dir.join(archive_name);
    let partial = cache_dir.join(format!("{archive_name}.part"));
    let _ = fs::remove_file(&archive); // stale archive from an interrupted run: rename won't overwrite on Windows
    log::info!("Downloading {label} ONNX to {:?}...", archive);

    let splash = crate::dl_splash::DownloadSplash::spawn(subtitle);
    splash.set_progress(2, "Подключение к серверу…");

    let mut child = Command::new(&curl)
        .args(["-L", "-f", "-C", "-", "--retry", "3", "--connect-timeout", "30", "-o"])
        .arg(&partial)
        .arg(url)
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .map_err(|e| format!("Не удалось запустить curl.exe ({curl:?}): {e}"))?;

    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {
                let downloaded = fs::metadata(&partial).map(|m| m.len()).unwrap_or(0);
                let pct =
                    ((downloaded as f64 / expected_bytes as f64) * 90.0).min(90.0) as u8;
                let dl_mb = downloaded as f64 / (1024.0 * 1024.0);
                let tot_mb = expected_bytes as f64 / (1024.0 * 1024.0);
                splash.set_progress(
                    pct,
                    &format!(
                        "Скачивание модели… {}% ({:.0} / {:.0} МБ)",
                        ((downloaded as f64 / expected_bytes as f64) * 100.0).min(99.0) as u8,
                        dl_mb,
                        tot_mb
                    ),
                );
                thread::sleep(Duration::from_millis(150));
            }
            Err(e) => return Err(format!("Ошибка ожидания curl.exe: {e}")),
        }
    };

    if !status.success() {
        return Err(format!(
            "Не удалось скачать модель (curl: {status}). Проверьте интернет/доступ к github.com."
        ));
    }
    splash.set_progress(92, "Проверка целостности (SHA-256)…");
    let output = Command::new(&certutil)
        .args(["-hashfile"])
        .arg(&partial)
        .arg("SHA256")
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map_err(|e| format!("Не удалось запустить certutil.exe ({certutil:?}): {e}"))?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    let actual_sha256 = stdout
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .nth(1)
        .unwrap_or("")
        .replace(' ', "")
        .to_lowercase();
    if !output.status.success() || actual_sha256 != expected_sha256 {
        let _ = fs::remove_file(&partial);
        return Err(format!(
            "SHA-256 архива модели не совпадает: ожидалось {expected_sha256}, получено {actual_sha256:?}"
        ));
    }

    if let Err(e) = fs::rename(&partial, &archive) {
        let _ = fs::remove_file(&partial);
        return Err(format!("Не удалось сохранить архив: {e}"));
    }

    splash.set_progress(96, "Распаковка модели…");
    log::info!("Extracting {:?}...", archive);
    let result = extract_tar_bz2(&archive, cache_dir);
    let _ = fs::remove_file(&archive);
    result?;

    let model_dir = cache_dir.join(archive_dir);
    let tokens = model_dir.join("tokens.txt");
    match asr_model {
        AsrModel::V3 => {
            let model = model_dir.join("model.int8.onnx");
            if model.is_file() && tokens.is_file() {
                log::info!("{label} ONNX ready at {:?}", model_dir);
                splash.set_progress(100, "Готово! Запуск VoiceType Studio…");
                Ok(OnnxModelFiles::Ctc { model, tokens })
            } else {
                Err(format!(
                    "В архиве нет model.int8.onnx или tokens.txt ({model_dir:?})"
                ))
            }
        }
        AsrModel::V4 => {
            if !tokens.is_file() {
                return Err(format!("В архиве нет tokens.txt ({model_dir:?})"));
            }
            let encoder = first_existing(&model_dir, &["encoder.int8.onnx", "encoder.onnx"])
                .ok_or_else(|| {
                    format!("В архиве нет encoder.int8.onnx или encoder.onnx ({model_dir:?})")
                })?;
            let decoder = first_existing(&model_dir, &["decoder.onnx", "decoder.int8.onnx"])
                .ok_or_else(|| {
                    format!("В архиве нет decoder.onnx или decoder.int8.onnx ({model_dir:?})")
                })?;
            let joiner = first_existing(&model_dir, &["joiner.onnx", "joiner.int8.onnx"])
                .ok_or_else(|| {
                    format!("В архиве нет joiner.onnx или joiner.int8.onnx ({model_dir:?})")
                })?;
            log::info!("{label} ONNX ready at {:?}", model_dir);
            splash.set_progress(100, "Готово! Запуск VoiceType Studio…");
            Ok(OnnxModelFiles::Transducer {
                encoder,
                decoder,
                joiner,
                tokens,
            })
        }
    }
}

fn first_existing(dir: &Path, names: &[&str]) -> Option<PathBuf> {
    names
        .iter()
        .map(|name| dir.join(name))
        .find(|path| path.is_file())
}

fn extract_tar_bz2(archive: &Path, dest: &Path) -> Result<(), String> {
    let file = File::open(archive).map_err(|e| format!("Не удалось открыть архив: {e}"))?;
    let decoder = bzip2_rs::DecoderReader::new(BufReader::new(file));
    tar::Archive::new(decoder)
        .unpack(dest)
        .map_err(|e| format!("Ошибка распаковки модели: {e}"))
}
