use std::mem::size_of;
use std::ptr::copy_nonoverlapping;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::thread;
use std::time::Duration;
use windows::core::{w, BSTR, GUID, HRESULT, PCWSTR, PWSTR, VARIANT};
use windows::Win32::Foundation::{CloseHandle, HANDLE, HGLOBAL, HWND};
use windows::Win32::System::Com::{
    CLSIDFromProgID, CoInitializeEx, CoUninitialize, IDispatch, COINIT_APARTMENTTHREADED,
    DISPATCH_METHOD, DISPATCH_PROPERTYGET, DISPPARAMS,
};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, EnumClipboardFormats, GetClipboardData,
    GetClipboardSequenceNumber, OpenClipboard, RegisterClipboardFormatW, SetClipboardData,
};
use windows::Win32::System::Memory::{
    GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock, GMEM_MOVEABLE,
};
use windows::Win32::System::Ole::{
    CF_BITMAP, CF_DSPBITMAP, CF_DSPENHMETAFILE, CF_DSPMETAFILEPICT, CF_ENHMETAFILE,
    CF_METAFILEPICT, CF_OWNERDISPLAY, CF_PALETTE, CF_UNICODETEXT,
};
use windows::Win32::System::Threading::{
    AttachThreadInput, GetCurrentThreadId, OpenProcess, QueryFullProcessImageNameW,
    PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::System::Variant::VariantClear;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP, KEYEVENTF_UNICODE, VIRTUAL_KEY,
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
        set_clipboard_no_history_flags();
        let _ = CloseClipboard();
    }
}

