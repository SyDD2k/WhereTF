use crate::apps::{index_apps, launch_app, open_path, reveal_in_explorer, AppEntry};
use crate::clipboard::{write_clipboard_text, ClipboardEntry, ClipboardStore};
use crate::config::{data_dir, set_launch_at_startup, AppConfig, HotkeySpec, QuickLink, ThemeMode};
use crate::files::{
    is_everything_running, parse_file_query, search_files, FileEntry, FileFilter, LocalFileIndex,
};
use crate::hotkey::{HotkeyController, HotkeyEvent};
use crate::icons::{extract_icon_rgba, to_color_image, ExtractedIcon};
use crate::quicklinks::open_quicklink;
use crate::share::{ensure_firewall_rule_once, start_share, ShareSession};
use crate::tray::TrayController;
use crate::wallpaper::ThemePalette;
use crate::win_effects::{
    active_monitor_bar_pos, apply_window_effects, force_foreground, hwnd_from_frame,
    primary_monitor_top_right_pos, trim_working_set, WakeHandle,
};
use eframe::egui;
use nucleo_matcher::pattern::{CaseMatching, Normalization, Pattern};
use nucleo_matcher::{Config as NucleoConfig, Matcher, Utf32Str};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

pub const BAR_WIDTH: f32 = 680.0;
const BAR_EMPTY_HEIGHT: f32 = 128.0; // Input row + filter pills row + quicklinks row
const ROW_HEIGHT: f32 = 44.0;
const SECTION_HEADER_HEIGHT: f32 = 22.0;
const MAX_RESULTS: usize = 7;
const CORNER_RADIUS: f32 = 8.0; // Matches Windows 11 DWMWCP_ROUND (8px) cleanly

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ViewMode {
    Search,
    Clipboard,
    Settings,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SearchTab {
    All,
    Apps,
    Files,
    Images,
    Pdfs,
    Text,
    Folders,
}

impl SearchTab {
    const ALL_TABS: [SearchTab; 7] = [
        SearchTab::All,
        SearchTab::Apps,
        SearchTab::Files,
        SearchTab::Images,
        SearchTab::Pdfs,
        SearchTab::Text,
        SearchTab::Folders,
    ];

    fn label(self) -> &'static str {
        match self {
            SearchTab::All => "All",
            SearchTab::Apps => "Apps",
            SearchTab::Files => "Files",
            SearchTab::Images => "Images",
            SearchTab::Pdfs => "PDFs",
            SearchTab::Text => "Text",
            SearchTab::Folders => "Folders",
        }
    }

    fn file_filter(self) -> Option<FileFilter> {
        match self {
            SearchTab::All | SearchTab::Apps => None,
            SearchTab::Files => Some(FileFilter::All),
            SearchTab::Images => Some(FileFilter::Images),
            SearchTab::Pdfs => Some(FileFilter::Pdfs),
            SearchTab::Text => Some(FileFilter::TextAndDocs),
            SearchTab::Folders => Some(FileFilter::Folders),
        }
    }

    fn next(self) -> Self {
        let idx = Self::ALL_TABS.iter().position(|&t| t == self).unwrap_or(0);
        Self::ALL_TABS[(idx + 1) % Self::ALL_TABS.len()]
    }

    fn prev(self) -> Self {
        let idx = Self::ALL_TABS.iter().position(|&t| t == self).unwrap_or(0);
        Self::ALL_TABS[(idx + Self::ALL_TABS.len() - 1) % Self::ALL_TABS.len()]
    }
}

#[derive(Debug, Clone)]
enum ResultItem {
    CreatorCredit(String),
    PinNote(String),
    App(AppEntry),
    File(FileEntry),
    Clipboard(ClipboardEntry),
    OpenSettings,
    Reindex,
}

impl ResultItem {
    fn section_label(&self) -> &'static str {
        match self {
            ResultItem::CreatorCredit(_) => "ORIGIN",
            ResultItem::PinNote(_) => "STICKY NOTE",
            ResultItem::App(_) => "APPS",
            ResultItem::File(f) => {
                if f.is_dir {
                    "FOLDERS"
                } else {
                    let ext = std::path::Path::new(&f.name)
                        .extension()
                        .and_then(|e| e.to_str())
                        .map(|e| e.to_ascii_lowercase());
                    match ext.as_deref() {
                        Some("png" | "jpg" | "jpeg" | "webp" | "gif" | "bmp" | "svg" | "ico") => {
                            "IMAGES"
                        }
                        Some("pdf") => "PDFS",
                        _ => "FILES",
                    }
                }
            }
            ResultItem::Clipboard(_) => "CLIPBOARD",
            ResultItem::OpenSettings | ResultItem::Reindex => "SYSTEM",
        }
    }
}

