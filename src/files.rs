use nucleo_matcher::pattern::{CaseMatching, Normalization, Pattern};
use nucleo_matcher::{Config as NucleoConfig, Matcher, Utf32Str};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{mpsc, Arc, Mutex};
use windows::core::PCWSTR;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::DataExchange::COPYDATASTRUCT;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, FindWindowW, PeekMessageW,
    RegisterClassW, SendMessageW, TranslateMessage, HWND_MESSAGE, MSG, PM_REMOVE, WINDOW_EX_STYLE,
    WINDOW_STYLE, WM_COPYDATA, WNDCLASSW,
};

const EVERYTHING_IPC_COPYDATA_QUERY2W: usize = 18;
const EVERYTHING_IPC_SORT_NAME_ASCENDING: u32 = 1;
const EVERYTHING_IPC_QUERY2_REQUEST_NAME: u32 = 0x00000001;
const EVERYTHING_IPC_QUERY2_REQUEST_PATH: u32 = 0x00000002;
const EVERYTHING_IPC_QUERY2_REQUEST_FULL_PATH_AND_NAME: u32 = 0x00000004;
const REPLY_MSG_ID: u32 = 1;
const MAX_LOCAL_INDEX: usize = 120_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileFilter {
    All,
    Images,
    Pdfs,
    TextAndDocs,
    Folders,
}

#[derive(Debug, Clone)]
pub struct FileEntry {
    pub name: String,
    pub path: String,
    pub is_dir: bool,
}

#[derive(Clone)]
pub struct LocalFileIndex {
    entries: Arc<Mutex<Vec<FileEntry>>>,
}

impl LocalFileIndex {
    pub fn start_background() -> Self {
        let entries = Arc::new(Mutex::new(Vec::new()));
        let idx = Self { entries };
        idx.refresh_async();

        // Auto-refresh local file index every 5 minutes in background
        let periodic = idx.clone();
        std::thread::spawn(move || loop {
            std::thread::sleep(std::time::Duration::from_secs(300));
            periodic.refresh_async();
        });

        idx
    }

    pub fn refresh_async(&self) {
        let bg = self.entries.clone();
        std::thread::spawn(move || {
            let mut collected = Vec::with_capacity(4096);

            if let Some(home) = std::env::var_os("USERPROFILE") {
                walk_dir(Path::new(&home), &mut collected, 0, 8);
            }

            for letter in b'D'..=b'Z' {
                if collected.len() >= MAX_LOCAL_INDEX {
                    break;
                }
                let drive = format!("{}:\\", letter as char);
                let p = Path::new(&drive);
                if p.exists() {
                    walk_dir(p, &mut collected, 0, 6);
                }
            }

            if let Ok(mut g) = bg.lock() {
                *g = collected;
            }
            crate::win_effects::trim_working_set();
        });
    }

    pub fn count(&self) -> usize {
        self.entries.lock().map(|g| g.len()).unwrap_or(0)
    }

    pub fn search(&self, filter: FileFilter, needle: &str, max_results: usize) -> Vec<FileEntry> {
        let Ok(guard) = self.entries.lock() else {
            return Vec::new();
        };
        if guard.is_empty() {
            return Vec::new();
        }

        let trimmed = needle.trim();
        let mut matcher = Matcher::new(NucleoConfig::DEFAULT);
        let mut buf = Vec::new();
        let pattern = if trimmed.is_empty() {
            None
        } else {
            Some(Pattern::parse(
                trimmed,
                CaseMatching::Ignore,
                Normalization::Smart,
            ))
        };

        let mut scored: Vec<(u32, &FileEntry)> = Vec::new();
        for entry in guard.iter() {
            if !matches_filter(entry, filter) {
                continue;
            }

            if let Some(ref pat) = pattern {
                // Match against filename first, fallback to full path
                let hay_name = Utf32Str::new(&entry.name, &mut buf);
                if let Some(s) = pat.score(hay_name, &mut matcher) {
                    scored.push((s + 50, entry));
                } else {
                    let hay_path = Utf32Str::new(&entry.path, &mut buf);
                    if let Some(s) = pat.score(hay_path, &mut matcher) {
                        scored.push((s, entry));
                    }
                }
            } else {
                scored.push((1, entry));
                if scored.len() >= max_results {
                    break;
                }
            }
        }

        scored.sort_by(|a, b| b.0.cmp(&a.0));
        scored
            .into_iter()
            .take(max_results)
            .map(|(_, e)| e.clone())
            .collect()
    }
}

