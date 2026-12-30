//! Clipboard previews are read-only. The Ctrl+C fallback has a
//! separate snapshot and never treats the original clipboard as the selection.

use super::{Attachment, GifSource, Selection, attachment};
use std::io::Write;
use std::os::windows::ffi::OsStrExt;
use std::time::{Duration, Instant};
use windows_sys::Win32::{
    Foundation::{GlobalFree, HANDLE, HWND},
    System::{
        DataExchange::{
            CloseClipboard, CountClipboardFormats, EmptyClipboard, EnumClipboardFormats,
            GetClipboardData, GetClipboardFormatNameW, GetClipboardOwner,
            GetClipboardSequenceNumber, IsClipboardFormatAvailable, OpenClipboard,
            RegisterClipboardFormatW, SetClipboardData,
        },
        Memory::{GMEM_MOVEABLE, GMEM_ZEROINIT, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock},
        Ole::{
            CF_BITMAP, CF_DIB, CF_DIBV5, CF_HDROP, CF_LOCALE, CF_OEMTEXT, CF_TEXT, CF_UNICODETEXT,
            OleDuplicateData,
        },
    },
    UI::{
        Shell::{DROPFILES, DragQueryFileW},
        WindowsAndMessaging::GetWindowThreadProcessId,
    },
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
    fn from_bytes(format: u32, bytes: &[u8]) -> Option<Self> {
        let format = u16::try_from(format).ok().filter(|&id| id != 0)?;
        unsafe {
            let handle = GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT, bytes.len());
            if handle.is_null() {
                return None;
            }
            let data = Self { format, handle };
            let ptr = GlobalLock(handle).cast::<u8>();
            if ptr.is_null() {
                return None;
            }
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr, bytes.len());
            GlobalUnlock(handle);
            Some(data)
        }
    }

    fn publish(self) -> bool {
        if unsafe { SetClipboardData(self.format.into(), self.handle) }.is_null() {
            return false;
        }
        std::mem::forget(self); // the system now owns this handle
        true
    }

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

    pub(super) fn read_and_restore(self, source_pid: u32) -> Option<Selection> {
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
        let copied = Payload::read(Clipboard::All);
        // Restore even if the copy produced no usable data. Allocate nothing here:
        // every movable handle was already duplicated before sending Ctrl+C.
        if unsafe { EmptyClipboard() } == 0 {
            return None;
        }
        let mut restored = true;
        for data in self.formats {
            if !data.publish() {
                restored = false;
            }
        }
        if !restored {
            eprintln!("Could not restore all clipboard formats");
        }
        drop(_open);
        copied?.decode()
    }
}

