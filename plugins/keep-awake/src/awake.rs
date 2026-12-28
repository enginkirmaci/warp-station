//! Platform backend for holding the Windows machine awake.
//!
//! `SetThreadExecutionState` blocks idle system sleep and display off without
//! admin rights; manual sleep (power menu, lid close) still works by design.
//! The execution state belongs to the calling thread and lasts only while that
//! thread lives, so the Windows backend gives every enable a dedicated thread:
//! it applies the request, reports the result, parks until disable, restores
//! `ES_CONTINUOUS` and exits. Tests inject a fake through the
//! [`AwakeBackend`] trait and never call the real OS.

/// The platform operation behind the plugin: hold the machine awake and
/// release it again. Every call is synchronous; `enable` is a no-op while the
/// state is already held.
pub trait AwakeBackend: Send {
    fn enable(&mut self) -> Result<(), String>;
    fn disable(&mut self) -> Result<(), String>;
}

#[cfg(windows)]
mod platform {
    use std::sync::mpsc::{self, Sender};
    use std::thread::{self, JoinHandle};

    use super::{
        AwakeBackend, ES_CONTINUOUS, ES_DISPLAY_REQUIRED, ES_SYSTEM_REQUIRED,
        SetThreadExecutionState,
    };

    const FAILED: &str = "SetThreadExecutionState failed";

    enum Command {
        /// Apply `ES_CONTINUOUS` on the owning thread and report the result.
        Disable(Sender<Result<(), String>>),
    }

    /// Owns the dedicated thread whose execution state holds the machine awake.
    #[derive(Default)]
    pub struct SystemBackend {
        worker: Option<(Sender<Command>, JoinHandle<()>)>,
    }

    impl SystemBackend {
        fn apply(flags: u32) -> Result<(), String> {
            // SAFETY: `SetThreadExecutionState` is a documented kernel32 call
            // with no pointer arguments. It sets state on the calling thread,
            // which is always the dedicated worker below and stays alive for
            // as long as the state must hold.
            if unsafe { SetThreadExecutionState(flags) } == 0 {
                Err(FAILED.to_string())
            } else {
                Ok(())
            }
        }
    }

    impl AwakeBackend for SystemBackend {
        fn enable(&mut self) -> Result<(), String> {
            if self.worker.is_some() {
                return Ok(());
            }
            let (ready_tx, ready_rx) = mpsc::channel::<Result<(), String>>();
            let (command_tx, command_rx) = mpsc::channel::<Command>();
            let handle = thread::Builder::new()
                .name("keep-awake".to_string())
                .spawn(move || {
                    let enabled = SystemBackend::apply(
                        ES_CONTINUOUS | ES_SYSTEM_REQUIRED | ES_DISPLAY_REQUIRED,
                    );
                    let held = enabled.is_ok();
                    if ready_tx.send(enabled).is_err() {
                        if held {
                            let _ = SystemBackend::apply(ES_CONTINUOUS);
                        }
                        return;
                    }
                    if !held {
                        return;
                    }
                    // Park on this thread: the execution state is lost when it
                    // exits, so it only ends after a disable request.
                    match command_rx.recv() {
                        Ok(Command::Disable(reply)) => {
                            let result = SystemBackend::apply(ES_CONTINUOUS);
                            let _ = reply.send(result);
                        }
                        Err(_) => {
                            let _ = SystemBackend::apply(ES_CONTINUOUS);
                        }
                    }
                })
                .map_err(|err| format!("could not start the keep-awake thread: {err}"))?;
            match ready_rx.recv().unwrap_or_else(|_| Err(FAILED.to_string())) {
                Ok(()) => {
                    self.worker = Some((command_tx, handle));
                    Ok(())
                }
                Err(error) => {
                    let _ = handle.join();
                    Err(error)
                }
            }
        }

        fn disable(&mut self) -> Result<(), String> {
            let Some((command_tx, handle)) = self.worker.take() else {
                return Ok(());
            };
            let (reply_tx, reply_rx) = mpsc::channel::<Result<(), String>>();
            let result = if command_tx.send(Command::Disable(reply_tx)).is_ok() {
                reply_rx.recv().unwrap_or_else(|_| Err(FAILED.to_string()))
            } else {
                Ok(())
            };
            let _ = handle.join();
            result
        }
    }
}

#[cfg(windows)]
#[link(name = "kernel32")]
unsafe extern "system" {
    fn SetThreadExecutionState(es_flags: u32) -> u32;
}

#[cfg(windows)]
const ES_CONTINUOUS: u32 = 0x8000_0000;
#[cfg(windows)]
const ES_SYSTEM_REQUIRED: u32 = 0x0000_0001;
#[cfg(windows)]
const ES_DISPLAY_REQUIRED: u32 = 0x0000_0002;

#[cfg(not(windows))]
mod platform {
    use super::AwakeBackend;

    /// The old host module's non-Windows stub: enabling is refused, disabling
    /// is a successful no-op.
    #[derive(Default)]
    pub struct SystemBackend {
        _private: (),
    }

    impl AwakeBackend for SystemBackend {
        fn enable(&mut self) -> Result<(), String> {
            Err("Keep Awake is Windows-only".to_string())
        }

        fn disable(&mut self) -> Result<(), String> {
            Ok(())
        }
    }
}

pub use platform::SystemBackend;

#[cfg(all(test, not(windows)))]
mod tests {
    use super::*;

    #[test]
    fn the_non_windows_backend_refuses_to_enable_and_accepts_disable() {
        let mut backend = SystemBackend::default();
        assert_eq!(
            backend.enable(),
            Err("Keep Awake is Windows-only".to_string())
        );
        assert_eq!(
            backend.enable(),
            Err("Keep Awake is Windows-only".to_string())
        );
        assert_eq!(backend.disable(), Ok(()));
        assert_eq!(backend.disable(), Ok(()));
    }
}
