use std::sync::atomic::{AtomicIsize, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use windows::core::w;
use windows::Win32::Foundation::{BOOL, COLORREF, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, CreateFontW, CreatePen,
    CreateRoundRectRgn, CreateSolidBrush, DeleteDC, DeleteObject, DrawTextW, EndPaint, FillRect,
    FrameRgn, InvalidateRect, RoundRect, SelectObject, SetBkMode, SetTextColor, SetWindowRgn,
    CLEARTYPE_QUALITY, DRAW_TEXT_FORMAT, DT_END_ELLIPSIS, DT_LEFT, DT_SINGLELINE, DT_VCENTER, HDC,
    PS_NULL, SRCCOPY, TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::ReleaseCapture;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetMessageW, GetSystemMetrics,
    PostMessageW, PostQuitMessage, RegisterClassW, TranslateMessage,
    MSG, SM_CXSCREEN, SM_CYSCREEN, WM_CLOSE, WM_DESTROY, WM_ERASEBKGND, WM_LBUTTONDOWN,
    WM_NCLBUTTONDOWN, WM_PAINT, WNDCLASSW, WS_EX_TOPMOST, WS_POPUP, WS_VISIBLE,
};

const W: i32 = 460;
const H: i32 = 216;
const HTCAPTION: usize = 2;

const COLOR_BG: COLORREF = COLORREF(0x001F1512); // #12151f
const COLOR_BORDER: COLORREF = COLORREF(0x00443028); // #283044
const COLOR_TITLE: COLORREF = COLORREF(0x00F9F5F1); // #f1f5f9
const COLOR_SUBTITLE: COLORREF = COLORREF(0x00B8A394); // #94a3b8
const COLOR_TRACK: COLORREF = COLORREF(0x0033241E); // #1e2433
const COLOR_ACCENT: COLORREF = COLORREF(0x00006BFF); // #ff6b00
const COLOR_STATUS: COLORREF = COLORREF(0x00F0E8E2); // #e2e8f0
const COLOR_FOOTER: COLORREF = COLORREF(0x008B7464); // #64748b

static SPLASH_STATE: Mutex<Option<Arc<Mutex<(u8, String)>>>> = Mutex::new(None);
static SPLASH_SUBTITLE: Mutex<String> = Mutex::new(String::new());

pub struct DownloadSplash {
    hwnd: Arc<AtomicIsize>,
    state: Arc<Mutex<(u8, String)>>,
    thread: Mutex<Option<JoinHandle<()>>>,
}

impl DownloadSplash {
    pub fn spawn(model_subtitle: &str) -> Self {
        let state = Arc::new(Mutex::new((0u8, String::new())));
        if let Ok(mut slot) = SPLASH_STATE.lock() {
            *slot = Some(state.clone());
        }
        if let Ok(mut slot) = SPLASH_SUBTITLE.lock() {
            *slot = model_subtitle.to_string();
        }

        let (tx, rx) = mpsc::channel::<isize>();
        let handle = thread::Builder::new()
            .name("dl-splash".into())
            .spawn(move || unsafe {
                let hinst = GetModuleHandleW(None).unwrap();
                let class_name = w!("VoiceTypeDownloadSplashV2");
                let wc = WNDCLASSW {
                    lpfnWndProc: Some(wnd_proc),
                    hInstance: hinst.into(),
                    lpszClassName: class_name,
                    ..Default::default()
                };
                RegisterClassW(&wc);

                let sw = GetSystemMetrics(SM_CXSCREEN);
                let sh = GetSystemMetrics(SM_CYSCREEN);
                let x = (sw - W) / 2;
                let y = (sh - H) / 2;

                let hwnd = CreateWindowExW(
                    WS_EX_TOPMOST,
                    class_name,
                    w!("VoiceType Studio"),
                    WS_POPUP | WS_VISIBLE,
                    x,
                    y,
                    W,
                    H,
                    None,
                    None,
                    hinst,
                    None,
                )
                .expect("Failed to create download splash window");

                let region = CreateRoundRectRgn(0, 0, W, H, 20, 20);
                if SetWindowRgn(hwnd, region, BOOL(1)) == 0 {
                    let _ = DeleteObject(region);
                }

                let _ = tx.send(hwnd.0 as isize);

                let mut msg = MSG::default();
                while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            })
            .ok();

        let raw_hwnd = rx.recv_timeout(Duration::from_secs(5)).unwrap_or(0);
        Self {
            hwnd: Arc::new(AtomicIsize::new(raw_hwnd)),
            state,
            thread: Mutex::new(handle),
        }
    }

    pub fn set_progress(&self, percent: u8, status: &str) {
        if let Ok(mut state) = self.state.lock() {
            state.0 = percent.min(100);
            state.1 = status.to_string();
        }
        let h = self.hwnd.load(Ordering::SeqCst);
        if h != 0 {
            unsafe {
                let _ = InvalidateRect(HWND(h as *mut _), None, false);
            }
        }
    }

    pub fn close(&self) {
        let h = self.hwnd.swap(0, Ordering::SeqCst);
        if h != 0 {
            unsafe {
                let _ = PostMessageW(HWND(h as *mut _), WM_CLOSE, WPARAM(0), LPARAM(0));
            }
        }
        if let Some(handle) = self.thread.lock().ok().and_then(|mut slot| slot.take()) {
            let _ = handle.join();
        }
    }
}

impl Drop for DownloadSplash {
    fn drop(&mut self) {
        self.close();
    }
}

unsafe extern "system" fn wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_LBUTTONDOWN => {
            let _ = ReleaseCapture();
            let _ = PostMessageW(hwnd, WM_NCLBUTTONDOWN, WPARAM(HTCAPTION), LPARAM(0));
            LRESULT(0)
        }
        WM_ERASEBKGND => LRESULT(1),
        WM_PAINT => {
            paint_window(hwnd);
            LRESULT(0)
        }
        WM_CLOSE => {
            let _ = DestroyWindow(hwnd);
            LRESULT(0)
        }
        WM_DESTROY => {
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

unsafe fn paint_window(hwnd: HWND) {
    let mut ps = windows::Win32::Graphics::Gdi::PAINTSTRUCT::default();
    let hdc = BeginPaint(hwnd, &mut ps);

    let mem_dc = CreateCompatibleDC(hdc);
    let bmp = CreateCompatibleBitmap(hdc, W, H);
    let old_bmp = SelectObject(mem_dc, bmp);

    paint_content(mem_dc);

    let _ = BitBlt(hdc, 0, 0, W, H, mem_dc, 0, 0, SRCCOPY);

    SelectObject(mem_dc, old_bmp);
    let _ = DeleteObject(bmp);
    let _ = DeleteDC(mem_dc);
    let _ = EndPaint(hwnd, &ps);
}

unsafe fn paint_content(hdc: HDC) {
    let (percent, status) = SPLASH_STATE
        .lock()
        .ok()
        .and_then(|slot| slot.clone())
        .and_then(|state| {
            state
                .lock()
                .ok()
                .map(|guard| (guard.0, guard.1.clone()))
        })
        .unwrap_or((0, String::new()));
    let subtitle = SPLASH_SUBTITLE
        .lock()
        .ok()
        .map(|guard| guard.clone())
        .unwrap_or_default();

    // Background
    let bg_brush = CreateSolidBrush(COLOR_BG);
    let full = RECT {
        left: 0,
        top: 0,
        right: W,
        bottom: H,
    };
    FillRect(hdc, &full, bg_brush);
    let _ = DeleteObject(bg_brush);

    // 1px rounded border
    let border_rgn = CreateRoundRectRgn(0, 0, W, H, 20, 20);
    let border_brush = CreateSolidBrush(COLOR_BORDER);
    let _ = FrameRgn(hdc, border_rgn, border_brush, 1, 1);
    let _ = DeleteObject(border_brush);
    let _ = DeleteObject(border_rgn);

    let _ = SetBkMode(hdc, TRANSPARENT);
    let text_flags = DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS;

    draw_text(
        hdc,
        "VoiceType Studio",
        -20,
        700,
        COLOR_TITLE,
        RECT {
            left: 32,
            top: 24,
            right: W - 32,
            bottom: 48,
        },
        text_flags,
    );
    draw_text(
        hdc,
        &subtitle,
        -13,
        400,
        COLOR_SUBTITLE,
        RECT {
            left: 32,
            top: 50,
            right: W - 32,
            bottom: 70,
        },
        text_flags,
    );

    // Progress bar track + fill
    const BAR_LEFT: i32 = 32;
    const BAR_TOP: i32 = 96;
    const BAR_HEIGHT: i32 = 10;
    let bar_width = W - 64;

    let track_brush = CreateSolidBrush(COLOR_TRACK);
    let null_pen = CreatePen(PS_NULL, 0, COLORREF(0));
    let old_brush = SelectObject(hdc, track_brush);
    let old_pen = SelectObject(hdc, null_pen);
    let _ = RoundRect(
        hdc,
        BAR_LEFT,
        BAR_TOP,
        BAR_LEFT + bar_width,
        BAR_TOP + BAR_HEIGHT,
        10,
        10,
    );

    let pct = percent.min(100) as i32;
    if pct > 0 {
        let fill_width = ((bar_width * pct) / 100).max(BAR_HEIGHT).min(bar_width);
        let fill_brush = CreateSolidBrush(COLOR_ACCENT);
        SelectObject(hdc, fill_brush);
        let _ = RoundRect(
            hdc,
            BAR_LEFT,
            BAR_TOP,
            BAR_LEFT + fill_width,
            BAR_TOP + BAR_HEIGHT,
            10,
            10,
        );
        SelectObject(hdc, track_brush);
        let _ = DeleteObject(fill_brush);
    }
    SelectObject(hdc, old_brush);
    SelectObject(hdc, old_pen);
    let _ = DeleteObject(track_brush);
    let _ = DeleteObject(null_pen);

    draw_text(
        hdc,
        &status,
        -13,
        400,
        COLOR_STATUS,
        RECT {
            left: 32,
            top: 118,
            right: W - 32,
            bottom: 140,
        },
        text_flags,
    );
    draw_text(
        hdc,
        "Загружается один раз. Далее диктовка работает полностью офлайн.",
        -11,
        400,
        COLOR_FOOTER,
        RECT {
            left: 32,
            top: 178,
            right: W - 32,
            bottom: 196,
        },
        text_flags,
    );
}

unsafe fn draw_text(
    hdc: HDC,
    text: &str,
    height: i32,
    weight: i32,
    color: COLORREF,
    mut rect: RECT,
    flags: DRAW_TEXT_FORMAT,
) {
    if text.is_empty() {
        return;
    }
    let font = CreateFontW(
        height,
        0,
        0,
        0,
        weight,
        0,
        0,
        0,
        windows::Win32::Graphics::Gdi::DEFAULT_CHARSET.0 as u32,
        0,
        0,
        CLEARTYPE_QUALITY.0 as u32,
        0,
        w!("Segoe UI"),
    );
    let old_font = SelectObject(hdc, font);
    SetTextColor(hdc, color);
    let mut wide: Vec<u16> = text.encode_utf16().collect();
    let _ = DrawTextW(hdc, &mut wide, &mut rect, flags);
    SelectObject(hdc, old_font);
    let _ = DeleteObject(font);
}