/// Tells Windows Clipboard History (Win+V) and Cloud Clipboard not to record this payload.
unsafe fn set_clipboard_no_history_flags() {
    let zero_dword = 0u32.to_ne_bytes();
    let formats = [
        (w!("ExcludeClipboardContentFromMonitorProcessing"), &zero_dword[..]),
        (w!("CanIncludeInClipboardHistory"), &zero_dword[..]),
        (w!("CanUploadToCloudClipboard"), &zero_dword[..]),
    ];
    for (name, payload) in formats {
        let fmt = RegisterClipboardFormatW(name);
        if fmt == 0 {
            continue;
        }
        if let Ok(hmem) = GlobalAlloc(GMEM_MOVEABLE, payload.len()) {
            let dst = GlobalLock(hmem) as *mut u8;
            if !dst.is_null() {
                copy_nonoverlapping(payload.as_ptr(), dst, payload.len());
                let _ = GlobalUnlock(hmem);
                let _ = SetClipboardData(fmt, HANDLE(hmem.0));
            }
        }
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
        if ok {
            set_clipboard_no_history_flags();
        }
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

/// Original clipboard (saved before the first paste of a dictation burst).
static ORIGINAL_CLIP: Mutex<Option<Vec<(u32, Vec<u8>)>>> = Mutex::new(None);
/// Bumped on every dictation paste; a delayed restore only runs if nothing newer happened.
static CLIP_GEN: AtomicU64 = AtomicU64::new(0);
/// Clipboard sequence number right after our last write (to detect user copies).
static LAST_OWN_SEQ: AtomicU64 = AtomicU64::new(0);

/// Word/Office read the clipboard lazily and can take hundreds of ms (especially for
/// large clipboards). Restoring too early makes them paste the OLD clipboard content.
const RESTORE_DELAY_MS: u64 = 1500;

fn begin_clipboard_session() {
    CLIP_GEN.fetch_add(1, Ordering::SeqCst);
    let mut orig = ORIGINAL_CLIP.lock().unwrap_or_else(|e| e.into_inner());
    if orig.is_none() {
        let saved = save_clipboard_all();
        *orig = Some(saved);
    }
}

fn schedule_clipboard_restore() {
    LAST_OWN_SEQ.store(unsafe { GetClipboardSequenceNumber() } as u64, Ordering::SeqCst);
    let my_gen = CLIP_GEN.load(Ordering::SeqCst);
    thread::spawn(move || {
        thread::sleep(Duration::from_millis(RESTORE_DELAY_MS));
        if CLIP_GEN.load(Ordering::SeqCst) != my_gen {
            return; // a newer paste is in progress; it will restore later
        }
        let mut orig = ORIGINAL_CLIP.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(saved) = orig.take() {
            let now = unsafe { GetClipboardSequenceNumber() } as u64;
            // If the user copied something meanwhile, don't overwrite it.
            if now == LAST_OWN_SEQ.load(Ordering::SeqCst) {
                restore_clipboard_all(&saved);
            }
        }
    });
}
fn process_exe_name(hwnd: HWND) -> Option<String> {
    unsafe {
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid == 0 {
            return None;
        }
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = [0u16; 520];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len)
            .is_ok();
        let _ = CloseHandle(h);
        if !ok {
            return None;
        }
        let path = String::from_utf16_lossy(&buf[..len as usize]).to_lowercase();
        path.rsplit('\\').next().map(|s| s.to_string())
    }
}

fn is_word_window(hwnd: HWND) -> bool {
    process_exe_name(hwnd).as_deref() == Some("winword.exe")
}

/// Office apps (Outlook, OneNote, PowerPoint, Excel) have an Office Clipboard task pane that
/// records EVERY clipboard change, so clipboard-based insertion must not be used there.
fn is_office_window(hwnd: HWND) -> bool {
    matches!(
        process_exe_name(hwnd).as_deref(),
        Some("outlook.exe" | "onenote.exe" | "powerpnt.exe" | "excel.exe")
    )
}

unsafe fn word_com_typetext_chunk(selection: &IDispatch, dispid_typetext: i32, chunk: &str) -> bool {
    let mut arg = VARIANT::from(BSTR::from(chunk));
    let mut dp = DISPPARAMS {
        rgvarg: &mut arg,
        rgdispidNamedArgs: std::ptr::null_mut(),
        cArgs: 1,
        cNamedArgs: 0,
    };
    let res = selection.Invoke(
        dispid_typetext,
        &GUID::zeroed(),
        0,
        DISPATCH_METHOD,
        &mut dp,
        None,
        None,
        None,
    );
    let _ = VariantClear(&mut arg);
    res.is_ok()
}

/// Inserts text directly into Microsoft Word via COM Automation (`Word.Application` ->
/// `Selection.TypeText`), bypassing both the clipboard and keyboard events (100% immune
/// to Office Clipboard and Punto Switcher).
fn try_word_com_type_text(text: &str, target: HWND, delay_ms: Option<u64>) -> bool {
    use windows::core::Interface;
    unsafe {
        let co_hr = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let need_uninit = co_hr.is_ok();

        let ok = (|| -> bool {
            let Ok(clsid) = CLSIDFromProgID(w!("Word.Application")) else {
                return false;
            };
            #[link(name = "oleaut32")]
            extern "system" {
                fn GetActiveObject(rclsid: *const GUID, pvreserved: *mut std::ffi::c_void, ppunk: *mut Option<windows::core::IUnknown>) -> HRESULT;
            }
            let mut unk: Option<windows::core::IUnknown> = None;
            if GetActiveObject(&clsid, std::ptr::null_mut(), &mut unk).is_err() {
                return false;
            }
            let Some(unk) = unk else {
                return false;
            };
            let Ok(app) = unk.cast::<IDispatch>() else {
                return false;
            };

            let mut dispid_sel = 0i32;
            let sel_name: PCWSTR = w!("Selection");
            if app
                .GetIDsOfNames(&GUID::zeroed(), &sel_name, 1, 0, &mut dispid_sel)
                .is_err()
            {
                return false;
            }

            let mut dp_empty = DISPPARAMS::default();
            let mut sel_var = VARIANT::default();
            if app
                .Invoke(
                    dispid_sel,
                    &GUID::zeroed(),
                    0,
                    DISPATCH_PROPERTYGET,
                    &mut dp_empty,
                    Some(&mut sel_var),
                    None,
                    None,
                )
                .is_err()
            {
                return false;
            }

            let Ok(selection) = IDispatch::try_from(&sel_var) else {
                let _ = VariantClear(&mut sel_var);
                return false;
            };

            let mut dispid_tt = 0i32;
            let tt_name: PCWSTR = w!("TypeText");
            if selection
                .GetIDsOfNames(&GUID::zeroed(), &tt_name, 1, 0, &mut dispid_tt)
                .is_err()
            {
                let _ = VariantClear(&mut sel_var);
                return false;
            }

            let full = format!("{text} ");
            let success = match delay_ms {
                None => word_com_typetext_chunk(&selection, dispid_tt, &full),
                Some(ms) => {
                    let word_delay = (ms.saturating_mul(5)).max(75);
                    let mut all_ok = true;
                    for (idx, chunk) in split_word_chunks(&full).iter().enumerate() {
                        if idx > 0 {
                            thread::sleep(Duration::from_millis(word_delay));
                        }
                        if GetForegroundWindow() != target {
                            log::info!("Focus changed during Word COM typing, stopping.");
                            break;
                        }
                        if !word_com_typetext_chunk(&selection, dispid_tt, chunk) {
                            all_ok = false;
                            break;
                        }
                    }
                    all_ok
                }
            };

            let _ = VariantClear(&mut sel_var);
            success
        })();

        if need_uninit {
            CoUninitialize();
        }
        if !ok {
            log::warn!("Word COM TypeText unavailable, falling back to Unicode SendInput");
        }
        ok
    }
}
/// Types text as Unicode keyboard events (no clipboard involved).
fn send_unicode_units(text: &str) {
    let mut inputs: Vec<INPUT> = Vec::new();
    for unit in text.encode_utf16() {
        for flags in [KEYEVENTF_UNICODE, KEYEVENTF_UNICODE | KEYEVENTF_KEYUP] {
            inputs.push(INPUT {
                r#type: INPUT_KEYBOARD,
                Anonymous: INPUT_0 {
                    ki: KEYBDINPUT {
                        wVk: VIRTUAL_KEY(0),
                        wScan: unit,
                        dwFlags: flags,
                        time: 0,
                        dwExtraInfo: 0,
                    },
                },
            });
        }
    }
    if !inputs.is_empty() {
        unsafe {
            SendInput(&inputs, size_of::<INPUT>() as i32);
        }
    }
}

fn type_text_unicode(text: &str, target: HWND, delay_ms: Option<u64>) {
    let full = format!("{text} ");
    match delay_ms {
        None => send_unicode_units(&full),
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
                send_unicode_units(chunk);
            }
        }
    }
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

    if is_word_window(target) {
        if !try_word_com_type_text(text, target, delay_ms) {
            type_text_unicode(text, target, delay_ms);
        }
        return;
    }
    if is_office_window(target) {
        type_text_unicode(text, target, delay_ms);
        return;
    }
    begin_clipboard_session();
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

    schedule_clipboard_restore();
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
