//! Clipboard previews are explicit and read-only. The Ctrl+C fallback has a
//! separate snapshot and never treats the original clipboard as the selection.

use std::time::{Duration, Instant};
use windows_sys::Win32::{
    Foundation::{GlobalFree, HANDLE, HWND},
    System::{
        DataExchange::{
            CloseClipboard, CountClipboardFormats, EmptyClipboard, EnumClipboardFormats,
            GetClipboardData, GetClipboardFormatNameW, GetClipboardOwner,
            GetClipboardSequenceNumber, IsClipboardFormatAvailable, OpenClipboard,
            SetClipboardData,
        },
        Memory::{GMEM_MOVEABLE, GlobalLock, GlobalSize, GlobalUnlock},
        Ole::{
            CF_BITMAP, CF_DIB, CF_DIBV5, CF_HDROP, CF_LOCALE, CF_OEMTEXT, CF_TEXT, CF_UNICODETEXT,
            OleDuplicateData,
        },
    },
    UI::WindowsAndMessaging::GetWindowThreadProcessId,
};

struct Open;

impl Open {
    fn new(owner: HWND) -> Option<Self> {
        if owner.is_null() {
            return None;
        }
        let start = Instant::now();
        while unsafe { OpenClipboard(owner) } == 0 {
            if start.elapsed() >= Duration::from_millis(300) {
                return None;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        Some(Self)
    }
}

impl Drop for Open {
    fn drop(&mut self) {
        unsafe { CloseClipboard() };
    }
}

/// Only independently owned, movable HGLOBALs are admitted here. GDI handles,
/// owner-display data, private handle types, etc. require different destructors.
struct Data {
    format: u16,
    handle: HANDLE,
}

impl Data {
    fn duplicate(format: u16, original: HANDLE, budget: &mut usize) -> Option<Self> {
        if original.is_null() {
            return None;
        }
        let size = unsafe { GlobalSize(original) };
        if size == 0 {
            return None;
        }
        *budget = budget.checked_sub(size)?;
        let handle = unsafe { OleDuplicateData(original, format, GMEM_MOVEABLE) };
        if handle.is_null() {
            return None;
        }
        Some(Self { format, handle })
    }
}

impl Drop for Data {
    fn drop(&mut self) {
        unsafe { GlobalFree(self.handle) };
    }
}

fn format_name(format: u16) -> Option<String> {
    let mut name = [0; 256];
    let n = unsafe { GetClipboardFormatNameW(format.into(), name.as_mut_ptr(), name.len() as i32) };
    (n > 0).then(|| String::from_utf16_lossy(&name[..n as usize]))
}

pub(super) struct Snapshot {
    owner: HWND,
    sequence: u32,
    formats: Vec<Data>,
}

impl Snapshot {
    pub(super) fn take(owner: HWND) -> Option<Self> {
        let _open = Open::new(owner)?;
        let count = unsafe { CountClipboardFormats() };
        if !(0..=128).contains(&count) {
            return None;
        }
        let mut formats = Vec::new();
        let mut budget = 128 * 1024 * 1024usize;
        let mut id = 0;
        for _ in 0..count {
            id = unsafe { EnumClipboardFormats(id) };
            let format = u16::try_from(id).ok()?;
            match format {
                CF_TEXT | CF_OEMTEXT | CF_UNICODETEXT | CF_LOCALE | CF_DIB | CF_DIBV5
                | CF_HDROP => {}
                // Windows will synthesize CF_BITMAP from the saved DIB.
                CF_BITMAP => continue,
                0xc000..=0xffff => match format_name(format)?.as_str() {
                    // OLE bookkeeping refers to the *old* owner, not pasteable payloads.
                    "DataObject" | "Ole Private Data" => continue,
                    "FileContents" | "Embed Source" | "Link Source" => return None,
                    _ => {}
                },
                _ => return None,
            }
            // Materialize delayed-rendered formats before the editor
            // can invalidate them. Abort before sending Ctrl+C on *any* failure.
            let original = unsafe { GetClipboardData(id) };
            formats.push(Data::duplicate(format, original, &mut budget)?);
        }
        if unsafe { EnumClipboardFormats(id) } != 0
            || (count != 0 && formats.is_empty())
            || (unsafe { IsClipboardFormatAvailable(CF_BITMAP.into()) } != 0
                && !formats
                    .iter()
                    .any(|d| matches!(d.format, CF_DIB | CF_DIBV5)))
        {
            return None;
        }
        let sequence = unsafe { GetClipboardSequenceNumber() };
        (sequence != 0).then_some(Self {
            owner,
            sequence,
            formats,
        })
    }

    pub(super) fn unchanged(&self) -> bool {
        unsafe { GetClipboardSequenceNumber() == self.sequence }
    }

    pub(super) fn read_and_restore(self, source_pid: u32) -> Option<String> {
        let start = Instant::now();
        while self.unchanged() {
            if start.elapsed() >= Duration::from_millis(600) {
                return None;
            }
            std::thread::sleep(Duration::from_millis(8));
        }
        // Open once for verification, reading AND restoring. No other process
        // can replace the clipboard in between a successful check and EmptyClipboard.
        let _open = Open::new(self.owner)?;
        let mut writer = 0;
        unsafe { GetWindowThreadProcessId(GetClipboardOwner(), &mut writer) };
        if !is_our_copy(
            self.sequence,
            unsafe { GetClipboardSequenceNumber() },
            writer,
            source_pid,
        ) {
            return None;
        }
        let copied = unicode_text();
        // Restore even if the copy produced no usable text. Allocate nothing here:
        // every movable handle was already duplicated before sending Ctrl+C.
        if unsafe { EmptyClipboard() } == 0 {
            return None;
        }
        let mut restored = true;
        for data in self.formats {
            if unsafe { SetClipboardData(data.format.into(), data.handle) }.is_null() {
                restored = false;
            } else {
                std::mem::forget(data); // the system now owns this handle
            }
        }
        if !restored {
            eprintln!("Could not restore all clipboard formats");
        }
        copied
    }
}

fn is_our_copy(before: u32, after: u32, writer: u32, source: u32) -> bool {
    after != 0 && after != before && writer != 0 && writer == source
}

/// Only called for a user-requested preview. A concurrent selection capture
/// may be temporarily replacing the clipboard with an editor's selection.
pub fn clipboard_text(owner: isize) -> Option<String> {
    let _open = Open::new(owner as HWND)?;
    if super::BUSY.load(std::sync::atomic::Ordering::Acquire) {
        return None;
    }
    unicode_text().and_then(super::captured_text)
}

/// Read just CF_UNICODETEXT under the existing clipboard lock. Bound
/// both the memory scan and the UTF-16 conversion, and require a terminator.
fn unicode_text() -> Option<String> {
    let data = unsafe { GetClipboardData(CF_UNICODETEXT.into()) };
    // SAFETY: the caller holds the clipboard open until this read finishes.
    unsafe { read_unicode_handle(data) }
}

/// The handle must remain valid until the text has been copied.
unsafe fn read_unicode_handle(data: HANDLE) -> Option<String> {
    unsafe {
        if data.is_null() {
            return None;
        }
        let len = (GlobalSize(data) / 2).min(2 * super::MAX_CHARS + 2);
        let ptr = GlobalLock(data).cast::<u16>();
        if ptr.is_null() {
            return None;
        }
        let words = std::slice::from_raw_parts(ptr, len);
        let result = decode(words);
        GlobalUnlock(data);
        result
    }
}

fn decode(words: &[u16]) -> Option<String> {
    let end = words.iter().position(|&w| w == 0)?;
    String::from_utf16(&words[..end]).ok()
}

#[cfg(test)]
mod tests;
