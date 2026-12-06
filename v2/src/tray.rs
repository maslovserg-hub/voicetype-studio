use crate::autostart;
use tray_icon::menu::{CheckMenuItem, Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, TrayIcon, TrayIconBuilder};
use windows::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, GetMessageW, PostQuitMessage, TranslateMessage, MSG,
};

const ICON_PNG: &[u8] = include_bytes!("../../assets/icon_64.png");

fn load_embedded_icon() -> Icon {
    let img = image::load_from_memory(ICON_PNG)
        .expect("Failed to decode embedded icon_64.png")
        .into_rgba8();
    let (w, h) = img.dimensions();
    Icon::from_rgba(img.into_raw(), w, h).expect("Failed to build tray icon")
}

/// Runs the Windows system tray icon and its Win32 message loop on the current thread.
/// Blocks until the user clicks "Выход".
pub fn run_tray_loop() {
    let menu = Menu::new();
    let autostart_item =
        CheckMenuItem::new("Автозапуск с Windows", true, autostart::is_enabled(), None);
    let quit_item = MenuItem::new("Выход", true, None);

    let _ = menu.append(&autostart_item);
    let _ = menu.append(&PredefinedMenuItem::separator());
    let _ = menu.append(&quit_item);

    let _tray: TrayIcon = TrayIconBuilder::new()
        .with_menu(Box::new(menu))
        .with_tooltip("VoiceType Studio")
        .with_icon(load_embedded_icon())
        .build()
        .expect("Failed to create tray icon");

    let autostart_id = autostart_item.id().clone();
    let quit_id = quit_item.id().clone();
    let menu_rx = MenuEvent::receiver();

    // Pump Win32 messages on the main thread so the tray icon & context menu work smoothly
    unsafe {
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);

            while let Ok(event) = menu_rx.try_recv() {
                if event.id == autostart_id {
                    let enabled = autostart::toggle();
                    autostart_item.set_checked(enabled);
                } else if event.id == quit_id {
                    log::info!("Quit requested from tray menu");
                    PostQuitMessage(0);
                    return;
                }
            }
        }
    }
}
