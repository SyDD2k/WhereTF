# WhereTF — Architecture & Implementation Study Notes

These notes explain how **WhereTF (`wtf.exe`)** works internally, why specific Windows APIs and Rust patterns were chosen, and how it keeps idle RAM around **~12 MB** with **~0% idle CPU**.

---

## 1. Why Rust + `egui`/`eframe` (Instead of Electron or WebView2)

- **No browser engine:** Electron and Tauri/WebView2 spawn background Chromium/Edge processes (~100–300 MB RAM). `eframe` with the `glow` OpenGL backend renders the UI directly via GPU triangles and a single embedded font (`JetBrainsMono-Regular.ttf` via `include_bytes!`).
- **Release profile (`Cargo.toml`):**
  - `opt-level = "z"` optimizes for binary size.
  - `lto = true` and `codegen-units = 1` enable whole-program optimization across crates.
  - `strip = true` removes debug symbols.
  - `panic = "abort"` drops unwinding tables.
  - `#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]` in `src/main.rs` suppresses the console window in release builds.

---

## 2. Idle CPU = ~0% and Idle RAM = ~12 MB

### Reactive Repainting (`src/ui.rs`)
- Earlier prototypes used `ctx.request_repaint_after(...)` unconditionally, which kept OpenGL awake at ~6–7% CPU while hidden.
- Now, when `!self.visible`, `WhereTfApp::update` returns early **without** scheduling future repaints. The window sleeps completely until woken by a Win32 event.

### `WakeHandle` (`src/win_effects.rs`)
- `winit` does not wake a hidden window on its own when a background thread receives a hotkey or tray click.
- `WakeHandle` stores the `egui::Context` and raw `HWND` (`AtomicIsize`). When a hotkey or tray menu item fires, `WakeHandle::wake()` calls:
  1. `ShowWindow(hwnd, SW_SHOW)`
  2. `InvalidateRect(hwnd, None, false)`
  3. `PostMessageW(hwnd, WM_NULL, ...)` to unblock `GetMessageW` in the UI thread
  4. `ctx.send_viewport_cmd(ViewportCommand::Visible(true))` + `ctx.request_repaint()`.

### Working-Set Trimming (`trim_working_set` in `src/win_effects.rs`)
- When the bar hides (`hide_bar`) or after background index refreshes finish, WhereTF calls:
  ```rust
  SetProcessWorkingSetSize(GetCurrentProcess(), usize::MAX, usize::MAX);
  ```
- This tells the Windows memory manager to page out cold/unused pages (like OpenGL driver buffers and startup allocations) without freeing the in-memory app/file indexes.
- Cached preview textures (`loaded_preview`) are also dropped on hide so image thumbnails don't linger in RAM.

---

## 3. Global Hotkeys Without Sticking `Win` (`src/hotkey.rs`)

- **Why `WH_KEYBOARD_LL` instead of `RegisterHotKey`:** Windows reserves `Win + Space` for input language switching, so `RegisterHotKey` fails for `Win + Space`.
- **Non-blocking hook:** The low-level hook callback (`ll_keyboard_proc`) runs on a dedicated Win32 message-loop thread (`GetMessageW` / `TranslateMessage` / `DispatchMessageW`) and only checks key state + sends a `HotkeyEvent` over an `mpsc::channel` to a separate dispatch thread.
- **Preventing stuck modifier keys:**
  - Swallowing `VK_LWIN` / `VK_RWIN` key-up events leaves Windows thinking `Win` is still held down.
  - Instead, `hotkey.rs` **never swallows `Win` key-up**. When `Win + Space` triggers, `suppress_start_menu()` injects an unassigned `KEYEVENTF_KEYUP` (`VIRTUAL_KEY(0xE8)`) via `SendInput`, which cancels the Start Menu cleanly while letting the real `Win` key-up pass through.
  - `matches_modifiers()` also cross-checks modifier state with `GetAsyncKeyState` so missed key-ups (e.g., across UAC prompts) never leave a modifier stuck.

---

## 4. Window Visuals & Focus (`src/win_effects.rs`, `src/ui.rs`)

- **Windows 11 Acrylic + Rounded Corners:**
  - `DWMWA_WINDOW_CORNER_PREFERENCE = DWMWCP_ROUND` (8px native rounding that clips DWM Acrylic cleanly).
  - `DWMWA_SYSTEMBACKDROP_TYPE = DWMSBT_TRANSIENTWINDOW` (Acrylic blur).
  - `DWMWA_BORDER_COLOR = 0xFFFFFFFE` (`DWMWA_COLOR_NONE`) to let `egui`'s own `1px` rounded stroke draw cleanly.
- **Preventing Typing Flicker:**
  - Resizing an OpenGL/DWM Acrylic window mid-typing causes visual tearing. `target_height()` keeps the expanded search bar at a fixed `450.0` height whenever a query or non-`All` tab is active.
- **Foreground Focus (`force_foreground`):**
  - Windows blocks background processes from stealing focus (`SetForegroundWindow`).
  - `force_foreground()` calls `AllowSetForegroundWindow(ASFW_ANY)`, attaches temporarily to the current foreground window's thread (`AttachThreadInput`), calls `BringWindowToTop` + `SetForegroundWindow`, and if Windows still withholds focus, sends a harmless `VK_MENU` (`Alt`) `KEYEVENTF_KEYUP` nudge and retries.
- **Multi-Monitor Positioning (`active_monitor_bar_pos`):**
  - Reads `GetCursorPos` → `MonitorFromPoint(..., MONITOR_DEFAULTTONEAREST)` → `GetMonitorInfoW` (`rcWork`) and centers the bar horizontally in the upper quarter (`24%` from top) of the active monitor, scaled by `pixels_per_point`.

