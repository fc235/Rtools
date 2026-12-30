//! Local, display-sized fallback for an explicit middle press on an image.
//! Never infer image bounds from a drag, a row, or the enclosing document.
use super::{
    Attachment, Focus, IUIAutomation, IUIAutomationElement, IUIAutomationTextPattern, recent,
    safe_control,
};
mod motion;
use windows::Win32::{
    Foundation::RECT,
    UI::Accessibility::{
        TreeScope_Descendants, UIA_BoundingRectanglePropertyId, UIA_ControlTypePropertyId,
        UIA_DocumentControlTypeId, UIA_GroupControlTypeId, UIA_ImageControlTypeId,
        UIA_IsOffscreenPropertyId, UIA_PaneControlTypeId, UIA_TextPatternId,
    },
};
use windows_sys::Win32::{
    Foundation::{HWND, POINT},
    Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute},
    Graphics::Gdi::{
        BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject, GetDC,
        ReleaseDC, SRCCOPY, ScreenToClient, SelectObject,
    },
    UI::WindowsAndMessaging::{
        GA_ROOT, GW_HWNDPREV, GetAncestor, GetClientRect, GetWindow, GetWindowDisplayAffinity,
        GetWindowRect, IsIconic, IsWindowVisible, WindowFromPoint,
    },
};

// Only the image actually enclosed by a single selected range is eligible,
// never other images from the same article or conversation.
pub(super) fn selected(
    automation: &IUIAutomation,
    focus: Focus,
    element: &IUIAutomationElement,
) -> Option<recent::Point> {
    use windows::Win32::UI::Accessibility::{
        TextPatternRangeEndpoint_End as END, TextPatternRangeEndpoint_Start as START,
    };
    let provider = recent::provider_for(automation, focus, element.clone())?;
    unsafe {
        let pattern: IUIAutomationTextPattern =
            provider.GetCurrentPatternAs(UIA_TextPatternId).ok()?;
        let ranges = pattern.GetSelection().ok()?;
        if ranges.Length().ok()? != 1 {
            return None;
        }
        let range = ranges.GetElement(0).ok()?;
        if range.CompareEndpoints(START, &range, END).ok()? >= 0 {
            return None;
        }
        let children = range.GetChildren().ok()?;
        if children.Length().ok()? != 1 {
            return None;
        }
        let image = children.GetElement(0).ok()?;
        if image.CurrentControlType().ok()? != UIA_ImageControlTypeId {
            return None;
        }
        let r = image.CurrentBoundingRectangle().ok()?;
        let center = (r.left.midpoint(r.right), r.top.midpoint(r.bottom));
        let hit = image_at(automation, focus, center)?;
        automation
            .CompareElements(&image, &hit)
            .ok()?
            .as_bool()
            .then_some(center)
    }
}

// Some renderers expose a single pane for every hit test even though their
// accessibility tree contains separate images. Never use that pane's bounds.
pub(super) fn image_at(
    automation: &IUIAutomation,
    focus: Focus,
    point: recent::Point,
) -> Option<IUIAutomationElement> {
    let hit = recent::hit(automation, focus, point)?;
    let kind = unsafe { hit.CurrentControlType() }.ok()?;
    if kind == UIA_ImageControlTypeId {
        return Some(hit);
    }
    if !container_hit(kind) {
        return None;
    }
    unsafe {
        if let Ok(focused) = automation.GetFocusedElement()
            && focused.CurrentControlType().ok() == Some(UIA_ImageControlTypeId)
            && focused.CurrentProcessId().ok() == Some(focus.pid as i32)
            && safe_control(&focused)
            && focused
                .CurrentBoundingRectangle()
                .is_ok_and(|r| dimensions(r, point).is_some())
        {
            return Some(focused);
        }
        // Focus may stay in a separate composer. Restrict the search to
        // visible images in the active window and fetch only their bounds.
        let root = automation
            .ElementFromHandle(windows::Win32::Foundation::HWND(focus.window as _))
            .ok()?;
        let image = automation
            .CreatePropertyCondition(UIA_ControlTypePropertyId, &UIA_ImageControlTypeId.0.into())
            .ok()?;
        let visible = automation
            .CreatePropertyCondition(UIA_IsOffscreenPropertyId, &false.into())
            .ok()?;
        let condition = automation.CreateAndCondition(&image, &visible).ok()?;
        let cache = automation.CreateCacheRequest().ok()?;
        cache.AddProperty(UIA_BoundingRectanglePropertyId).ok()?;
        let images = root
            .FindAllBuildCache(TreeScope_Descendants, &condition, &cache)
            .ok()?;
        let count = images.Length().ok()?;
        if !(1..=256).contains(&count) {
            return None;
        }
        let mut found = None;
        for i in 0..count {
            let candidate = images.GetElement(i).ok()?;
            if dimensions(candidate.CachedBoundingRectangle().ok()?, point).is_some() {
                if found.is_some() {
                    return None;
                }
                found = Some(candidate);
            }
        }
        found
    }
}