#[derive(Debug, Clone)]
enum PreviewData {
    Image {
        path: String,
        width: usize,
        height: usize,
        rgba: Vec<u8>,
    },
    Text {
        path: String,
        snippet: String,
        size_label: String,
    },
    Meta {
        path: String,
        info: String,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct StickyNote {
    id: u64,
    text: String,
    #[serde(skip)]
    copied_until: Option<Instant>,
}

#[derive(Default)]
struct StickyNotesState {
    notes: Vec<StickyNote>,
    editing_id: Option<u64>,
    edit_buf: String,
}

struct ActiveShare {
    session: ShareSession,
    qr_tex: egui::TextureHandle,
    downloaded_at: Option<Instant>,
}

enum LoadedPreview {
    None,
    Text { snippet: String, size_label: String },
    Meta { info: String },
    Image { path: String, tex: egui::TextureHandle },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RecordingTarget {
    None,
    Search,
    Clipboard,
}

pub enum AppSignal {
    Hotkey(HotkeyEvent),
    OpenSearch,
    OpenClipboard,
    OpenSettings,
}

pub struct WhereTfApp {
    config: AppConfig,
    palette: ThemePalette,
    mode: ViewMode,
    tab: SearchTab,
    visible: bool,
    initialized_hwnd: bool,
    query: String,
    last_query: String,
    selected: usize,
    apps: Vec<AppEntry>,
    apps_tx: mpsc::Sender<Vec<AppEntry>>,
    apps_rx: mpsc::Receiver<Vec<AppEntry>>,
    matcher: Matcher,
    local_files: LocalFileIndex,
    file_results: Vec<FileEntry>,
    results: Vec<ResultItem>,
    clipboard: ClipboardStore,
    hotkey_ctrl: HotkeyController,
    _tray: Option<TrayController>,
    wake: Arc<WakeHandle>,
    signal_rx: mpsc::Receiver<AppSignal>,
    file_rx: mpsc::Receiver<(String, SearchTab, Vec<FileEntry>)>,
    file_tx: mpsc::Sender<(String, SearchTab, Vec<FileEntry>)>,
    last_file_query_at: Option<Instant>,
    pending_file_query: Option<(String, SearchTab)>,
    everything_running: bool,
    recording: RecordingTarget,
    focus_input: bool,
    effects_dirty: bool,
    had_focus: bool,
    last_applied_height: f32,
    opened_at: Instant,
    preview_tx: mpsc::Sender<PreviewData>,
    preview_rx: mpsc::Receiver<PreviewData>,
    preview_key: String,
    loaded_preview: LoadedPreview,
    icon_tx: mpsc::Sender<ExtractedIcon>,
    icon_rx: mpsc::Receiver<ExtractedIcon>,
    icon_cache: HashMap<String, Option<egui::TextureHandle>>,
    icon_pending: HashSet<String>,
    adding_quicklink: bool,
    new_link_name: String,
    new_link_url: String,
    sticky_notes: Arc<Mutex<StickyNotesState>>,
    next_note_id: u64,
    active_share: Option<ActiveShare>,
    share_error: Option<String>,
}

impl WhereTfApp {
    pub fn new(
        cc: &eframe::CreationContext<'_>,
        config: AppConfig,
        clipboard: ClipboardStore,
        hotkey_ctrl: HotkeyController,
        tray: Option<TrayController>,
        wake: Arc<WakeHandle>,
        signal_rx: mpsc::Receiver<AppSignal>,
    ) -> Self {
        install_jetbrains_mono(&cc.egui_ctx);

        let palette = ThemePalette::from_config(config.theme_mode, config.surface_opacity);
        let (apps_tx, apps_rx) = mpsc::channel();
        let bg_apps_tx = apps_tx.clone();
        std::thread::spawn(move || {
            let _ = bg_apps_tx.send(index_apps());
            // Auto-refresh installed apps every 3 minutes
            loop {
                std::thread::sleep(Duration::from_secs(180));
                let _ = bg_apps_tx.send(index_apps());
            }
        });
        let loaded_notes = load_sticky_notes();
        let next_note_id = loaded_notes.iter().map(|n| n.id).max().unwrap_or(0) + 1;
        let local_files = LocalFileIndex::start_background();
        let (file_tx, file_rx) = mpsc::channel();
        let (preview_tx, preview_rx) = mpsc::channel();
        let (icon_tx, icon_rx) = mpsc::channel();
        let everything_running = is_everything_running();

        let mut app = Self {
            config,
            palette,
            mode: ViewMode::Search,
            tab: SearchTab::All,
            visible: false,
            initialized_hwnd: false,
            query: String::new(),
            last_query: String::new(),
            selected: 0,
            apps: Vec::new(),
            apps_tx,
            apps_rx,
            matcher: Matcher::new(NucleoConfig::DEFAULT),
            local_files,
            file_results: Vec::new(),
            results: Vec::new(),
            clipboard,
            hotkey_ctrl,
            _tray: tray,
            wake,
            signal_rx,
            file_rx,
            file_tx,
            last_file_query_at: None,
            pending_file_query: None,
            everything_running,
            recording: RecordingTarget::None,
            focus_input: false,
            effects_dirty: true,
            had_focus: false,
            last_applied_height: 0.0,
            opened_at: Instant::now(),
            preview_tx,
            preview_rx,
            preview_key: String::new(),
            loaded_preview: LoadedPreview::None,
            icon_tx,
            icon_rx,
            icon_cache: HashMap::new(),
            icon_pending: HashSet::new(),
            adding_quicklink: false,
            new_link_name: String::new(),
            new_link_url: String::new(),
            sticky_notes: Arc::new(Mutex::new(StickyNotesState {
                notes: loaded_notes,
                editing_id: None,
                edit_buf: String::new(),
            })),
            next_note_id,
            active_share: None,
            share_error: None,
        };
        app.recompute_results();
        app
    }

    fn show_bar(&mut self, ctx: &egui::Context, mode: ViewMode) {
        self.mode = mode;
        self.tab = SearchTab::All;
        self.visible = true;
        self.query.clear();
        self.last_query.clear();
        self.file_results.clear();
        self.selected = 0;
        self.recording = RecordingTarget::None;
        self.hotkey_ctrl.set_paused(false);
        self.focus_input = true;
        self.effects_dirty = true;
        self.had_focus = false;
        self.last_applied_height = 0.0;
        self.opened_at = Instant::now();
        self.preview_key.clear();
        self.loaded_preview = LoadedPreview::None;
        self.adding_quicklink = false;
        self.new_link_name.clear();
        self.new_link_url.clear();
        self.everything_running = is_everything_running();

        self.recompute_results();

        let (x, y) = active_monitor_bar_pos(BAR_WIDTH, ctx.pixels_per_point());
        let height = self.target_height();

        ctx.send_viewport_cmd(egui::ViewportCommand::OuterPosition(egui::pos2(x, y)));
        ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(egui::vec2(BAR_WIDTH, height)));
        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
        ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
        ctx.request_repaint();
    }

    fn hide_bar(&mut self, ctx: &egui::Context) {
        self.visible = false;
        self.recording = RecordingTarget::None;
        self.hotkey_ctrl.set_paused(false);
        self.preview_key.clear();
        self.loaded_preview = LoadedPreview::None;
        self.adding_quicklink = false;
        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
        trim_working_set();
    }

    fn section_count(&self) -> usize {
        let mut count = 0usize;
        let mut prev: Option<&'static str> = None;
        for r in &self.results {
            let s = r.section_label();
            if prev != Some(s) {
                count += 1;
                prev = Some(s);
            }
        }
        count
    }

    fn target_height(&self) -> f32 {
        match self.mode {
            ViewMode::Settings => 460.0,
            ViewMode::Clipboard => {
                if self.results.is_empty() {
                    112.0
                } else {
                    420.0
                }
            }
            ViewMode::Search => {
                let extra_add = if self.adding_quicklink { 34.0 } else { 0.0 };
                let stay_expanded =
                    !self.results.is_empty() || !self.query.trim().is_empty() || self.tab != SearchTab::All;
                if !stay_expanded {
                    BAR_EMPTY_HEIGHT + extra_add
                } else {
                    450.0 + extra_add
                }
            }
        }
    }

    fn recompute_results(&mut self) {
        self.results.clear();
        let q = self.query.trim();

        if self.mode == ViewMode::Clipboard || q.starts_with("cb ") || q == "cb" {
            let filter = if let Some(rest) = q.strip_prefix("cb") {
                rest.trim()
            } else {
                q
            };
            let entries = self.clipboard.snapshot();
            for entry in entries {
                if filter.is_empty()
                    || entry
                        .text
                        .to_lowercase()
                        .contains(&filter.to_lowercase())
                {
                    self.results.push(ResultItem::Clipboard(entry));
                    if self.results.len() >= MAX_RESULTS {
                        break;
                    }
                }
            }
            self.selected = self.selected.min(self.results.len().saturating_sub(1));
            return;
        }

        if self.mode == ViewMode::Search {
            if q.eq_ignore_ascii_case("wtf??") {
                self.results.push(ResultItem::CreatorCredit(decode_credit()));
            }
            if let Some(note_text) = q.strip_prefix("note ") {
                let trimmed = note_text.trim();
                if !trimmed.is_empty() {
                    self.results.push(ResultItem::PinNote(trimmed.to_string()));
                }
            }
        }

        let (_, needle, explicit_file_mode) = parse_file_query(q);
        let show_apps = self.tab == SearchTab::Apps || (self.tab == SearchTab::All && !explicit_file_mode);

        if show_apps {
            if !q.is_empty()
                && ("settings".starts_with(&q.to_lowercase()) || q.eq_ignore_ascii_case("prefs"))
            {
                self.results.push(ResultItem::OpenSettings);
            }
            if !q.is_empty()
                && ("reindex".starts_with(&q.to_lowercase()) || "refresh".starts_with(&q.to_lowercase()))
            {
                self.results.push(ResultItem::Reindex);
            }

            if needle.is_empty() && self.tab == SearchTab::Apps {
                for app in self.apps.iter().take(MAX_RESULTS) {
                    self.results.push(ResultItem::App(app.clone()));
                }
            } else if !needle.is_empty() {
                let pattern = Pattern::parse(needle, CaseMatching::Ignore, Normalization::Smart);
                let mut buf = Vec::new();
                let mut scored_apps: Vec<(u32, &AppEntry)> = self
                    .apps
                    .iter()
                    .filter_map(|app| {
                        let hay = Utf32Str::new(&app.name, &mut buf);
                        pattern
                            .score(hay, &mut self.matcher)
                            .map(|score| (score, app))
                    })
                    .collect();

                scored_apps.sort_by(|a, b| b.0.cmp(&a.0));
                let app_cap = if self.tab == SearchTab::Apps {
                    MAX_RESULTS
                } else {
                    3
                };
                for (_, app) in scored_apps.into_iter().take(app_cap) {
                    self.results.push(ResultItem::App(app.clone()));
                }
            }
        }

        if self.tab != SearchTab::Apps {
            for f in &self.file_results {
                if self.results.len() >= MAX_RESULTS {
                    break;
                }
                self.results.push(ResultItem::File(f.clone()));
            }
        }

        self.selected = self.selected.min(self.results.len().saturating_sub(1));
    }

    fn schedule_file_search(&mut self) {
        if self.mode != ViewMode::Search || self.tab == SearchTab::Apps {
            self.file_results.clear();
            return;
        }
        let q = self.query.trim().to_string();
        if q.starts_with("cb") {
            self.file_results.clear();
            return;
        }
        let (_, needle, explicit_filter) = parse_file_query(&q);
        let tab_has_filter = self.tab != SearchTab::All;
        if !tab_has_filter && !explicit_filter && needle.len() < 2 {
            self.file_results.clear();
            return;
        }
        self.pending_file_query = Some((q, self.tab));
        self.last_file_query_at = Some(Instant::now());
    }

    fn pump_background(&mut self, ctx: &egui::Context) {
        while let Ok(indexed_apps) = self.apps_rx.try_recv() {
            self.apps = indexed_apps;
            self.recompute_results();
            if self.visible {
                ctx.request_repaint();
            } else {
                trim_working_set();
            }
        }

        while let Ok(sig) = self.signal_rx.try_recv() {
            match sig {
                AppSignal::Hotkey(HotkeyEvent::ToggleSearch) => {
                    if self.visible && self.mode == ViewMode::Search {
                        self.hide_bar(ctx);
                    } else {
                        self.show_bar(ctx, ViewMode::Search);
                    }
                }
                AppSignal::Hotkey(HotkeyEvent::ToggleClipboard) => {
                    if self.visible && self.mode == ViewMode::Clipboard {
                        self.hide_bar(ctx);
                    } else {
                        self.show_bar(ctx, ViewMode::Clipboard);
                    }
                }
                AppSignal::OpenSearch => self.show_bar(ctx, ViewMode::Search),
                AppSignal::OpenClipboard => self.show_bar(ctx, ViewMode::Clipboard),
                AppSignal::OpenSettings => self.show_bar(ctx, ViewMode::Settings),
            }
        }

        if let Some((q, tab)) = self.pending_file_query.clone() {
            if let Some(at) = self.last_file_query_at {
                if at.elapsed() >= Duration::from_millis(35) {
                    self.pending_file_query = None;
                    let tx = self.file_tx.clone();
                    let local = self.local_files.clone();
                    let use_everything = self.config.enable_everything;
                    std::thread::spawn(move || {
                        let hits = search_files(
                            &q,
                            tab.file_filter(),
                            &local,
                            use_everything,
                            MAX_RESULTS,
                        );
                        let _ = tx.send((q, tab, hits));
                    });
                }
            }
        }

        while let Ok((q, tab, hits)) = self.file_rx.try_recv() {
            if q == self.query.trim() && tab == self.tab {
                self.file_results = hits;
                self.recompute_results();
                ctx.request_repaint();
            }
        }

        while let Ok(data) = self.preview_rx.try_recv() {
            match data {
                PreviewData::Image {
                    path,
                    width,
                    height,
                    rgba,
                } => {
                    if path == self.preview_key {
                        let color_img =
                            egui::ColorImage::from_rgba_unmultiplied([width, height], &rgba);
                        let tex = ctx.load_texture(
                            format!("prev:{path}"),
                            color_img,
                            egui::TextureOptions::LINEAR,
                        );
                        self.loaded_preview = LoadedPreview::Image { path, tex };
                        ctx.request_repaint();
                    }
                }
                PreviewData::Text {
                    path,
                    snippet,
                    size_label,
                } => {
                    if path == self.preview_key {
                        self.loaded_preview = LoadedPreview::Text {
                            snippet,
                            size_label,
                        };
                        ctx.request_repaint();
                    }
                }
                PreviewData::Meta { path, info } => {
                    if path == self.preview_key {
                        self.loaded_preview = LoadedPreview::Meta { info };
                        ctx.request_repaint();
                    }
                }
            }
        }

        while let Ok(extracted) = self.icon_rx.try_recv() {
            self.icon_pending.remove(&extracted.key);
            if self.icon_cache.len() >= 64 {
                self.icon_cache.clear();
            }
            let tex = ctx.load_texture(
                format!("ico:{}", extracted.key),
                to_color_image(&extracted),
                egui::TextureOptions::LINEAR,
            );
            self.icon_cache.insert(extracted.key, Some(tex));
            ctx.request_repaint();
        }

        self.ensure_icons_for_results();
        self.ensure_preview_for_selected();
    }

    fn ensure_icons_for_results(&mut self) {
        for item in &self.results {
            let (key, is_uwp) = match item {
                ResultItem::App(a) => (a.target.clone(), a.is_uwp),
                ResultItem::File(f) => (f.path.clone(), false),
                _ => continue,
            };
            if self.icon_cache.contains_key(&key) || self.icon_pending.contains(&key) {
                continue;
            }
            self.icon_pending.insert(key.clone());
            let tx = self.icon_tx.clone();
            std::thread::spawn(move || {
                if let Some(ico) = extract_icon_rgba(&key, is_uwp) {
                    let _ = tx.send(ico);
                }
            });
        }
    }

    fn ensure_preview_for_selected(&mut self) {
        let Some(item) = self.results.get(self.selected) else {
            self.preview_key.clear();
            self.loaded_preview = LoadedPreview::None;
            return;
        };

        let key = match item {
            ResultItem::CreatorCredit(_) => "sys:creator".to_string(),
            ResultItem::PinNote(text) => format!("note:{text}"),
            ResultItem::File(f) => f.path.clone(),
            ResultItem::Clipboard(c) => format!("clip:{}", c.timestamp_secs),
            ResultItem::App(a) => format!("app:{}", a.name),
            ResultItem::OpenSettings => "sys:settings".to_string(),
            ResultItem::Reindex => "sys:reindex".to_string(),
        };

        if key == self.preview_key {
            return;
        }
        self.preview_key = key.clone();
        self.active_share = None;
        self.share_error = None;

        match item {
            ResultItem::CreatorCredit(credit) => {
                let bytes = include_bytes!("../assets/logo.png");
                let tx = self.preview_tx.clone();
                let credit_owned = credit.clone();
                self.loaded_preview = LoadedPreview::Meta {
                    info: format!("{credit_owned}\n\nWhereTF v0.1.0\nPress Enter to copy."),
                };
                std::thread::spawn(move || {
                    if let Ok(img) = image::load_from_memory(bytes) {
                        let thumb = img.resize(160, 160, image::imageops::FilterType::Triangle);
                        let rgba = thumb.to_rgba8();
                        let (w, h) = rgba.dimensions();
                        let _ = tx.send(PreviewData::Image {
                            path: "sys:creator".to_string(),
                            width: w as usize,
                            height: h as usize,
                            rgba: rgba.into_raw(),
                        });
                    }
                });
            }
            ResultItem::PinNote(text) => {
                self.loaded_preview = LoadedPreview::Meta {
                    info: format!("Pin Sticky Note to corner:\n\n\"{text}\"\n\nClick note to copy, Edit to change, × to dismiss."),
                };
            }
            ResultItem::File(f) => {
                let path = f.path.clone();
                let is_dir = f.is_dir;
                let tx = self.preview_tx.clone();
                self.loaded_preview = LoadedPreview::Meta {
                    info: "Loading preview...".to_string(),
                };
                std::thread::spawn(move || {
                    if let Some(data) = build_file_preview(&path, is_dir) {
                        let _ = tx.send(data);
                    }
                });
            }
            ResultItem::Clipboard(c) => {
                self.loaded_preview = LoadedPreview::Text {
                    snippet: c.text.chars().take(600).collect(),
                    size_label: format!("{} chars", c.text.chars().count()),
                };
            }
            ResultItem::App(a) => {
                self.loaded_preview = LoadedPreview::Meta {
                    info: format!("{}\n\n{}", a.name, a.target),
                };
            }
            ResultItem::OpenSettings => {
                self.loaded_preview = LoadedPreview::Meta {
                    info: "Configure hotkeys, theme, blur, startup & file index.".to_string(),
                };
            }
            ResultItem::Reindex => {
                self.loaded_preview = LoadedPreview::Meta {
                    info: "Re-scan installed apps and local files right now.".to_string(),
                };
            }
        }
    }

    fn activate_selected(&mut self, ctx: &egui::Context, reveal_folder: bool) {
        let Some(item) = self.results.get(self.selected).cloned() else {
            return;
        };
        match item {
            ResultItem::CreatorCredit(credit) => {
                write_clipboard_text(&format!("WhereTF — {credit}"));
                self.hide_bar(ctx);
            }
            ResultItem::PinNote(text) => {
                if let Ok(mut state) = self.sticky_notes.lock() {
                    let id = self.next_note_id;
                    self.next_note_id += 1;
                    state.notes.push(StickyNote {
                        id,
                        text,
                        copied_until: None,
                    });
                    save_sticky_notes(&state.notes);
                }
                self.render_sticky_notes_viewport(ctx);
                self.hide_bar(ctx);
            }
            ResultItem::App(app) => {
                self.hide_bar(ctx);
                launch_app(&app);
            }
            ResultItem::File(file) => {
                self.hide_bar(ctx);
                if reveal_folder {
                    reveal_in_explorer(&file.path);
                } else {
                    open_path(&file.path);
                }
            }
            ResultItem::Clipboard(clip) => {
                write_clipboard_text(&clip.text);
                self.hide_bar(ctx);
            }
            ResultItem::OpenSettings => {
                self.mode = ViewMode::Settings;
                self.last_applied_height = 0.0;
            }
            ResultItem::Reindex => {
                self.trigger_reindex();
                self.hide_bar(ctx);
            }
        }
    }

    fn handle_hotkey_recording(&mut self, ctx: &egui::Context) {
        if self.recording == RecordingTarget::None {
            return;
        }
        let target = self.recording;
        ctx.input(|i| {
            for ev in &i.events {
                if let egui::Event::Key {
                    key,
                    pressed: true,
                    modifiers,
                    ..
                } = ev
                {
                    if *key == egui::Key::Escape {
                        self.recording = RecordingTarget::None;
                        self.hotkey_ctrl.set_paused(false);
                        return;
                    }
                    if let Some(vk) = egui_key_to_vk(*key) {
                        if modifiers.alt || modifiers.ctrl || modifiers.mac_cmd || modifiers.command
                        {
                            let spec = HotkeySpec {
                                win: false,
                                alt: modifiers.alt,
                                ctrl: modifiers.ctrl,
                                shift: modifiers.shift,
                                vk,
                            };
                            match target {
                                RecordingTarget::Search => self.config.search_hotkey = spec,
                                RecordingTarget::Clipboard => self.config.clipboard_hotkey = spec,
                                RecordingTarget::None => {}
                            }
                            self.hotkey_ctrl.update_hotkeys(
                                self.config.search_hotkey.clone(),
                                self.config.clipboard_hotkey.clone(),
                            );
                            let _ = self.config.save();
                            self.recording = RecordingTarget::None;
                            self.hotkey_ctrl.set_paused(false);
                        }
                    }
                }
            }
        });
    }
}

impl eframe::App for WhereTfApp {
    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        [0.0, 0.0, 0.0, 0.0]
    }

    fn update(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        if !self.initialized_hwnd {
            self.initialized_hwnd = true;
            let hwnd = hwnd_from_frame(frame);
            self.wake.register(ctx.clone(), hwnd);
            self.pump_background(ctx);
            if !self.visible {
                ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
                self.render_sticky_notes_viewport(ctx);
                trim_working_set();
                return;
            }
        }

        self.pump_background(ctx);

        if let Some(ref mut share) = self.active_share {
            let dl = share
                .session
                .downloads
                .load(std::sync::atomic::Ordering::SeqCst);
            if dl > 0 && share.downloaded_at.is_none() {
                share.downloaded_at = Some(Instant::now());
            }
            let done_wait = share
                .downloaded_at
                .map(|t| t.elapsed() >= Duration::from_millis(1200))
                .unwrap_or(false);
            if share.session.is_expired() || done_wait {
                self.active_share = None;
            } else {
                ctx.request_repaint_after(Duration::from_millis(500));
            }
        }

        self.render_sticky_notes_viewport(ctx);

        if !self.visible {
            return;
        }

        ctx.request_repaint_after(Duration::from_millis(250));

        let is_focused = ctx.input(|i| i.focused);
        if is_focused {
            self.had_focus = true;
        }
        if self.mode != ViewMode::Settings
            && self.had_focus
            && !is_focused
            && !self.focus_input
            && self.opened_at.elapsed() > Duration::from_millis(250)
        {
            self.hide_bar(ctx);
            return;
        }

        if self.recording == RecordingTarget::None {
            if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
                if self.mode == ViewMode::Settings {
                    self.mode = ViewMode::Search;
                    self.focus_input = true;
                    self.last_applied_height = 0.0;
                } else {
                    self.hide_bar(ctx);
                    return;
                }
            }
            if ctx.input(|i| i.modifiers.ctrl && i.key_pressed(egui::Key::Comma)) {
                self.mode = if self.mode == ViewMode::Settings {
                    ViewMode::Search
                } else {
                    ViewMode::Settings
                };
                self.last_applied_height = 0.0;
            }
            if self.mode == ViewMode::Search && ctx.input(|i| i.key_pressed(egui::Key::Tab)) {
                let shift = ctx.input(|i| i.modifiers.shift);
                self.tab = if shift {
                    self.tab.prev()
                } else {
                    self.tab.next()
                };
                self.selected = 0;
                self.recompute_results();
                self.schedule_file_search();
                self.focus_input = true;
            }
            if self.mode == ViewMode::Search
                && ctx.input(|i| i.modifiers.ctrl && i.key_pressed(egui::Key::S))
            {
                self.start_share_for_selected(ctx);
            }
        } else {
            self.handle_hotkey_recording(ctx);
        }

        let target_h = self.target_height();
        let size_changed = (target_h - self.last_applied_height).abs() > 0.5;
        if size_changed {
            ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(egui::vec2(
                BAR_WIDTH, target_h,
            )));
            self.last_applied_height = target_h;
        }

