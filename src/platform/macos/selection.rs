//! Read selected text via Accessibility first, falling back to a snapshot-protected Cmd+C.

use objc2::rc::{Retained, autoreleasepool};
use objc2::runtime::ProtocolObject;
use objc2_app_kit::{
    NSPasteboard, NSPasteboardItem, NSPasteboardType, NSPasteboardTypeString, NSPasteboardWriting,
    NSRunningApplication,
};
use objc2_core_foundation::{CFRetained, CFString, CFType};
use objc2_core_graphics::{
    CGEvent, CGEventFlags, CGEventSource, CGEventSourceStateID, CGEventTapLocation, CGKeyCode,
};
use objc2_foundation::{NSArray, NSData};
use std::ffi::c_void;
use std::ptr::NonNull;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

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
const VK_ANSI_C: CGKeyCode = 8;
const MAX_SNAPSHOT_BYTES: usize = 64 * 1024 * 1024;
const MODIFIER_WAIT: Duration = Duration::from_millis(300);
const COPY_POLL_TIMEOUT: Duration = Duration::from_millis(220);
const POLL_INTERVAL: Duration = Duration::from_millis(10);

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

/// Only called for a user-requested preview. A concurrent selection capture
/// may be temporarily replacing the clipboard with an editor's selection.
pub fn clipboard_text(owner: isize) -> Option<String> {
    // Match Windows `OpenClipboard(owner)` semantics: headless tests pass `owner == 0`
    // and must never touch the user's live system pasteboard.
    if owner == 0 || BUSY.load(Ordering::Acquire) {
        return None;
    }
    autoreleasepool(|_| {
        let pasteboard = NSPasteboard::generalPasteboard();
        let text = pasteboard.stringForType(unsafe { NSPasteboardTypeString })?;
        if BUSY.load(Ordering::Acquire) || text.len_utf16() > 2 * MAX_CHARS {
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

/// Reserve one operation at trigger time. Even the queued result owns the guard:
/// a repeated press must not open the launcher in the middle of a copy/restore.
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
        (!BUSY.swap(true, Ordering::AcqRel)).then_some(Self { pid })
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

        // Stage 1: Accessibility API (non-destructive, zero clipboard touch).
        match read_ax_selection(self.pid) {
            AxResult::Selected(text) => {
                return self.is_current().then_some(Selection::Live(text));
            }
            AxResult::Abort => return None,
            AxResult::Fallback => {}
        }

        // Stage 2: Safe Cmd+C + clipboard snapshot/restore fallback.
        self.copy_selection().map(Selection::Live)
    }

    fn copy_selection(&self) -> Option<String> {
        if is_terminal_pid(self.pid) {
            return None;
        }

        let start = Instant::now();
        while modifiers_down() {
            if start.elapsed() >= MODIFIER_WAIT || !self.is_current() {
                return None;
            }
            std::thread::sleep(POLL_INTERVAL);
        }
        if !self.is_current() {
            return None;
        }

        let snapshot = PasteboardSnapshot::take()?;
        if !self.is_current()
            || modifiers_down()
            || pasteboard_change_count() != snapshot.change_count
        {
            return None;
        }
        if !send_cmd_c() {
            return None;
        }

        let poll_start = Instant::now();
        let changed = loop {
            if pasteboard_change_count() != snapshot.change_count {
                break true;
            }
            if poll_start.elapsed() >= COPY_POLL_TIMEOUT {
                break pasteboard_change_count() != snapshot.change_count;
            }
            std::thread::sleep(POLL_INTERVAL);
        };
        if !changed {
            return None;
        }

        // Always restore the saved clipboard once the pasteboard changed, even if
        // the copied payload isn't usable text or the user switched focus away.
        let copied = autoreleasepool(|_| {
            let pasteboard = NSPasteboard::generalPasteboard();
            let text = pasteboard
                .stringForType(unsafe { NSPasteboardTypeString })
                .filter(|s| s.len_utf16() <= 2 * MAX_CHARS)
                .map(|s| s.to_string());
            snapshot.restore(&pasteboard);
            text
        });
        if !self.is_current() {
            return None;
        }
        copied.and_then(captured_text)
    }
}

struct CfPtr(NonNull<c_void>);

enum BoundedString {
    NotString,
    TooLong,
    Value(String),
}

impl CfPtr {
    unsafe fn from_raw(ptr: *const c_void) -> Option<Self> {
        NonNull::new(ptr.cast_mut()).map(Self)
    }

    fn as_ptr(&self) -> *const c_void {
        self.0.as_ptr().cast_const()
    }

    fn as_string(&self) -> Option<String> {
        // SAFETY: `self.0` is a valid, retained CoreFoundation object pointer.
        let cf = unsafe { &*self.0.as_ptr().cast::<CFType>() };
        cf.downcast_ref::<CFString>().map(|s| s.to_string())
    }

    fn as_bounded_string(&self, max_utf16: usize) -> BoundedString {
        // SAFETY: `self.0` is a valid, retained CoreFoundation object pointer.
        let cf = unsafe { &*self.0.as_ptr().cast::<CFType>() };
        let Some(s) = cf.downcast_ref::<CFString>() else {
            return BoundedString::NotString;
        };
        let len = s.length();
        if len < 0 || len as usize > max_utf16 {
            return BoundedString::TooLong;
        }
        BoundedString::Value(s.to_string())
    }
}

impl Drop for CfPtr {
    fn drop(&mut self) {
        unsafe { CFRelease(self.0.as_ptr().cast_const()) };
    }
}

enum AxResult {
    Selected(String),
    Abort,
    Fallback,
}

fn ax_copy_attribute(element: &CfPtr, name: &'static str) -> Option<CfPtr> {
    let attr = CFString::from_static_str(name);
    let attr_ptr = CFRetained::as_ptr(&attr).as_ptr().cast_const().cast::<c_void>();
    let mut value: *const c_void = std::ptr::null();
    let err = unsafe { AXUIElementCopyAttributeValue(element.as_ptr(), attr_ptr, &mut value) };
    if err != K_AX_ERROR_SUCCESS {
        return None;
    }
    unsafe { CfPtr::from_raw(value) }
}

fn read_ax_selection(pid: i32) -> AxResult {
    let Some(app) = (unsafe { CfPtr::from_raw(AXUIElementCreateApplication(pid)) }) else {
        return AxResult::Fallback;
    };
    unsafe {
        AXUIElementSetMessagingTimeout(app.as_ptr(), 0.5);
    }
    let Some(focused) = ax_copy_attribute(&app, "AXFocusedUIElement") else {
        return AxResult::Fallback;
    };
    unsafe {
        AXUIElementSetMessagingTimeout(focused.as_ptr(), 0.5);
    }
    if let Some(subrole) = ax_copy_attribute(&focused, "AXSubrole").and_then(|v| v.as_string())
        && subrole == "AXSecureTextField"
    {
        return AxResult::Abort;
    }
    if let Some(selected) = ax_copy_attribute(&focused, "AXSelectedText") {
        match selected.as_bounded_string(2 * MAX_CHARS) {
            BoundedString::TooLong => return AxResult::Abort,
            BoundedString::Value(text) if !text.is_empty() => {
                return match captured_text(text) {
                    Some(valid) => AxResult::Selected(valid),
                    None => AxResult::Abort,
                };
            }
            BoundedString::NotString | BoundedString::Value(_) => {}
        }
    }
    AxResult::Fallback
}

fn is_terminal_pid(pid: i32) -> bool {
    autoreleasepool(|_| {
        let Some(app) = NSRunningApplication::runningApplicationWithProcessIdentifier(pid) else {
            return false;
        };
        let Some(bundle_id) = app.bundleIdentifier() else {
            return false;
        };
        is_terminal_bundle_id(&bundle_id.to_string())
    })
}

fn is_terminal_bundle_id(bundle_id: &str) -> bool {
    const TERMINALS: &[&str] = &[
        "com.apple.Terminal",
        "com.googlecode.iterm2",
        "dev.warp.Warp-Stable",
        "net.kovidgoyal.kitty",
        "org.alacritty",
        "com.mitchellh.ghostty",
        "com.github.wez.wezterm",
    ];
    TERMINALS
        .iter()
        .any(|&id| bundle_id.eq_ignore_ascii_case(id))
}

fn modifiers_down() -> bool {
    let flags = CGEventSource::flags_state(CGEventSourceStateID::CombinedSessionState);
    flags.intersects(
        CGEventFlags::MaskCommand
            | CGEventFlags::MaskAlternate
            | CGEventFlags::MaskControl
            | CGEventFlags::MaskShift,
    )
}

fn pasteboard_change_count() -> isize {
    autoreleasepool(|_| NSPasteboard::generalPasteboard().changeCount())
}

struct PasteboardSnapshot {
    change_count: isize,
    items: Vec<Vec<(Retained<NSPasteboardType>, Retained<NSData>)>>,
}

impl PasteboardSnapshot {
    fn take() -> Option<Self> {
        autoreleasepool(|_| {
            let pasteboard = NSPasteboard::generalPasteboard();
            let change_count = pasteboard.changeCount();
            let mut items = Vec::new();
            let mut total_bytes = 0usize;

            if let Some(pb_items) = pasteboard.pasteboardItems() {
                for item in pb_items.to_vec() {
                    let types = item.types();
                    if types.is_empty() {
                        continue;
                    }
                    let mut entries = Vec::new();
                    for pb_type in types.to_vec() {
                        if let Some(data) = item.dataForType(&pb_type) {
                            total_bytes = total_bytes.checked_add(data.len())?;
                            if total_bytes > MAX_SNAPSHOT_BYTES {
                                return None;
                            }
                            entries.push((pb_type, data));
                        }
                    }
                    // Abort if an item declared types but none could be materialized
                    // as data (e.g. a file promise) so we never discard it.
                    if entries.is_empty() {
                        return None;
                    }
                    items.push(entries);
                }
            }

            if pasteboard.changeCount() != change_count {
                return None;
            }
            Some(Self {
                change_count,
                items,
            })
        })
    }

    fn restore(self, pasteboard: &NSPasteboard) {
        pasteboard.clearContents();
        if self.items.is_empty() {
            return;
        }
        let mut objects: Vec<Retained<ProtocolObject<dyn NSPasteboardWriting>>> =
            Vec::with_capacity(self.items.len());
        for entries in self.items {
            let item = NSPasteboardItem::new();
            for (pb_type, data) in entries {
                let _ = item.setData_forType(&data, &pb_type);
            }
            objects.push(ProtocolObject::from_retained(item));
        }
        let array = NSArray::from_retained_slice(&objects);
        let _ = pasteboard.writeObjects(&array);
    }
}

fn send_cmd_c() -> bool {
    let source = CGEventSource::new(CGEventSourceStateID::Private);
    let Some(key_down) = CGEvent::new_keyboard_event(source.as_deref(), VK_ANSI_C, true) else {
        return false;
    };
    let Some(key_up) = CGEvent::new_keyboard_event(source.as_deref(), VK_ANSI_C, false) else {
        return false;
    };
    CGEvent::set_flags(Some(&*key_down), CGEventFlags::MaskCommand);
    CGEvent::set_flags(Some(&*key_up), CGEventFlags::MaskCommand);
    CGEvent::post(CGEventTapLocation::HIDEventTap, Some(&*key_down));
    CGEvent::post(CGEventTapLocation::HIDEventTap, Some(&*key_up));
    true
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
    fn terminal_bundle_ids_are_skipped() {
        for id in [
            "com.apple.Terminal",
            "com.apple.terminal",
            "com.googlecode.iterm2",
            "dev.warp.Warp-Stable",
            "net.kovidgoyal.kitty",
            "org.alacritty",
            "com.mitchellh.ghostty",
            "com.github.wez.wezterm",
        ] {
            assert!(is_terminal_bundle_id(id), "{id} should be recognized");
        }
        for id in ["com.apple.Safari", "com.google.Chrome", "com.microsoft.VSCode"] {
            assert!(!is_terminal_bundle_id(id), "{id} should not be skipped");
        }
    }

    #[test]
    fn capture_begin_rejects_invalid_and_self_pids() {
        assert!(Capture::begin(0).is_none());
        assert!(Capture::begin(-1).is_none());
        assert!(Capture::begin(std::process::id() as isize).is_none());
    }
}
