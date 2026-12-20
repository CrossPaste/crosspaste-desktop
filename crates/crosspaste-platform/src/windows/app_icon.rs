//! Windows application icon extraction as PNG bytes, matching Kotlin `WindowsIconUtils` and
//! `JIconExtract`.
//!
//! Prefers `IShellItemImageFactory::GetImage` across descending icon sizes (512 down to 16) for
//! crisp high-DPI icons, falling back to `ExtractIconExW` + `GetIconInfo`.

use std::mem::size_of;
use std::path::Path;

use windows::Win32::Foundation::SIZE;
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAP, BITMAPINFO, BITMAPINFOHEADER, DIB_RGB_COLORS, DeleteObject, GetDC, GetDIBits,
    GetObjectW, HBITMAP, HGDIOBJ, ReleaseDC,
};
use windows::Win32::System::Com::COINIT_APARTMENTTHREADED;
use windows::Win32::UI::Shell::{
    ExtractIconExW, IShellItemImageFactory, SHCreateItemFromParsingName, SIIGBF,
};
use windows::Win32::UI::WindowsAndMessaging::{DestroyIcon, GetIconInfo, HICON, ICONINFO};
use windows::core::PCWSTR;

use crate::image::RgbaImage;

use super::com::ComGuard;
use super::image::encode_rgba_to_png;
use super::process::to_wide_nul;

const ICON_SIZES: [i32; 8] = [512, 256, 128, 96, 64, 48, 32, 16];

/// Extracts an application's icon from `exe_path` and encodes it as PNG bytes.
pub(crate) fn extract_app_icon_png(exe_path: &str) -> Option<Vec<u8>> {
    if exe_path.is_empty() || !Path::new(exe_path).exists() {
        return None;
    }
    let rgba =
        extract_via_shell_item(exe_path).or_else(|| extract_via_extract_icon_ex(exe_path))?;
    encode_rgba_to_png(&rgba)
}

fn extract_via_shell_item(exe_path: &str) -> Option<RgbaImage> {
    let _com = ComGuard::init(COINIT_APARTMENTTHREADED)?;
    let wide = to_wide_nul(exe_path);
    // SAFETY: COM is initialized and `wide` is NUL-terminated UTF-16.
    let factory: IShellItemImageFactory =
        unsafe { SHCreateItemFromParsingName(PCWSTR(wide.as_ptr()), None) }.ok()?;

    for size in ICON_SIZES {
        // SAFETY: `factory` is a valid COM interface pointer.
        let Ok(hbitmap) = (unsafe { factory.GetImage(SIZE { cx: size, cy: size }, SIIGBF(0)) })
        else {
            continue;
        };
        if hbitmap.is_invalid() {
            continue;
        }
        let _guard = GdiObjectGuard(HGDIOBJ(hbitmap.0));
        let min_dim = (size / 2) as u32;
        if let Some(rgba) = hbitmap_to_rgba(hbitmap, min_dim, min_dim) {
            return Some(rgba);
        }
    }
    None
}

fn extract_via_extract_icon_ex(exe_path: &str) -> Option<RgbaImage> {
    let wide = to_wide_nul(exe_path);
    let mut large = HICON::default();
    let mut small = HICON::default();
    // SAFETY: `wide` is NUL-terminated UTF-16; output pointers are valid for 1 element.
    let count = unsafe {
        ExtractIconExW(
            PCWSTR(wide.as_ptr()),
            0,
            Some(&mut large),
            Some(&mut small),
            1,
        )
    };
    let _large_guard = IconGuard(large);
    let _small_guard = IconGuard(small);

    if count == 0 {
        return None;
    }
    let hicon = if !large.is_invalid() {
        large
    } else if !small.is_invalid() {
        small
    } else {
        return None;
    };
    hicon_to_rgba(hicon)
}

fn hicon_to_rgba(hicon: HICON) -> Option<RgbaImage> {
    let mut info = ICONINFO::default();
    // SAFETY: `hicon` is valid; `GetIconInfo` fills `info` with owned bitmaps freed by guards.
    unsafe { GetIconInfo(hicon, &mut info) }.ok()?;
    let _color_guard = GdiObjectGuard(HGDIOBJ(info.hbmColor.0));
    let _mask_guard = GdiObjectGuard(HGDIOBJ(info.hbmMask.0));

    if !info.hbmColor.is_invalid() {
        let mut color = hbitmap_to_rgba_raw(info.hbmColor, 0, 0)?;
        let has_alpha = color.pixels.as_chunks::<4>().0.iter().any(|px| px[3] != 0);
        if !has_alpha {
            if !info.hbmMask.is_invalid()
                && let Some(mask) = hbitmap_to_rgba_raw(info.hbmMask, 0, 0)
                && mask.width == color.width
                && mask.height == color.height
            {
                // Monochrome AND mask: white (255) pixels are transparent, black (0) are opaque.
                for (c_px, m_px) in color
                    .pixels
                    .as_chunks_mut::<4>()
                    .0
                    .iter_mut()
                    .zip(mask.pixels.as_chunks::<4>().0.iter())
                {
                    c_px[3] = if m_px[0] > 127 { 0 } else { 255 };
                }
            } else {
                for px in color.pixels.as_chunks_mut::<4>().0 {
                    px[3] = 255;
                }
            }
        }
        return Some(color);
    }

    None
}

