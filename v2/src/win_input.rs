use std::mem::size_of;
use std::ptr::copy_nonoverlapping;
use std::thread;
use std::time::Duration;
use windows::Win32::Foundation::{HANDLE, HGLOBAL, HWND};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, EnumClipboardFormats, GetClipboardData, OpenClipboard,
    SetClipboardData,
};
use windows::Win32::System::Memory::{
    GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock, GMEM_MOVEABLE,
};
use windows::Win32::System::Ole::{
    CF_BITMAP, CF_DSPBITMAP, CF_DSPENHMETAFILE, CF_DSPMETAFILEPICT, CF_ENHMETAFILE,
    CF_METAFILEPICT, CF_OWNERDISPLAY, CF_PALETTE, CF_UNICODETEXT,
};
use windows::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP, VIRTUAL_KEY,
    VK_CONTROL, VK_SPACE, VK_V,
};
use windows::Win32::UI::WindowsAndMessaging::{
    BringWindowToTop, GetForegroundWindow, GetWindowThreadProcessId, SetForegroundWindow,
};

pub fn get_foreground_hwnd() -> isize {
    unsafe { GetForegroundWindow().0 as isize }
}

fn force_foreground(target: HWND) {
    unsafe {
        let cur = GetCurrentThreadId();
        let fg = GetForegroundWindow();
        let fg_t = GetWindowThreadProcessId(fg, None);
        if fg_t != 0 && fg_t != cur {
            let _ = AttachThreadInput(cur, fg_t, true);
            let _ = SetForegroundWindow(target);
            let _ = BringWindowToTop(target);
            let _ = AttachThreadInput(cur, fg_t, false);
        } else {
            let _ = SetForegroundWindow(target);
        }
    }
}

/// Formats whose clipboard handle is a GDI object rather than an HGLOBAL memory block.
/// Windows automatically synthesizes CF_BITMAP from CF_DIB / CF_DIBV5 when restored.
fn is_gdi_clipboard_format(fmt: u32) -> bool {
    let f = fmt as u16;
    f == CF_BITMAP.0
        || f == CF_PALETTE.0
        || f == CF_METAFILEPICT.0
        || f == CF_ENHMETAFILE.0
        || f == CF_OWNERDISPLAY.0
        || f == CF_DSPBITMAP.0
        || f == CF_DSPMETAFILEPICT.0
        || f == CF_DSPENHMETAFILE.0
}

fn open_clipboard_retry() -> bool {
    for _ in 0..5 {
        if unsafe { OpenClipboard(None).is_ok() } {
            return true;
        }
        thread::sleep(Duration::from_millis(10));
    }
    false
}

/// Saves all HGLOBAL clipboard formats (text, images CF_DIB/PNG, HTML, files CF_HDROP, etc.).
fn save_clipboard_all() -> Vec<(u32, Vec<u8>)> {
    let mut saved = Vec::new();
    if !open_clipboard_retry() {
        return saved;
    }
    unsafe {
        let mut fmt = EnumClipboardFormats(0);
        while fmt != 0 {
            if !is_gdi_clipboard_format(fmt) {
                if let Ok(handle) = GetClipboardData(fmt) {
                    let hglob = HGLOBAL(handle.0);
                    let sz = GlobalSize(hglob);
                    if sz > 0 && sz <= 64 * 1024 * 1024 {
                        let ptr = GlobalLock(hglob) as *const u8;
                        if !ptr.is_null() {
                            let bytes = std::slice::from_raw_parts(ptr, sz).to_vec();
                            let _ = GlobalUnlock(hglob);
                            saved.push((fmt, bytes));
                        }
                    }
                }
            }
            fmt = EnumClipboardFormats(fmt);
        }
        let _ = CloseClipboard();
    }
    saved
}

fn restore_clipboard_all(saved: &[(u32, Vec<u8>)]) {
    if saved.is_empty() || !open_clipboard_retry() {
        return;
    }
    unsafe {
        let _ = EmptyClipboard();
        for (fmt, bytes) in saved {
            if let Ok(hmem) = GlobalAlloc(GMEM_MOVEABLE, bytes.len()) {
                let dst = GlobalLock(hmem) as *mut u8;
                if !dst.is_null() {
                    copy_nonoverlapping(bytes.as_ptr(), dst, bytes.len());
                    let _ = GlobalUnlock(hmem);
                    let _ = SetClipboardData(*fmt, HANDLE(hmem.0));
                }
            }
        }
        let _ = CloseClipboard();
    }
}

fn write_clipboard_utf16(utf16_nul: &[u16]) -> bool {
    if !open_clipboard_retry() {
        return false;
    }
    unsafe {
        let _ = EmptyClipboard();
        let bytes = utf16_nul.len() * size_of::<u16>();
        let ok = if let Ok(hmem) = GlobalAlloc(GMEM_MOVEABLE, bytes) {
            let dst = GlobalLock(hmem) as *mut u16;
            if !dst.is_null() {
                copy_nonoverlapping(utf16_nul.as_ptr(), dst, utf16_nul.len());
                let _ = GlobalUnlock(hmem);
                SetClipboardData(CF_UNICODETEXT.0 as u32, HANDLE(hmem.0)).is_ok()
            } else {
                false
            }
        } else {
            false
        };
        let _ = CloseClipboard();
        ok
    }
}

