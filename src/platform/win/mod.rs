//! Windows-specific helpers: window styling, selected-text capture, icons, Everything IPC.

pub mod everything;
pub mod icon;
pub mod instance;
pub mod middle;
pub mod selection;
pub mod shell;
pub mod startup;
pub mod tray;
pub mod window;

/// Encodes a string as a null-terminated UTF-16 buffer.
pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}
