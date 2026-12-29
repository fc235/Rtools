//! Extracts the shell icon of a file or `shell:` item as RGBA pixels.

use super::wide;
use std::ffi::c_void;
use windows::Win32::UI::{
    Controls::{IImageList, ILD_TRANSPARENT},
    Shell::SHGetImageList,
};
use windows_sys::Win32::Graphics::Gdi::{
    BI_RGB, BITMAP, BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleDC, DIB_RGB_COLORS, DeleteDC,
    DeleteObject, GetDIBits, GetObjectW, HBITMAP,
};
use windows_sys::Win32::System::Com::CoTaskMemFree;
use windows_sys::Win32::UI::Shell::Common::ITEMIDLIST;
use windows_sys::Win32::UI::Shell::{
    SHFILEINFOW, SHGFI_ICON, SHGFI_LARGEICON, SHGFI_PIDL, SHGFI_SYSICONINDEX, SHGetFileInfoW,
    SHIL_EXTRALARGE, SHParseDisplayName,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{DestroyIcon, GetIconInfo, HICON, ICONINFO};
pub struct Rgba {
    pub width: usize,
    pub height: usize,
    pub pixels: Vec<u8>,
}

/// Returns the 48x48 shell icon (or 32x32 when that is all the item has).
/// Call from a thread with COM initialized.
pub fn file_icon(path: &str) -> Option<Rgba> {
    let p = wide(path);
    let mut pidl: *mut ITEMIDLIST = std::ptr::null_mut();
    // `shell:AppsFolder\...` (Store apps) can only be resolved through a PIDL.
    let use_pidl = path.starts_with("shell:")
        && unsafe {
            SHParseDisplayName(
                p.as_ptr(),
                std::ptr::null_mut(),
                &mut pidl,
                0,
                std::ptr::null_mut(),
            )
        } == 0
        && !pidl.is_null();
    let query = |flags: u32, info: &mut SHFILEINFOW| -> usize {
        let size = size_of::<SHFILEINFOW>() as u32;
        unsafe {
            if use_pidl {
                SHGetFileInfoW(pidl as *const u16, 0, info, size, flags | SHGFI_PIDL)
            } else {
                SHGetFileInfoW(p.as_ptr(), 0, info, size, flags)
            }
        }
    };

    let mut out = None;
    let mut info: SHFILEINFOW = unsafe { std::mem::zeroed() };
    if query(SHGFI_SYSICONINDEX, &mut info) != 0 {
        out = extra_large(info.iIcon);
    }
    if out.is_none() {
        let mut info: SHFILEINFOW = unsafe { std::mem::zeroed() };
        if query(SHGFI_ICON | SHGFI_LARGEICON, &mut info) != 0 && !info.hIcon.is_null() {
            out = icon_to_rgba(info.hIcon);
            unsafe { DestroyIcon(info.hIcon) };
        }
    }
    if use_pidl {
        unsafe { CoTaskMemFree(pidl as *const c_void) };
    }
    out
}

/// Icon `index` from the system "extra large" (48px) image list.
fn extra_large(index: i32) -> Option<Rgba> {
    unsafe {
        let list: IImageList = SHGetImageList(SHIL_EXTRALARGE as i32).ok()?;
        let icon = list.GetIcon(index, ILD_TRANSPARENT.0).ok()?.0;
        let out = icon_to_rgba(icon).map(crop_small);
        DestroyIcon(icon);
        out
    }
}

/// Apps that only ship a 32px icon get it drawn in the top-left of the 48px cell; cut it out.
fn crop_small(img: Rgba) -> Rgba {
    if img.width != 48 || img.height != 48 {
        return img;
    }
    let (mut max_x, mut max_y) = (0, 0);
    for y in 0..img.height {
        for x in 0..img.width {
            if img.pixels[(y * img.width + x) * 4 + 3] != 0 {
                max_x = max_x.max(x + 1);
                max_y = max_y.max(y + 1);
            }
        }
    }
    if max_x == 0 || max_x > 32 || max_y > 32 {
        return img;
    }
    let mut pixels = Vec::with_capacity(32 * 32 * 4);
    for y in 0..32 {
        let start = y * img.width * 4;
        pixels.extend_from_slice(&img.pixels[start..start + 32 * 4]);
    }
    Rgba {
        width: 32,
        height: 32,
        pixels,
    }
}

/// Reads a bitmap as top-down 32-bit BGRA.
unsafe fn read_bitmap(bmp: HBITMAP, w: i32, h: i32) -> Option<Vec<u8>> {
    unsafe {
        let mut bmi: BITMAPINFO = std::mem::zeroed();
        bmi.bmiHeader = BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w,
            biHeight: -h, // top-down
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB,
            ..std::mem::zeroed()
        };
        let mut buf = vec![0u8; (w * h * 4) as usize];
        let dc = CreateCompatibleDC(std::ptr::null_mut());
        let lines = GetDIBits(
            dc,
            bmp,
            0,
            h as u32,
            buf.as_mut_ptr() as _,
            &mut bmi,
            DIB_RGB_COLORS,
        );
        DeleteDC(dc);
        (lines != 0).then_some(buf)
    }
}

fn icon_to_rgba(icon: HICON) -> Option<Rgba> {
    unsafe {
        let mut ii: ICONINFO = std::mem::zeroed();
        if GetIconInfo(icon, &mut ii) == 0 {
            return None;
        }
        let result = (|| {
            if ii.hbmColor.is_null() {
                return None;
            }
            let mut bm: BITMAP = std::mem::zeroed();
            GetObjectW(
                ii.hbmColor,
                size_of::<BITMAP>() as i32,
                &mut bm as *mut _ as _,
            );
            let (w, h) = (bm.bmWidth, bm.bmHeight);
            if w <= 0 || h <= 0 {
                return None;
            }
            let mut buf = read_bitmap(ii.hbmColor, w, h)?;
            // Old icons have no alpha channel; their transparency lives in the AND mask
            // (white = transparent).
            let (pixels, _) = buf.as_chunks_mut::<4>();
            let has_alpha = pixels.iter().any(|px| px[3] != 0);
            let mask = if has_alpha || ii.hbmMask.is_null() {
                None
            } else {
                read_bitmap(ii.hbmMask, w, h)
            };
            for (i, px) in pixels.iter_mut().enumerate() {
                px.swap(0, 2); // BGRA -> RGBA
                if !has_alpha {
                    let transparent = mask.as_ref().is_some_and(|m| m[i * 4] != 0);
                    px[3] = if transparent { 0 } else { 255 };
                }
            }
            Some(Rgba {
                width: w as usize,
                height: h as usize,
                pixels: buf,
            })
        })();
        if !ii.hbmColor.is_null() {
            DeleteObject(ii.hbmColor);
        }
        if !ii.hbmMask.is_null() {
            DeleteObject(ii.hbmMask);
        }
        result
    }
}