pub fn parse_file_query(raw: &str) -> (FileFilter, &str, bool) {
    let q = raw.trim();
    let lower = q.to_lowercase();

    for prefix in ["images ", "image ", "img ", "pic ", "pics "] {
        if lower.starts_with(prefix) {
            return (FileFilter::Images, q[prefix.len()..].trim(), true);
        }
    }
    if matches!(lower.as_str(), "images" | "image" | "img" | "pic" | "pics") {
        return (FileFilter::Images, "", true);
    }

    for prefix in ["pdf ", "pdfs "] {
        if lower.starts_with(prefix) {
            return (FileFilter::Pdfs, q[prefix.len()..].trim(), true);
        }
    }
    if matches!(lower.as_str(), "pdf" | "pdfs") {
        return (FileFilter::Pdfs, "", true);
    }

    for prefix in ["text ", "txt ", "docs ", "doc "] {
        if lower.starts_with(prefix) {
            return (FileFilter::TextAndDocs, q[prefix.len()..].trim(), true);
        }
    }
    if matches!(lower.as_str(), "text" | "txt" | "docs" | "doc") {
        return (FileFilter::TextAndDocs, "", true);
    }

    for prefix in ["folders ", "folder ", "dir "] {
        if lower.starts_with(prefix) {
            return (FileFilter::Folders, q[prefix.len()..].trim(), true);
        }
    }
    if matches!(lower.as_str(), "folders" | "folder" | "dir") {
        return (FileFilter::Folders, "", true);
    }

    for prefix in ["files ", "file ", "f "] {
        if lower.starts_with(prefix) {
            return (FileFilter::All, q[prefix.len()..].trim(), true);
        }
    }

    (FileFilter::All, q, false)
}

fn matches_filter(entry: &FileEntry, filter: FileFilter) -> bool {
    match filter {
        FileFilter::All => true,
        FileFilter::Folders => entry.is_dir,
        FileFilter::Images => {
            if entry.is_dir {
                return false;
            }
            let ext = Path::new(&entry.name)
                .extension()
                .and_then(|e| e.to_str())
                .map(|e| e.to_ascii_lowercase());
            matches!(
                ext.as_deref(),
                Some("png" | "jpg" | "jpeg" | "webp" | "gif" | "bmp" | "svg" | "ico" | "tiff")
            )
        }
        FileFilter::Pdfs => {
            if entry.is_dir {
                return false;
            }
            Path::new(&entry.name)
                .extension()
                .and_then(|e| e.to_str())
                .map(|e| e.eq_ignore_ascii_case("pdf"))
                .unwrap_or(false)
        }
        FileFilter::TextAndDocs => {
            if entry.is_dir {
                return false;
            }
            let ext = Path::new(&entry.name)
                .extension()
                .and_then(|e| e.to_str())
                .map(|e| e.to_ascii_lowercase());
            matches!(
                ext.as_deref(),
                Some(
                    "txt"
                        | "md"
                        | "pdf"
                        | "doc"
                        | "docx"
                        | "rtf"
                        | "json"
                        | "csv"
                        | "log"
                        | "toml"
                        | "yaml"
                        | "yml"
                        | "xml"
                        | "ini"
                        | "rs"
                        | "py"
                        | "js"
                        | "ts"
                        | "html"
                        | "css"
                )
            )
        }
    }
}

fn should_skip_dir(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "appdata"
            | "node_modules"
            | ".git"
            | "target"
            | ".cache"
            | ".cargo"
            | ".rustup"
            | "$recycle.bin"
            | "system volume information"
            | "windows"
            | "program files"
            | "program files (x86)"
            | "programdata"
            | "__pycache__"
            | ".venv"
            | "venv"
    )
}

fn walk_dir(dir: &Path, out: &mut Vec<FileEntry>, depth: usize, max_depth: usize) {
    if depth > max_depth || out.len() >= MAX_LOCAL_INDEX {
        return;
    }
    let Ok(rd) = fs::read_dir(dir) else {
        return;
    };

    for entry in rd.flatten() {
        if out.len() >= MAX_LOCAL_INDEX {
            break;
        }
        let path: PathBuf = entry.path();
        let Some(name) = path.file_name().and_then(|s| s.to_str()) else {
            continue;
        };
        if name.starts_with('.') && depth > 0 {
            continue;
        }
        let is_dir = entry.file_type().map(|ft| ft.is_dir()).unwrap_or(false);
        if is_dir && should_skip_dir(name) {
            continue;
        }

        out.push(FileEntry {
            name: name.to_string(),
            path: path.to_string_lossy().to_string(),
            is_dir,
        });

        if is_dir {
            walk_dir(&path, out, depth + 1, max_depth);
        }
    }
}

