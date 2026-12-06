use std::env;
use winreg::enums::*;
use winreg::RegKey;

const RUN_PATH: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const APP_NAME: &str = "VoiceTypeStudio";

pub fn is_enabled() -> bool {
    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    match hkcu.open_subkey_with_flags(RUN_PATH, KEY_READ) {
        Ok(key) => key.get_value::<String, _>(APP_NAME).is_ok(),
        Err(_) => false,
    }
}

pub fn set_enabled(enabled: bool) {
    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    let key = match hkcu.open_subkey_with_flags(RUN_PATH, KEY_SET_VALUE) {
        Ok(k) => k,
        Err(e) => {
            log::error!("Failed to open HKCU Run key: {e}");
            return;
        }
    };
    if enabled {
        if let Ok(exe) = env::current_exe() {
            let cmd = format!("\"{}\"", exe.to_string_lossy());
            if let Err(e) = key.set_value(APP_NAME, &cmd) {
                log::error!("Failed to enable autostart: {e}");
            } else {
                log::info!("Autostart enabled: {cmd}");
            }
        }
    } else {
        let _ = key.delete_value(APP_NAME);
        log::info!("Autostart disabled");
    }
}

pub fn toggle() -> bool {
    let next = !is_enabled();
    set_enabled(next);
    next
}
