//! Window tweaks via Win32: rounded corners, focus, positioning, theme detection.

use windows_sys::Win32::Foundation::{HWND, POINT};
use windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute;
use windows_sys::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP, SendInput,
    VK_LBUTTON, VK_MENU, VK_RBUTTON,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetCursorPos, GetForegroundWindow, GetSystemMetrics, SM_SWAPBUTTON, SetForegroundWindow,
};

const DWMWA_WINDOW_CORNER_PREFERENCE: u32 = 33;
const DWMWCP_ROUND: u32 = 2;
const DWMWA_BORDER_COLOR: u32 = 34;

/// Rounded corners on Windows 11 (ignored elsewhere) and a border color matching the theme.
/// `border` is 0x00BBGGRR.
pub fn style(hwnd: isize, border: u32) {
    let hwnd = hwnd as HWND;
    if hwnd.is_null() {
        return;
    }
    unsafe {
        let set = |attr: u32, v: u32| {
            DwmSetWindowAttribute(hwnd, attr, &v as *const u32 as _, 4);
        };
        set(DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND);
        set(DWMWA_BORDER_COLOR, border);
    }
}

pub fn is_foreground(hwnd: HWND) -> bool {
    unsafe { GetForegroundWindow() == hwnd }
}

pub fn is_self(hwnd: isize, foreground: isize) -> bool {
    hwnd != 0 && foreground == hwnd
}

pub fn foreground() -> isize {
    unsafe { GetForegroundWindow() as isize }
}

/// Explorer owns the mouse while starting a drag; our window has no pointer
/// events yet. GetAsyncKeyState uses physical (not logical) left/right keys.
pub fn primary_down() -> bool {
    unsafe {
        let primary = if GetSystemMetrics(SM_SWAPBUTTON) != 0 {
            VK_RBUTTON
        } else {
            VK_LBUTTON
        };
        GetAsyncKeyState(primary as i32) < 0
    }
}

/// Brings our window to the foreground even if another app currently owns focus.
pub fn force_foreground(hwnd: isize) {
    let hwnd = hwnd as HWND;
    if hwnd.is_null() || is_foreground(hwnd) {
        return;
    }
    unsafe {
        // Windows only lets the process that received the last input steal focus.
        // A synthetic Alt tap satisfies that rule.
        let key = |flags| INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: VK_MENU,
                    wScan: 0,
                    dwFlags: flags,
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        };
        let inputs = [key(0), key(KEYEVENTF_KEYUP)];
        SendInput(2, inputs.as_ptr(), size_of::<INPUT>() as i32);
        SetForegroundWindow(hwnd);
    }
}

/// No-op on Windows; hiding the viewport restores focus automatically.
pub fn deactivate(_hwnd: isize) {}

/// Logical top-left position to center the launcher horizontally on the monitor under the cursor.
pub fn window_position(width: f32, ppp: f32) -> Option<(f32, f32)> {
    let (l, t, w, h) = cursor_monitor_work_area()?;
    let x = (l as f32 + (w as f32 - width * ppp) / 2.0) / ppp;
    let y = (t as f32 + h as f32 * 0.2) / ppp;
    Some((x, y))
}

/// Work area (left, top, width, height) in physical pixels of the monitor under the cursor.
pub fn cursor_monitor_work_area() -> Option<(i32, i32, i32, i32)> {
    unsafe {
        let mut pt = POINT { x: 0, y: 0 };
        GetCursorPos(&mut pt);
        let mon = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);
        let mut info: MONITORINFO = std::mem::zeroed();
        info.cbSize = size_of::<MONITORINFO>() as u32;
        if GetMonitorInfoW(mon, &mut info) == 0 {
            return None;
        }
        let r = info.rcWork;
        Some((r.left, r.top, r.right - r.left, r.bottom - r.top))
    }
}

/// True when Windows is set to light app mode.
pub fn prefers_light_theme() -> bool {
    use std::os::windows::process::CommandExt;
    use std::process::Command;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    Command::new("reg")
        .args([
            "query",
            r"HKCU\Software\Microsoft\Windows\CurrentVersion\Themes\Personalize",
            "/v",
            "AppsUseLightTheme",
        ])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).contains("0x1"))
        .unwrap_or(false)
}
