use serde::{Deserialize, Serialize};
use std::fs;
use std::path::PathBuf;
use windows::core::PCWSTR;
use windows::Win32::System::Registry::{
    RegCloseKey, RegDeleteValueW, RegOpenKeyExW, RegSetValueExW, HKEY_CURRENT_USER, KEY_SET_VALUE,
    REG_SZ,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ThemeMode {
    #[serde(alias = "AutoWallpaperDark")]
    Dark,
    #[serde(alias = "AutoWallpaperLight")]
    Light,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HotkeySpec {
    pub win: bool,
    pub alt: bool,
    pub ctrl: bool,
    pub shift: bool,
    /// Virtual-key code (e.g. 0x20 for Space, 0x56 for 'V').
    pub vk: u32,
}

impl HotkeySpec {
    pub fn display(&self) -> String {
        let mut parts = Vec::new();
        if self.win {
            parts.push("Win");
        }
        if self.ctrl {
            parts.push("Ctrl");
        }
        if self.alt {
            parts.push("Alt");
        }
        if self.shift {
            parts.push("Shift");
        }
        let key_name = vk_to_name(self.vk);
        let mut out = parts.join(" + ");
        if !out.is_empty() {
            out.push_str(" + ");
        }
        out.push_str(&key_name);
        out
    }
}

pub fn vk_to_name(vk: u32) -> String {
    match vk {
        0x20 => "Space".to_string(),
        0x0D => "Enter".to_string(),
        0x09 => "Tab".to_string(),
        0x1B => "Esc".to_string(),
        0x30..=0x39 => format!("{}", (vk as u8) as char),
        0x41..=0x5A => format!("{}", (vk as u8) as char),
        0x70..=0x7B => format!("F{}", vk - 0x6F),
        0xBA => ";".to_string(),
        0xBB => "=".to_string(),
        0xBC => ",".to_string(),
        0xBD => "-".to_string(),
        0xBE => ".".to_string(),
        0xBF => "/".to_string(),
        0xC0 => "`".to_string(),
        _ => format!("Key(0x{:02X})", vk),
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuickLink {
    pub name: String,
    pub url: String,
}

impl QuickLink {
    pub fn defaults() -> Vec<Self> {
        vec![
            Self {
                name: "Google".to_string(),
                url: "https://www.google.com/search?q={query}".to_string(),
            },
            Self {
                name: "YouTube".to_string(),
                url: "https://www.youtube.com/results?search_query={query}".to_string(),
            },
            Self {
                name: "ChatGPT".to_string(),
                url: "https://chatgpt.com/?q={query}".to_string(),
            },
        ]
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    pub search_hotkey: HotkeySpec,
    pub clipboard_hotkey: HotkeySpec,
    pub theme_mode: ThemeMode,
    pub blur_enabled: bool,
    pub surface_opacity: f32,
    pub launch_at_startup: bool,
    pub max_clipboard_items: usize,
    pub enable_everything: bool,
    pub incognito_mode: bool,
    pub quicklinks: Vec<QuickLink>,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            search_hotkey: HotkeySpec {
                win: true,
                alt: false,
                ctrl: false,
                shift: false,
                vk: 0x20, // Space
            },
            clipboard_hotkey: HotkeySpec {
                win: false,
                alt: true,
                ctrl: false,
                shift: false,
                vk: 0x56, // V
            },
            theme_mode: ThemeMode::Dark,
            blur_enabled: true,
            surface_opacity: 0.86,
            launch_at_startup: false,
            max_clipboard_items: 100,
            enable_everything: true,
            incognito_mode: false,
            quicklinks: QuickLink::defaults(),
        }
    }
}

pub fn data_dir() -> PathBuf {
    let base = std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    let dir = base.join("WhereTF");
    let _ = fs::create_dir_all(&dir);
    dir
}

pub fn config_path() -> PathBuf {
    data_dir().join("config.json")
}

impl AppConfig {
    pub fn load() -> Self {
        let path = config_path();
        if let Ok(raw) = fs::read_to_string(&path) {
            if let Ok(cfg) = serde_json::from_str::<AppConfig>(&raw) {
                return cfg;
            }
        }
        let cfg = Self::default();
        let _ = cfg.save();
        cfg
    }

    pub fn save(&self) -> Result<(), String> {
        let json = serde_json::to_string_pretty(self).map_err(|e| e.to_string())?;
        fs::write(config_path(), json).map_err(|e| e.to_string())
    }
}

pub fn set_launch_at_startup(enabled: bool) {
    let subkey: Vec<u16> = "Software\\Microsoft\\Windows\\CurrentVersion\\Run\0"
        .encode_utf16()
        .collect();
    let val_name: Vec<u16> = "WhereTF\0".encode_utf16().collect();

    unsafe {
        let mut hkey = Default::default();
        if RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(subkey.as_ptr()),
            0,
            KEY_SET_VALUE,
            &mut hkey,
        )
        .is_ok()
        {
            if enabled {
                if let Ok(exe) = std::env::current_exe() {
                    let quoted = format!("\"{}\"\0", exe.display());
                    let wide: Vec<u16> = quoted.encode_utf16().collect();
                    let bytes = std::slice::from_raw_parts(
                        wide.as_ptr() as *const u8,
                        wide.len() * std::mem::size_of::<u16>(),
                    );
                    let _ = RegSetValueExW(
                        hkey,
                        PCWSTR(val_name.as_ptr()),
                        0,
                        REG_SZ,
                        Some(bytes),
                    );
                }
            } else {
                let _ = RegDeleteValueW(hkey, PCWSTR(val_name.as_ptr()));
            }
            let _ = RegCloseKey(hkey);
        }
    }
}