fn container_hit(kind: windows::Win32::UI::Accessibility::UIA_CONTROLTYPE_ID) -> bool {
    [
        UIA_PaneControlTypeId,
        UIA_GroupControlTypeId,
        UIA_DocumentControlTypeId,
    ]
    .contains(&kind)
}

pub(super) fn capture(
    image: &IUIAutomationElement,
    focus: Focus,
    point: recent::Point,
) -> Option<Attachment> {
    let rect = unsafe {
        if !safe_control(image)
            || image.CurrentProcessId().ok()? != focus.pid as i32
            || image.CurrentControlType().ok()? != UIA_ImageControlTypeId
            || image.CurrentIsOffscreen().ok()?.as_bool()
            || !image.CurrentIsContentElement().ok()?.as_bool()
        {
            return None;
        }
        image.CurrentBoundingRectangle().ok()?
    };
    let (w, h) = dimensions(rect, point)?;
    let hwnd = focus.window as HWND;
    let origin = visible_origin(hwnd, rect, w, h)?;
    // Keep the same UIA element, including on container hits. Never follow a
    // different message that scrolls under the cursor during the recording.
    let unchanged = || unsafe {
        (Focus::current()? == focus
            && safe_control(image)
            && !image.CurrentIsOffscreen().ok()?.as_bool()
            && image.CurrentBoundingRectangle().ok()? == rect
            && visible_origin(hwnd, rect, w, h)? == origin)
            .then_some(())
    };
    motion::capture(|| {
        unchanged()?;
        // Chromium's window DC may exclude its child renderer. Use only this
        // verified rectangle of the composed display, in physical coordinates.
        let mut pixels = copy_pixels(rect.left, rect.top, w, h)?;
        unchanged()?;
        // The display DC supplies BGRX, including an unused fourth byte.
        for pixel in pixels.chunks_exact_mut(4) {
            pixel.swap(0, 2);
            pixel[3] = 255;
        }
        image::RgbaImage::from_raw(w as u32, h as u32, pixels)
    })
}

fn dimensions(rect: RECT, (x, y): recent::Point) -> Option<(i32, i32)> {
    let w = rect.right.checked_sub(rect.left)?;
    let h = rect.bottom.checked_sub(rect.top)?;
    // Exclude inline icons and toolbar glyphs.
    (w >= 32
        && h >= 32
        && w.max(h) >= 64
        && Attachment::fits(w as usize, h as usize)
        && (rect.left..rect.right).contains(&x)
        && (rect.top..rect.bottom).contains(&y))
    .then_some((w, h))
}

