use crate::config::data_dir;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};
use windows::core::PCWSTR;
use windows::Win32::Foundation::{HANDLE, HGLOBAL, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::DataExchange::{
    AddClipboardFormatListener, CloseClipboard, EmptyClipboard, GetClipboardData, OpenClipboard,
    SetClipboardData,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DispatchMessageW, GetMessageW, RegisterClassW,
    TranslateMessage, HWND_MESSAGE, MSG, WINDOW_EX_STYLE, WINDOW_STYLE, WM_CLIPBOARDUPDATE,
    WNDCLASSW,
};

const CF_UNICODETEXT: u32 = 13;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClipboardEntry {
    pub text: String,
    pub timestamp_secs: u64,
}

pub struct ClipboardStore {
    items: Arc<Mutex<Vec<ClipboardEntry>>>,
    max_items: Arc<Mutex<usize>>,
}

static STORE_REF: OnceLock<(Arc<Mutex<Vec<ClipboardEntry>>>, Arc<Mutex<usize>>)> = OnceLock::new();

fn history_path() -> PathBuf {
    data_dir().join("clipboard.json")
}

impl ClipboardStore {
    pub fn start(max_items: usize) -> Self {
        let initial = load_history();
        let items = Arc::new(Mutex::new(initial));
        let max_arc = Arc::new(Mutex::new(max_items.max(10)));
        let _ = STORE_REF.set((items.clone(), max_arc.clone()));

        std::thread::spawn(move || unsafe {
            let cls: Vec<u16> = "WhereTFClipboardListener\0".encode_utf16().collect();
            let hinst = GetModuleHandleW(None).unwrap_or_default();
            let wc = WNDCLASSW {
                lpfnWndProc: Some(clipboard_wnd_proc),
                hInstance: hinst.into(),
                lpszClassName: PCWSTR(cls.as_ptr()),
                ..Default::default()
            };
            let _ = RegisterClassW(&wc);

            if let Ok(hwnd) = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                PCWSTR(cls.as_ptr()),
                PCWSTR(cls.as_ptr()),
                WINDOW_STYLE(0),
                0,
                0,
                0,
                0,
                HWND_MESSAGE,
                None,
                hinst,
                None,
            ) {
                let _ = AddClipboardFormatListener(hwnd);
                let mut msg = MSG::default();
                while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }
        });

        Self {
            items,
            max_items: max_arc,
        }
    }

    pub fn snapshot(&self) -> Vec<ClipboardEntry> {
        self.items.lock().map(|g| g.clone()).unwrap_or_default()
    }

    pub fn set_max_items(&self, max: usize) {
        if let Ok(mut g) = self.max_items.lock() {
            *g = max.max(10);
        }
        if let Ok(mut items) = self.items.lock() {
            items.truncate(max.max(10));
            save_history(&items);
        }
    }

    pub fn clear(&self) {
        if let Ok(mut items) = self.items.lock() {
            items.clear();
            save_history(&items);
        }
    }
}

fn load_history() -> Vec<ClipboardEntry> {
    if let Ok(raw) = fs::read_to_string(history_path()) {
        if let Ok(items) = serde_json::from_str::<Vec<ClipboardEntry>>(&raw) {
            return items;
        }
    }
    Vec::new()
}

fn save_history(items: &[ClipboardEntry]) {
    if let Ok(json) = serde_json::to_string(items) {
        let _ = fs::write(history_path(), json);
    }
}

unsafe extern "system" fn clipboard_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_CLIPBOARDUPDATE {
        if let Some(text) = read_clipboard_text() {
            let trimmed = text.trim();
            if !trimmed.is_empty() {
                if let Some((items_arc, max_arc)) = STORE_REF.get() {
                    let max = max_arc.lock().map(|m| *m).unwrap_or(100);
                    if let Ok(mut items) = items_arc.lock() {
                        items.retain(|e| e.text != text);
                        let now = SystemTime::now()
                            .duration_since(UNIX_EPOCH)
                            .map(|d| d.as_secs())
                            .unwrap_or(0);
                        items.insert(
                            0,
                            ClipboardEntry {
                                text,
                                timestamp_secs: now,
                            },
                        );
                        items.truncate(max);
                        save_history(&items);
                    }
                }
            }
        }
        return LRESULT(0);
    }

    DefWindowProcW(hwnd, msg, wparam, lparam)
}

unsafe fn read_clipboard_text() -> Option<String> {
    if OpenClipboard(None).is_err() {
        return None;
    }
    let result = (|| {
        let handle = GetClipboardData(CF_UNICODETEXT).ok()?;
        let hglobal = HGLOBAL(handle.0);
        let ptr = GlobalLock(hglobal) as *const u16;
        if ptr.is_null() {
            return None;
        }
        let mut len = 0usize;
        while *ptr.add(len) != 0 {
            len += 1;
        }
        let text = String::from_utf16_lossy(std::slice::from_raw_parts(ptr, len));
        let _ = GlobalUnlock(hglobal);
        Some(text)
    })();
    let _ = CloseClipboard();
    result
}

pub fn write_clipboard_text(text: &str) {
    let mut wide: Vec<u16> = text.encode_utf16().collect();
    wide.push(0);
    let byte_len = wide.len() * std::mem::size_of::<u16>();

    unsafe {
        if OpenClipboard(None).is_err() {
            return;
        }
        let _ = EmptyClipboard();
        if let Ok(hmem) = GlobalAlloc(GMEM_MOVEABLE, byte_len) {
            let ptr = GlobalLock(hmem) as *mut u16;
            if !ptr.is_null() {
                std::ptr::copy_nonoverlapping(wide.as_ptr(), ptr, wide.len());
                let _ = GlobalUnlock(hmem);
                let _ = SetClipboardData(CF_UNICODETEXT, HANDLE(hmem.0));
            }
        }
        let _ = CloseClipboard();
    }
}