        if self.effects_dirty {
            if let Some(hwnd) = hwnd_from_frame(frame) {
                apply_window_effects(hwnd, self.config.blur_enabled);
                force_foreground(hwnd);
                self.effects_dirty = false;
            }
        }

        let palette = self.palette.clone();
        let panel_frame = egui::Frame::new()
            .fill(palette.surface)
            .stroke(egui::Stroke::new(1.0_f32, palette.border))
            .corner_radius(CORNER_RADIUS)
            .inner_margin(egui::Margin::symmetric(14, 10));

        egui::CentralPanel::default()
            .frame(panel_frame)
            .show(ctx, |ui| match self.mode {
                ViewMode::Settings => self.render_settings(ui, ctx),
                ViewMode::Search | ViewMode::Clipboard => self.render_search_bar(ui, ctx),
            });
    }
}

impl WhereTfApp {
    fn render_search_bar(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let palette = self.palette.clone();

        if !self.results.is_empty() {
            if ctx.input(|i| i.key_pressed(egui::Key::ArrowDown)) {
                self.selected = (self.selected + 1) % self.results.len();
            }
            if ctx.input(|i| i.key_pressed(egui::Key::ArrowUp)) {
                self.selected = if self.selected == 0 {
                    self.results.len() - 1
                } else {
                    self.selected - 1
                };
            }
            if ctx.input(|i| i.key_pressed(egui::Key::Enter)) {
                let reveal = ctx.input(|i| i.modifiers.ctrl);
                self.activate_selected(ctx, reveal);
                return;
            }
        }

        // Top search input row
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 10.0;

            let badge = if self.mode == ViewMode::Clipboard {
                "CB"
            } else {
                ">"
            };
            ui.label(
                egui::RichText::new(badge)
                    .size(18.0)
                    .strong()
                    .color(palette.accent),
            );

            let hint = if self.mode == ViewMode::Clipboard {
                "Search clipboard..."
            } else {
                "WhereTF"
            };

            let edit = egui::TextEdit::singleline(&mut self.query)
                .hint_text(egui::RichText::new(hint).color(palette.text_muted))
                .font(egui::FontId::proportional(19.0))
                .text_color(palette.text_primary)
                .frame(false)
                .desired_width(BAR_WIDTH - 120.0);

            let resp = ui.add(edit);
            if self.focus_input {
                resp.request_focus();
                self.focus_input = false;
            }

            if self.query != self.last_query {
                self.last_query = self.query.clone();
                self.selected = 0;
                self.recompute_results();
                self.schedule_file_search();
            }

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui
                    .add(
                        egui::Button::new(
                            egui::RichText::new("⚙")
                                .size(15.0)
                                .color(palette.text_muted),
                        )
                        .frame(false),
                    )
                    .on_hover_text("Settings (Ctrl+,)")
                    .clicked()
                {
                    self.mode = ViewMode::Settings;
                    self.last_applied_height = 0.0;
                }
            });
        });

        // Filter pills row (Search mode only)
        if self.mode == ViewMode::Search {
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                for tab in SearchTab::ALL_TABS {
                    let active = self.tab == tab;
                    let fill = if active {
                        palette.selection
                    } else {
                        palette.surface_pill
                    };
                    let text_col = if active {
                        palette.text_primary
                    } else {
                        palette.text_muted
                    };
                    let btn = egui::Button::new(
                        egui::RichText::new(tab.label()).size(11.5).color(text_col),
                    )
                    .fill(fill)
                    .corner_radius(8.0)
                    .stroke(egui::Stroke::NONE);

                    if ui.add(btn).clicked() {
                        self.tab = tab;
                        self.selected = 0;
                        self.recompute_results();
                        self.schedule_file_search();
                        self.focus_input = true;
                    }
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(
                        egui::RichText::new("Tab")
                            .size(10.5)
                            .color(palette.text_muted),
                    );
                });
            });

            // Quicklinks row: [ Normal | Incognito ] + quickbuttons + [ + ]
            ui.add_space(5.0);
            let mut open_link: Option<QuickLink> = None;
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;

                let incog = self.config.incognito_mode;
                let mode_label = if incog { "Incognito" } else { "Normal" };
                let mode_fill = if incog {
                    palette.selection
                } else {
                    palette.surface_pill
                };
                let mode_text = if incog {
                    palette.text_primary
                } else {
                    palette.text_muted
                };
                if ui
                    .add(
                        egui::Button::new(
                            egui::RichText::new(mode_label).size(11.0).color(mode_text),
                        )
                        .fill(mode_fill)
                        .corner_radius(7.0)
                        .stroke(egui::Stroke::NONE),
                    )
                    .on_hover_text("Toggle Normal / Incognito browser mode")
                    .clicked()
                {
                    self.config.incognito_mode = !self.config.incognito_mode;
                    let _ = self.config.save();
                }

                ui.label(
                    egui::RichText::new("|")
                        .size(11.0)
                        .color(palette.text_muted),
                );

                for link in &self.config.quicklinks {
                    let btn = egui::Button::new(
                        egui::RichText::new(&link.name)
                            .size(11.5)
                            .color(palette.text_primary),
                    )
                    .fill(palette.surface_pill)
                    .corner_radius(7.0)
                    .stroke(egui::Stroke::NONE);

                    if ui
                        .add(btn)
                        .on_hover_text("Open (uses search text if typed)")
                        .clicked()
                    {
                        open_link = Some(link.clone());
                    }
                }

                let plus_fill = if self.adding_quicklink {
                    palette.selection
                } else {
                    palette.surface_pill
                };
                if ui
                    .add(
                        egui::Button::new(
                            egui::RichText::new("+").size(12.0).color(palette.text_primary),
                        )
                        .fill(plus_fill)
                        .corner_radius(7.0)
                        .stroke(egui::Stroke::NONE),
                    )
                    .on_hover_text("Add custom quicklink")
                    .clicked()
                {
                    self.adding_quicklink = !self.adding_quicklink;
                }
            });

            if let Some(link) = open_link {
                let q = self.query.clone();
                let incog = self.config.incognito_mode;
                self.hide_bar(ctx);
                open_quicklink(&link, &q, incog);
                return;
            }

            if self.adding_quicklink {
                ui.add_space(5.0);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    ui.add(
                        egui::TextEdit::singleline(&mut self.new_link_name)
                            .hint_text("Name (e.g. GitHub)")
                            .desired_width(140.0),
                    );
                    ui.add(
                        egui::TextEdit::singleline(&mut self.new_link_url)
                            .hint_text("URL (use {query} for search)")
                            .desired_width(340.0),
                    );
                    let can_save =
                        !self.new_link_name.trim().is_empty() && !self.new_link_url.trim().is_empty();
                    if ui
                        .add_enabled(can_save, egui::Button::new("Add"))
                        .clicked()
                    {
                        self.config.quicklinks.push(QuickLink {
                            name: self.new_link_name.trim().to_string(),
                            url: self.new_link_url.trim().to_string(),
                        });
                        let _ = self.config.save();
                        self.new_link_name.clear();
                        self.new_link_url.clear();
                        self.adding_quicklink = false;
                        self.focus_input = true;
                    }
                    if ui.button("Cancel").clicked() {
                        self.adding_quicklink = false;
                        self.focus_input = true;
                    }
                });
            }
        }

        if self.mode == ViewMode::Clipboard && self.results.is_empty() {
            ui.add_space(10.0);
            ui.label(
                egui::RichText::new("Clipboard history is empty. Copy any text to see it here.")
                    .size(13.0)
                    .color(palette.text_muted),
            );
            return;
        }

        if self.results.is_empty() {
            return;
        }

        ui.add_space(6.0);
        ui.separator();
        ui.add_space(4.0);

        let results = self.results.clone();
        let mut clicked_idx: Option<usize> = None;

        ui.horizontal_top(|ui| {
            // Left column: Results list
            ui.allocate_ui_with_layout(
                egui::vec2(416.0, ui.available_height()),
                egui::Layout::top_down(egui::Align::LEFT),
                |ui| {
                    let mut last_section: Option<&'static str> = None;
                    for (idx, item) in results.iter().enumerate() {
                        let section = item.section_label();
                        if last_section != Some(section) {
                            ui.add_space(2.0);
                            ui.label(
                                egui::RichText::new(section)
                                    .size(10.0)
                                    .strong()
                                    .color(palette.text_muted),
                            );
                            last_section = Some(section);
                        }

                        let is_sel = idx == self.selected;
                        let row_bg = if is_sel {
                            palette.selection
                        } else {
                            egui::Color32::TRANSPARENT
                        };

                        let (title, subtitle, tag, icon_key) = match item {
                            ResultItem::CreatorCredit(credit) => {
                                (credit.as_str(), "WhereTF v0.1.0", "WTF", None)
                            }
                            ResultItem::PinNote(text) => {
                                (text.as_str(), "Pin to corner", "NOTE", None)
                            }
                            ResultItem::App(a) => {
                                (a.name.as_str(), a.subtitle.as_str(), "APP", Some(a.target.as_str()))
                            }
                            ResultItem::File(f) => (
                                f.name.as_str(),
                                f.path.as_str(),
                                if f.is_dir { "DIR" } else { "FILE" },
                                Some(f.path.as_str()),
                            ),
                            ResultItem::Clipboard(c) => {
                                let single_line = c.text.lines().next().unwrap_or("").trim();
                                (single_line, "Copy", "CLIP", None)
                            }
                            ResultItem::OpenSettings => {
                                ("WhereTF Settings", "Hotkeys & theme", "SYS", None)
                            }
                            ResultItem::Reindex => {
                                ("Refresh App & File Index", "Re-scan now", "SYS", None)
                            }
                        };

                        let cached_tex = icon_key
                            .and_then(|k| self.icon_cache.get(k))
                            .and_then(|opt| opt.as_ref());

                        let frame_resp = egui::Frame::new()
                            .fill(row_bg)
                            .corner_radius(6.0)
                            .inner_margin(egui::Margin::symmetric(8, 6))
                            .show(ui, |ui| {
                                ui.set_min_width(ui.available_width());
                                ui.horizontal(|ui| {
                                    if let Some(tex) = cached_tex {
                                        ui.image((tex.id(), egui::vec2(18.0, 18.0)));
                                    } else {
                                        ui.label(
                                            egui::RichText::new(tag)
                                                .size(10.0)
                                                .strong()
                                                .color(if is_sel {
                                                    palette.accent
                                                } else {
                                                    palette.text_muted
                                                }),
                                        );
                                    }
                                    ui.add_space(6.0);
                                    ui.label(
                                        egui::RichText::new(truncate_str(title, 26))
                                            .size(13.5)
                                            .color(palette.text_primary),
                                    );
                                    ui.with_layout(
                                        egui::Layout::right_to_left(egui::Align::Center),
                                        |ui| {
                                            ui.label(
                                                egui::RichText::new(truncate_str(subtitle, 16))
                                                    .size(10.5)
                                                    .color(palette.text_muted),
                                            );
                                        },
                                    );
                                });
                            })
                            .response;

                        let click_resp = ui.interact(
                            frame_resp.rect,
                            ui.make_persistent_id(("res_row", idx)),
                            egui::Sense::click(),
                        );
                        if click_resp.hovered() {
                            self.selected = idx;
                        }
                        if click_resp.clicked() {
                            clicked_idx = Some(idx);
                        }
                    }
                },
            );

            ui.add_space(8.0);
            ui.separator();
            ui.add_space(8.0);

            // Right column: Quick Preview
            ui.allocate_ui_with_layout(
                egui::vec2(ui.available_width(), ui.available_height()),
                egui::Layout::top_down(egui::Align::LEFT),
                |ui| {
                    self.render_preview_pane(ui, ctx);
                },
            );
        });

        if let Some(idx) = clicked_idx {
            self.selected = idx;
            let reveal = ctx.input(|i| i.modifiers.ctrl);
            self.activate_selected(ctx, reveal);
        }
    }

    fn start_share_for_selected(&mut self, ctx: &egui::Context) {
        let Some(ResultItem::File(file)) = self.results.get(self.selected).cloned() else {
            return;
        };
        if file.is_dir {
            self.share_error = Some("Only files can be shared.".to_string());
            return;
        }
        std::thread::spawn(|| {
            ensure_firewall_rule_once();
        });
        match start_share(&file.path) {
            Ok(session) => {
                let qr_tex = ctx.load_texture(
                    format!("qr:{}", session.url),
                    session.to_color_image(),
                    egui::TextureOptions::NEAREST,
                );
                self.active_share = Some(ActiveShare {
                    session,
                    qr_tex,
                    downloaded_at: None,
                });
                self.share_error = None;
            }
            Err(e) => {
                self.share_error = Some(e);
            }
        }
    }

    fn render_sticky_notes_viewport(&mut self, ctx: &egui::Context) {
        let sticky_id = egui::ViewportId::from_hash_of("wheretf_sticky_notes");
        let count = self.sticky_notes.lock().map(|s| s.notes.len()).unwrap_or(0);
        if count == 0 {
            ctx.send_viewport_cmd_to(sticky_id, egui::ViewportCommand::Close);
            return;
        }

        let width = 270.0_f32;
        let height = (24.0 + count as f32 * 44.0).min(380.0);
        let (x, y) = primary_monitor_top_right_pos(width, ctx.pixels_per_point());
        let state_arc = self.sticky_notes.clone();
        let palette = self.palette.clone();

        let builder = egui::ViewportBuilder::default()
            .with_title("WhereTF Sticky Notes")
            .with_position([x, y])
            .with_inner_size([width, height])
            .with_decorations(false)
            .with_transparent(true)
            .with_always_on_top()
            .with_taskbar(false)
            .with_resizable(false);

        ctx.show_viewport_deferred(sticky_id, builder, move |ctx, _class| {
            let panel = egui::Frame::new()
                .fill(palette.surface)
                .stroke(egui::Stroke::new(1.0_f32, palette.border))
                .corner_radius(CORNER_RADIUS)
                .inner_margin(egui::Margin::symmetric(10, 8));

            egui::CentralPanel::default().frame(panel).show(ctx, |ui| {
                ui.label(
                    egui::RichText::new("STICKY NOTES")
                        .size(9.5)
                        .strong()
                        .color(palette.text_muted),
                );
                ui.add_space(4.0);

                let mut remove_id: Option<u64> = None;
                let mut start_edit: Option<(u64, String)> = None;
                let mut commit_edit = false;
                let mut cancel_edit = false;
                let mut any_copied = false;

                if let Ok(mut state) = state_arc.lock() {
                    let editing_id = state.editing_id;
                    let mut edit_buf = std::mem::take(&mut state.edit_buf);
                    for note in state.notes.iter_mut() {
                        let is_editing = editing_id == Some(note.id);
                        let is_copied = note
                            .copied_until
                            .map(|t| Instant::now() < t)
                            .unwrap_or(false);
                        if is_copied {
                            any_copied = true;
                        }

                        egui::Frame::new()
                            .fill(palette.surface_pill)
                            .corner_radius(6.0)
                            .inner_margin(egui::Margin::symmetric(8, 5))
                            .show(ui, |ui| {
                                ui.set_min_width(ui.available_width());
                                ui.horizontal(|ui| {
                                    if is_editing {
                                        let edit_resp = ui.add(
                                            egui::TextEdit::singleline(&mut edit_buf)
                                                .desired_width(175.0),
                                        );
                                        edit_resp.request_focus();
                                        if ctx.input(|i| i.key_pressed(egui::Key::Enter)) {
                                            commit_edit = true;
                                        }
                                        if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
                                            cancel_edit = true;
                                        }
                                        if ui.small_button("Ok").clicked() {
                                            commit_edit = true;
                                        }
                                    } else {
                                        let label_text = if is_copied {
                                            "Copied!"
                                        } else {
                                            note.text.as_str()
                                        };
                                        let resp = ui.add(
                                            egui::Button::new(
                                                egui::RichText::new(truncate_str(label_text, 22))
                                                    .size(12.0)
                                                    .color(palette.text_primary),
                                            )
                                            .frame(false),
                                        );
                                        if resp.clicked() {
                                            write_clipboard_text(&note.text);
                                            note.copied_until =
                                                Some(Instant::now() + Duration::from_secs(1));
                                        }
                                        ui.with_layout(
                                            egui::Layout::right_to_left(egui::Align::Center),
                                            |ui| {
                                                if ui
                                                    .add(
                                                        egui::Button::new(
                                                            egui::RichText::new("×")
                                                                .size(13.0)
                                                                .color(palette.text_muted),
                                                        )
                                                        .frame(false),
                                                    )
                                                    .clicked()
                                                {
                                                    remove_id = Some(note.id);
                                                }
                                                if ui
                                                    .add(
                                                        egui::Button::new(
                                                            egui::RichText::new("edit")
                                                                .size(10.0)
                                                                .color(palette.text_muted),
                                                        )
                                                        .frame(false),
                                                    )
                                                    .clicked()
                                                {
                                                    start_edit = Some((note.id, note.text.clone()));
                                                }
                                            },
                                        );
                                    }
                                });
                            });
                        ui.add_space(3.0);
                    }
                    state.edit_buf = edit_buf;

                    if any_copied {
                        ctx.request_repaint_after(Duration::from_millis(350));
                    }
                    if let Some((id, txt)) = start_edit {
                        state.editing_id = Some(id);
                        state.edit_buf = txt;
                    }
                    if commit_edit {
                        if let Some(eid) = state.editing_id {
                            let new_txt = state.edit_buf.trim().to_string();
                            if !new_txt.is_empty() {
                                if let Some(n) = state.notes.iter_mut().find(|n| n.id == eid) {
                                    n.text = new_txt;
                                }
                                save_sticky_notes(&state.notes);
                            }
                        }
                        state.editing_id = None;
                        state.edit_buf.clear();
                    }
                    if cancel_edit {
                        state.editing_id = None;
                        state.edit_buf.clear();
                    }
                    if let Some(id) = remove_id {
                        state.notes.retain(|n| n.id != id);
                        save_sticky_notes(&state.notes);
                        if state.editing_id == Some(id) {
                            state.editing_id = None;
                            state.edit_buf.clear();
                        }
                        if state.notes.is_empty() {
                            ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
                            ctx.send_viewport_cmd(egui::ViewportCommand::OuterPosition(
                                egui::pos2(-32000.0, -32000.0),
                            ));
                            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                            trim_working_set();
                        }
                    }
                }
            });
        });
    }

    fn render_preview_pane(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let palette = self.palette.clone();

        if let Some(ref share) = self.active_share {
            ui.label(
                egui::RichText::new("LOCAL SHARE (WI-FI)")
                    .size(10.0)
                    .strong()
                    .color(palette.accent),
            );
            ui.add_space(6.0);

            let qr_side = ui.available_width().min(140.0);
            ui.image((share.qr_tex.id(), egui::vec2(qr_side, qr_side)));
            ui.add_space(6.0);

            ui.label(
                egui::RichText::new(truncate_str(&share.session.file_name, 26))
                    .size(11.5)
                    .strong()
                    .color(palette.text_primary),
            );
            ui.label(
                egui::RichText::new(&share.session.url)
                    .size(10.0)
                    .color(palette.text_muted),
            );
            let rem = share.session.remaining_secs();
            let dl = share
                .session
                .downloads
                .load(std::sync::atomic::Ordering::SeqCst);
            let status_text = if dl > 0 {
                "Sent! Closing QR...".to_string()
            } else {
                format!("{}:{:02} left • scan with phone", rem / 60, rem % 60)
            };
            ui.label(
                egui::RichText::new(status_text)
                    .size(10.5)
                    .color(palette.text_muted),
            );
            ui.add_space(4.0);
            if ui.small_button("Stop Sharing").clicked() {
                self.active_share = None;
            }
            return;
        }

        ui.label(
            egui::RichText::new("PREVIEW")
                .size(10.0)
                .strong()
                .color(palette.text_muted),
        );
        ui.add_space(6.0);

        match &self.loaded_preview {
            LoadedPreview::None => {
                ui.label(
                    egui::RichText::new("Select an item to preview")
                        .size(12.0)
                        .color(palette.text_muted),
                );
            }
            LoadedPreview::Image { tex, path } => {
                let avail_w = ui.available_width().min(210.0);
                let size = tex.size_vec2();
                let scale = (avail_w / size.x.max(1.0)).min(145.0 / size.y.max(1.0)).min(1.0);
                ui.image((tex.id(), size * scale));
                ui.add_space(6.0);
                ui.label(
                    egui::RichText::new(truncate_str(path, 52))
                        .size(10.5)
                        .color(palette.text_muted),
                );
            }
            LoadedPreview::Text {
                snippet,
                size_label,
            } => {
                ui.label(
                    egui::RichText::new(size_label)
                        .size(10.5)
                        .color(palette.text_muted),
                );
                ui.add_space(4.0);
                egui::Frame::new()
                    .fill(palette.surface_pill)
                    .corner_radius(6.0)
                    .inner_margin(egui::Margin::same(8))
                    .show(ui, |ui| {
                        ui.set_min_width(ui.available_width());
                        ui.label(
                            egui::RichText::new(snippet)
                                .size(11.0)
                                .color(palette.text_primary),
                        );
                    });
            }
            LoadedPreview::Meta { info } => {
                ui.label(
                    egui::RichText::new(info)
                        .size(11.5)
                        .color(palette.text_muted),
                );
            }
        }

        let is_shareable = matches!(
            self.results.get(self.selected),
            Some(ResultItem::File(f)) if !f.is_dir
        );
        if is_shareable {
            ui.add_space(8.0);
            if ui
                .add(
                    egui::Button::new(
                        egui::RichText::new("Share to Phone (Ctrl+S)")
                            .size(11.0)
                            .color(palette.text_primary),
                    )
                    .fill(palette.surface_pill)
                    .corner_radius(6.0)
                    .stroke(egui::Stroke::NONE),
                )
                .clicked()
            {
                self.start_share_for_selected(ctx);
            }
        }

        if let Some(ref err) = self.share_error {
            ui.add_space(4.0);
            ui.label(
                egui::RichText::new(err)
                    .size(10.5)
                    .color(egui::Color32::from_rgb(240, 110, 110)),
            );
        }
    }

    fn trigger_reindex(&self) {
        let tx = self.apps_tx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(index_apps());
        });
        self.local_files.refresh_async();
    }

    fn render_settings(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let palette = self.palette.clone();

        ui.horizontal(|ui| {
            ui.heading(
                egui::RichText::new("WhereTF Settings")
                    .size(18.0)
                    .color(palette.text_primary),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.button("Back (Esc)").clicked() {
                    self.mode = ViewMode::Search;
                    self.focus_input = true;
                    self.last_applied_height = 0.0;
                }
            });
        });

        ui.add_space(8.0);
        ui.separator();
        ui.add_space(8.0);

        egui::ScrollArea::vertical().show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 10.0;

            ui.label(egui::RichText::new("Hotkeys").strong().color(palette.accent));

            ui.horizontal(|ui| {
                ui.label(egui::RichText::new("Search Bar:").color(palette.text_primary));
                let label = if self.recording == RecordingTarget::Search {
                    "Press shortcut (Ctrl/Alt + Key)...".to_string()
                } else {
                    self.config.search_hotkey.display()
                };
                if ui.button(label).clicked() {
                    self.recording = RecordingTarget::Search;
                    self.hotkey_ctrl.set_paused(true);
                }
                if ui.small_button("Reset Win+Space").clicked() {
                    self.config.search_hotkey = AppConfig::default().search_hotkey;
                    self.hotkey_ctrl.update_hotkeys(
                        self.config.search_hotkey.clone(),
                        self.config.clipboard_hotkey.clone(),
                    );
                    let _ = self.config.save();
                }
            });

            ui.horizontal(|ui| {
                ui.label(egui::RichText::new("Clipboard History:").color(palette.text_primary));
                let label = if self.recording == RecordingTarget::Clipboard {
                    "Press shortcut (Ctrl/Alt + Key)...".to_string()
                } else {
                    self.config.clipboard_hotkey.display()
                };
                if ui.button(label).clicked() {
                    self.recording = RecordingTarget::Clipboard;
                    self.hotkey_ctrl.set_paused(true);
                }
            });

            ui.separator();

            ui.label(
                egui::RichText::new("Appearance")
                    .strong()
                    .color(palette.accent),
            );

            let mut theme_changed = false;
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new("Theme:").color(palette.text_primary));
                for (mode, label) in [(ThemeMode::Dark, "Dark"), (ThemeMode::Light, "Light")] {
                    if ui
                        .selectable_value(&mut self.config.theme_mode, mode, label)
                        .clicked()
                    {
                        theme_changed = true;
                    }
                }
            });

            if ui
                .checkbox(&mut self.config.blur_enabled, "Enable Windows 11 Acrylic Blur")
                .changed()
            {
                self.effects_dirty = true;
                let _ = self.config.save();
            }

            if ui
                .add(
                    egui::Slider::new(&mut self.config.surface_opacity, 0.45..=0.98)
                        .text("Surface Opacity"),
                )
                .changed()
            {
                theme_changed = true;
            }

            if theme_changed {
                self.palette =
                    ThemePalette::from_config(self.config.theme_mode, self.config.surface_opacity);
                let _ = self.config.save();
                ctx.request_repaint();
            }

            ui.separator();

            ui.label(
                egui::RichText::new("System & Providers")
                    .strong()
                    .color(palette.accent),
            );

            if ui
                .checkbox(
                    &mut self.config.launch_at_startup,
                    "Launch WhereTF at Windows startup",
                )
                .changed()
            {
                set_launch_at_startup(self.config.launch_at_startup);
                let _ = self.config.save();
            }

            ui.separator();

            ui.horizontal(|ui| {
                ui.label(
                    egui::RichText::new("Quicklinks")
                        .strong()
                        .color(palette.accent),
                );
                if ui.small_button("Reset Defaults").clicked() {
                    self.config.quicklinks = QuickLink::defaults();
                    let _ = self.config.save();
                }
            });

            let mut remove_idx: Option<usize> = None;
            for (idx, link) in self.config.quicklinks.iter().enumerate() {
                ui.horizontal(|ui| {
                    ui.label(
                        egui::RichText::new(&link.name)
                            .size(12.5)
                            .color(palette.text_primary),
                    );
                    ui.label(
                        egui::RichText::new(truncate_str(&link.url, 42))
                            .size(11.0)
                            .color(palette.text_muted),
                    );
                    if ui.small_button("×").clicked() {
                        remove_idx = Some(idx);
                    }
                });
            }
            if let Some(idx) = remove_idx {
                self.config.quicklinks.remove(idx);
                let _ = self.config.save();
            }

            ui.horizontal(|ui| {
                if ui
                    .checkbox(&mut self.config.enable_everything, "Use Everything if running")
                    .changed()
                {
                    let _ = self.config.save();
                }
                let status = if self.everything_running {
                    "Everything connected"
                } else {
                    "Built-in deep index"
                };
                ui.label(
                    egui::RichText::new(format!(
                        "({status} • {} files)",
                        self.local_files.count()
                    ))
                    .color(palette.text_muted),
                );
                if ui.small_button("Refresh Index").clicked() {
                    self.trigger_reindex();
                }
            });

            ui.horizontal(|ui| {
                let mut max_items = self.config.max_clipboard_items as i32;
                if ui
                    .add(egui::Slider::new(&mut max_items, 20..=500).text("Clipboard Limit"))
                    .changed()
                {
                    self.config.max_clipboard_items = max_items as usize;
                    self.clipboard.set_max_items(self.config.max_clipboard_items);
                    let _ = self.config.save();
                }
                if ui.button("Clear History").clicked() {
                    self.clipboard.clear();
                }
            });
        });
    }
}

