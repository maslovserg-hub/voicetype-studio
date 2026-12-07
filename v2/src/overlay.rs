use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, Ordering};
use std::sync::{Arc, OnceLock};
use std::thread;
use windows::core::w;
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, CreateSolidBrush, DeleteObject, EndPaint, FillRect, InvalidateRect, PAINTSTRUCT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DispatchMessageW, GetMessageW, GetSystemMetrics,
    PostMessageW, RegisterClassW, SetLayeredWindowAttributes, SetTimer, SetWindowPos, ShowWindow,
    TranslateMessage, HWND_TOPMOST, LWA_ALPHA, LWA_COLORKEY, MSG, SM_CXSCREEN, SM_CYSCREEN,
    SWP_NOACTIVATE, SW_HIDE, SW_SHOWNOACTIVATE, WM_APP, WM_LBUTTONDOWN, WM_NCLBUTTONDOWN,
    WM_PAINT, WM_TIMER, WNDCLASSW, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
    WS_EX_TOPMOST, WS_POPUP,
};

const W: i32 = 72;
const H: i32 = 38;
const N_BARS: i32 = 5;
const BAR_W: i32 = 3;
const BAR_GAP: i32 = 5;
const TIMER_ID: usize = 1;
const WM_OVERLAY_SHOW: u32 = WM_APP + 1;
const WM_OVERLAY_HIDE: u32 = WM_APP + 2;
const HTCAPTION: usize = 2;

// BGR COLORREFs matching desktop/overlay.py
const COLOR_TRANSP: COLORREF = COLORREF(0x00010101); // #010101
const COLOR_ACCENT: COLORREF = COLORREF(0x00006BFF); // #ff6b00
const COLOR_GRAY: COLORREF = COLORREF(0x00603A3A); // #3a3a60

struct OverlayState {
    active: AtomicBool,
    user_moved: AtomicBool,
    level_bits: Arc<AtomicU32>,
    phase_bits: AtomicU32,
}

static OVERLAY_HWND: AtomicIsize = AtomicIsize::new(0);
static OVERLAY_STATE: OnceLock<Arc<OverlayState>> = OnceLock::new();

pub struct OverlayHandle {
    hwnd: &'static AtomicIsize,
}

impl OverlayHandle {
    pub fn show(&self) {
        let h = self.hwnd.load(Ordering::SeqCst);
        if h != 0 {
            unsafe {
                let _ = PostMessageW(HWND(h as *mut _), WM_OVERLAY_SHOW, WPARAM(0), LPARAM(0));
            }
        }
    }

    pub fn hide(&self) {
        let h = self.hwnd.load(Ordering::SeqCst);
        if h != 0 {
            unsafe {
                let _ = PostMessageW(HWND(h as *mut _), WM_OVERLAY_HIDE, WPARAM(0), LPARAM(0));
            }
        }
    }
}

unsafe extern "system" fn wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_OVERLAY_SHOW => {
            if let Some(st) = OVERLAY_STATE.get() {
                st.active.store(true, Ordering::Relaxed);
                if !st.user_moved.load(Ordering::Relaxed) {
                    let sw = GetSystemMetrics(SM_CXSCREEN);
                    let sh = GetSystemMetrics(SM_CYSCREEN);
                    let x = (sw - W) / 2;
                    let y = sh - H - 64;
                    let _ = SetWindowPos(hwnd, HWND_TOPMOST, x, y, W, H, SWP_NOACTIVATE);
                }
            }
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            let _ = InvalidateRect(hwnd, None, false);
            LRESULT(0)
        }
        WM_OVERLAY_HIDE => {
            if let Some(st) = OVERLAY_STATE.get() {
                st.active.store(false, Ordering::Relaxed);
            }
            let _ = ShowWindow(hwnd, SW_HIDE);
            LRESULT(0)
        }
        WM_TIMER => {
            if let Some(st) = OVERLAY_STATE.get() {
                if st.active.load(Ordering::Relaxed) {
                    let phase = f32::from_bits(st.phase_bits.load(Ordering::Relaxed)) + 0.25;
                    st.phase_bits.store(phase.to_bits(), Ordering::Relaxed);
                    let _ = InvalidateRect(hwnd, None, false);
                }
            }
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            if let Some(st) = OVERLAY_STATE.get() {
                st.user_moved.store(true, Ordering::Relaxed);
            }
            // Allow dragging the overlay pill
            let _ = PostMessageW(hwnd, WM_NCLBUTTONDOWN, WPARAM(HTCAPTION), LPARAM(0));
            LRESULT(0)
        }
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let hdc = BeginPaint(hwnd, &mut ps);

            // Clear with transparent color key
            let bg_brush = CreateSolidBrush(COLOR_TRANSP);
            let full = RECT {
                left: 0,
                top: 0,
                right: W,
                bottom: H,
            };
            FillRect(hdc, &full, bg_brush);
            let _ = DeleteObject(bg_brush);

            let (active, level, phase) = if let Some(st) = OVERLAY_STATE.get() {
                (
                    st.active.load(Ordering::Relaxed),
                    f32::from_bits(st.level_bits.load(Ordering::Relaxed)),
                    f32::from_bits(st.phase_bits.load(Ordering::Relaxed)),
                )
            } else {
                (false, 0.0, 0.0)
            };

            let bar_brush = CreateSolidBrush(if active { COLOR_ACCENT } else { COLOR_GRAY });
            let total_w = N_BARS * BAR_W + (N_BARS - 1) * BAR_GAP;
            let x0 = (W - total_w) / 2;
            let cy = H / 2;
            let mh = (H / 2 - 4) as f32;

            for i in 0..N_BARS {
                let x = x0 + i * (BAR_W + BAR_GAP);
                let half_h = if active {
                    let lvl = (level * 22.0 + 0.18).min(1.0);
                    (mh * lvl * (phase + i as f32 * 1.2).sin().abs())
                        .max(2.0) as i32
                } else {
                    2
                };
                let r = RECT {
                    left: x,
                    top: cy - half_h,
                    right: x + BAR_W,
                    bottom: cy + half_h,
                };
                FillRect(hdc, &r, bar_brush);
            }
            let _ = DeleteObject(bar_brush);

            let _ = EndPaint(hwnd, &ps);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

pub fn spawn_overlay(level_bits: Arc<AtomicU32>) -> OverlayHandle {
    let st = Arc::new(OverlayState {
        active: AtomicBool::new(false),
        user_moved: AtomicBool::new(false),
        level_bits,
        phase_bits: AtomicU32::new(0.0f32.to_bits()),
    });
    let _ = OVERLAY_STATE.set(st);

    thread::Builder::new()
        .name("overlay-ui".into())
        .spawn(|| unsafe {
            let hinst = GetModuleHandleW(None).unwrap();
            let class_name = w!("VoiceTypeOverlayV2");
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
            let y = sh - H - 64;

            let hwnd = CreateWindowExW(
                WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW,
                class_name,
                w!("VoiceType Overlay"),
                WS_POPUP,
                x,
                y,
                W,
                H,
                None,
                None,
                hinst,
                None,
            )
            .expect("Failed to create overlay window");

            // 70% alpha + transparent color key
            let _ = SetLayeredWindowAttributes(hwnd, COLOR_TRANSP, 178, LWA_COLORKEY | LWA_ALPHA);
            let _ = SetTimer(hwnd, TIMER_ID, 45, None);

            OVERLAY_HWND.store(hwnd.0 as isize, Ordering::SeqCst);

            let mut msg = MSG::default();
            while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        })
        .expect("Failed to spawn overlay thread");

    OverlayHandle {
        hwnd: &OVERLAY_HWND,
    }
}
