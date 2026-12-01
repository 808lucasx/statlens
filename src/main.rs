// Hide the console window in release builds on Windows.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod api {
    pub use statlens_api::*;
}
mod app;
mod cache;
mod config;
mod fetcher;
mod keystore;
mod logwatch;
mod stats;

use app::{Hotkeys, OverlayApp};
use eframe::egui;
use global_hotkey::{
    GlobalHotKeyManager,
    hotkey::{Code, HotKey},
};

/// Used for the settings/cache folder. Kept stable so existing settings carry over.
pub const APP_ID: &str = "hypixel-stats-overlay";

fn main() -> eframe::Result {
    let hotkey_manager =
        GlobalHotKeyManager::new().expect("Failed to initialize global hotkey manager");

    let lock_hotkey = HotKey::new(None, Code::F8);
    let collapse_hotkey = HotKey::new(None, Code::F7);
    for hotkey in [lock_hotkey, collapse_hotkey] {
        // Another program may already own the key; the overlay still works via its buttons.
        if let Err(error) = hotkey_manager.register(hotkey) {
            eprintln!("Could not register hotkey: {error}");
        }
    }

    let native_options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_app_id(APP_ID)
            .with_title("StatLens")
            .with_inner_size(app::DEFAULT_SIZE)
            .with_min_inner_size([480.0, 46.0])
            .with_resizable(true)
            .with_decorations(false)
            .with_transparent(true)
            .with_always_on_top()
            .with_taskbar(false),
        centered: false,
        persist_window: true,
        ..Default::default()
    };

    eframe::run_native(
        APP_ID,
        native_options,
        Box::new(move |creation_context| {
            Ok(Box::new(OverlayApp::new(
                creation_context,
                Hotkeys { lock: lock_hotkey.id(), collapse: collapse_hotkey.id() },
                hotkey_manager,
            )))
        }),
    )
}
