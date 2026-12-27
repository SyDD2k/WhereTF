use crate::config::ThemeMode;
use egui::Color32;

#[derive(Debug, Clone)]
pub struct ThemePalette {
    pub surface: Color32,
    pub surface_pill: Color32,
    pub selection: Color32,
    pub accent: Color32,
    pub border: Color32,
    pub text_primary: Color32,
    pub text_muted: Color32,
}

impl ThemePalette {
    pub fn from_config(mode: ThemeMode, opacity: f32) -> Self {
        let alpha = (opacity.clamp(0.40, 0.98) * 255.0) as u8;

        match mode {
            ThemeMode::Dark => Self {
                surface: Color32::from_rgba_unmultiplied(30, 31, 34, alpha),
                surface_pill: Color32::from_rgba_unmultiplied(44, 46, 52, 220),
                selection: Color32::from_rgba_unmultiplied(56, 59, 66, 235),
                accent: Color32::from_rgb(255, 255, 255),
                border: Color32::from_rgba_unmultiplied(92, 96, 108, 110),
                text_primary: Color32::from_rgb(255, 255, 255),
                text_muted: Color32::from_rgb(168, 173, 184),
            },
            ThemeMode::Light => Self {
                surface: Color32::from_rgba_unmultiplied(245, 246, 249, alpha),
                surface_pill: Color32::from_rgba_unmultiplied(228, 231, 238, 220),
                selection: Color32::from_rgba_unmultiplied(214, 220, 232, 235),
                accent: Color32::from_rgb(22, 24, 29),
                border: Color32::from_rgba_unmultiplied(180, 186, 198, 140),
                text_primary: Color32::from_rgb(20, 22, 26),
                text_muted: Color32::from_rgb(98, 104, 116),
            },
        }
    }
}
