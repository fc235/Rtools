//! Window tweaks via AppKit/CoreGraphics: rounded corners, floating level, focus, positioning,
//! and system theme detection.

use objc2::MainThreadMarker;
use objc2::rc::autoreleasepool;
use objc2_app_kit::{
    NSApplication, NSApplicationActivationPolicy, NSColor, NSEvent, NSFloatingWindowLevel,
    NSScreen, NSView, NSWindowCollectionBehavior, NSWorkspace,
};
use objc2_core_graphics::{CGEventSource, CGEventSourceStateID, CGMouseButton};
use objc2_foundation::{NSPoint, NSRect, NSUserDefaults, ns_string};

/// Configures the launcher window for macOS: accessory activation policy (hidden from Dock and
/// Cmd+Tab), floating across spaces & fullscreen apps, transparent click-through surface.
/// Rounded corners, border and drop shadow are painted directly on the GPU in egui so we never
/// mutate wgpu's CAMetalLayer or force WindowServer to recompute alpha shadow masks.
pub fn style(hwnd: isize, _border: u32) {
    if hwnd == 0 {
        return;
    }
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };

    let app = NSApplication::sharedApplication(mtm);
    app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);

    // SAFETY: `hwnd` is a valid `NSView` pointer obtained from `RawWindowHandle::AppKit`.
    let view = unsafe { &*(hwnd as *const NSView) };
    let Some(window) = view.window() else {
        return;
    };

    window.setCollectionBehavior(
        NSWindowCollectionBehavior::CanJoinAllSpaces
            | NSWindowCollectionBehavior::FullScreenAuxiliary
            | NSWindowCollectionBehavior::Transient,
    );
    window.setLevel(NSFloatingWindowLevel);
    window.setHasShadow(false);
    window.setOpaque(false);
    window.setBackgroundColor(Some(&NSColor::clearColor()));
}

pub fn is_self(_hwnd: isize, foreground: isize) -> bool {
    foreground == std::process::id() as isize
}

/// Returns the PID of the frontmost application, or `0` if unavailable.
/// Safe to invoke from background threads (global hotkey & middle-button listeners).
pub fn foreground() -> isize {
    autoreleasepool(|_| {
        NSWorkspace::sharedWorkspace()
            .frontmostApplication()
            .map_or(0, |app| app.processIdentifier() as isize)
    })
}

/// Returns whether the primary (left) mouse button is currently pressed.
pub fn primary_down() -> bool {
    CGEventSource::button_state(
        CGEventSourceStateID::CombinedSessionState,
        CGMouseButton::Left,
    )
}

/// Brings the launcher window to the front and activates our accessory app over other apps.
pub fn force_foreground(hwnd: isize) {
    if hwnd == 0 {
        return;
    }
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };

    let app = NSApplication::sharedApplication(mtm);
    app.unhideWithoutActivation();
    #[allow(deprecated)]
    app.activateIgnoringOtherApps(true);

    // SAFETY: `hwnd` is a valid `NSView` pointer obtained from `RawWindowHandle::AppKit`.
    let view = unsafe { &*(hwnd as *const NSView) };
    if let Some(window) = view.window() {
        window.makeKeyAndOrderFront(None);
        window.orderFrontRegardless();
    }
}

/// Hides the launcher window and deactivates the app so macOS immediately restores focus
/// to the previously active application.
pub fn deactivate(hwnd: isize) {
    if hwnd == 0 {
        return;
    }
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };

    // SAFETY: `hwnd` is a valid `NSView` pointer obtained from `RawWindowHandle::AppKit`.
    let view = unsafe { &*(hwnd as *const NSView) };
    if let Some(window) = view.window() {
        window.orderOut(None);
    }
    NSApplication::sharedApplication(mtm).hide(None);
}

fn rect_contains_half_open(rect: NSRect, point: NSPoint) -> bool {
    point.x >= rect.origin.x
        && point.x < rect.origin.x + rect.size.width
        && point.y >= rect.origin.y
        && point.y < rect.origin.y + rect.size.height
}

fn rect_contains_inclusive(rect: NSRect, point: NSPoint) -> bool {
    point.x >= rect.origin.x
        && point.x <= rect.origin.x + rect.size.width
        && point.y >= rect.origin.y
        && point.y <= rect.origin.y + rect.size.height
}

/// Logical top-left position (winit/egui coordinates) to center the launcher horizontally on
/// the display under the cursor, positioned 20% down from the top of the visible frame.
pub fn window_position(width: f32, _ppp: f32) -> Option<(f32, f32)> {
    let mtm = MainThreadMarker::new()?;
    let screens = NSScreen::screens(mtm);
    let primary = screens.firstObject()?;
    let primary_h = primary.frame().size.height;
    let mouse = NSEvent::mouseLocation();
    let count = screens.count();

    let mut target = None;
    for i in 0..count {
        let s = screens.objectAtIndex(i);
        if rect_contains_half_open(s.frame(), mouse) {
            target = Some(s);
            break;
        }
    }
    if target.is_none() {
        for i in 0..count {
            let s = screens.objectAtIndex(i);
            if rect_contains_inclusive(s.frame(), mouse) {
                target = Some(s);
                break;
            }
        }
    }
    let screen = target
        .or_else(|| NSScreen::mainScreen(mtm))
        .unwrap_or(primary);

    let vis = screen.visibleFrame();
    let top = primary_h - (vis.origin.y + vis.size.height);
    let x = vis.origin.x + (vis.size.width - width as f64) / 2.0;
    let y = top + vis.size.height * 0.2;
    Some((x as f32, y as f32))
}

/// True when macOS is not currently using Dark appearance.
pub fn prefers_light_theme() -> bool {
    autoreleasepool(|_| {
        let defaults = NSUserDefaults::standardUserDefaults();
        let style = defaults.stringForKey(ns_string!("AppleInterfaceStyle"));
        !style.is_some_and(|s| s.isEqualToString(ns_string!("Dark")))
    })
}
