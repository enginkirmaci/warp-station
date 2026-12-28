//! Running and stopping the SnapIt engine (`warp-snapit.exe --parent <pid>`).
//!
//! The engine watches this Station process and exits with it, so the plugin
//! holds the one `Child` it spawned, checks it live and stops it on Stop and
//! on `shutdown`. On Windows the spawn hides the console; on every other
//! platform the same backend reports the Windows-only stub instead.

use std::path::Path;

use crate::version::VersionInfo;

/// The error shown when the suite's app registry has no usable engine.
pub const NOT_REGISTERED: &str =
    "warp-snapit is not registered; run the suite installer or `warp-installer register`";

/// How the plugin reaches the engine process. The real implementation owns a
/// Windows `Child`; tests inject a fake so every start/stop/error path runs on
/// every platform without launching a process.
pub trait EngineBackend: Send {
    fn start(&mut self, exe: &Path) -> Result<(), String>;
    fn stop(&mut self) -> Result<(), String>;
    fn is_running(&mut self) -> bool;
    fn version(&mut self, exe: &Path) -> Option<VersionInfo>;
}

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// The real engine: spawns the registered `warp-snapit` and tracks its child.
pub struct SystemEngine {
    #[cfg(windows)]
    child: Option<std::process::Child>,
}

impl SystemEngine {
    pub fn new() -> Self {
        Self {
            #[cfg(windows)]
            child: None,
        }
    }
}

impl Default for SystemEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl EngineBackend for SystemEngine {
    fn start(&mut self, exe: &Path) -> Result<(), String> {
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt as _;
            use std::process::Command;

            if self.is_running() {
                return Ok(());
            }
            let mut command = Command::new(exe);
            command.arg("--parent").arg(std::process::id().to_string());
            // No stray console window behind the companion.
            command.creation_flags(CREATE_NO_WINDOW);
            let child = command
                .spawn()
                .map_err(|err| format!("could not start SnapIt: {err}"))?;
            self.child = Some(child);
            Ok(())
        }
        #[cfg(not(windows))]
        {
            let _ = exe;
            Err("SnapIt is Windows-only".to_string())
        }
    }

    fn stop(&mut self) -> Result<(), String> {
        #[cfg(windows)]
        {
            let Some(mut child) = self.child.take() else {
                return Ok(());
            };
            // A child that already exited is reaped, not reported as a failed
            // stop; one that is still alive is killed and waited for.
            if matches!(child.try_wait(), Ok(Some(_))) {
                return Ok(());
            }
            child
                .kill()
                .map_err(|err| format!("could not stop SnapIt: {err}"))?;
            let _ = child.wait();
            Ok(())
        }
        #[cfg(not(windows))]
        {
            Ok(())
        }
    }

    fn is_running(&mut self) -> bool {
        #[cfg(windows)]
        {
            let Some(child) = self.child.as_mut() else {
                return false;
            };
            match child.try_wait() {
                Ok(None) => true,
                Ok(Some(_)) => {
                    // Reap the exited child; it has been waited on already.
                    self.child = None;
                    false
                }
                Err(_) => false,
            }
        }
        #[cfg(not(windows))]
        {
            false
        }
    }

    fn version(&mut self, exe: &Path) -> Option<VersionInfo> {
        crate::version::probe(exe)
    }
}

#[cfg(all(test, not(windows)))]
mod tests {
    use super::*;

    #[test]
    fn the_real_engine_is_a_stub_off_windows() {
        let mut engine = SystemEngine::new();
        assert_eq!(
            engine.start(Path::new("warp-snapit")),
            Err("SnapIt is Windows-only".to_string())
        );
        assert!(!engine.is_running());
        assert_eq!(engine.stop(), Ok(()));
    }
}
