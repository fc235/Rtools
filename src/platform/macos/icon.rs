//! Extracts the macOS shell icon of a file, folder, or `.app` bundle as unmultiplied RGBA8 pixels.

use std::ffi::c_void;
use std::path::Path;

use objc2::rc::autoreleasepool;
use objc2_app_kit::NSWorkspace;
use objc2_core_foundation::{CGFloat, CGPoint, CGRect, CGSize};
use objc2_core_graphics::{
    CGBitmapContextCreate, CGColorSpace, CGContext, CGImage, CGImageAlphaInfo,
    CGImageByteOrderInfo, CGInterpolationQuality,
};
use objc2_foundation::{NSPoint, NSRect, NSSize, NSString};

const ICON_SIZE: usize = 64;

pub struct Rgba {
    pub width: usize,
    pub height: usize,
    pub pixels: Vec<u8>,
}

/// Returns the 64x64 shell icon for `path` as unmultiplied RGBA8 pixels.
/// Safe to invoke from background threads.
pub fn file_icon(path: &str) -> Option<Rgba> {
    if path.is_empty() || !Path::new(path).exists() {
        return None;
    }
    autoreleasepool(|_| render_icon(path))
}

fn render_icon(path: &str) -> Option<Rgba> {
    let workspace = NSWorkspace::sharedWorkspace();
    let ns_path = NSString::from_str(path);
    let image = workspace.iconForFile(&ns_path);

    let size = ICON_SIZE as CGFloat;
    image.setSize(NSSize::new(size, size));

    let mut proposed = NSRect::new(NSPoint::ZERO, NSSize::new(size, size));
    let cg_image =
        unsafe { image.CGImageForProposedRect_context_hints(&mut proposed, None, None) }?;

    let src_w = CGImage::width(Some(&cg_image));
    let src_h = CGImage::height(Some(&cg_image));
    if src_w == 0 || src_h == 0 {
        return None;
    }

    let color_space = CGColorSpace::new_device_rgb()?;
    // Big-endian 32-bit RGBA places bytes in [R, G, B, A] memory order on all CPUs.
    let bitmap_info = CGImageAlphaInfo::PremultipliedLast.0 | CGImageByteOrderInfo::Order32Big.0;

    let mut pixels = vec![0u8; ICON_SIZE * ICON_SIZE * 4];
    let ctx = unsafe {
        CGBitmapContextCreate(
            pixels.as_mut_ptr().cast::<c_void>(),
            ICON_SIZE,
            ICON_SIZE,
            8,
            ICON_SIZE * 4,
            Some(&color_space),
            bitmap_info,
        )
    }?;

    CGContext::set_interpolation_quality(Some(&ctx), CGInterpolationQuality::High);
    let dest_rect = aspect_fit_rect(src_w, src_h, size);
    CGContext::draw_image(Some(&ctx), dest_rect, Some(&cg_image));
    // Release the CoreGraphics context before mutating the pixel buffer in place.
    drop(ctx);

    unpremultiply_rgba(&mut pixels);

    Some(Rgba {
        width: ICON_SIZE,
        height: ICON_SIZE,
        pixels,
    })
}

fn aspect_fit_rect(src_w: usize, src_h: usize, target: CGFloat) -> CGRect {
    if src_w == src_h {
        return CGRect::new(CGPoint::ZERO, CGSize::new(target, target));
    }
    let scale = target / (src_w.max(src_h) as CGFloat);
    let w = (src_w as CGFloat) * scale;
    let h = (src_h as CGFloat) * scale;
    CGRect::new(
        CGPoint::new((target - w) * 0.5, (target - h) * 0.5),
        CGSize::new(w, h),
    )
}

/// CoreGraphics renders premultiplied alpha; egui expects straight (unmultiplied) RGBA8.
fn unpremultiply_rgba(pixels: &mut [u8]) {
    for px in pixels.as_chunks_mut::<4>().0 {
        let a = px[3];
        if a == 0 {
            px[0] = 0;
            px[1] = 0;
            px[2] = 0;
        } else if a < 255 {
            let a32 = u32::from(a);
            let half = a32 / 2;
            for c in &mut px[..3] {
                *c = ((u32::from(*c) * 255 + half) / a32).min(255) as u8;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unpremultiply_converts_transparent_semi_and_opaque_pixels() {
        let mut pixels = vec![
            10, 20, 30, 0, // transparent: RGB cleared
            64, 128, 128, 128, // 50% alpha: ~128, 255, 255
            200, 100, 50, 255, // opaque: unchanged
            100, 100, 100, 50, // premultiplied > alpha: clamped to 255
        ];
        unpremultiply_rgba(&mut pixels);
        assert_eq!(&pixels[0..4], &[0, 0, 0, 0]);
        assert_eq!(&pixels[4..8], &[128, 255, 255, 128]);
        assert_eq!(&pixels[8..12], &[200, 100, 50, 255]);
        assert_eq!(&pixels[12..16], &[255, 255, 255, 50]);
    }

    #[test]
    fn aspect_fit_centers_non_square_images() {
        let sq = aspect_fit_rect(128, 128, 64.0);
        assert_eq!(sq, CGRect::new(CGPoint::ZERO, CGSize::new(64.0, 64.0)));

        let wide = aspect_fit_rect(128, 64, 64.0);
        assert_eq!(
            wide,
            CGRect::new(CGPoint::new(0.0, 16.0), CGSize::new(64.0, 32.0))
        );
    }

    #[test]
    fn file_icon_handles_missing_and_real_paths_on_background_thread() {
        assert!(file_icon("").is_none());
        assert!(file_icon("/nonexistent-rtools-icon-path").is_none());

        let rgba = std::thread::spawn(|| file_icon("/Applications"))
            .join()
            .unwrap()
            .expect("icon for /Applications");
        assert_eq!(rgba.width, ICON_SIZE);
        assert_eq!(rgba.height, ICON_SIZE);
        assert_eq!(rgba.pixels.len(), ICON_SIZE * ICON_SIZE * 4);
        assert!(
            rgba.pixels.as_chunks::<4>().0.iter().any(|px| px[3] > 0),
            "expected at least one visible pixel"
        );
    }
}
