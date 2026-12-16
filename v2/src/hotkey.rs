use std::sync::{Arc, RwLock};
use std::thread;
use std::time::Duration;
use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_ESCAPE, VK_RCONTROL};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HotkeyBinding {
    pub vks: Vec<i32>,
}

pub fn parse_hotkey(spec: &str) -> HotkeyBinding {
    let fallback = HotkeyBinding {
        vks: vec![VK_RCONTROL.0 as i32],
    };
    if spec.trim().is_empty() {
        return fallback;
    }

    let mut vks = Vec::new();
    for part in spec.split('+') {
        let token = part.trim().to_lowercase();
        let vk = match token.as_str() {
            "rctrl" => 0xA3,
            "lctrl" => 0xA2,
            "ctrl" => 0x11,
            "ralt" => 0xA5,
            "lalt" => 0xA4,
            "alt" => 0x12,
            "rshift" => 0xA1,
            "lshift" => 0xA0,
            "shift" => 0x10,
            "lwin" | "win" | "meta" => 0x5B,
            "rwin" => 0x5C,
            "f1" => 0x70,
            "f2" => 0x71,
            "f3" => 0x72,
            "f4" => 0x73,
            "f5" => 0x74,
            "f6" => 0x75,
            "f7" => 0x76,
            "f8" => 0x77,
            "f9" => 0x78,
            "f10" => 0x79,
            "f11" => 0x7A,
            "f12" => 0x7B,
            "insert" => 0x2D,
            "delete" => 0x2E,
            "home" => 0x24,
            "end" => 0x23,
            "pageup" => 0x21,
            "pagedown" => 0x22,
            "capslock" => 0x14,
            "scrolllock" => 0x91,
            "pause" => 0x13,
            "tab" => 0x09,
            "space" => 0x20,
            "backquote" => 0xC0,
            t if t.len() == 1 && t.as_bytes()[0].is_ascii_lowercase() => {
                t.as_bytes()[0].to_ascii_uppercase() as i32
            }
            t if t.len() == 1 && t.as_bytes()[0].is_ascii_digit() => t.as_bytes()[0] as i32,
            _ => return fallback,
        };
        if !vks.contains(&vk) {
            vks.push(vk);
        }
    }
    HotkeyBinding { vks }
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
pub fn spawn_hotkey_listener(active_hotkey: Arc<RwLock<HotkeyBinding>>, cb: HotkeyCallback) {
    thread::Builder::new()
        .name("hotkey-poller".into())
        .spawn(move || {
            log::info!("Global hotkey / Esc listener started (GetAsyncKeyState)");
            let mut combo_was_down = false;
            let mut esc_was_down = false;

            loop {
                let combo_down = {
                    let hotkey = active_hotkey.read().unwrap();
                    !hotkey.vks.is_empty()
                        && hotkey
                            .vks
                            .iter()
                            .all(|&vk| unsafe { (GetAsyncKeyState(vk) as u16 & 0x8000) != 0 })
                };
                if combo_down && !combo_was_down {
                    log::info!("Hotkey pressed");
                    cb(HotkeyEvent::RightCtrlPressed);
                }
                combo_was_down = combo_down;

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
    fn parses_single_keys() {
        assert_eq!(parse_hotkey("rctrl").vks, vec![0xA3]);
        assert_eq!(parse_hotkey("f9").vks, vec![0x78]);
        assert_eq!(parse_hotkey("ralt").vks, vec![0xA5]);
    }

    #[test]
    fn parses_combinations() {
        assert_eq!(parse_hotkey("ctrl+shift+space").vks, vec![0x11, 0x10, 0x20]);
        assert_eq!(parse_hotkey("alt+q").vks, vec![0x12, 0x51]);
    }

    #[test]
    fn falls_back_on_invalid_spec() {
        assert_eq!(parse_hotkey("unknown").vks, vec![0xA3]);
        assert_eq!(parse_hotkey("").vks, vec![0xA3]);
    }
}
