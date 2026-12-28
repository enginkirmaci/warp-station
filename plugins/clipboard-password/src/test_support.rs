//! Scratch directories and a fake clipboard for the crate's own tests. Every
//! test that touches the filesystem creates its own directory under the system
//! temp folder; no test reads or writes a real user data folder or clipboard.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use crate::clipboard::{Clipboard, ClipboardError};

static NEXT_ID: AtomicU64 = AtomicU64::new(0);

/// A uniquely named scratch directory removed when it is dropped.
pub struct TempDir {
    path: PathBuf,
}

impl TempDir {
    pub fn new(tag: &str) -> Self {
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "station-clipboard-password-test-{}-{tag}-{id}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).expect("a scratch directory");
        Self { path }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

#[derive(Default)]
struct FakeState {
    copied: Vec<String>,
    failure: Option<ClipboardError>,
}

/// An in-memory clipboard that records writes and can be told to fail. Clones
/// share one record so a test can inspect what the plugin's boxed backend saw.
#[derive(Clone, Default)]
pub struct FakeClipboard {
    state: Arc<Mutex<FakeState>>,
}

impl FakeClipboard {
    pub fn new() -> Self {
        Self::default()
    }

    fn lock(&self) -> MutexGuard<'_, FakeState> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Makes every later write fail with `error`.
    pub fn fail_with(&self, error: ClipboardError) {
        self.lock().failure = Some(error);
    }

    pub fn clear_failure(&self) {
        self.lock().failure = None;
    }

    pub fn copied(&self) -> Vec<String> {
        self.lock().copied.clone()
    }
}

impl Clipboard for FakeClipboard {
    fn write(&mut self, text: &str) -> Result<(), ClipboardError> {
        let mut state = self.lock();
        if let Some(error) = state.failure {
            return Err(error);
        }
        state.copied.push(text.to_owned());
        Ok(())
    }
}
