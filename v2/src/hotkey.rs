use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::Duration;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, VK_CAPITAL, VK_ESCAPE, VK_F8, VK_F9, VK_F10, VK_INSERT, VK_RCONTROL, VK_RMENU,
};

pub fn hotkey_vk(name: &str) -> i32 {
    match name {
        "rctrl" => VK_RCONTROL.0 as i32,
        "ralt" => VK_RMENU.0 as i32,
        "f8" => VK_F8.0 as i32,
        "f9" => VK_F9.0 as i32,
        "f10" => VK_F10.0 as i32,
        "insert" => VK_INSERT.0 as i32,
        "capslock" => VK_CAPITAL.0 as i32,
        _ => VK_RCONTROL.0 as i32,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HotkeyEvent {
    RightCtrlPressed,
    EscPressed,
}

type HotkeyCallback = Arc<dyn Fn(HotkeyEvent) + Send + Sync>;

/// Spawns a lightweight 15 ms poller using `GetAsyncKeyState`.
/// Unlike `WH_KEYBOARD_LL`, this never conflicts with Punto Switcher hooks,
/// cannot be silently unhooked by Windows on timeout, and works across all windows.
pub fn spawn_hotkey_listener(active_vk: Arc<AtomicI32>, cb: HotkeyCallback) {
    thread::Builder::new()
        .name("hotkey-poller".into())
        .spawn(move || {
            log::info!("Global Right-Ctrl / Esc listener started (GetAsyncKeyState)");
            let mut rctrl_was_down = false;
            let mut esc_was_down = false;

            loop {
                let vk = active_vk.load(Ordering::Relaxed);
                let rctrl_down = unsafe { (GetAsyncKeyState(vk) as u16 & 0x8000) != 0 };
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_hotkey_names_to_vk() {
        assert_eq!(hotkey_vk("rctrl"), VK_RCONTROL.0 as i32);
        assert_eq!(hotkey_vk("f9"), VK_F9.0 as i32);
        assert_eq!(hotkey_vk("ralt"), VK_RMENU.0 as i32);
        assert_eq!(hotkey_vk("unknown"), VK_RCONTROL.0 as i32);
    }
}
