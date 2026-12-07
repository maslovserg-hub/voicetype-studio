use std::fs::{self, File};
use std::io::BufReader;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const MODEL_URL: &str = "https://github.com/k2-fsa/sherpa-onnx/releases/download/asr-models/sherpa-onnx-nemo-ctc-punct-giga-am-v3-russian-2025-12-16.tar.bz2";
const ARCHIVE_DIR: &str = "sherpa-onnx-nemo-ctc-punct-giga-am-v3-russian-2025-12-16";

/// Downloads GigaAM v3_e2e_ctc ONNX into `cache_dir` with Windows built-in
/// `curl.exe` and extracts it in-process (pure Rust bzip2 + tar), so it works
/// on machines where `tar.exe` has no bzip2 filter.
pub fn ensure_model_downloaded(cache_dir: &Path) -> Result<(PathBuf, PathBuf), String> {
    fs::create_dir_all(cache_dir).map_err(|e| format!("Не удалось создать папку {cache_dir:?}: {e}"))?;

    let sys_root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".to_string());
    let curl = PathBuf::from(&sys_root).join(r"System32\curl.exe");

    let archive = cache_dir.join("gigaam-v3-e2e-ctc.tar.bz2");
    let partial = cache_dir.join("gigaam-v3-e2e-ctc.tar.bz2.part");
    let _ = fs::remove_file(&partial);
    let _ = fs::remove_file(&archive); // stale archive from an interrupted run: rename won't overwrite on Windows
    log::info!("Downloading GigaAM v3_e2e_ctc ONNX to {:?}...", archive);

    let status = Command::new(&curl)
        .args(["-L", "-f", "--retry", "3", "--connect-timeout", "30", "-o"])
        .arg(&partial)
        .arg(MODEL_URL)
        .creation_flags(CREATE_NO_WINDOW)
        .status()
        .map_err(|e| format!("Не удалось запустить curl.exe ({curl:?}): {e}"))?;

    if !status.success() {
        let _ = fs::remove_file(&partial);
        return Err(format!(
            "Не удалось скачать модель (curl: {status}). Проверьте интернет/доступ к github.com."
        ));
    }
    fs::rename(&partial, &archive).map_err(|e| format!("Не удалось сохранить архив: {e}"))?;

    log::info!("Extracting {:?}...", archive);
    let result = extract_tar_bz2(&archive, cache_dir);
    let _ = fs::remove_file(&archive);
    result?;

    let model_dir = cache_dir.join(ARCHIVE_DIR);
    let model = model_dir.join("model.int8.onnx");
    let tokens = model_dir.join("tokens.txt");
    if model.is_file() && tokens.is_file() {
        log::info!("GigaAM v3_e2e_ctc ONNX ready at {:?}", model_dir);
        Ok((model, tokens))
    } else {
        Err(format!(
            "В архиве нет model.int8.onnx или tokens.txt ({model_dir:?})"
        ))
    }
}

fn extract_tar_bz2(archive: &Path, dest: &Path) -> Result<(), String> {
    let file = File::open(archive).map_err(|e| format!("Не удалось открыть архив: {e}"))?;
    let decoder = bzip2_rs::DecoderReader::new(BufReader::new(file));
    tar::Archive::new(decoder)
        .unpack(dest)
        .map_err(|e| format!("Ошибка распаковки модели: {e}"))
}