---

## 5. App Discovery & Lazy Icon Extraction (`src/apps.rs`, `src/icons.rs`)

- **Two-source App Indexing (`index_apps`):**
  1. Recursively scans `ProgramData` and `APPDATA` Start Menu `.lnk` shortcuts (filtering out uninstallers/readmes).
  2. Uses COM `SHGetKnownFolderItem(FOLDERID_AppsFolder)` + `IEnumShellItems` to enumerate Microsoft Store / UWP / MSIX apps by display name and AUMID (`SIGDN_PARENTRELATIVEPARSING`).
  - Runs on a background thread at startup and refreshes every **3 minutes**.
- **Lazy Icon Extraction (`icons.rs`):**
  - Icons are extracted **only for currently visible result rows** on background threads, cached up to 64 textures.
  - Standard `.lnk` / files use `SHGetFileInfoW(SHGFI_ICON | SHGFI_LARGEICON)` → `GetIconInfo` → `GetDIBits` (32-bit top-down BGRA→RGBA) and immediately call `DestroyIcon` + `DeleteObject` + `DeleteDC` to avoid GDI leaks.
  - UWP apps use `SHCreateItemFromParsingName("shell:AppsFolder\\<AUMID>")` → `IShellItemImageFactory::GetImage(32x32, SIIGBF_ICONONLY)`.

---

## 6. Deep File Search (`src/files.rs`)

- **Hybrid Strategy (`search_files`):**
  1. **Everything IPC (if running):** Finds `EVERYTHING_TASKBAR_NOTIFICATION`, creates a hidden `HWND_MESSAGE` reply window, sends `WM_COPYDATA` (`EVERYTHING_IPC_COPYDATA_QUERY2W`) with UTF-16 query + filter (`ext:...` / `folder:`), and pumps messages for up to 120ms to parse `EverythingIpcList2Header` results.
  2. **Built-in `LocalFileIndex` (fallback / zero-config):** Background walker indexing `%USERPROFILE%` (depth 8) and `D:`–`Z:` drives (depth 6), capped at `120,000` entries, skipping `Windows`, `Program Files`, `AppData`, `node_modules`, `.git`, `target`, etc. Auto-refreshes every **5 minutes**.
- **Fuzzy Scoring:** Uses `nucleo_matcher` (from the Helix editor) with smart-case normalization, giving filename matches a `+50` score boost over path-only matches.

---

## 7. Clipboard Listener (`src/clipboard.rs`)

- Spawns a hidden `HWND_MESSAGE` window registered with `AddClipboardFormatListener`.
- On `WM_CLIPBOARDUPDATE`, opens the clipboard (`OpenClipboard` / `GetClipboardData(CF_UNICODETEXT)` / `GlobalLock`), deduplicates, inserts at index 0, truncates to `max_clipboard_items`, and persists to `%APPDATA%\WhereTF\clipboard.json`.

---

## 8. Sticky Notes & Quicklinks (`src/ui.rs`, `src/quicklinks.rs`)

- **Sticky Notes (`note <text>`):**
  - Rendered via `ctx.show_viewport_deferred` as an always-on-top, borderless top-right corner window (`primary_monitor_top_right_pos`).
  - Supports click-to-copy, inline `edit`, and `×` dismiss (which explicitly hides, moves off-screen, closes the viewport, and trims RAM when empty).
  - Saved to `notes.json` next to `wtf.exe` (with `%APPDATA%\WhereTF\notes.json` fallback).
- **Quicklinks (`quicklinks.rs`):**
  - Supports `{query}` substitution (URL-encoded) or strips to the site root when the search input is empty.
  - **Incognito mode** reads `HKCU\...\UrlAssociations\https\UserChoice\ProgId` and `HKCR\<ProgId>\shell\open\command` to launch the user's default browser with `--incognito` (Chrome/Brave/Vivaldi/Opera), `--inprivate` (Edge), or `-private-window` (Firefox/LibreWolf/Zen).

---

## 9. Local Wi-Fi QR File Share (`src/share.rs`)

- Discovers the machine's outbound LAN IPv4 address using a non-sending `UdpSocket::connect("8.8.8.8:80")` + `local_addr()`.
- Binds `TcpListener::bind("0.0.0.0:0")` (non-blocking accept loop with a 3-minute TTL) and generates a 6-character random URL token (`http://<ip>:<port>/<token>`).
- Important Windows detail: accepted `TcpStream`s inherit non-blocking mode from the listener on Windows, so `stream.set_nonblocking(false)` is called immediately on `accept()`.
- Streams the selected file in **64 KB** chunks (`BufReader`) with `Content-Disposition: attachment`, keeping RAM flat even for large files.
- Renders a QR code texture (`qrcode` crate, 4-module quiet zone) in the Preview pane and auto-closes ~1.2s after a completed download.

---

## 10. Packaging & Watermarking (`build.rs`, `installer/WhereTF.iss`)

- `build.rs` uses `winresource` to embed `assets/logo.ico` and Windows PE version strings (`ProductName`, `FileDescription`, `CompanyName`, `LegalCopyright`).
- `src/ui.rs` embeds an XOR-encoded credit (`CREDIT_XOR`, triggered by `wtf??`) and a `#[used]` `BINARY_WATERMARK` referenced via `std::hint::black_box` so LTO does not strip it.
- `installer/WhereTF.iss` (Inno Setup 6) packages `target/release/wtf.exe` into `dist/WhereTF-Setup.exe`, grants `users-modify` on `{app}` for `notes.json`, optionally registers `HKCU\...\Run` startup, and configures the `WhereTF Local Share` Windows Firewall rule via `netsh`.