#[repr(C)]
struct EverythingIpcQuery2Header {
    reply_hwnd: u32,
    reply_copydata_message: u32,
    search_flags: u32,
    offset: u32,
    max_results: u32,
    request_flags: u32,
    sort_type: u32,
}

#[repr(C)]
struct EverythingIpcList2Header {
    totitems: u32,
    numitems: u32,
    offset: u32,
    request_flags: u32,
    sort_type: u32,
}

#[repr(C)]
struct EverythingIpcItem2 {
    flags: u32,
    data_offset: u32,
}

pub fn is_everything_running() -> bool {
    let cls: Vec<u16> = "EVERYTHING_TASKBAR_NOTIFICATION\0".encode_utf16().collect();
    unsafe { FindWindowW(PCWSTR(cls.as_ptr()), None).is_ok() }
}

pub fn search_files(
    raw_query: &str,
    filter_override: Option<FileFilter>,
    local_index: &LocalFileIndex,
    use_everything: bool,
    max_results: usize,
) -> Vec<FileEntry> {
    let (parsed_filter, needle, _) = parse_file_query(raw_query);
    let filter = filter_override.unwrap_or(parsed_filter);

    if use_everything && is_everything_running() {
        let ev_query = match filter {
            FileFilter::Images => format!("ext:png;jpg;jpeg;webp;gif;bmp;svg;ico {needle}"),
            FileFilter::Pdfs => format!("ext:pdf {needle}"),
            FileFilter::TextAndDocs => {
                format!("ext:txt;md;doc;docx;json;csv;log;toml;yaml;rs;py;js;ts {needle}")
            }
            FileFilter::Folders => format!("folder: {needle}"),
            FileFilter::All => needle.to_string(),
        };
        let hits = query_everything(ev_query.trim(), max_results as u32);
        if !hits.is_empty() {
            return hits;
        }
    }

    local_index.search(filter, needle, max_results)
}

pub fn query_everything(query: &str, max_results: u32) -> Vec<FileEntry> {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }

    let cls: Vec<u16> = "EVERYTHING_TASKBAR_NOTIFICATION\0".encode_utf16().collect();
    let Ok(everything_hwnd) = (unsafe { FindWindowW(PCWSTR(cls.as_ptr()), None) }) else {
        return Vec::new();
    };

    let reply_cls: Vec<u16> = "WhereTFEverythingReply\0".encode_utf16().collect();
    let (tx, rx) = mpsc::channel::<Vec<FileEntry>>();

    REPLY_TX.with(|cell| {
        *cell.borrow_mut() = Some(tx);
    });

    unsafe {
        let hinst = GetModuleHandleW(None).unwrap_or_default();
        let wc = WNDCLASSW {
            lpfnWndProc: Some(reply_wnd_proc),
            hInstance: hinst.into(),
            lpszClassName: PCWSTR(reply_cls.as_ptr()),
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);

        let Ok(reply_hwnd) = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            PCWSTR(reply_cls.as_ptr()),
            PCWSTR(reply_cls.as_ptr()),
            WINDOW_STYLE(0),
            0,
            0,
            0,
            0,
            HWND_MESSAGE,
            None,
            hinst,
            None,
        ) else {
            REPLY_TX.with(|cell| *cell.borrow_mut() = None);
            return Vec::new();
        };

        let header = EverythingIpcQuery2Header {
            reply_hwnd: reply_hwnd.0 as usize as u32,
            reply_copydata_message: REPLY_MSG_ID,
            search_flags: 0,
            offset: 0,
            max_results,
            request_flags: EVERYTHING_IPC_QUERY2_REQUEST_NAME
                | EVERYTHING_IPC_QUERY2_REQUEST_PATH
                | EVERYTHING_IPC_QUERY2_REQUEST_FULL_PATH_AND_NAME,
            sort_type: EVERYTHING_IPC_SORT_NAME_ASCENDING,
        };

        let mut query_u16: Vec<u16> = trimmed.encode_utf16().collect();
        query_u16.push(0);

        let header_bytes = std::slice::from_raw_parts(
            (&header as *const EverythingIpcQuery2Header) as *const u8,
            std::mem::size_of::<EverythingIpcQuery2Header>(),
        );
        let query_bytes = std::slice::from_raw_parts(
            query_u16.as_ptr() as *const u8,
            query_u16.len() * std::mem::size_of::<u16>(),
        );

        let mut payload = Vec::with_capacity(header_bytes.len() + query_bytes.len());
        payload.extend_from_slice(header_bytes);
        payload.extend_from_slice(query_bytes);

        let cds = COPYDATASTRUCT {
            dwData: EVERYTHING_IPC_COPYDATA_QUERY2W,
            cbData: payload.len() as u32,
            lpData: payload.as_ptr() as *mut _,
        };

        let _ = SendMessageW(
            everything_hwnd,
            WM_COPYDATA,
            WPARAM(reply_hwnd.0 as usize),
            LPARAM(&cds as *const COPYDATASTRUCT as isize),
        );

        let mut msg = MSG::default();
        let start = std::time::Instant::now();
        while start.elapsed().as_millis() < 120 {
            while PeekMessageW(&mut msg, reply_hwnd, 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            if let Ok(res) = rx.try_recv() {
                let _ = DestroyWindow(reply_hwnd);
                REPLY_TX.with(|cell| *cell.borrow_mut() = None);
                return res;
            }
            std::thread::sleep(std::time::Duration::from_millis(2));
        }

        let _ = DestroyWindow(reply_hwnd);
        REPLY_TX.with(|cell| *cell.borrow_mut() = None);
    }

    rx.try_recv().unwrap_or_default()
}

