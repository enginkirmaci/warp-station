//! Platform clipboard writes.
//!
//! Linux pipes the text to `wl-copy`; Windows writes `CF_UNICODETEXT` through
//! the Win32 clipboard API. The write is behind the [`Clipboard`] trait so
//! the unit tests never start a process or touch a real clipboard.

/// A clipboard the plugin can write text to.
pub trait Clipboard: Send {
    /// Copies `text` to the system clipboard, or returns the user-facing
    /// failure message (always containing "Clipboard copy failed").
    fn copy(&self, text: &str) -> Result<(), String>;
}

/// The real platform clipboard used by the loaded plugin.
#[derive(Clone, Copy, Debug, Default)]
pub struct SystemClipboard;

impl Clipboard for SystemClipboard {
    fn copy(&self, text: &str) -> Result<(), String> {
        copy_to_system(text)
    }
}

#[cfg(target_os = "linux")]
fn copy_to_system(text: &str) -> Result<(), String> {
    linux::copy(text)
}

#[cfg(windows)]
fn copy_to_system(text: &str) -> Result<(), String> {
    windows::copy(text)
}

#[cfg(not(any(target_os = "linux", windows)))]
fn copy_to_system(_text: &str) -> Result<(), String> {
    Err("Clipboard copy failed (no clipboard backend on this platform)".to_string())
}

#[cfg(target_os = "linux")]
mod linux {
    use std::io::Write;
    use std::process::{Command, Stdio};

    pub fn copy(text: &str) -> Result<(), String> {
        let mut child = Command::new("wl-copy")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|error| spawn_error_message(&error))?;

        {
            if let Some(mut stdin) = child.stdin.take()
                && let Err(error) = stdin.write_all(text.as_bytes())
            {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("Clipboard copy failed: {error}"));
            }
        }
        // The taken stdin handle was dropped at the end of the block above,
        // closing the pipe so wl-copy sees EOF and exits after storing the
        // text.

        let output = child
            .wait_with_output()
            .map_err(|error| format!("Clipboard copy failed: {error}"))?;
        if output.status.success() {
            return Ok(());
        }
        let status = output.status;
        let stderr = String::from_utf8_lossy(&output.stderr);
        let detail = stderr.trim();
        if detail.is_empty() {
            Err(format!(
                "Clipboard copy failed: wl-copy exited with {status}"
            ))
        } else {
            Err(format!("Clipboard copy failed: wl-copy: {detail}"))
        }
    }

    /// Maps a `wl-copy` spawn failure: a missing executable is the common
    /// Linux setup failure and gets its own message.
    pub fn spawn_error_message(error: &std::io::Error) -> String {
        if error.kind() == std::io::ErrorKind::NotFound {
            "Clipboard copy failed (wl-copy not installed)".to_string()
        } else {
            format!("Clipboard copy failed: {error}")
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn a_missing_wl_copy_names_the_installation_fix() {
            let error = std::io::Error::from(std::io::ErrorKind::NotFound);
            assert_eq!(
                spawn_error_message(&error),
                "Clipboard copy failed (wl-copy not installed)"
            );
        }

        #[test]
        fn other_spawn_failures_keep_the_shared_prefix_and_detail() {
            let error = std::io::Error::other("permission denied");
            let message = spawn_error_message(&error);
            assert_eq!(message, "Clipboard copy failed: permission denied");
        }
    }
}

#[cfg(windows)]
mod windows {
    use std::ffi::c_void;
    use std::ptr;

    const CF_UNICODETEXT: u32 = 13;
    const GMEM_MOVEABLE: u32 = 0x0002;

    type Handle = *mut c_void;

    #[link(name = "user32")]
    unsafe extern "system" {
        fn OpenClipboard(hwnd: Handle) -> i32;
        fn EmptyClipboard() -> i32;
        fn SetClipboardData(format: u32, memory: Handle) -> Handle;
        fn CloseClipboard() -> i32;
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GlobalAlloc(flags: u32, bytes: usize) -> Handle;
        fn GlobalLock(memory: Handle) -> *mut c_void;
        fn GlobalUnlock(memory: Handle) -> i32;
        fn GlobalFree(memory: Handle) -> Handle;
    }

    /// Closes the clipboard no matter which step below fails.
    struct ClipboardGuard;

    impl Drop for ClipboardGuard {
        fn drop(&mut self) {
            // SAFETY: the clipboard was opened by `copy` and is still open.
            unsafe {
                CloseClipboard();
            }
        }
    }

    pub fn copy(text: &str) -> Result<(), String> {
        // CF_UNICODETEXT is NUL-terminated UTF-16.
        let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
        let bytes = wide.len() * std::mem::size_of::<u16>();

        // SAFETY: the calls follow the documented Win32 clipboard sequence.
        // The guard closes the clipboard on every exit; memory ownership only
        // passes to the system after a successful SetClipboardData.
        unsafe {
            if OpenClipboard(ptr::null_mut()) == 0 {
                return Err("Clipboard copy failed: could not open the clipboard".to_string());
            }
            let _guard = ClipboardGuard;

            if EmptyClipboard() == 0 {
                return Err("Clipboard copy failed: could not empty the clipboard".to_string());
            }

            let memory = GlobalAlloc(GMEM_MOVEABLE, bytes);
            if memory.is_null() {
                return Err(
                    "Clipboard copy failed: could not allocate clipboard memory".to_string()
                );
            }

            let target = GlobalLock(memory);
            if target.is_null() {
                let _ = GlobalFree(memory);
                return Err("Clipboard copy failed: could not lock clipboard memory".to_string());
            }
            ptr::copy_nonoverlapping(wide.as_ptr(), target.cast::<u16>(), wide.len());
            let _ = GlobalUnlock(memory);

            if SetClipboardData(CF_UNICODETEXT, memory).is_null() {
                let _ = GlobalFree(memory);
                return Err("Clipboard copy failed: could not set clipboard data".to_string());
            }
        }
        Ok(())
    }
}

#[cfg(test)]
pub mod testing {
    use super::Clipboard;
    use std::sync::{Arc, Mutex};

    #[derive(Debug, Default)]
    struct State {
        copied: Vec<String>,
        failure: Option<String>,
    }

    /// An in-memory clipboard for tests: records copies or returns a
    /// configured failure without touching the platform.
    #[derive(Clone, Debug, Default)]
    pub struct FakeClipboard {
        state: Arc<Mutex<State>>,
    }

    impl FakeClipboard {
        pub fn new() -> Self {
            Self::default()
        }

        pub fn failing(message: impl Into<String>) -> Self {
            let clipboard = Self::default();
            clipboard.set_failure(message);
            clipboard
        }

        pub fn set_failure(&self, message: impl Into<String>) {
            self.state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .failure = Some(message.into());
        }

        pub fn copied(&self) -> Vec<String> {
            self.state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .copied
                .clone()
        }
    }

    impl Clipboard for FakeClipboard {
        fn copy(&self, text: &str) -> Result<(), String> {
            let mut state = self
                .state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if let Some(message) = &state.failure {
                return Err(message.clone());
            }
            state.copied.push(text.to_string());
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::testing::FakeClipboard;
    use super::*;

    #[test]
    fn the_fake_clipboard_records_successes_and_reports_configured_failures() {
        let fake = FakeClipboard::new();
        assert_eq!(fake.copy("hello"), Ok(()));
        assert_eq!(fake.copied(), ["hello"]);

        let failing = FakeClipboard::failing("Clipboard copy failed (test)");
        assert_eq!(
            failing.copy("nope"),
            Err("Clipboard copy failed (test)".to_string())
        );
        assert!(failing.copied().is_empty());
    }
}
