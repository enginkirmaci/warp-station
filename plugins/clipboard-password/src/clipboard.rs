//! The platform clipboard write, behind a narrow injectable trait.
//!
//! Linux spawns `wl-copy` and writes the decoded password to its stdin,
//! dropping stdin to signal EOF; `wl-copy` is its own Wayland client, so the
//! write works whether or not the Station window has focus. Windows writes
//! `CF_UNICODETEXT` through the Win32 clipboard APIs. Tests substitute a fake
//! backend and never touch a real clipboard.

/// Why a clipboard write failed; each variant carries its user-facing toast.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClipboardError {
    /// Linux: `wl-copy` could not be spawned (usually it is not installed).
    NotInstalled,
    /// Any other write failure.
    Failed,
}

impl ClipboardError {
    /// The message shown in the error toast.
    pub fn toast_message(self) -> &'static str {
        match self {
            Self::NotInstalled => "Clipboard copy failed (wl-copy not installed)",
            Self::Failed => "Clipboard copy failed",
        }
    }
}

/// A clipboard writer the plugin owns. Implementations must be safe to move
/// into the ABI session and run off the UI thread.
pub trait Clipboard: Send {
    /// Writes `text` to the system clipboard, replacing its contents.
    fn write(&mut self, text: &str) -> Result<(), ClipboardError>;
}

/// The real platform clipboard backend.
pub struct SystemClipboard;

#[cfg(target_os = "linux")]
impl Clipboard for SystemClipboard {
    fn write(&mut self, text: &str) -> Result<(), ClipboardError> {
        use std::io::Write;
        use std::process::{Command, Stdio};

        let mut child = Command::new("wl-copy")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|_| ClipboardError::NotInstalled)?;
        // Dropping the stdin handle at the end of the match arm signals EOF;
        // wl-copy then lingers as the clipboard owner until something else
        // takes over.
        let written = match child.stdin.take() {
            Some(mut stdin) => stdin
                .write_all(text.as_bytes())
                .map_err(|_| ClipboardError::Failed),
            None => Err(ClipboardError::Failed),
        };
        if written.is_err() {
            let _ = child.kill();
            let _ = child.wait();
            return written;
        }
        // Reap the lingering owner off the request thread so it never stays a
        // zombie for the life of Station.
        let _ = std::thread::Builder::new()
            .name("wl-copy-reaper".to_string())
            .spawn(move || {
                let _ = child.wait();
            });
        Ok(())
    }
}

#[cfg(windows)]
impl Clipboard for SystemClipboard {
    fn write(&mut self, text: &str) -> Result<(), ClipboardError> {
        win32::write_text(text)
    }
}

#[cfg(not(any(target_os = "linux", windows)))]
impl Clipboard for SystemClipboard {
    fn write(&mut self, _text: &str) -> Result<(), ClipboardError> {
        Err(ClipboardError::Failed)
    }
}

#[cfg(windows)]
mod win32 {
    use core::ffi::c_void;

    use super::ClipboardError;

    const GMEM_MOVEABLE: u32 = 0x0002;
    const CF_UNICODETEXT: u32 = 13;

    #[link(name = "user32")]
    unsafe extern "system" {
        fn OpenClipboard(hwnd: isize) -> i32;
        fn CloseClipboard() -> i32;
        fn EmptyClipboard() -> i32;
        fn SetClipboardData(format: u32, handle: isize) -> isize;
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GlobalAlloc(flags: u32, bytes: usize) -> isize;
        fn GlobalLock(handle: isize) -> *mut c_void;
        fn GlobalUnlock(handle: isize) -> i32;
        fn GlobalFree(handle: isize) -> isize;
    }

    /// Any-thread clipboard write: `OpenClipboard(0)` associates the clipboard
    /// with no window, so the hotkey path needs no window or focus.
    pub fn write_text(text: &str) -> Result<(), ClipboardError> {
        let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
        // SAFETY: every Win32 handle opened here is either handed to
        // `SetClipboardData` (the system then owns it) or freed before
        // `CloseClipboard`; every path leaves the clipboard closed.
        unsafe {
            if OpenClipboard(0) == 0 {
                return Err(ClipboardError::Failed);
            }
            let outcome = (|| -> Result<(), ClipboardError> {
                if EmptyClipboard() == 0 {
                    return Err(ClipboardError::Failed);
                }
                let handle = GlobalAlloc(GMEM_MOVEABLE, wide.len() * 2);
                if handle == 0 {
                    return Err(ClipboardError::Failed);
                }
                let locked = GlobalLock(handle);
                if locked.is_null() {
                    let _ = GlobalFree(handle);
                    return Err(ClipboardError::Failed);
                }
                std::ptr::copy_nonoverlapping(
                    wide.as_ptr().cast::<u8>(),
                    locked.cast::<u8>(),
                    wide.len() * 2,
                );
                let _ = GlobalUnlock(handle);
                // On success the system owns `handle`.
                if SetClipboardData(CF_UNICODETEXT, handle) == 0 {
                    let _ = GlobalFree(handle);
                    return Err(ClipboardError::Failed);
                }
                Ok(())
            })();
            let _ = CloseClipboard();
            outcome
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clipboard_errors_map_to_the_expected_toast_text() {
        assert_eq!(
            ClipboardError::Failed.toast_message(),
            "Clipboard copy failed"
        );
        assert_eq!(
            ClipboardError::NotInstalled.toast_message(),
            "Clipboard copy failed (wl-copy not installed)"
        );
    }
}
