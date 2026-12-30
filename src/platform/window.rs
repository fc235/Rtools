//! Window tweaks via Win32: rounded corners, focus, positioning, theme detection.

mod placement;
pub use placement::Placement;

use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP, SendInput,
    VK_LBUTTON, VK_MENU, VK_RBUTTON,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetForegroundWindow, GetSystemMetrics, SM_SWAPBUTTON, SetForegroundWindow,
};

const DWMWA_WINDOW_CORNER_PREFERENCE: u32 = 33;
const DWMWCP_ROUND: u32 = 2;
const DWMWA_BORDER_COLOR: u32 = 34;

/// Rounded corners on Windows 11 (ignored elsewhere) and a border color matching the theme.
/// `border` is 0x00BBGGRR.
pub fn style(hwnd: HWND, border: u32) {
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
pub fn force_foreground(hwnd: HWND) {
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