fn send_ctrl_v() {
    let inputs = [
        INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: VK_CONTROL,
                    wScan: 0,
                    dwFlags: Default::default(),
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        },
        INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: VK_V,
                    wScan: 0,
                    dwFlags: Default::default(),
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        },
        INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: VK_V,
                    wScan: 0,
                    dwFlags: KEYEVENTF_KEYUP,
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        },
        INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: VK_CONTROL,
                    wScan: 0,
                    dwFlags: KEYEVENTF_KEYUP,
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        },
    ];
    let _ = VIRTUAL_KEY(0); // keep import clean
    unsafe {
        SendInput(&inputs, size_of::<INPUT>() as i32);
    }
}

fn send_space() {
    let inputs = [
        INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: VK_SPACE,
                    wScan: 0,
                    dwFlags: Default::default(),
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        },
        INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: VK_SPACE,
                    wScan: 0,
                    dwFlags: KEYEVENTF_KEYUP,
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        },
    ];
    unsafe {
        SendInput(&inputs, size_of::<INPUT>() as i32);
    }
}

/// Splits text into word chunks, keeping trailing whitespace with each word.
fn split_word_chunks(text: &str) -> Vec<String> {
    let mut starts = Vec::new();
    let mut at_word_start = true;
    for (idx, ch) in text.char_indices() {
        if !ch.is_whitespace() && at_word_start {
            starts.push(idx);
        }
        at_word_start = ch.is_whitespace();
    }

    if starts.is_empty() {
        return if text.is_empty() {
            Vec::new()
        } else {
            vec![text.to_string()]
        };
    }

    starts
        .iter()
        .enumerate()
        .map(|(i, &start)| {
            let begin = if i == 0 { 0 } else { start };
            let end = starts.get(i + 1).copied().unwrap_or(text.len());
            text[begin..end].to_string()
        })
        .collect()
}

/// Inserts text via Clipboard + Ctrl+V (100% immune to Punto Switcher).
/// - `delay_ms: Some(ms)` → smooth word-by-word typing
/// - `delay_ms: None` → instant single-shot paste
/// Preserves and restores ALL clipboard formats (images, files, HTML, text).
pub fn type_text(text: &str, target_hwnd: isize, delay_ms: Option<u64>) {
    if text.is_empty() {
        return;
    }
    let fg = unsafe { GetForegroundWindow() };
    let target = if target_hwnd != 0 {
        HWND(target_hwnd as *mut _)
    } else {
        fg
    };
    if target.0.is_null() {
        return;
    }
    if fg != target {
        force_foreground(target);
        thread::sleep(Duration::from_millis(60));
    }

    let prev_clip = save_clipboard_all();
    let full = format!("{text} ");

    match delay_ms {
        None => {
            let mut utf16: Vec<u16> = full.encode_utf16().collect();
            utf16.push(0);
            if write_clipboard_utf16(&utf16) {
                send_ctrl_v();
            }
        }
        Some(ms) => {
            let word_delay = (ms.saturating_mul(5)).max(75);
            for (idx, chunk) in split_word_chunks(&full).iter().enumerate() {
                if idx > 0 {
                    thread::sleep(Duration::from_millis(word_delay));
                }
                if unsafe { GetForegroundWindow() } != target {
                    log::info!("Focus changed during typing, stopping.");
                    break;
                }
                let trimmed = chunk.trim_end_matches(' ');
                let trailing_spaces = chunk.len() - trimmed.len();
                if !trimmed.is_empty() {
                    let mut utf16: Vec<u16> = trimmed.encode_utf16().collect();
                    utf16.push(0);
                    if !write_clipboard_utf16(&utf16) {
                        log::warn!("Failed to write clipboard for word paste");
                        break;
                    }
                    send_ctrl_v();
                }
                if trailing_spaces > 0 {
                    if !trimmed.is_empty() {
                        // Let the target app finish pasting the word before the space arrives.
                        thread::sleep(Duration::from_millis(12));
                    }
                    for _ in 0..trailing_spaces {
                        send_space();
                    }
                }
            }
        }
    }

    // Give the target app time to read the last paste before restoring previous clipboard
    if !prev_clip.is_empty() {
        thread::sleep(Duration::from_millis(90));
        restore_clipboard_all(&prev_clip);
    }
}

#[cfg(test)]
mod tests {
    use super::split_word_chunks;

    #[test]
    fn splits_text_into_word_chunks_with_trailing_whitespace() {
        assert_eq!(
            split_word_chunks("Да давай другую "),
            vec!["Да ", "давай ", "другую "]
        );
        assert_eq!(split_word_chunks("Привет "), vec!["Привет "]);
        assert_eq!(split_word_chunks("a  b "), vec!["a  ", "b "]);
        assert!(split_word_chunks("").is_empty());
    }
}
