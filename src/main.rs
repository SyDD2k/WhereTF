#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod apps;
mod clipboard;
mod config;
mod files;
mod hotkey;
mod icons;
mod quicklinks;
mod share;
mod tray;
mod ui;
mod wallpaper;
mod win_effects;

use clipboard::ClipboardStore;
use config::AppConfig;
use eframe::egui;
use hotkey::HotkeyController;
use std::sync::{mpsc, Arc};
use tray::{TrayAction, TrayController};
use ui::{AppSignal, WhereTfApp, BAR_WIDTH};
use win_effects::{active_monitor_bar_pos, WakeHandle};
use windows::core::PCWSTR;
use windows::Win32::Foundation::{GetLastError, ERROR_ALREADY_EXISTS};
use windows::Win32::System::Threading::CreateMutexW;

fn main() -> eframe::Result<()> {
    // Ensure single running instance
    let mutex_name: Vec<u16> = "Global\\WhereTFSingleInstanceMutex\0"
        .encode_utf16()
        .collect();
    unsafe {
        let _mutex = CreateMutexW(None, true, PCWSTR(mutex_name.as_ptr()));
        if GetLastError() == ERROR_ALREADY_EXISTS {
            return Ok(());
        }
    }

    let config = AppConfig::load();
    let clipboard = ClipboardStore::start(config.max_clipboard_items);
    let wake = Arc::new(WakeHandle::default());
    let (signal_tx, signal_rx) = mpsc::channel::<AppSignal>();

    let tray_tx = signal_tx.clone();
    let tray = TrayController::new(wake.clone(), move |action| {
        match action {
            TrayAction::OpenSearch => {
                let _ = tray_tx.send(AppSignal::OpenSearch);
            }
            TrayAction::OpenClipboard => {
                let _ = tray_tx.send(AppSignal::OpenClipboard);
            }
            TrayAction::OpenSettings => {
                let _ = tray_tx.send(AppSignal::OpenSettings);
            }
            TrayAction::Quit => std::process::exit(0),
        }
    })
    .ok();

    let hotkey_tx = signal_tx.clone();
    let hotkey_wake = wake.clone();
    let hotkey_ctrl = HotkeyController::start(
        config.search_hotkey.clone(),
        config.clipboard_hotkey.clone(),
        move |ev| {
            let _ = hotkey_tx.send(AppSignal::Hotkey(ev));
            hotkey_wake.wake();
        },
    );

    let (init_x, init_y) = active_monitor_bar_pos(BAR_WIDTH, 1.0);
    let viewport = egui::ViewportBuilder::default()
        .with_title("WhereTF")
        .with_position([init_x, init_y])
        .with_inner_size([BAR_WIDTH, 128.0])
        .with_decorations(false)
        .with_transparent(true)
        .with_always_on_top()
        .with_taskbar(false)
        .with_resizable(false);

    let native_options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };

    eframe::run_native(
        "WhereTF",
        native_options,
        Box::new(move |cc| {
            Ok(Box::new(WhereTfApp::new(
                cc,
                config,
                clipboard,
                hotkey_ctrl,
                tray,
                wake,
                signal_rx,
            )))
        }),
    )
}
