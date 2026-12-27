use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use windows::core::{PCWSTR, PWSTR};
use windows::Win32::System::Com::{
    CoInitializeEx, CoTaskMemFree, CoUninitialize, COINIT_APARTMENTTHREADED,
};
use windows::Win32::UI::Shell::{
    BHID_EnumItems, FOLDERID_AppsFolder, IEnumShellItems, IShellItem, SHGetKnownFolderItem,
    ShellExecuteW, KF_FLAG_DEFAULT, SIGDN_NORMALDISPLAY, SIGDN_PARENTRELATIVEPARSING,
};
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

#[derive(Debug, Clone)]
pub struct AppEntry {
    pub name: String,
    pub target: String,
    pub is_uwp: bool,
    pub subtitle: String,
}

pub fn index_apps() -> Vec<AppEntry> {
    let mut entries = Vec::new();
    let mut seen = HashSet::new();

    // 1. Start Menu .lnk shortcuts (All Users + Current User)
    let mut roots = Vec::new();
    if let Some(pd) = std::env::var_os("ProgramData") {
        roots.push(PathBuf::from(pd).join("Microsoft\\Windows\\Start Menu\\Programs"));
    }
    if let Some(ad) = std::env::var_os("APPDATA") {
        roots.push(PathBuf::from(ad).join("Microsoft\\Windows\\Start Menu\\Programs"));
    }

    for root in roots {
        collect_lnk_files(&root, &mut entries, &mut seen);
    }

    // 2. UWP / Microsoft Store / MSIX apps via shell:AppsFolder
    for uwp in collect_uwp_apps() {
        let key = uwp.name.to_lowercase();
        if seen.insert(key) {
            entries.push(uwp);
        }
    }

    entries.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    entries
}

fn collect_lnk_files(dir: &Path, out: &mut Vec<AppEntry>, seen: &mut HashSet<String>) {
    let Ok(rd) = fs::read_dir(dir) else {
        return;
    };
    for entry in rd.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_lnk_files(&path, out, seen);
            continue;
        }
        let is_lnk = path
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.eq_ignore_ascii_case("lnk"))
            .unwrap_or(false);
        if !is_lnk {
            continue;
        }

        let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
            continue;
        };
        let lower = stem.to_lowercase();
        if lower.contains("uninstall") || lower.starts_with("readme") {
            continue;
        }
        if seen.insert(lower) {
            out.push(AppEntry {
                name: stem.to_string(),
                target: path.to_string_lossy().to_string(),
                is_uwp: false,
                subtitle: "Application".to_string(),
            });
        }
    }
}

fn collect_uwp_apps() -> Vec<AppEntry> {
    let mut apps = Vec::new();
    unsafe {
        let hr = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let did_init = hr.is_ok();

        if let Ok(folder_item) =
            SHGetKnownFolderItem::<_, IShellItem>(&FOLDERID_AppsFolder, KF_FLAG_DEFAULT, None)
        {
            if let Ok(enum_items) = folder_item.BindToHandler::<_, IEnumShellItems>(None, &BHID_EnumItems) {
                let mut items: [Option<IShellItem>; 1] = [None];
                let mut fetched = 0u32;
                while enum_items.Next(&mut items, Some(&mut fetched)).is_ok() && fetched > 0 {
                    if let Some(item) = items[0].take() {
                        if let (Ok(name_ptr), Ok(aumid_ptr)) = (
                            item.GetDisplayName(SIGDN_NORMALDISPLAY),
                            item.GetDisplayName(SIGDN_PARENTRELATIVEPARSING),
                        ) {
                            let name = pwstr_to_string(name_ptr);
                            let aumid = pwstr_to_string(aumid_ptr);
                            CoTaskMemFree(Some(name_ptr.0 as _));
                            CoTaskMemFree(Some(aumid_ptr.0 as _));

                            if !name.is_empty() && !aumid.is_empty() {
                                apps.push(AppEntry {
                                    name,
                                    target: aumid,
                                    is_uwp: true,
                                    subtitle: "App".to_string(),
                                });
                            }
                        }
                    }
                    fetched = 0;
                }
            }
        }

        if did_init {
            CoUninitialize();
        }
    }
    apps
}

unsafe fn pwstr_to_string(ptr: PWSTR) -> String {
    if ptr.is_null() {
        return String::new();
    }
    let mut len = 0usize;
    while *ptr.0.add(len) != 0 {
        len += 1;
    }
    String::from_utf16_lossy(std::slice::from_raw_parts(ptr.0, len))
}

pub fn launch_app(entry: &AppEntry) {
    let verb: Vec<u16> = "open\0".encode_utf16().collect();
    unsafe {
        if entry.is_uwp {
            let explorer: Vec<u16> = "explorer.exe\0".encode_utf16().collect();
            let arg_str = format!("shell:AppsFolder\\{}\0", entry.target);
            let args: Vec<u16> = arg_str.encode_utf16().collect();
            let _ = ShellExecuteW(
                None,
                PCWSTR(verb.as_ptr()),
                PCWSTR(explorer.as_ptr()),
                PCWSTR(args.as_ptr()),
                None,
                SW_SHOWNORMAL,
            );
        } else {
            let mut target: Vec<u16> = entry.target.encode_utf16().collect();
            target.push(0);
            let _ = ShellExecuteW(
                None,
                PCWSTR(verb.as_ptr()),
                PCWSTR(target.as_ptr()),
                None,
                None,
                SW_SHOWNORMAL,
            );
        }
    }
}

pub fn open_path(path: &str) {
    let verb: Vec<u16> = "open\0".encode_utf16().collect();
    let mut target: Vec<u16> = path.encode_utf16().collect();
    target.push(0);
    unsafe {
        let _ = ShellExecuteW(
            None,
            PCWSTR(verb.as_ptr()),
            PCWSTR(target.as_ptr()),
            None,
            None,
            SW_SHOWNORMAL,
        );
    }
}

pub fn reveal_in_explorer(path: &str) {
    let verb: Vec<u16> = "open\0".encode_utf16().collect();
    let explorer: Vec<u16> = "explorer.exe\0".encode_utf16().collect();
    let args_str = format!("/select,\"{}\"\0", path);
    let args: Vec<u16> = args_str.encode_utf16().collect();
    unsafe {
        let _ = ShellExecuteW(
            None,
            PCWSTR(verb.as_ptr()),
            PCWSTR(explorer.as_ptr()),
            PCWSTR(args.as_ptr()),
            None,
            SW_SHOWNORMAL,
        );
    }
}
