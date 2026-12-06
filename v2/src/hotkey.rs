use std::sync::Arc;
use std::thread;
use std::time::Duration;
use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_ESCAPE, VK_RCONTROL};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HotkeyEvent {
    RightCtrlPressed,
    EscPressed,
}

type HotkeyCallback = Arc<dyn Fn(HotkeyEvent) + Send + Sync>;

/// Spawns a lightweight 15 ms poller using `GetAsyncKeyState`.
/// Unlike `WH_KEYBOARD_LL`, this never conflicts with Punto Switcher hooks,
/// cannot be silently unhooked by Windows on timeout, and works across all windows.
pub fn spawn_hotkey_listener(cb: HotkeyCallback) {
    thread::Builder::new()
        .name("hotkey-poller".into())
        .spawn(move || {
            log::info!("Global Right-Ctrl / Esc listener started (GetAsyncKeyState)");
            let mut rctrl_was_down = false;
            let mut esc_was_down = false;

            loop {
                let rctrl_down = unsafe { (GetAsyncKeyState(VK_RCONTROL.0 as i32) as u16 & 0x8000) != 0 };
                if rctrl_down && !rctrl_was_down {
                    log::info!("Hotkey: Right Ctrl pressed");
                    cb(HotkeyEvent::RightCtrlPressed);
                }
                rctrl_was_down = rctrl_down;

                let esc_down = unsafe { (GetAsyncKeyState(VK_ESCAPE.0 as i32) as u16 & 0x8000) != 0 };
                if esc_down && !esc_was_down {
                    cb(HotkeyEvent::EscPressed);
                }
                esc_was_down = esc_down;

                thread::sleep(Duration::from_millis(15));
            }
        })
        .expect("Failed to spawn hotkey thread");
}
