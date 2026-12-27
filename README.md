# WhereTF (`wtf.exe`)

**WhereTF** is a minimal, ultra-lightweight Windows 11 launcher and productivity utility written in **Rust**. It combines an app/file launcher, live image/text preview, persistent clipboard history, editable sticky notes, web quicklinks, and local Wi-Fi QR file sharing into a single **~4.3 MB** native executable that idles at **~12 MB RAM** and **~0% CPU**.

---

## Features

- **Global Hotkey Launcher (`Win + Space`):** Opens a centered, blurred (`DWMSBT_TRANSIENTWINDOW`) JetBrains Mono search bar on whichever monitor your cursor is on. Both the Search (`Win + Space`) and Clipboard (`Alt + V`) hotkeys are customizable in Settings (`Ctrl + ,`).
- **App Launching:** Indexes Start Menu `.lnk` shortcuts and Microsoft Store / UWP apps (`shell:AppsFolder`), fuzzy-matched with `nucleo-matcher` and rendered with extracted Windows icons.
- **Deep File Search & Content Filters:**
  - Built-in background indexer scanning `%USERPROFILE%` (depth 8) and `D:`–`Z:` drives (depth 6), plus automatic **Voidtools Everything** IPC (`WM_COPYDATA`) when Everything is running.
  - Filter tabs (**`All` | `Apps` | `Files` | `Images` | `PDFs` | `Text` | `Folders`**) switchable via click or `Tab` / `Shift + Tab`, plus prefix shortcuts (`img `, `pdf `, `txt `, `dir `, `file `).
  - `Enter` opens the item; `Ctrl + Enter` reveals it in File Explorer.
  - Auto-refreshes apps every 3 minutes and local files every 5 minutes (or on demand via `reindex` / `refresh` / **Refresh Index**).
- **Quick Preview Pane:**
  - Live thumbnail preview for images (`.png`, `.jpg`, `.jpeg`, `.webp`, `.bmp`, `.gif`).
  - First-12-lines snippet preview for text, config, and source code files.
  - File size and path details for PDFs, folders, and other files.
- **Persistent Clipboard History (`Alt + V` or `cb `):** Listens to `WM_CLIPBOARDUPDATE`, stores history in `%APPDATA%\WhereTF\clipboard.json`, and copies any entry back with `Enter`.
- **Editable Sticky Notes (`note <text>`):** Pins an always-on-top floating note widget to the top-right corner of your primary monitor. Click to copy, click `edit` to modify inline, or `×` to dismiss. Persisted in `notes.json` inside the install directory.
- **Web Quicklinks + Normal/Incognito Toggle:** One-click buttons for **Google**, **YouTube**, and **ChatGPT** (plus `+` to add custom `{query}` links), with a **Normal / Incognito** toggle that detects your default browser (`Chrome`, `Brave`, `Edge`, `Firefox`, etc.) from the Windows Registry.
- **Local Wi-Fi QR File Sharing (`Ctrl + S`):** Spins up a temporary, scoped `TcpListener` HTTP/1.1 server on your local Wi-Fi IP and displays a scannable QR code in the Preview pane. Streams files in 64 KB chunks, auto-closes ~1.2s after download (or after 3 minutes), and supports automatic Windows Firewall setup via the installer.

---

## Keyboard Shortcuts

| Shortcut | Action |
| :--- | :--- |
| `Win + Space` | Toggle Search Bar (customizable in Settings) |
| `Alt + V` | Toggle Clipboard History (customizable in Settings) |
| `Tab` / `Shift + Tab` | Cycle filter tabs (`All`, `Apps`, `Files`, `Images`, `PDFs`, `Text`, `Folders`) |
| `Up` / `Down` | Navigate results |
| `Enter` | Launch app / open file / copy clipboard item / pin Sticky Note |
| `Ctrl + Enter` | Reveal selected file in File Explorer |
| `Ctrl + S` | Share selected file to phone via Wi-Fi QR code |
| `Ctrl + ,` | Open Settings |
| `Esc` | Close bar / exit Settings |

---

## Project Structure

```text
WhereTF/
├── Cargo.toml                  # Crate manifest (binary name: wtf) & release LTO profile
├── build.rs                    # Embeds logo.ico and PE metadata (ProductName, Copyright)
├── assets/
│   ├── JetBrainsMono-Regular.ttf
│   ├── logo.png / logo.ico
│   └── wizard_banner.bmp
├── installer/
│   ├── WhereTF.iss             # Inno Setup 6 script -> dist/WhereTF-Setup.exe
│   └── README_QUICKSTART.txt
└── src/
    ├── main.rs                 # Single-instance mutex, tray/hotkey wiring, eframe bootstrap
    ├── ui.rs                   # Search bar, filter tabs, preview pane, sticky notes, settings
    ├── hotkey.rs               # WH_KEYBOARD_LL global hook + Start Menu suppression
    ├── apps.rs                 # Start Menu .lnk + shell:AppsFolder UWP app indexer & launcher
    ├── files.rs                # LocalFileIndex walker + Everything WM_COPYDATA IPC client
    ├── icons.rs                # Lazy Win32 icon extraction (SHGetFileInfoW / IShellItemImageFactory)
    ├── clipboard.rs            # WM_CLIPBOARDUPDATE listener + JSON persistence
    ├── quicklinks.rs           # URL resolution + Registry default-browser incognito detection
    ├── share.rs                # Temporary HTTP/1.1 file server + QR code generator
    ├── config.rs               # AppConfig (config.json) + HKCU startup registry helper
    ├── wallpaper.rs            # Dark & Light theme palettes
    ├── tray.rs                 # System tray icon & menu
    └── win_effects.rs          # DWM Acrylic blur, multi-monitor positioning, foreground focus, RAM trim
```

---

## Building from Source (Windows)

### Prerequisites
- Rust (`x86_64-pc-windows-gnu` toolchain) + MinGW-w64 (e.g., WinLibs)
- Optional: **Inno Setup 6** (`ISCC.exe`) to compile `WhereTF-Setup.exe`

### Compile Release Executable (`target/release/wtf.exe`)
```powershell
cargo +stable-x86_64-pc-windows-gnu build --release
```

### Compile Windows Installer (`dist/WhereTF-Setup.exe`)
```powershell
ISCC.exe installer\WhereTF.iss
```

---

## License / Author

Done by **Sid (@DyS)**.