fn build_file_preview(path: &str, is_dir: bool) -> Option<PreviewData> {
    if is_dir {
        return Some(PreviewData::Meta {
            path: path.to_string(),
            info: format!("Folder\n\n{path}\n\nEnter: Open\nCtrl+Enter: Reveal"),
        });
    }

    let p = std::path::Path::new(path);
    let meta = std::fs::metadata(p).ok();
    let size_label = meta
        .as_ref()
        .map(|m| format_bytes(m.len()))
        .unwrap_or_else(|| "File".to_string());

    let ext = p
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
        .unwrap_or_default();

    if matches!(
        ext.as_str(),
        "png" | "jpg" | "jpeg" | "webp" | "bmp" | "gif"
    ) {
        if let Ok(img) = image::open(p) {
            let thumb = img.resize(220, 180, image::imageops::FilterType::Triangle);
            let rgba = thumb.to_rgba8();
            let (w, h) = rgba.dimensions();
            return Some(PreviewData::Image {
                path: path.to_string(),
                width: w as usize,
                height: h as usize,
                rgba: rgba.into_raw(),
            });
        }
    }

    if matches!(
        ext.as_str(),
        "txt" | "md" | "json" | "csv" | "log" | "toml" | "yaml" | "yml" | "xml" | "ini" | "rs"
            | "py" | "js" | "ts" | "html" | "css" | "c" | "cpp" | "h" | "ps1" | "bat" | "sh"
    ) {
        if let Ok(bytes) = std::fs::read(p) {
            let slice = &bytes[..bytes.len().min(1024)];
            let text = String::from_utf8_lossy(slice);
            let lines: Vec<&str> = text.lines().take(12).collect();
            return Some(PreviewData::Text {
                path: path.to_string(),
                snippet: lines.join("\n"),
                size_label,
            });
        }
    }

    Some(PreviewData::Meta {
        path: path.to_string(),
        info: format!("{size_label}\n\n{path}\n\nEnter: Open\nCtrl+Enter: Reveal"),
    })
}

