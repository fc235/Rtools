//! Reopening the executable wakes the running launcher, even if all hotkeys are taken.
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use windows_sys::Win32::{
    Foundation::{ERROR_ALREADY_EXISTS, GetLastError, WAIT_OBJECT_0},
    System::Threading::{CreateEventW, INFINITE, SetEvent, WaitForSingleObject},
};

/// A login launch should never wake an existing instance. If creating
/// the event fails, keep the launcher usable without single-instance support.
pub fn claim(background: bool) -> Result<Option<OwnedHandle>, ()> {
    let name = super::wide(r"Local\rtools.launcher.activate.61dedcca");
    unsafe {
        let raw = CreateEventW(std::ptr::null(), 0, 0, name.as_ptr());
        if raw.is_null() {
            return Ok(None);
        }
        let exists = GetLastError() == ERROR_ALREADY_EXISTS;
        let event = OwnedHandle::from_raw_handle(raw);
        if exists && (background || SetEvent(raw) != 0) {
            return Err(());
        }
        Ok(Some(event))
    }
}

pub fn listen(event: OwnedHandle, activate: impl Fn() + Send + 'static) {
    std::thread::spawn(move || {
        while unsafe { WaitForSingleObject(event.as_raw_handle(), INFINITE) } == WAIT_OBJECT_0 {
            activate();
        }
    });
}