fn hbitmap_to_rgba(hbitmap: HBITMAP, min_width: u32, min_height: u32) -> Option<RgbaImage> {
    let mut image = hbitmap_to_rgba_raw(hbitmap, min_width, min_height)?;
    let any_alpha = image.pixels.as_chunks::<4>().0.iter().any(|px| px[3] != 0);
    if !any_alpha {
        for px in image.pixels.as_chunks_mut::<4>().0 {
            px[3] = 255;
        }
    }
    Some(image)
}

fn hbitmap_to_rgba_raw(hbitmap: HBITMAP, min_width: u32, min_height: u32) -> Option<RgbaImage> {
    let mut bm = BITMAP::default();
    // SAFETY: `bm` has size `size_of::<BITMAP>()`.
    let got = unsafe {
        GetObjectW(
            HGDIOBJ(hbitmap.0),
            size_of::<BITMAP>() as i32,
            Some((&mut bm as *mut BITMAP).cast()),
        )
    };
    if got <= 0 || bm.bmWidth <= 0 || bm.bmHeight <= 0 {
        return None;
    }

    let width = bm.bmWidth as u32;
    let height = bm.bmHeight as u32;
    if width < min_width || height < min_height {
        return None;
    }

    let pixel_count = (width as usize).checked_mul(height as usize)?;
    let byte_len = pixel_count.checked_mul(4)?;
    let mut bgra = Vec::new();
    bgra.try_reserve_exact(byte_len).ok()?;
    bgra.resize(byte_len, 0u8);

    // SAFETY: `GetDC(None)` acquires the screen DC, released by `ScreenDcGuard`.
    let dc = unsafe { GetDC(None) };
    if dc.is_invalid() {
        return None;
    }
    let _dc_guard = ScreenDcGuard(dc);

    let mut bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: bm.bmWidth,
            biHeight: -bm.bmHeight, // top-down
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };

    // SAFETY: `bgra` holds `height * width * 4` bytes matching the 32-bit top-down `BITMAPINFO`.
    let lines = unsafe {
        GetDIBits(
            dc,
            hbitmap,
            0,
            height,
            Some(bgra.as_mut_ptr().cast()),
            &mut bmi,
            DIB_RGB_COLORS,
        )
    };
    if lines == 0 {
        return None;
    }

    // Convert BGRA -> RGBA in place.
    for px in bgra.as_chunks_mut::<4>().0 {
        px.swap(0, 2);
    }

    Some(RgbaImage {
        width,
        height,
        pixels: bgra,
    })
}

struct GdiObjectGuard(HGDIOBJ);
impl Drop for GdiObjectGuard {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            // SAFETY: Owned GDI object handle.
            let _ = unsafe { DeleteObject(self.0) };
        }
    }
}

struct IconGuard(HICON);
impl Drop for IconGuard {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            // SAFETY: Owned `HICON` handle from `ExtractIconExW`.
            let _ = unsafe { DestroyIcon(self.0) };
        }
    }
}

struct ScreenDcGuard(windows::Win32::Graphics::Gdi::HDC);
impl Drop for ScreenDcGuard {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            // SAFETY: Paired with `GetDC(None)`.
            let _ = unsafe { ReleaseDC(None, self.0) };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_png_icon_for_system_exe_and_returns_none_for_missing_path() {
        assert_eq!(
            extract_app_icon_png(r"C:\nonexistent\missing_app.exe"),
            None
        );

        let system_root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
        let explorer = Path::new(&system_root).join("explorer.exe");
        if explorer.exists() {
            let png = extract_app_icon_png(explorer.to_str().unwrap())
                .expect("explorer.exe icon should extract to PNG");
            assert!(png.starts_with(b"\x89PNG\r\n\x1a\n"));
            assert!(super::super::image::image_size(&png).is_some());
        }
    }
}
