use eframe::egui;
use qrcode::QrCode;
use std::fs::File;
use std::io::{BufReader, Read, Write};
use std::net::{IpAddr, TcpListener, TcpStream, UdpSocket};
use std::path::Path;
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use windows::core::PCWSTR;
use windows::Win32::System::Threading::CREATE_NO_WINDOW;
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::SW_HIDE;

const SHARE_TTL: Duration = Duration::from_secs(180);

pub struct ShareSession {
    pub url: String,
    pub file_name: String,
    pub qr_size: usize,
    pub qr_rgba: Vec<u8>,
    pub downloads: Arc<AtomicUsize>,
    pub expires_at: Instant,
    stop_flag: Arc<AtomicBool>,
}

impl ShareSession {
    pub fn stop(&self) {
        self.stop_flag.store(true, Ordering::SeqCst);
    }

    pub fn is_expired(&self) -> bool {
        Instant::now() >= self.expires_at
    }

    pub fn remaining_secs(&self) -> u64 {
        self.expires_at
            .saturating_duration_since(Instant::now())
            .as_secs()
    }

    pub fn to_color_image(&self) -> egui::ColorImage {
        egui::ColorImage::from_rgba_unmultiplied([self.qr_size, self.qr_size], &self.qr_rgba)
    }
}

impl Drop for ShareSession {
    fn drop(&mut self) {
        self.stop();
    }
}

pub fn start_share(file_path: &str) -> Result<ShareSession, String> {
    let path = Path::new(file_path);
    if !path.is_file() {
        return Err("Only files can be shared.".to_string());
    }
    let file_name = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("file")
        .to_string();

    let ip = local_ipv4().ok_or_else(|| "Could not detect local Wi-Fi IP.".to_string())?;
    let listener = TcpListener::bind("0.0.0.0:0").map_err(|e| e.to_string())?;
    let port = listener.local_addr().map_err(|e| e.to_string())?.port();
    let _ = listener.set_nonblocking(true);

    let token = generate_token();
    let url = format!("http://{ip}:{port}/{token}");

    let (qr_size, qr_rgba) = render_qr_rgba(&url, 5)?;

    let stop_flag = Arc::new(AtomicBool::new(false));
    let downloads = Arc::new(AtomicUsize::new(0));
    let expires_at = Instant::now() + SHARE_TTL;

    let bg_stop = stop_flag.clone();
    let bg_dl = downloads.clone();
    let bg_path = file_path.to_string();
    let bg_name = file_name.clone();
    let expected_req = format!("GET /{token}");

    std::thread::spawn(move || {
        while !bg_stop.load(Ordering::SeqCst) && Instant::now() < expires_at {
            match listener.accept() {
                Ok((stream, _)) => {
                    let _ = stream.set_nonblocking(false);
                    let p = bg_path.clone();
                    let n = bg_name.clone();
                    let exp = expected_req.clone();
                    let dl = bg_dl.clone();
                    std::thread::spawn(move || {
                        handle_client(stream, &exp, &p, &n, &dl);
                    });
                }
                Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(50));
                }
                Err(_) => break,
            }
        }
    });

    Ok(ShareSession {
        url,
        file_name,
        qr_size,
        qr_rgba,
        downloads,
        expires_at,
        stop_flag,
    })
}

fn handle_client(
    mut stream: TcpStream,
    expected_prefix: &str,
    file_path: &str,
    file_name: &str,
    downloads: &AtomicUsize,
) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(3)));
    let mut req_buf = [0u8; 1024];
    let Ok(n) = stream.read(&mut req_buf) else {
        return;
    };
    let req = String::from_utf8_lossy(&req_buf[..n]);
    let first_line = req.lines().next().unwrap_or("");
    if !first_line.starts_with(expected_prefix) {
        let _ = stream.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n");
        return;
    }

    let Ok(file) = File::open(file_path) else {
        let _ = stream.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n");
        return;
    };
    let size = file.metadata().map(|m| m.len()).unwrap_or(0);
    let safe_name: String = file_name
        .chars()
        .map(|c| if c == '"' || c == '\r' || c == '\n' { '_' } else { c })
        .collect();

    let header = format!(
        "HTTP/1.1 200 OK\r\n\
         Content-Type: application/octet-stream\r\n\
         Content-Length: {size}\r\n\
         Content-Disposition: attachment; filename=\"{safe_name}\"\r\n\
         Connection: close\r\n\r\n"
    );

    if stream.write_all(header.as_bytes()).is_err() {
        return;
    }

    let mut reader = BufReader::new(file);
    let mut chunk = [0u8; 64 * 1024];
    loop {
        match reader.read(&mut chunk) {
            Ok(0) => {
                downloads.fetch_add(1, Ordering::SeqCst);
                break;
            }
            Ok(read_n) => {
                if stream.write_all(&chunk[..read_n]).is_err() {
                    break;
                }
            }
            Err(_) => break,
        }
    }
}

