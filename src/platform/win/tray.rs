//! Notification area for the single launcher window. Its Win32 message loop
//! continues to run while the egui viewport is hidden.
use std::ptr::null;
use std::rc::Rc;
use windows_sys::{
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, WPARAM},
        System::LibraryLoader::GetModuleHandleW,
        UI::{
            Shell::{
                DefSubclassProc, NIF_ICON, NIF_MESSAGE, NIF_SHOWTIP, NIF_TIP, NIM_ADD, NIM_DELETE,
                NIM_SETFOCUS, NIM_SETVERSION, NIN_SELECT, NINF_KEY, NOTIFYICON_VERSION_4,
                NOTIFYICONDATAW, RemoveWindowSubclass, SetWindowSubclass, Shell_NotifyIconW,
            },
            WindowsAndMessaging::{
                AppendMenuW, CreatePopupMenu, DestroyMenu, GetSystemMetrics, IMAGE_ICON, LR_SHARED,
                LoadImageW, MF_SEPARATOR, MF_STRING, PostMessageW, RegisterWindowMessageW,
                SM_CXSMICON, SM_CYSMICON, SetForegroundWindow, TPM_BOTTOMALIGN, TPM_NONOTIFY,
                TPM_RETURNCMD, TPM_RIGHTALIGN, TPM_RIGHTBUTTON, TrackPopupMenu, WM_APP,
                WM_CONTEXTMENU, WM_NCDESTROY, WM_NULL,
            },
        },
    },
    w,
};

const CALLBACK: u32 = WM_APP + 42;
const ICON_ID: u32 = 1;
const NIN_KEYSELECT: u32 = NIN_SELECT | NINF_KEY;

pub enum Command {
    Show,
    Settings,
    CheckUpdate,
    Quit,
    TaskbarCreated,
}

struct Handler {
    taskbar_created: u32,
    emit: Rc<dyn Fn(Command)>,
}

pub struct Tray {
    hwnd: HWND,
    handler: Rc<Handler>,
}

fn identity(hwnd: HWND) -> NOTIFYICONDATAW {
    NOTIFYICONDATAW {
        cbSize: size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: ICON_ID,
        ..Default::default()
    }
}

impl Tray {
    pub fn show(hwnd: isize, emit: impl Fn(Command) + 'static) -> Option<Self> {
        let hwnd = hwnd as HWND;
        if hwnd.is_null() {
            return None;
        }
        unsafe {
            let mut data = identity(hwnd);
            // Resource 1 is the multi-resolution application icon from build.rs.
            data.hIcon = LoadImageW(
                GetModuleHandleW(null()),
                std::ptr::without_provenance(1),
                IMAGE_ICON,
                GetSystemMetrics(SM_CXSMICON),
                GetSystemMetrics(SM_CYSMICON),
                LR_SHARED,
            );
            if data.hIcon.is_null() {
                return None;
            }
            data.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP | NIF_SHOWTIP;
            data.uCallbackMessage = CALLBACK;
            let tip = super::wide("rtools · 左键打开，右键查看菜单");
            data.szTip[..tip.len()].copy_from_slice(&tip);

            let tray = Self {
                hwnd,
                handler: Rc::new(Handler {
                    taskbar_created: RegisterWindowMessageW(w!("TaskbarCreated")),
                    emit: Rc::new(emit),
                }),
            };
            let ptr = Rc::as_ptr(&tray.handler) as usize;
            if SetWindowSubclass(hwnd, Some(subclass), 1, ptr) == 0
                || Shell_NotifyIconW(NIM_ADD, &data) == 0
            {
                return None;
            }
            data.Anonymous.uVersion = NOTIFYICON_VERSION_4;
            (Shell_NotifyIconW(NIM_SETVERSION, &data) != 0).then_some(tray)
        }
    }
}

fn remove(hwnd: HWND) {
    unsafe {
        if RemoveWindowSubclass(hwnd, Some(subclass), 1) != 0 {
            Shell_NotifyIconW(NIM_DELETE, &identity(hwnd));
        }
    }
}

impl Drop for Tray {
    fn drop(&mut self) {
        remove(self.hwnd);
    }
}

