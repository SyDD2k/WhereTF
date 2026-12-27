use crate::config::QuickLink;
use windows::core::PCWSTR;
use windows::Win32::System::Registry::{
    RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_CLASSES_ROOT, HKEY_CURRENT_USER,
    KEY_READ,
};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

pub fn open_quicklink(link: &QuickLink, query: &str, incognito: bool) {
    let url = resolve_url(&link.url, query);
    if !incognito {
        open_url_normal(&url);
        return;
    }

    if let Some((exe, flag)) = detect_default_browser_incognito() {
        let verb: Vec<u16> = "open\0".encode_utf16().collect();
        let mut exe_w: Vec<u16> = exe.encode_utf16().collect();
        exe_w.push(0);
        let mut args_w: Vec<u16> = format!("{flag} \"{url}\"").encode_utf16().collect();
        args_w.push(0);

        unsafe {
            let res = ShellExecuteW(
                None,
                PCWSTR(verb.as_ptr()),
                PCWSTR(exe_w.as_ptr()),
                PCWSTR(args_w.as_ptr()),
                None,
                SW_SHOWNORMAL,
            );
            if res.0 as isize > 32 {
                return;
            }
        }
    }

    // Fallback to normal browser open if incognito detection fails
    open_url_normal(&url);
}

pub fn resolve_url(template: &str, query: &str) -> String {
    let trimmed_q = query.trim();
    let base = ensure_scheme(template.trim());

    if base.contains("{query}") {
        if trimmed_q.is_empty() {
            // Strip search path/query so clicking e.g. Google/YouTube/ChatGPT with empty input opens the home page
            if let Some(scheme_end) = base.find("://") {
                let after = &base[scheme_end + 3..];
                if let Some(slash) = after.find('/') {
                    return base[..scheme_end + 3 + slash].to_string();
                }
            }
            return base.replace("{query}", "");
        }
        return base.replace("{query}", &url_encode(trimmed_q));
    }

    base
}

fn ensure_scheme(url: &str) -> String {
    if url.starts_with("http://") || url.starts_with("https://") {
        url.to_string()
    } else {
        format!("https://{url}")
    }
}

fn url_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len() * 2);
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char);
            }
            b' ' => out.push('+'),
            _ => out.push_str(&format!("%{:02X}", b)),
        }
    }
    out
}

fn open_url_normal(url: &str) {
    let verb: Vec<u16> = "open\0".encode_utf16().collect();
    let mut target: Vec<u16> = url.encode_utf16().collect();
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

fn detect_default_browser_incognito() -> Option<(String, &'static str)> {
    let prog_id = read_reg_string(
        HKEY_CURRENT_USER,
        "Software\\Microsoft\\Windows\\Shell\\Associations\\UrlAssociations\\https\\UserChoice",
        "ProgId",
    )?;

    let flag = match prog_id.as_str() {
        id if id.contains("Chrome")
            || id.contains("Brave")
            || id.contains("Vivaldi")
            || id.contains("Opera")
            || id.contains("Chromium") =>
        {
            "--incognito"
        }
        id if id.contains("MSEdge") => "--inprivate",
        id if id.contains("Firefox") || id.contains("LibreWolf") || id.contains("Zen") => {
            "-private-window"
        }
        _ => return None,
    };

    let cmd = read_reg_string(
        HKEY_CLASSES_ROOT,
        &format!("{prog_id}\\shell\\open\\command"),
        "",
    )?;
    let exe = extract_exe_path(&cmd)?;
    Some((exe, flag))
}

fn extract_exe_path(cmd: &str) -> Option<String> {
    let trimmed = cmd.trim();
    if let Some(rest) = trimmed.strip_prefix('"') {
        let end = rest.find('"')?;
        return Some(rest[..end].to_string());
    }
    trimmed.split_whitespace().next().map(|s| s.to_string())
}

fn read_reg_string(root: HKEY, subkey: &str, value_name: &str) -> Option<String> {
    let mut subkey_w: Vec<u16> = subkey.encode_utf16().collect();
    subkey_w.push(0);
    let mut val_w: Vec<u16> = value_name.encode_utf16().collect();
    val_w.push(0);

    unsafe {
        let mut hkey = HKEY::default();
        if RegOpenKeyExW(root, PCWSTR(subkey_w.as_ptr()), 0, KEY_READ, &mut hkey).is_err() {
            return None;
        }
        let mut buf = [0u16; 512];
        let mut bytes = (buf.len() * std::mem::size_of::<u16>()) as u32;
        let res = RegQueryValueExW(
            hkey,
            PCWSTR(val_w.as_ptr()),
            None,
            None,
            Some(buf.as_mut_ptr() as *mut u8),
            Some(&mut bytes),
        );
        let _ = RegCloseKey(hkey);
        if res.is_err() || bytes == 0 {
            return None;
        }
        let u16_len = (bytes as usize / 2).min(buf.len());
        let len = buf[..u16_len]
            .iter()
            .position(|&c| c == 0)
            .unwrap_or(u16_len);
        Some(String::from_utf16_lossy(&buf[..len]))
    }
}
