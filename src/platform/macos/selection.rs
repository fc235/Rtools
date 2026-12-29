//! Automatic capture reads only the focused Accessibility selection. The system
//! clipboard is read separately, at the user's explicit request.

use objc2::rc::autoreleasepool;
use objc2_app_kit::{NSPasteboard, NSPasteboardTypeString};
use objc2_core_foundation::{CFRetained, CFString, CFType};
use std::ffi::c_void;
use std::ptr::NonNull;
use std::sync::atomic::{AtomicBool, Ordering};

#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    fn AXIsProcessTrusted() -> u8;
    fn AXUIElementCreateApplication(pid: i32) -> *const c_void;
    fn AXUIElementCopyAttributeValue(
        element: *const c_void,
        attribute: *const c_void,
        value: *mut *const c_void,
    ) -> i32;
    fn AXUIElementSetMessagingTimeout(element: *const c_void, timeout_in_seconds: f32) -> i32;
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFRelease(cf: *const c_void);
}

const K_AX_ERROR_SUCCESS: i32 = 0;
static BUSY: AtomicBool = AtomicBool::new(false);

/// Bound capture independently of any individual action's input limit.
pub const MAX_CHARS: usize = 16 * 1024;

#[allow(dead_code)]
pub enum Selection {
    Live(String),
    Preview(String),
    Item(String),
}

fn captured_text(text: String) -> Option<String> {
    (!text.trim().is_empty() && text.chars().count() <= MAX_CHARS).then_some(text)
}

/// Manual preview only. Discard text if the clipboard changed while reading it.
pub fn clipboard_text(owner: isize) -> Option<String> {
    if owner == 0 {
        return None;
    }
    autoreleasepool(|_| {
        let pasteboard = NSPasteboard::generalPasteboard();
        let before = pasteboard.changeCount();
        let text = pasteboard.stringForType(unsafe { NSPasteboardTypeString })?;
        if pasteboard.changeCount() != before || text.len_utf16() > 2 * MAX_CHARS {
            return None;
        }
        captured_text(text.to_string())
    })
}

#[derive(Clone)]
pub struct Recent;

impl Recent {
    pub fn start() -> Self {
        Self
    }
}

pub(super) struct Tracker;

impl Tracker {
    pub fn new(_recent: Recent) -> Self {
        Self
    }

    pub fn reset(&mut self) {}

    pub fn sample(&mut self) {}
}

/// The queued result retains the reservation until the UI consumes it.
pub struct Capture {
    pid: i32,
}

impl Drop for Capture {
    fn drop(&mut self) {
        BUSY.store(false, Ordering::Release);
    }
}

impl Capture {
    pub fn begin(expected_window: isize) -> Option<Self> {
        let pid = i32::try_from(expected_window).ok()?;
        if pid <= 0
            || pid as u32 == std::process::id()
            || super::window::foreground() != expected_window
        {
            return None;
        }
        Self::reserve(pid)
    }

    fn reserve(pid: i32) -> Option<Self> {
        (!BUSY.swap(true, Ordering::AcqRel)).then(|| Self { pid })
    }

    pub fn is_current(&self) -> bool {
        super::window::foreground() == self.pid as isize
    }

    pub fn read(&self, _owner: isize, _recent: Option<&Recent>) -> Option<Selection> {
        if !self.is_current() {
            return None;
        }
        if unsafe { AXIsProcessTrusted() } == 0 {
            return None;
        }

        // Cmd+C may copy an entire line for an empty selection. Nor can a
        // change count identify who wrote the pasteboard. Let the user paste
        // explicitly when Accessibility has no selection to offer.
        let text = read_ax_selection(self.pid)?;
        self.is_current().then_some(Selection::Live(text))
    }
}

struct CfPtr(NonNull<c_void>);

impl CfPtr {
    unsafe fn from_raw(ptr: *const c_void) -> Option<Self> {
        NonNull::new(ptr.cast_mut()).map(Self)
    }

    fn as_ptr(&self) -> *const c_void {
        self.0.as_ptr().cast_const()
    }

    fn as_bounded_string(&self, max_utf16: usize) -> Option<String> {
        // SAFETY: `self.0` is a valid, retained CoreFoundation object pointer.
        let cf = unsafe { &*self.0.as_ptr().cast::<CFType>() };
        let s = cf.downcast_ref::<CFString>()?;
        let len = usize::try_from(s.length()).ok()?;
        (len <= max_utf16).then(|| s.to_string())
    }
}

impl Drop for CfPtr {
    fn drop(&mut self) {
        unsafe { CFRelease(self.0.as_ptr().cast_const()) };
    }
}

fn ax_copy_attribute(element: &CfPtr, name: &'static str) -> Option<CfPtr> {
    let attr = CFString::from_static_str(name);
    let attr_ptr = CFRetained::as_ptr(&attr)
        .as_ptr()
        .cast_const()
        .cast::<c_void>();
    let mut value: *const c_void = std::ptr::null();
    let err = unsafe { AXUIElementCopyAttributeValue(element.as_ptr(), attr_ptr, &mut value) };
    if err != K_AX_ERROR_SUCCESS {
        return None;
    }
    unsafe { CfPtr::from_raw(value) }
}

fn read_ax_selection(pid: i32) -> Option<String> {
    let app = unsafe { CfPtr::from_raw(AXUIElementCreateApplication(pid)) }?;
    unsafe {
        AXUIElementSetMessagingTimeout(app.as_ptr(), 0.5);
    }
    let focused = ax_copy_attribute(&app, "AXFocusedUIElement")?;
    unsafe {
        AXUIElementSetMessagingTimeout(focused.as_ptr(), 0.5);
    }
    if ax_copy_attribute(&focused, "AXSubrole")
        .and_then(|v| v.as_bounded_string(256))
        .as_deref()
        == Some("AXSecureTextField")
    {
        return None;
    }
    let selected = ax_copy_attribute(&focused, "AXSelectedText")?;
    captured_text(selected.as_bounded_string(2 * MAX_CHARS)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn captured_text_enforces_non_blank_and_char_limit() {
        assert_eq!(captured_text(String::new()), None);
        assert_eq!(captured_text(" \r\n\t ".into()), None);
        assert_eq!(captured_text(" hello ".into()), Some(" hello ".into()));
        let exact = "测".repeat(MAX_CHARS);
        assert_eq!(captured_text(exact.clone()), Some(exact));
        let too_long = "测".repeat(MAX_CHARS + 1);
        assert_eq!(captured_text(too_long), None);
    }

    #[test]
    fn overlapping_captures_stay_blocked_until_the_first_is_dropped() {
        let first = Capture::reserve(42).unwrap();
        assert!(Capture::reserve(42).is_none());
        assert!(Capture::reserve(42).is_none());
        drop(first);
        assert!(Capture::reserve(42).is_some());
    }

    #[test]
    fn capture_begin_rejects_invalid_and_self_pids() {
        assert!(Capture::begin(0).is_none());
        assert!(Capture::begin(-1).is_none());
        assert!(Capture::begin(std::process::id() as isize).is_none());
    }
}
