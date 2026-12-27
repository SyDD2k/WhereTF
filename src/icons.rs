use eframe::egui;
use windows::core::PCWSTR;
use windows::Win32::Foundation::SIZE;
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, DeleteDC, DeleteObject, GetDIBits, GetObjectW, BITMAP, BITMAPINFO,
    BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HBITMAP,
};
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED};
use windows::Win32::UI::Shell::{
    IShellItemImageFactory, SHCreateItemFromParsingName, SHGetFileInfoW, SHFILEINFOW, SHGFI_ICON,
    SHGFI_LARGEICON, SIIGBF_ICONONLY,
};
use windows::Win32::UI::WindowsAndMessaging::{DestroyIcon, GetIconInfo, HICON, ICONINFO};

pub struct ExtractedIcon {
    pub key: String,
    pub width: usize,
    pub height: usize,
    pub rgba: Vec<u8>,
}

pub fn extract_icon_rgba(target: &str, is_uwp: bool) -> Option<ExtractedIcon> {
    if is_uwp {
        let parsing = format!("shell:AppsFolder\\{target}");
        if let Some((w, h, rgba)) = extract_shell_item_bitmap(&parsing, 32) {
            return Some(ExtractedIcon {
                key: target.to_string(),
                width: w,
                height: h,
                rgba,
            });
        }
        return None;
    }

    extract_shgetfileinfo_icon(target).map(|(w, h, rgba)| ExtractedIcon {
        key: target.to_string(),
        width: w,
        height: h,
        rgba,
    })
}

fn extract_shgetfileinfo_icon(path: &str) -> Option<(usize, usize, Vec<u8>)> {
    let mut wide: Vec<u16> = path.encode_utf16().collect();
    wide.push(0);

    unsafe {
        let mut shfi = SHFILEINFOW::default();
        let res = SHGetFileInfoW(
            PCWSTR(wide.as_ptr()),
            windows::Win32::Storage::FileSystem::FILE_FLAGS_AND_ATTRIBUTES(0),
            Some(&mut shfi),
            std::mem::size_of::<SHFILEINFOW>() as u32,
            SHGFI_ICON | SHGFI_LARGEICON,
        );
        if res == 0 || shfi.hIcon.is_invalid() {
            return None;
        }
        let rgba = hicon_to_rgba(shfi.hIcon);
        let _ = DestroyIcon(shfi.hIcon);
        rgba
    }
}

fn extract_shell_item_bitmap(parsing_name: &str, size: i32) -> Option<(usize, usize, Vec<u8>)> {
    let mut wide: Vec<u16> = parsing_name.encode_utf16().collect();
    wide.push(0);

    unsafe {
        let hr = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let did_init = hr.is_ok();

        let result = (|| {
            let factory: IShellItemImageFactory =
                SHCreateItemFromParsingName(PCWSTR(wide.as_ptr()), None).ok()?;
            let hbmp = factory
                .GetImage(SIZE { cx: size, cy: size }, SIIGBF_ICONONLY)
                .ok()?;
            let rgba = hbitmap_to_rgba(hbmp);
            let _ = DeleteObject(hbmp);
            rgba
        })();

        if did_init {
            CoUninitialize();
        }
        result
    }
}

unsafe fn hicon_to_rgba(hicon: HICON) -> Option<(usize, usize, Vec<u8>)> {
    let mut info = ICONINFO::default();
    if GetIconInfo(hicon, &mut info).is_err() {
        return None;
    }

    let result = if !info.hbmColor.is_invalid() {
        hbitmap_to_rgba(info.hbmColor)
    } else {
        None
    };

    if !info.hbmColor.is_invalid() {
        let _ = DeleteObject(info.hbmColor);
    }
    if !info.hbmMask.is_invalid() {
        let _ = DeleteObject(info.hbmMask);
    }
    result
}

unsafe fn hbitmap_to_rgba(hbmp: HBITMAP) -> Option<(usize, usize, Vec<u8>)> {
    let mut bmp = BITMAP::default();
    if GetObjectW(
        hbmp,
        std::mem::size_of::<BITMAP>() as i32,
        Some(&mut bmp as *mut _ as *mut _),
    ) == 0
    {
        return None;
    }

    let w = bmp.bmWidth;
    let h = bmp.bmHeight.abs();
    if w <= 0 || h <= 0 || w > 256 || h > 256 {
        return None;
    }

    let mut bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w,
            biHeight: -h, // top-down DIB
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };

    let hdc = CreateCompatibleDC(None);
    if hdc.is_invalid() {
        return None;
    }

    let mut buf = vec![0u8; (w * h * 4) as usize];
    let lines = GetDIBits(
        hdc,
        hbmp,
        0,
        h as u32,
        Some(buf.as_mut_ptr() as *mut _),
        &mut bmi,
        DIB_RGB_COLORS,
    );
    let _ = DeleteDC(hdc);

    if lines == 0 {
        return None;
    }

    // BGRA -> RGBA, and handle icons with zero alpha channel by checking if all alpha bytes are 0
    let mut has_alpha = false;
    for chunk in buf.chunks_exact_mut(4) {
        chunk.swap(0, 2); // B <-> R
        if chunk[3] != 0 {
            has_alpha = true;
        }
    }
    if !has_alpha {
        for chunk in buf.chunks_exact_mut(4) {
            if chunk[0] != 0 || chunk[1] != 0 || chunk[2] != 0 {
                chunk[3] = 255;
            }
        }
    }

    Some((w as usize, h as usize, buf))
}

pub fn to_color_image(icon: &ExtractedIcon) -> egui::ColorImage {
    egui::ColorImage::from_rgba_unmultiplied([icon.width, icon.height], &icon.rgba)
}
