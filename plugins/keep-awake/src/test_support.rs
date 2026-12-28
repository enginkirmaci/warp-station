//! Scratch directories and the fake platform backend for the crate's own
//! tests. Every test that touches the filesystem creates its own directory
//! under the system temp folder; no test reads or writes a real user data
//! folder, and no test calls the real OS keep-awake API.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use crate::awake::AwakeBackend;

const FAILED: &str = "SetThreadExecutionState failed";

static NEXT_ID: AtomicU64 = AtomicU64::new(0);

/// A uniquely named scratch directory removed when it is dropped.
pub struct TempDir {
    path: PathBuf,
}

impl TempDir {
    pub fn new(tag: &str) -> Self {
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "station-keep-awake-test-{}-{tag}-{id}",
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

/// What the fake backend recorded.
#[derive(Clone, Debug, Default)]
pub struct FakeState {
    pub enabled: bool,
    pub fail_enable: bool,
    pub fail_disable: bool,
    pub enable_calls: usize,
    pub disable_calls: usize,
}

/// An in-memory [`AwakeBackend`] shared with the test through clones.
#[derive(Clone, Default)]
pub struct FakeBackend {
    state: Arc<Mutex<FakeState>>,
}

impl FakeBackend {
    pub fn with_failures(fail_enable: bool, fail_disable: bool) -> Self {
        Self {
            state: Arc::new(Mutex::new(FakeState {
                fail_enable,
                fail_disable,
                ..FakeState::default()
            })),
        }
    }

    pub fn failing_enable() -> Self {
        Self::with_failures(true, false)
    }

    pub fn state(&self) -> FakeState {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    pub fn set_fail_enable(&self, fail: bool) {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .fail_enable = fail;
    }

    pub fn set_fail_disable(&self, fail: bool) {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .fail_disable = fail;
    }
}

impl AwakeBackend for FakeBackend {
    fn enable(&mut self) -> Result<(), String> {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        state.enable_calls += 1;
        if state.fail_enable {
            return Err(FAILED.to_string());
        }
        state.enabled = true;
        Ok(())
    }

    fn disable(&mut self) -> Result<(), String> {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        state.disable_calls += 1;
        if state.fail_disable {
            return Err(FAILED.to_string());
        }
        state.enabled = false;
        Ok(())
    }
}