fn is_our_copy(before: u32, after: u32, writer: u32, source: u32) -> bool {
    after != 0 && after != before && writer != 0 && writer == source
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Clipboard {
    Attachments,
    Text,
    All,
}

impl Clipboard {
    // egui's PasteImage only contains pixels. Check for the encoded version
    // on the preview worker, and never pick up a later clipboard change.
    pub fn gif_paste(owner: isize) -> impl FnOnce() -> Option<Selection> {
        let sequence = unsafe { GetClipboardSequenceNumber() };
        move || {
            if owner == 0
                || sequence == 0
                || !gif_formats()
                    .into_iter()
                    .any(|id| id != 0 && unsafe { IsClipboardFormatAvailable(id) != 0 })
            {
                return None;
            }
            Self::Attachments
                .read_at(owner, Some(sequence))
                .filter(|s| {
                    matches!(
                        s,
                        Selection::Attachment(Attachment {
                            content: super::Content::Gif(_),
                            ..
                        })
                    )
                })
        }
    }

    // Offer a real .gif to file-aware chat clients as well as the encoded
    // formats. Never advertise a bitmap here: some clients prefer it to GIF.
    pub fn copy_gif(owner: isize, bytes: &[u8]) -> Option<tempfile::TempPath> {
        if owner == 0 || super::BUSY.load(std::sync::atomic::Ordering::Acquire) {
            return None;
        }
        let mut file = tempfile::Builder::new()
            .prefix("rtools-")
            .suffix(".gif")
            .tempfile()
            .ok()?;
        file.write_all(bytes).ok()?;
        let path = file.into_temp_path();
        let mut dropfiles = vec![0u8; size_of::<DROPFILES>()];
        dropfiles[..4].copy_from_slice(&(size_of::<DROPFILES>() as u32).to_le_bytes());
        dropfiles[std::mem::offset_of!(DROPFILES, fWide)] = 1;
        dropfiles.extend(
            path.as_os_str()
                .encode_wide()
                .chain([0, 0])
                .flat_map(u16::to_le_bytes),
        );
        let files = Data::from_bytes(CF_HDROP.into(), &dropfiles)?;
        let encoded = gif_formats().map(|id| Data::from_bytes(id, bytes));
        let _open = Open::new(owner as HWND)?;
        if super::BUSY.load(std::sync::atomic::Ordering::Acquire)
            || unsafe { EmptyClipboard() } == 0
            || !files.publish()
        {
            return None;
        }
        for data in encoded.into_iter().flatten() {
            data.publish();
        }
        Some(path)
    }

    pub fn read(self, owner: isize) -> Option<Selection> {
        self.read_at(owner, None)
    }

    fn read_at(self, owner: isize, expected: Option<u32>) -> Option<Selection> {
        let payload = {
            let _open = Open::new(owner as HWND)?;
            // A capture may be temporarily replacing the user's clipboard.
            if super::BUSY.load(std::sync::atomic::Ordering::Acquire)
                || expected.is_some_and(|n| n != unsafe { GetClipboardSequenceNumber() })
            {
                return None;
            }
            Payload::read(self)?
        };
        payload.decode()
    }
}

fn gif_formats() -> [u32; 2] {
    [windows_sys::w!("GIF"), windows_sys::w!("image/gif")]
        .map(|name| unsafe { RegisterClipboardFormatW(name) })
}

// Copy the encoded data while the clipboard is open. Never hold the
// clipboard lock during decompression, disk access or texture creation.
enum Payload {
    Files(Vec<String>),
    Gif(Vec<u8>),
    Png(Vec<u8>),
    Dib(Vec<u8>),
    Text(String),
}

impl Payload {
    fn read(mode: Clipboard) -> Option<Self> {
        if mode != Clipboard::Text {
            // A failed or oversized attachment must not turn into its
            // accompanying URL or label on the direct translation shortcut.
            let available =
                |format| format != 0 && unsafe { IsClipboardFormatAvailable(format) != 0 };
            if available(CF_HDROP.into()) {
                return file_drop().map(Self::Files);
            }
            let mut has_image = false;
            for format in gif_formats() {
                if available(format) {
                    has_image = true;
                    if let Some(mut bytes) = image_bytes(format)
                        && (bytes.starts_with(b"GIF89a") || bytes.starts_with(b"GIF87a"))
                    {
                        // GlobalSize can include zero padding after the GIF trailer.
                        while bytes.last() == Some(&0) {
                            bytes.pop();
                        }
                        if bytes.last() == Some(&0x3b) {
                            return Some(Self::Gif(bytes));
                        }
                    }
                }
            }
            for name in [windows_sys::w!("PNG"), windows_sys::w!("image/png")] {
                let format = unsafe { RegisterClipboardFormatW(name) };
                if available(format) {
                    has_image = true;
                    if let Some(bytes) = image_bytes(format) {
                        return Some(Self::Png(bytes));
                    }
                }
            }
            // Windows can synthesize a DIB from a CF_BITMAP handle.
            for format in [CF_DIBV5, CF_DIB] {
                if available(format.into()) {
                    has_image = true;
                    if let Some(bytes) = image_bytes(format.into()) {
                        return Some(Self::Dib(bytes));
                    }
                }
            }
            if has_image {
                return None;
            }
        }
        if mode == Clipboard::Attachments {
            return None;
        }
        unicode_text()
            .and_then(super::captured_text)
            .map(Self::Text)
    }

    fn decode(self) -> Option<Selection> {
        Some(Selection::Attachment(match self {
            Self::Files(paths) => Attachment::files(paths),
            Self::Gif(bytes) => Attachment::gif(bytes, GifSource::Clipboard)?,
            Self::Png(bytes) => attachment::png(bytes)?,
            Self::Dib(bytes) => attachment::dib(bytes)?,
            Self::Text(text) => return Some(Selection::Live(text)),
        }))
    }
}

fn file_drop() -> Option<Vec<String>> {
    unsafe {
        let drop = GetClipboardData(CF_HDROP.into());
        if drop.is_null() {
            return None;
        }
        let count = DragQueryFileW(drop, u32::MAX, std::ptr::null_mut(), 0);
        if !(1..=attachment::MAX_FILES).contains(&count) {
            return None;
        }
        let mut paths = Vec::with_capacity(count as usize);
        for i in 0..count {
            let len = DragQueryFileW(drop, i, std::ptr::null_mut(), 0);
            if !(1..=32767).contains(&len) {
                return None;
            }
            let mut path = vec![0u16; len as usize + 1];
            if DragQueryFileW(drop, i, path.as_mut_ptr(), len + 1) != len {
                return None;
            }
            paths.push(String::from_utf16(&path[..len as usize]).ok()?);
        }
        Some(paths)
    }
}

fn image_bytes(format: u32) -> Option<Vec<u8>> {
    unsafe {
        let handle = GetClipboardData(format);
        if handle.is_null() {
            return None;
        }
        let len = GlobalSize(handle);
        if !(1..=attachment::MAX_BYTES).contains(&len) {
            return None;
        }
        let ptr = GlobalLock(handle).cast::<u8>();
        if ptr.is_null() {
            return None;
        }
        let bytes = std::slice::from_raw_parts(ptr, len).to_vec();
        GlobalUnlock(handle);
        Some(bytes)
    }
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
