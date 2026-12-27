use crate::win_effects::WakeHandle;
use std::sync::Arc;
use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, TrayIcon, TrayIconBuilder};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayAction {
    OpenSearch,
    OpenClipboard,
    OpenSettings,
    Quit,
}

pub struct TrayController {
    _tray: TrayIcon,
}

impl TrayController {
    pub fn new(
        wake: Arc<WakeHandle>,
        on_action: impl Fn(TrayAction) + Send + Sync + 'static,
    ) -> Result<Self, String> {
        let menu = Menu::new();
        let open_item = MenuItem::new("Open WhereTF", true, None);
        let clip_item = MenuItem::new("Clipboard History", true, None);
        let settings_item = MenuItem::new("Settings...", true, None);
        let quit_item = MenuItem::new("Quit", true, None);

        let open_id = open_item.id().clone();
        let clip_id = clip_item.id().clone();
        let settings_id = settings_item.id().clone();
        let quit_id = quit_item.id().clone();

        let _ = menu.append(&open_item);
        let _ = menu.append(&clip_item);
        let _ = menu.append(&PredefinedMenuItem::separator());
        let _ = menu.append(&settings_item);
        let _ = menu.append(&PredefinedMenuItem::separator());
        let _ = menu.append(&quit_item);

        MenuEvent::set_event_handler(Some(move |event: MenuEvent| {
            let action = if event.id == open_id {
                Some(TrayAction::OpenSearch)
            } else if event.id == clip_id {
                Some(TrayAction::OpenClipboard)
            } else if event.id == settings_id {
                Some(TrayAction::OpenSettings)
            } else if event.id == quit_id {
                Some(TrayAction::Quit)
            } else {
                None
            };
            if let Some(act) = action {
                on_action(act);
                wake.wake();
            }
        }));

        let icon = build_tray_icon()?;
        let tray = TrayIconBuilder::new()
            .with_menu(Box::new(menu))
            .with_tooltip("WhereTF Launcher")
            .with_icon(icon)
            .build()
            .map_err(|e| e.to_string())?;

        Ok(Self { _tray: tray })
    }
}

fn build_tray_icon() -> Result<Icon, String> {
    let bytes = include_bytes!("../assets/logo.png");
    let img = image::load_from_memory(bytes)
        .map_err(|e| e.to_string())?
        .resize_exact(32, 32, image::imageops::FilterType::Triangle)
        .to_rgba8();
    Icon::from_rgba(img.into_raw(), 32, 32).map_err(|e| e.to_string())
}
