use std::fs;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const YT_DLP_URL: &str =
    "https://github.com/yt-dlp/yt-dlp/releases/latest/download/yt-dlp.exe";

fn ensure_yt_dlp(data_dir: &Path) -> Result<PathBuf, String> {
    // 1. Next to our .exe
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let local = dir.join("yt-dlp.exe");
            if local.is_file() {
                return Ok(local);
            }
        }
    }
    // 2. Cached in <data_dir>\bin\yt-dlp.exe
    let bin_dir = data_dir.join("bin");
    let cached = bin_dir.join("yt-dlp.exe");
    if cached.is_file() {
        return Ok(cached);
    }
    // 3. System PATH
    let in_path = Command::new("yt-dlp")
        .arg("--version")
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false);
    if in_path {
        return Ok(PathBuf::from("yt-dlp"));
    }

    // 4. Auto-download official yt-dlp.exe into <data_dir>\bin\
    fs::create_dir_all(&bin_dir).map_err(|e| format!("create bin_dir failed: {e}"))?;
    let sys_root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".to_string());
    let curl = PathBuf::from(&sys_root).join(r"System32\curl.exe");
    let tmp = bin_dir.join("yt-dlp.exe.part");
    let _ = fs::remove_file(&tmp);

    log::info!("Auto-downloading yt-dlp.exe to {:?}...", cached);
    let status = Command::new(&curl)
        .args(["-L", "-f", "--retry", "3", "-o"])
        .arg(&tmp)
        .arg(YT_DLP_URL)
        .creation_flags(CREATE_NO_WINDOW)
        .status()
        .map_err(|e| format!("Не удалось запустить curl.exe для загрузки yt-dlp: {e}"))?;

    if !status.success() {
        let _ = fs::remove_file(&tmp);
        return Err(format!("Не удалось скачать yt-dlp.exe (curl {status})"));
    }
    fs::rename(&tmp, &cached).map_err(|e| format!("rename yt-dlp.exe failed: {e}"))?;
    log::info!("yt-dlp.exe downloaded successfully");
    Ok(cached)
}

/// Downloads audio from a URL (YouTube, VK, Rutube, direct media, etc.) via `yt-dlp`
/// into `temp_dir` and returns `(downloaded_path, title)`.
pub fn download_audio_for_transcribe(
    url: &str,
    data_dir: &Path,
    temp_dir: &Path,
) -> Result<(PathBuf, String), String> {
    let url = url.trim();
    if url.is_empty() {
        return Err("Введите ссылку".to_string());
    }
    fs::create_dir_all(temp_dir).map_err(|e| format!("create temp_dir failed: {e}"))?;

    let ytdlp = ensure_yt_dlp(data_dir)?;

    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let out_tmpl = temp_dir.join(format!("vt_url_{stamp}.%(ext)s"));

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
        .map_err(|e| format!("Не удалось запустить yt-dlp: {e}"))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let tail: String = stderr
            .chars()
            .rev()
            .take(300)
            .collect::<String>()
            .chars()
            .rev()
            .collect();
        return Err(format!("yt-dlp ошибка: {tail}"));
    }

    let stdout = String::from_utf8_lossy(&output.stdout);
    let lines: Vec<&str> = stdout
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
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

/// Downloads a video/audio file from `url` directly into `target_dir` (user's Downloads folder).
pub fn download_media_to_dir(
    url: &str,
    data_dir: &Path,
    target_dir: &Path,
) -> Result<(PathBuf, String), String> {
    let url = url.trim();
    if url.is_empty() {
        return Err("Введите ссылку".to_string());
    }
    fs::create_dir_all(target_dir).map_err(|e| format!("create target_dir failed: {e}"))?;

    let ytdlp = ensure_yt_dlp(data_dir)?;
    let out_tmpl = target_dir.join("%(title).120B.%(ext)s");

    log::info!("Downloading media to {:?}: {}", target_dir, url);

    let output = Command::new(&ytdlp)
        .args([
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
        .map_err(|e| format!("Не удалось запустить yt-dlp: {e}"))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let tail: String = stderr
            .chars()
            .rev()
            .take(300)
            .collect::<String>()
            .chars()
            .rev()
            .collect();
        return Err(format!("Ошибка скачивания: {tail}"));
    }

    let stdout = String::from_utf8_lossy(&output.stdout);
    let lines: Vec<&str> = stdout
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    if lines.is_empty() {
        return Err("yt-dlp не вернул путь к скачанному файлу".to_string());
    }
    let path = PathBuf::from(lines.last().unwrap());
    let title = if lines.len() >= 2 {
        lines[0].to_string()
    } else {
        path.file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| url.to_string())
    };
    Ok((path, title))
}
