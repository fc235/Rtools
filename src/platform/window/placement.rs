//! The panel has no frame. Move and size it together in physical desktop pixels.
use eframe::egui;
use windows_sys::Win32::{
    Foundation::{HWND, POINT, RECT},
    Graphics::Gdi::{
        GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint, MonitorFromWindow,
    },
    UI::WindowsAndMessaging::{
        GetCursorPos, GetWindowRect, SWP_NOACTIVATE, SWP_NOZORDER, SetWindowPos,
    },
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Bounds {
    x: i32,
    y: i32,
    w: i32,
    h: i32,
}

impl From<RECT> for Bounds {
    fn from(r: RECT) -> Self {
        Self {
            x: r.left,
            y: r.top,
            w: r.right - r.left,
            h: r.bottom - r.top,
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
struct Display {
    work: Bounds,
    scale: f32,
}

#[derive(Default)]
pub struct Placement {
    // Remember the last automatic position to distinguish a native drag from a resize.
    anchor: Option<(Display, i32, i32)>,
    // Preserve the user's zoom when a short or narrow work area forces a smaller UI.
    limited_zoom: Option<(f32, f32)>,
}

impl Placement {
    pub fn recenter(&mut self) {
        self.anchor = None;
    }

    fn layout(
        &mut self,
        display: Display,
        current: Bounds,
        size: egui::Vec2,
        zoom: f32,
    ) -> (Bounds, f32) {
        let work = display.work;
        let preferred = match self.limited_zoom {
            Some((original, applied)) if zoom == applied => original,
            _ => zoom,
        };
        let max_scale = (work.w as f32 / size.x).min(work.h as f32 / size.y);
        let fitted = preferred.min(max_scale / display.scale);
        self.limited_zoom = (fitted < preferred).then_some((preferred, fitted));
        let scale = display.scale * fitted;
        let w = (size.x * scale).round() as i32;
        let h = (size.y * scale).round() as i32;
        (self.position(display, current, w, h), fitted)
    }

    fn position(&mut self, display: Display, current: Bounds, w: i32, h: i32) -> Bounds {
        let work = display.work;
        let w = w.clamp(1, work.w);
        let h = h.clamp(1, work.h);
        let x = work.x + (work.w - w) / 2;
        let y = work.y + (work.h / 5).min(work.h - h);
        let previous = self.anchor.replace((display, x, y));
        let mut target = Bounds { x, y, w, h };
        if let Some((old, left, top)) = previous
            && old == display
            && (left, top) != (current.x, current.y)
        {
            target.x = current.x.clamp(work.x, work.x + work.w - w);
            target.y = current.y.clamp(work.y, work.y + work.h - h);
        }
        target
    }

    /// Before showing a hidden window, pass None to position it without setting
    /// zoom. Only a measured frame knows the new page's logical size.
    pub fn sync(&mut self, hwnd: HWND, ctx: &egui::Context, size: Option<egui::Vec2>) -> bool {
        if size.is_none() {
            self.recenter();
        }
        if hwnd.is_null() {
            return false;
        }
        // Windows owns the drag. Clamping between mouse-down and mouse-up
        // would prevent the panel from crossing a monitor boundary.
        if self.anchor.is_some() && ctx.input(|i| i.pointer.primary_down()) {
            return true;
        }
        let mut rect = RECT::default();
        let mut info = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        unsafe {
            let mut pt = POINT::default();
            let monitor = if self.anchor.is_none() && GetCursorPos(&mut pt) != 0 {
                MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST)
            } else {
                MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST)
            };
            if GetMonitorInfoW(monitor, &mut info) == 0 || GetWindowRect(hwnd, &mut rect) == 0 {
                return false;
            }
        }
        let work = Bounds::from(info.rcWork);
        if work.w <= 0 || work.h <= 0 {
            return false;
        }
        let display = Display {
            work,
            scale: ctx.native_pixels_per_point().unwrap_or(1.0),
        };
        let current = Bounds::from(rect);
        let (target, zoom) = match size {
            Some(size) => self.layout(display, current, size, ctx.zoom_factor()),
            None => (
                self.position(display, current, current.w, current.h),
                ctx.zoom_factor(),
            ),
        };
        if target != current {
            let ok = unsafe {
                SetWindowPos(
                    hwnd,
                    std::ptr::null_mut(),
                    target.x,
                    target.y,
                    target.w,
                    target.h,
                    SWP_NOACTIVATE | SWP_NOZORDER,
                )
            };
            if ok == 0 {
                self.recenter();
                return false;
            }
            // A move to another monitor can synchronously trigger WM_DPICHANGED.
            // Re-read the actual rectangle and winit's new native scale next pass.
            ctx.request_repaint();
        }
        if zoom != ctx.zoom_factor() {
            ctx.set_zoom_factor(zoom);
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::vec2;

    fn screen(x: i32, y: i32, w: i32, h: i32, scale: f32) -> Display {
        Display {
            work: Bounds { x, y, w, h },
            scale,
        }
    }

    #[test]
    fn new_resolution_dpi_or_work_area_supersedes_dragged_coordinates() {
        let mut panel = Placement::default();
        let left = screen(-1920, -160, 1920, 1040, 1.);
        let size = vec2(760., 520.);
        let (initial, _) = panel.layout(left, left.work, size, 1.);
        assert_eq!((initial.x, initial.y), (-1340, 48));
        let dragged = Bounds {
            x: -812,
            y: 360,
            ..initial
        };
        assert_eq!(panel.layout(left, dragged, size, 1.).0, dragged);
        let (large, _) = panel.layout(Display { scale: 1.5, ..left }, dragged, size, 1.);
        assert_eq!(
            large,
            Bounds {
                x: -1530,
                y: 48,
                w: 1140,
                h: 780
            }
        );
        let primary = screen(0, 0, 1366, 720, 1.25);
        let (after_unplug, _) = panel.layout(primary, large, size, 1.);
        assert_eq!(
            after_unplug,
            Bounds {
                x: 208,
                y: 70,
                w: 950,
                h: 650
            }
        );
        let taskbar_left = screen(50, 0, 1316, 768, 1.25);
        let (next, _) = panel.layout(taskbar_left, after_unplug, size, 1.);
        assert_eq!((next.x, next.y), (233, 118));
    }

    #[test]
    fn expanding_below_the_bottom_moves_up_then_shrinking_restores_default_anchor() {
        let mut panel = Placement::default();
        let display = screen(0, 40, 1280, 680, 1.);
        let (small, _) = panel.layout(display, display.work, vec2(760., 64.), 1.);
        assert_eq!(small.y, 176);
        let (tall, _) = panel.layout(display, small, vec2(760., 610.), 1.);
        assert_eq!(tall.y, 110);
        assert_eq!(panel.layout(display, tall, vec2(760., 64.), 1.).0, small);
        let moved = Bounds {
            x: 900,
            y: 620,
            ..small
        };
        let (clamped, _) = panel.layout(display, moved, vec2(760., 350.), 1.);
        assert_eq!((clamped.x, clamped.y), (520, 370));
        panel.recenter();
        assert_eq!(panel.layout(display, clamped, vec2(760., 64.), 1.).0, small);
    }

    #[test]
    fn narrow_and_short_screens_fit_both_axes_and_restore_the_original_zoom() {
        let mut panel = Placement::default();
        let size = vec2(760., 600.);
        let narrow = screen(1440, 100, 608, 1280, 2.);
        let (first, zoom) = panel.layout(narrow, narrow.work, size, 1.25);
        assert_eq!(
            first,
            Bounds {
                x: 1440,
                y: 356,
                w: 608,
                h: 480
            }
        );
        assert_eq!(panel.layout(narrow, first, size, zoom), (first, zoom));
        let short = screen(-1280, 0, 1280, 540, 1.5);
        let (second, zoom) = panel.layout(short, first, size, zoom);
        assert_eq!(
            second,
            Bounds {
                x: -982,
                y: 0,
                w: 684,
                h: 540
            }
        );
        let normal = screen(0, 0, 1920, 1040, 1.);
        let (restored, zoom) = panel.layout(normal, second, size, zoom);
        assert_eq!(zoom, 1.25);
        assert_eq!((restored.w, restored.h), (950, 750));
    }
}
