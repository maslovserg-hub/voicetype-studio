use std::sync::OnceLock;
use windows::core::w;
use windows::Win32::Foundation::{CloseHandle, GetLastError, ERROR_ALREADY_EXISTS, HANDLE};
use windows::Win32::System::Threading::CreateMutexW;

static MUTEX_HANDLE: OnceLock<isize> = OnceLock::new();

/// Acquire the global named mutex `VoiceTypeStudio_SingleInstance`.
/// Returns `true` if this process is the sole instance, `false` otherwise.
pub fn acquire() -> bool {
    if MUTEX_HANDLE.get().is_some() {
        return true;
    }
    unsafe {
        let handle: HANDLE = match CreateMutexW(None, true, w!("VoiceTypeStudio_SingleInstance")) {
            Ok(h) => h,
            Err(_) => return false,
        };
        if GetLastError() == ERROR_ALREADY_EXISTS {
            let _ = CloseHandle(handle);
            log::info!("VoiceType Studio is already running (mutex held).");
            return false;
        }
        let _ = MUTEX_HANDLE.set(handle.0 as isize);
        true
    }
}