fn local_ipv4() -> Option<IpAddr> {
    let sock = UdpSocket::bind("0.0.0.0:0").ok()?;
    sock.connect("8.8.8.8:80").ok()?;
    let ip = sock.local_addr().ok()?.ip();
    if ip.is_ipv4() && !ip.is_loopback() {
        Some(ip)
    } else {
        None
    }
}

fn generate_token() -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(123456);
    const CHARS: &[u8] = b"abcdefghijklmnopqrstuvwxyz0123456789";
    let mut x = nanos ^ ((std::process::id() as u128) << 32);
    let mut out = String::with_capacity(6);
    for _ in 0..6 {
        x = x.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        let idx = ((x >> 32) as usize) % CHARS.len();
        out.push(CHARS[idx] as char);
    }
    out
}

pub fn ensure_firewall_rule_once() {
    use std::os::windows::process::CommandExt;
    let check = Command::new("netsh")
        .args(["advfirewall", "firewall", "show", "rule", "name=WhereTF Local Share"])
        .creation_flags(CREATE_NO_WINDOW.0)
        .output();

    if let Ok(out) = check {
        if out.status.success() {
            return;
        }
    }
    allow_firewall_for_exe();
}

pub fn allow_firewall_for_exe() {
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    let verb: Vec<u16> = "runas\0".encode_utf16().collect();
    let netsh: Vec<u16> = "netsh.exe\0".encode_utf16().collect();
    let args_str = format!(
        "advfirewall firewall delete rule name=\"WhereTF Local Share\" & netsh advfirewall firewall add rule name=\"WhereTF Local Share\" dir=in action=allow program=\"{}\" enable=yes profile=any\0",
        exe.display()
    );
    // Run via cmd /c so delete+add runs cleanly in one UAC prompt
    let cmd: Vec<u16> = "cmd.exe\0".encode_utf16().collect();
    let cmd_args: Vec<u16> = format!("/c netsh {args_str}").encode_utf16().collect();
    let _ = netsh;
    unsafe {
        let _ = ShellExecuteW(
            None,
            PCWSTR(verb.as_ptr()),
            PCWSTR(cmd.as_ptr()),
            PCWSTR(cmd_args.as_ptr()),
            None,
            SW_HIDE,
        );
    }
}

fn render_qr_rgba(data: &str, scale: usize) -> Result<(usize, Vec<u8>), String> {
    let code = QrCode::new(data.as_bytes()).map_err(|e| e.to_string())?;
    let w = code.width();
    let quiet = 4usize;
    let total_modules = w + quiet * 2;
    let img_size = total_modules * scale;
    let mut rgba = vec![255u8; img_size * img_size * 4];

    for my in 0..w {
        for mx in 0..w {
            let dark = code[(mx, my)] == qrcode::Color::Dark;
            if !dark {
                continue;
            }
            let px0 = (mx + quiet) * scale;
            let py0 = (my + quiet) * scale;
            for dy in 0..scale {
                for dx in 0..scale {
                    let idx = ((py0 + dy) * img_size + (px0 + dx)) * 4;
                    rgba[idx] = 18;
                    rgba[idx + 1] = 19;
                    rgba[idx + 2] = 22;
                    rgba[idx + 3] = 255;
                }
            }
        }
    }

    Ok((img_size, rgba))
}