thread_local! {
    static REPLY_TX: std::cell::RefCell<Option<mpsc::Sender<Vec<FileEntry>>>> =
        const { std::cell::RefCell::new(None) };
}

unsafe extern "system" fn reply_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_COPYDATA {
        let cds = &*(lparam.0 as *const COPYDATASTRUCT);
        if cds.dwData == REPLY_MSG_ID as usize
            && !cds.lpData.is_null()
            && cds.cbData as usize >= std::mem::size_of::<EverythingIpcList2Header>()
        {
            let base = cds.lpData as *const u8;
            let len = cds.cbData as usize;
            let list = &*(base as *const EverythingIpcList2Header);
            let items_ptr = base.add(std::mem::size_of::<EverythingIpcList2Header>())
                as *const EverythingIpcItem2;

            let mut results = Vec::with_capacity(list.numitems as usize);
            for i in 0..list.numitems as usize {
                let item = &*items_ptr.add(i);
                let is_dir = (item.flags & 0x00000001) != 0;
                let mut offset = item.data_offset as usize;

                let name = if (list.request_flags & EVERYTHING_IPC_QUERY2_REQUEST_NAME) != 0 {
                    read_utf16_len_prefixed(base, len, &mut offset)
                } else {
                    String::new()
                };
                let _dir_path = if (list.request_flags & EVERYTHING_IPC_QUERY2_REQUEST_PATH) != 0 {
                    read_utf16_len_prefixed(base, len, &mut offset)
                } else {
                    String::new()
                };
                let full_path = if (list.request_flags
                    & EVERYTHING_IPC_QUERY2_REQUEST_FULL_PATH_AND_NAME)
                    != 0
                {
                    read_utf16_len_prefixed(base, len, &mut offset)
                } else {
                    String::new()
                };

                let final_name = if name.is_empty() {
                    Path::new(&full_path)
                        .file_name()
                        .and_then(|s| s.to_str())
                        .unwrap_or(&full_path)
                        .to_string()
                } else {
                    name
                };

                if !full_path.is_empty() {
                    results.push(FileEntry {
                        name: final_name,
                        path: full_path,
                        is_dir,
                    });
                }
            }

            REPLY_TX.with(|cell| {
                if let Some(tx) = cell.borrow().as_ref() {
                    let _ = tx.send(results);
                }
            });
            return LRESULT(1);
        }
    }

    DefWindowProcW(hwnd, msg, wparam, lparam)
}

unsafe fn read_utf16_len_prefixed(base: *const u8, total_len: usize, offset: &mut usize) -> String {
    if *offset + 4 > total_len {
        return String::new();
    }
    let char_len = std::ptr::read_unaligned(base.add(*offset) as *const u32) as usize;
    *offset += 4;
    let byte_len = (char_len + 1) * 2;
    if *offset + byte_len > total_len {
        return String::new();
    }
    let ptr = base.add(*offset) as *const u16;
    let mut chars = Vec::with_capacity(char_len);
    for i in 0..char_len {
        chars.push(std::ptr::read_unaligned(ptr.add(i)));
    }
    *offset += byte_len;
    String::from_utf16_lossy(&chars)
}