unsafe extern "system" fn subclass(
    hwnd: HWND,
    msg: u32,
    w: WPARAM,
    l: LPARAM,
    _: usize,
    data: usize,
) -> LRESULT {
    // The handler stays alive until the subclass is removed on this
    // same thread. Clone the callback before entering the modal menu loop.
    let handler = unsafe { &*(data as *const Handler) };
    if msg == CALLBACK && (l as u32 >> 16) == ICON_ID {
        let emit = handler.emit.clone();
        match l as u32 & 0xffff {
            NIN_SELECT | NIN_KEYSELECT => emit(Command::Show),
            WM_CONTEXTMENU => {
                if let Some(command) = menu(hwnd, w as i16 as i32, (w >> 16) as i16 as i32) {
                    emit(command);
                }
            }
            _ => {}
        }
        return 0;
    }
    if msg == handler.taskbar_created && msg != 0 {
        (handler.emit)(Command::TaskbarCreated);
    } else if msg == WM_NCDESTROY {
        remove(hwnd);
    }
    unsafe { DefSubclassProc(hwnd, msg, w, l) }
}

fn menu(hwnd: HWND, x: i32, y: i32) -> Option<Command> {
    unsafe {
        let menu = CreatePopupMenu();
        if menu.is_null() {
            return None;
        }
        AppendMenuW(menu, MF_STRING, 1, w!("打开 rtools"));
        AppendMenuW(menu, MF_STRING, 2, w!("设置"));
        AppendMenuW(menu, MF_STRING, 4, w!("检查更新"));
        AppendMenuW(menu, MF_SEPARATOR, 0, null());
        AppendMenuW(menu, MF_STRING, 3, w!("退出 rtools"));
        // A notification menu needs a foreground owner and a posted message
        // afterwards so clicking outside dismisses it on subsequent openings.
        SetForegroundWindow(hwnd);
        let selected = TrackPopupMenu(
            menu,
            TPM_RIGHTBUTTON | TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTALIGN | TPM_BOTTOMALIGN,
            x,
            y,
            0,
            hwnd,
            null(),
        );
        DestroyMenu(menu);
        PostMessageW(hwnd, WM_NULL, 0, 0);
        match selected {
            1 => Some(Command::Show),
            2 => Some(Command::Settings),
            4 => Some(Command::CheckUpdate),
            3 => Some(Command::Quit),
            _ => {
                Shell_NotifyIconW(NIM_SETFOCUS, &identity(hwnd));
                None
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{ptr::null_mut, sync::mpsc};
    use windows_sys::Win32::{
        Foundation::RECT,
        UI::{
            Shell::{NOTIFYICONIDENTIFIER, Shell_NotifyIconGetRect},
            WindowsAndMessaging::{CreateWindowExW, DestroyWindow, SendMessageW, WS_POPUP},
        },
    };

    #[test]
    #[ignore = "briefly adds a test icon to the Windows notification area"]
    fn live_tray_on_a_hidden_window() {
        unsafe {
            let hwnd = CreateWindowExW(
                0,
                w!("STATIC"),
                null(),
                WS_POPUP,
                0,
                0,
                0,
                0,
                null_mut(),
                null_mut(),
                null_mut(),
                null(),
            );
            assert!(!hwnd.is_null());
            let registered = || {
                let id = NOTIFYICONIDENTIFIER {
                    cbSize: size_of::<NOTIFYICONIDENTIFIER>() as u32,
                    hWnd: hwnd,
                    uID: ICON_ID,
                    ..Default::default()
                };
                Shell_NotifyIconGetRect(&id, &mut RECT::default()) >= 0
            };
            let (tx, rx) = mpsc::channel();
            let tray = Tray::show(hwnd as isize, move |cmd| tx.send(cmd).unwrap()).unwrap();
            assert!(registered());
            for event in [NIN_SELECT, NIN_KEYSELECT] {
                SendMessageW(hwnd, CALLBACK, 0, ((ICON_ID << 16) | event) as isize);
                assert!(matches!(rx.try_recv(), Ok(Command::Show)));
            }
            SendMessageW(hwnd, RegisterWindowMessageW(w!("TaskbarCreated")), 0, 0);
            assert!(matches!(rx.try_recv(), Ok(Command::TaskbarCreated)));
            drop(tray);
            assert!(!registered());
            let _tray = Tray::show(hwnd as isize, |_| {}).unwrap();
            assert!(registered());
            DestroyWindow(hwnd);
            assert!(!registered());
        }
    }
}