fn format_bytes(b: u64) -> String {
    if b < 1024 {
        format!("{b} B")
    } else if b < 1024 * 1024 {
        format!("{:.1} KB", b as f64 / 1024.0)
    } else if b < 1024 * 1024 * 1024 {
        format!("{:.1} MB", b as f64 / (1024.0 * 1024.0))
    } else {
        format!("{:.2} GB", b as f64 / (1024.0 * 1024.0 * 1024.0))
    }
}

fn truncate_str(s: &str, max_chars: usize) -> String {
    let mut out = String::new();
    for (i, ch) in s.chars().enumerate() {
        if i >= max_chars {
            out.push('…');
            break;
        }
        out.push(ch);
    }
    out
}

fn egui_key_to_vk(key: egui::Key) -> Option<u32> {
    use egui::Key::*;
    Some(match key {
        Space => 0x20,
        Enter => 0x0D,
        Tab => 0x09,
        A => 0x41,
        B => 0x42,
        C => 0x43,
        D => 0x44,
        E => 0x45,
        F => 0x46,
        G => 0x47,
        H => 0x48,
        I => 0x49,
        J => 0x4A,
        K => 0x4B,
        L => 0x4C,
        M => 0x4D,
        N => 0x4E,
        O => 0x4F,
        P => 0x50,
        Q => 0x51,
        R => 0x52,
        S => 0x53,
        T => 0x54,
        U => 0x55,
        V => 0x56,
        W => 0x57,
        X => 0x58,
        Y => 0x59,
        Z => 0x5A,
        Num0 => 0x30,
        Num1 => 0x31,
        Num2 => 0x32,
        Num3 => 0x33,
        Num4 => 0x34,
        Num5 => 0x35,
        Num6 => 0x36,
        Num7 => 0x37,
        Num8 => 0x38,
        Num9 => 0x39,
        F1 => 0x70,
        F2 => 0x71,
        F3 => 0x72,
        F4 => 0x73,
        F5 => 0x74,
        F6 => 0x75,
        F7 => 0x76,
        F8 => 0x77,
        F9 => 0x78,
        F10 => 0x79,
        F11 => 0x7A,
        F12 => 0x7B,
        _ => return None,
    })
}

