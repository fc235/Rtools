use super::*;
use crate::platform::wide;
use windows_sys::Win32::System::{DataExchange::RegisterClipboardFormatW, Memory::GlobalAlloc};

fn fixture(format: u16, bytes: &[u8]) -> Data {
    unsafe {
        let handle = GlobalAlloc(GMEM_MOVEABLE, bytes.len());
        assert!(!handle.is_null());
        let ptr = GlobalLock(handle).cast::<u8>();
        assert!(!ptr.is_null());
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr, bytes.len());
        GlobalUnlock(handle);
        Data { format, handle }
    }
}

fn utf16(s: &str) -> Vec<u8> {
    wide(s).into_iter().flat_map(u16::to_le_bytes).collect()
}

#[test]
fn duplicates_text_images_file_lists_and_rich_formats_independently() {
    let html = unsafe { RegisterClipboardFormatW(wide("HTML Format").as_ptr()) } as u16;
    let rtf = unsafe { RegisterClipboardFormatW(wide("Rich Text Format").as_ptr()) } as u16;
    let mut dib = vec![0u8; 44];
    dib[..16].copy_from_slice(&[40, 0, 0, 0, 1, 0, 0, 0, 1, 0, 0, 0, 1, 0, 32, 0]);
    dib[40..].copy_from_slice(&[1, 2, 3, 255]);
    let mut files = vec![0u8; 20];
    files[0] = 20;
    files[16] = 1;
    files.extend(utf16("C:\\fixture.txt\0"));
    for (fmt, bytes) in [
        (CF_UNICODETEXT, utf16("test 中🙂")),
        (html, b"<b>previous</b>\0".to_vec()),
        (rtf, b"{\\rtf1 previous}\0".to_vec()),
        (CF_DIB, dib),
        (CF_HDROP, files),
    ] {
        let original = fixture(fmt, &bytes);
        let duplicate = Data::duplicate(fmt, original.handle, &mut 1024).unwrap();
        assert_ne!(duplicate.handle, original.handle);
        drop(original);
        unsafe {
            assert!(GlobalSize(duplicate.handle) >= bytes.len());
            let ptr = GlobalLock(duplicate.handle).cast::<u8>();
            assert!(!ptr.is_null());
            assert_eq!(std::slice::from_raw_parts(ptr, bytes.len()), bytes);
            GlobalUnlock(duplicate.handle);
        }
    }
}

#[test]
fn aborts_on_missing_or_oversize_data() {
    let data = fixture(CF_UNICODETEXT, &utf16("large"));
    assert!(Data::duplicate(data.format, data.handle, &mut 2).is_none());
    assert!(Data::duplicate(data.format, std::ptr::null_mut(), &mut 1024).is_none());
}

#[test]
fn only_accepts_fresh_copies_owned_by_the_editor() {
    assert!(is_our_copy(10, 11, 99, 99));
    assert!(!is_our_copy(10, 10, 99, 99));
    assert!(!is_our_copy(10, 11, 42, 99));
    assert!(!is_our_copy(10, 11, 0, 0));
    assert!(!is_our_copy(10, 0, 99, 99));
}

#[test]
fn preview_accepts_only_complete_bounded_unicode_text() {
    let preview = |s: &str| {
        let data = fixture(CF_UNICODETEXT, &utf16(s));
        // SAFETY: the private HGLOBAL lives through the entire read.
        unsafe { read_unicode_handle(data.handle) }.and_then(super::super::captured_text)
    };
    let text = "  /upper  中🙂\r\nquit  ";
    assert_eq!(preview(text).as_deref(), Some(text));
    let limit = "🙂".repeat(super::super::MAX_CHARS);
    assert_eq!(preview(&limit).as_ref(), Some(&limit));
    assert_eq!(preview(&(limit + "a")), None);
    assert_eq!(preview("  \r\n"), None);
}

#[test]
fn decodes_only_terminated_valid_utf16() {
    assert_eq!(decode(&wide("test 中🙂")).as_deref(), Some("test 中🙂"));
    assert_eq!(decode(&wide("hello\0ignored")).as_deref(), Some("hello"));
    assert!(decode(&[0xD800, 0]).is_none());
    assert!(decode(&[65, 66]).is_none());
}
