use std::fs;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

fn find_yt_dlp() -> PathBuf {
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let local = dir.join("yt-dlp.exe");
            if local.is_file() {
                return local;
            }
        }
    }
    PathBuf::from("yt-dlp")
}

/// Downloads audio from a URL (YouTube, VK, Rutube, direct media, etc.) via `yt-dlp`
/// into `temp_dir` and returns `(downloaded_path, title)`.
pub fn download_audio_for_transcribe(
    url: &str,
    temp_dir: &Path,
) -> Result<(PathBuf, String), String> {
    let url = url.trim();
    if url.is_empty() {
        return Err("Введите ссылку".to_string());
    }
    fs::create_dir_all(temp_dir).map_err(|e| format!("create temp_dir failed: {e}"))?;

    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let out_tmpl = temp_dir.join(format!("vt_url_{stamp}.%(ext)s"));

    let ytdlp = find_yt_dlp();
    log::info!("Downloading audio via {:?}: {}", ytdlp, url);

    let output = Command::new(&ytdlp)
        .args([
            "-f",
            "bestaudio/best",
            "--no-playlist",
            "--print",
            "after_move:filepath",
            "--print",
            "title",
            "-o",
        ])
        .arg(&out_tmpl)
        .arg(url)
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map_err(|e| {
            format!(
                "Не удалось запустить yt-dlp ({}). Убедитесь, что yt-dlp установлен: {e}",
                ytdlp.display()
            )
        })?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let tail: String = stderr.chars().rev().take(300).collect::<String>().chars().rev().collect();
        return Err(format!("yt-dlp завершился с ошибкой: {tail}"));
    }

    let stdout = String::from_utf8_lossy(&output.stdout);
    let lines: Vec<&str> = stdout.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
    if lines.is_empty() {
        return Err("yt-dlp не вернул путь к скачанному файлу".to_string());
    }
    let path_str = lines.last().unwrap();
    let title = if lines.len() >= 2 {
        lines[0].to_string()
    } else {
        url.to_string()
    };
    let path = PathBuf::from(path_str);
    if !path.is_file() {
        return Err(format!("Скачанный файл не найден: {}", path.display()));
    }
    Ok((path, title))
}