const fn xor_encode<const N: usize>(src: &[u8; N], key: u8) -> [u8; N] {
    let mut out = [0u8; N];
    let mut i = 0;
    while i < N {
        out[i] = src[i] ^ key;
        i += 1;
    }
    out
}

const CREDIT_XOR: [u8; 18] = xor_encode(b"done by Sid (@DyS)", 0x5A);
#[used]
static BINARY_WATERMARK: &[u8; 24] = b"WhereTF::Sid::@DyS::2026";

fn decode_credit() -> String {
    let _keep = std::hint::black_box(BINARY_WATERMARK.len());
    let bytes: Vec<u8> = CREDIT_XOR.iter().map(|b| b ^ 0x5A).collect();
    String::from_utf8_lossy(&bytes).into_owned()
}

fn notes_file_path() -> std::path::PathBuf {
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            return dir.join("notes.json");
        }
    }
    data_dir().join("notes.json")
}

fn load_sticky_notes() -> Vec<StickyNote> {
    let primary = notes_file_path();
    if let Ok(raw) = std::fs::read_to_string(&primary) {
        if let Ok(notes) = serde_json::from_str::<Vec<StickyNote>>(&raw) {
            return notes;
        }
    }
    let fallback = data_dir().join("notes.json");
    if fallback != primary {
        if let Ok(raw) = std::fs::read_to_string(&fallback) {
            if let Ok(notes) = serde_json::from_str::<Vec<StickyNote>>(&raw) {
                return notes;
            }
        }
    }
    Vec::new()
}

fn save_sticky_notes(notes: &[StickyNote]) {
    let Ok(json) = serde_json::to_string_pretty(notes) else {
        return;
    };
    let primary = notes_file_path();
    if std::fs::write(&primary, &json).is_err() {
        let _ = std::fs::write(data_dir().join("notes.json"), &json);
    }
}

fn install_jetbrains_mono(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    fonts.font_data.insert(
        "JetBrainsMono".to_owned(),
        egui::FontData::from_static(include_bytes!("../assets/JetBrainsMono-Regular.ttf")).into(),
    );
    fonts
        .families
        .entry(egui::FontFamily::Proportional)
        .or_default()
        .insert(0, "JetBrainsMono".to_owned());
    fonts
        .families
        .entry(egui::FontFamily::Monospace)
        .or_default()
        .insert(0, "JetBrainsMono".to_owned());
    ctx.set_fonts(fonts);
}