fn visible_origin(hwnd: HWND, rect: RECT, w: i32, h: i32) -> Option<(i32, i32)> {
    let mut origin = POINT {
        x: rect.left,
        y: rect.top,
    };
    let mut client = Default::default();
    let mut affinity = 0;
    unsafe {
        if hwnd.is_null()
            || (GetWindowDisplayAffinity(hwnd, &mut affinity) != 0 && affinity != 0)
            || ScreenToClient(hwnd, &mut origin) == 0
            || GetClientRect(hwnd, &mut client) == 0
            || origin.x < 0
            || origin.y < 0
            || origin.x.checked_add(w)? > client.right
            || origin.y.checked_add(h)? > client.bottom
            || covered(hwnd, rect)
        {
            return None;
        }
        for x in [rect.left, rect.left + w / 2, rect.right - 1] {
            for y in [rect.top, rect.top + h / 2, rect.bottom - 1] {
                if GetAncestor(WindowFromPoint(POINT { x, y }), GA_ROOT) != hwnd {
                    return None;
                }
            }
        }
    }
    Some((origin.x, origin.y))
}

// A small topmost notification can fit between all hit-test points.
// Walk only windows above this one and stop if the Z order is unstable.
fn covered(mut hwnd: HWND, rect: RECT) -> bool {
    unsafe {
        for _ in 0..256 {
            hwnd = GetWindow(hwnd, GW_HWNDPREV);
            if hwnd.is_null() {
                return false;
            }
            if IsWindowVisible(hwnd) == 0 || IsIconic(hwnd) != 0 {
                continue;
            }
            let mut other = Default::default();
            if GetWindowRect(hwnd, &mut other) == 0 {
                return true;
            }
            if other.left < rect.right
                && other.right > rect.left
                && other.top < rect.bottom
                && other.bottom > rect.top
            {
                let mut cloaked = 0u32;
                if DwmGetWindowAttribute(
                    hwnd,
                    DWMWA_CLOAKED as u32,
                    (&raw mut cloaked).cast(),
                    size_of_val(&cloaked) as u32,
                ) < 0
                    || cloaked == 0
                {
                    return true;
                }
            }
        }
    }
    true
}

fn copy_pixels(x: i32, y: i32, w: i32, h: i32) -> Option<Vec<u8>> {
    unsafe {
        let source = GetDC(std::ptr::null_mut());
        if source.is_null() {
            return None;
        }
        let dc = CreateCompatibleDC(source);
        let bitmap = CreateCompatibleBitmap(source, w, h);
        let copied = !dc.is_null()
            && !bitmap.is_null()
            && !SelectObject(dc, bitmap).is_null()
            && BitBlt(dc, 0, 0, w, h, source, x, y, SRCCOPY) != 0;
        if !dc.is_null() {
            DeleteDC(dc);
        }
        ReleaseDC(std::ptr::null_mut(), source);
        // GetDIBits must run after deselecting the bitmap.
        let result = copied
            .then(|| crate::platform::icon::read_bitmap(bitmap, w, h))
            .flatten();
        if !bitmap.is_null() {
            DeleteObject(bitmap);
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    mod chromium;

    #[test]
    fn pane_hits_can_resolve_images_but_interactive_controls_cannot() {
        use windows::Win32::UI::Accessibility::{
            UIA_ButtonControlTypeId, UIA_EditControlTypeId, UIA_TextControlTypeId,
        };
        assert!(container_hit(UIA_PaneControlTypeId));
        assert!(container_hit(UIA_GroupControlTypeId));
        assert!(container_hit(UIA_DocumentControlTypeId));
        assert!(!container_hit(UIA_ButtonControlTypeId));
        assert!(!container_hit(UIA_EditControlTypeId));
        assert!(!container_hit(UIA_TextControlTypeId));
    }

    #[test]
    fn picture_bounds_must_be_valid_and_contain_the_hit() {
        let rect = RECT {
            left: -200,
            top: -20,
            right: -80,
            bottom: 60,
        };
        assert_eq!(dimensions(rect, (-140, 30)), Some((120, 80)));
        assert_eq!(dimensions(rect, (-80, 30)), None);
        assert_eq!(
            dimensions(
                RECT {
                    left: i32::MIN,
                    right: i32::MAX,
                    ..rect
                },
                (0, 0)
            ),
            None
        );
        assert_eq!(
            dimensions(
                RECT {
                    right: 40_000,
                    ..rect
                },
                (0, 0)
            ),
            None
        );
        assert_eq!(dimensions(RECT { bottom: 4, ..rect }, (-140, 0)), None);
    }
}
