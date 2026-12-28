//! The serialized native plugin worker and session.
//!
//! One [`NativeSession`] owns one Station worker thread for one plugin id.
//! Loading, `init`, `ui`, `invoke`, `tick` and `shutdown` all run on that
//! thread in the order the host sends them; the UI thread never calls into the
//! library. The worker stages a private cache copy, checks the exported ABI
//! version, validates every response before returning it, and unloads the
//! library only after calling the plugin's `shutdown` export. Any plugin,
//! protocol, schema or effect failure stops the worker and releases the
//! library; the host surfaces the error and creates a fresh session to retry.
//!
//! [`NativeSession::init`]: NativeSession::init
//! [`NativeSession::ui`]: NativeSession::ui
//! [`NativeSession::invoke`]: NativeSession::invoke
//! [`NativeSession::tick`]: NativeSession::tick
//! [`NativeSession::shutdown`]: NativeSession::shutdown

use crate::plugin::PluginError;
use crate::plugin::manifest::NATIVE_PLUGIN_ABI_VERSION;
use serde_json::Value;
use std::collections::BTreeMap;
use std::fmt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use tokio::sync::oneshot;

use super::abi::{CdylibLoader, NativeLibrary, NativeLibraryLoader};
use super::cache::{self, StagedLibrary};
use super::protocol::{self, NativeActionValue, NativeScreenUpdate};
use super::screen::NativeEffect;

/// Everything needed to load and run one installed native plugin.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NativeLaunch {
    /// The manifest's plugin id.
    pub plugin_id: String,
    /// The resolved library file inside the installed package.
    pub library: PathBuf,
    /// The installed package directory, passed to `init` as `package_dir`.
    pub package_dir: PathBuf,
    /// The plugin's private data directory, passed to `init` as `data_dir`.
    pub data_dir: PathBuf,
    /// Station's private plugin cache root, `~/.warp/station/plugin-cache`.
    pub cache_root: PathBuf,
}

impl NativeLaunch {
    /// Build launch information from the plugin id, installed library, package
    /// directory, data directory and private plugin cache root.
    pub fn new(
        plugin_id: impl Into<String>,
        library: impl Into<PathBuf>,
        package_dir: impl Into<PathBuf>,
        data_dir: impl Into<PathBuf>,
        cache_root: impl Into<PathBuf>,
    ) -> Self {
        Self {
            plugin_id: plugin_id.into(),
            library: library.into(),
            package_dir: package_dir.into(),
            data_dir: data_dir.into(),
            cache_root: cache_root.into(),
        }
    }
}

/// One serialized native plugin session. Clones share the one worker and
/// library instance; hold one session per plugin id.
#[derive(Clone)]
pub struct NativeSession {
    inner: Arc<SessionInner>,
}

impl fmt::Debug for NativeSession {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("NativeSession")
            .field("plugin_id", &self.inner.plugin_id)
            .finish_non_exhaustive()
    }
}

struct SessionInner {
    plugin_id: String,
    sender: Sender<Command>,
    worker: Mutex<Option<JoinHandle<()>>>,
    shared: Arc<SharedState>,
}

struct SharedState {
    retired: AtomicBool,
    terminal: AtomicBool,
    reason: Mutex<Option<String>>,
}

impl SharedState {
    fn new() -> Self {
        Self {
            retired: AtomicBool::new(false),
            terminal: AtomicBool::new(false),
            reason: Mutex::new(None),
        }
    }

    fn retire(&self) {
        self.retired.store(true, Ordering::SeqCst);
    }

    fn is_retired(&self) -> bool {
        self.retired.load(Ordering::SeqCst)
    }

    fn is_terminal(&self) -> bool {
        self.terminal.load(Ordering::SeqCst)
    }

    fn finish(&self, reason: impl Into<String>) {
        let mut slot = self
            .reason
            .lock()
            .expect("native session state lock poisoned");
        *slot = Some(reason.into());
        self.terminal.store(true, Ordering::SeqCst);
    }

    fn stopped_error(&self, plugin_id: &str) -> PluginError {
        let slot = self
            .reason
            .lock()
            .expect("native session state lock poisoned");
        match slot.as_deref() {
            Some(reason) => PluginError::new(format!(
                "plugin '{plugin_id}' native session has stopped: {reason}"
            )),
            None => PluginError::new(format!("plugin '{plugin_id}' native session has stopped")),
        }
    }
}

enum Command {
    Init(oneshot::Sender<Result<Vec<NativeEffect>, PluginError>>),
    Ui(oneshot::Sender<Result<NativeScreenUpdate, PluginError>>),
    Invoke {
        action: String,
        value: Value,
        inputs: BTreeMap<String, String>,
        now_ms: u64,
        reply: oneshot::Sender<Result<NativeScreenUpdate, PluginError>>,
    },
    Tick {
        now_ms: u64,
        reply: oneshot::Sender<Result<NativeScreenUpdate, PluginError>>,
    },
    Shutdown(oneshot::Sender<Result<Vec<NativeEffect>, PluginError>>),
    Close,
}

impl SessionInner {
    fn check_accepting(&self) -> Result<(), PluginError> {
        if self.shared.is_retired() {
            return Err(PluginError::new(format!(
                "plugin '{}' native session has been retired",
                self.plugin_id
            )));
        }
        if self.shared.is_terminal() {
            return Err(self.shared.stopped_error(&self.plugin_id));
        }
        Ok(())
    }

    async fn request<T>(
        &self,
        command: impl FnOnce(oneshot::Sender<Result<T, PluginError>>) -> Command,
    ) -> Result<T, PluginError> {
        self.check_accepting()?;
        let (sender, receiver) = oneshot::channel();
        if self.sender.send(command(sender)).is_err() {
            return Err(self.shared.stopped_error(&self.plugin_id));
        }
        match receiver.await {
            Ok(result) => result,
            Err(_) => Err(self.shared.stopped_error(&self.plugin_id)),
        }
    }

    fn join_worker(&self) -> Result<(), PluginError> {
        let handle = {
            let mut guard = self.worker.lock().map_err(|_| {
                PluginError::new(format!(
                    "plugin '{}' native worker state lock is poisoned",
                    self.plugin_id
                ))
            })?;
            guard.take()
        };
        match handle {
            Some(handle) => handle.join().map_err(|_| {
                PluginError::new(format!(
                    "plugin '{}' native worker panicked",
                    self.plugin_id
                ))
            }),
            None => Ok(()),
        }
    }
}

impl NativeSession {
    /// Spawn the serial worker for `launch`. The library is not loaded and the
    /// plugin is not called until [`init`](Self::init).
    ///
    /// # Errors
    ///
    /// Returns an error when the worker thread cannot be started.
    pub fn new(launch: NativeLaunch) -> Result<Self, PluginError> {
        Self::with_loader(launch, Arc::new(CdylibLoader))
    }

    pub(crate) fn with_loader(
        launch: NativeLaunch,
        loader: Arc<dyn NativeLibraryLoader>,
    ) -> Result<Self, PluginError> {
        let plugin_id = launch.plugin_id.clone();
        let shared = Arc::new(SharedState::new());
        let (sender, receiver) = mpsc::channel();
        let worker_shared = Arc::clone(&shared);
        let handle = std::thread::Builder::new()
            .name(format!("station-native-{plugin_id}"))
            .spawn(move || worker_main(launch, loader, receiver, worker_shared))
            .map_err(|err| {
                PluginError::new(format!(
                    "plugin '{plugin_id}' native worker could not start: {err}"
                ))
            })?;
        Ok(Self {
            inner: Arc::new(SessionInner {
                plugin_id,
                sender,
                worker: Mutex::new(Some(handle)),
                shared,
            }),
        })
    }

    /// The plugin id this session belongs to.
    pub fn plugin_id(&self) -> &str {
        &self.inner.plugin_id
    }

    /// Whether the session has been retired: no new request is accepted.
    pub fn is_retired(&self) -> bool {
        self.inner.shared.is_retired()
    }

    /// Whether the worker has stopped after `shutdown`, a plugin failure or
    /// `close`.
    pub fn is_stopped(&self) -> bool {
        self.inner.shared.is_terminal()
    }

    /// Load the private cache copy, check the exported ABI version, call the
    /// plugin's `init` and keep the returned effects. Call once before `ui`,
    /// `invoke` and `tick`.
    ///
    /// # Errors
    ///
    /// Returns a clear error when the library is missing, cannot be loaded,
    /// exports an unsupported ABI version, or `init` fails or returns an
    /// invalid response. The session then stops.
    pub async fn init(&self) -> Result<Vec<NativeEffect>, PluginError> {
        self.inner.request(Command::Init).await
    }

    /// Ask for the current native screen and its effects.
    ///
    /// # Errors
    ///
    /// Returns an error when the session is not initialized or retired, or when
    /// the plugin fails or returns an invalid response. Any failure stops the
    /// session.
    pub async fn ui(&self) -> Result<NativeScreenUpdate, PluginError> {
        self.inner.request(Command::Ui).await
    }

    /// Send one action, field value or switch value to the plugin and return
    /// the updated screen and effects. `now_ms` is the host's current Unix
    /// epoch milliseconds.
    ///
    /// # Errors
    ///
    /// Returns an error for an empty action id, a non-finite numeric value, a
    /// retired or uninitialized session, or a failed plugin response.
    pub async fn invoke(
        &self,
        action: &str,
        value: NativeActionValue,
        now_ms: u64,
    ) -> Result<NativeScreenUpdate, PluginError> {
        self.invoke_with_inputs(action, value, BTreeMap::new(), now_ms)
            .await
    }

    /// Send one action with the current text of the screen's `inputs` fields.
    ///
    /// `inputs` is carried only for plugins whose screen declares `inputs`
    /// blocks; an empty map sends no `inputs` parameter at all, so plugins
    /// written against the original protocol parse the same invoke envelope
    /// they always did.
    ///
    /// # Errors
    ///
    /// Returns an error for an empty action id, an empty input id, a non-finite
    /// numeric value, a retired or uninitialized session, or a failed plugin
    /// response.
    pub async fn invoke_with_inputs(
        &self,
        action: &str,
        value: NativeActionValue,
        inputs: BTreeMap<String, String>,
        now_ms: u64,
    ) -> Result<NativeScreenUpdate, PluginError> {
        if action.trim().is_empty() {
            return Err(PluginError::new(
                "native plugin action id must not be empty",
            ));
        }
        if inputs.keys().any(|id| id.trim().is_empty()) {
            return Err(PluginError::new("native plugin input id must not be empty"));
        }
        let value = value.to_json()?;
        let action = action.to_string();
        self.inner
            .request(|reply| Command::Invoke {
                action,
                value,
                inputs,
                now_ms,
                reply,
            })
            .await
    }

    /// Advance the plugin's timer/state to `now_ms` and return the updated
    /// screen and effects.
    ///
    /// # Errors
    ///
    /// Returns an error when the session is not initialized or retired, or when
    /// the plugin fails or returns an invalid response.
    pub async fn tick(&self, now_ms: u64) -> Result<NativeScreenUpdate, PluginError> {
        self.inner
            .request(|reply| Command::Tick { now_ms, reply })
            .await
    }

    /// Call the plugin's `shutdown`, unload the library and join the worker.
    /// Idempotent: a stopped session returns an empty effect list.
    ///
    /// # Errors
    ///
    /// Returns the plugin's error when `shutdown` failed or answered with an
    /// invalid envelope. The library is unloaded either way.
    pub async fn shutdown(&self) -> Result<Vec<NativeEffect>, PluginError> {
        if self.inner.shared.is_terminal() {
            self.inner.join_worker()?;
            return Ok(Vec::new());
        }
        let (sender, receiver) = oneshot::channel();
        if self.inner.sender.send(Command::Shutdown(sender)).is_err() {
            let joined = self.inner.join_worker();
            return match joined {
                Ok(()) if self.inner.shared.is_terminal() => Ok(Vec::new()),
                Ok(()) => Err(self.inner.shared.stopped_error(&self.inner.plugin_id)),
                Err(err) => Err(err),
            };
        }
        let result = match receiver.await {
            Ok(result) => result,
            Err(_) => {
                let joined = self.inner.join_worker();
                return match joined {
                    Ok(()) if self.inner.shared.is_terminal() => Ok(Vec::new()),
                    Ok(()) => Err(self.inner.shared.stopped_error(&self.inner.plugin_id)),
                    Err(err) => Err(err),
                };
            }
        };
        let joined = self.inner.join_worker();
        match (result, joined) {
            (Ok(effects), Ok(())) => Ok(effects),
            (Ok(_), Err(err)) => Err(err),
            (Err(err), _) => Err(err),
        }
    }

    /// Retire the session synchronously without waiting for the worker: no
    /// clone may start a new request afterwards. The worker still shuts the
    /// plugin down and unloads its library.
    pub fn close(&self) {
        self.inner.shared.retire();
        if self.inner.sender.send(Command::Close).is_err() {
            tracing::debug!(
                "plugin '{}' native worker was already stopped",
                self.inner.plugin_id
            );
        }
    }

    /// Retire the session and shut it down, awaiting the worker join. The
    /// shutdown effects are discarded; call [`shutdown`](Self::shutdown) when
    /// they matter.
    ///
    /// # Errors
    ///
    /// Returns a shutdown or worker-join error.
    pub async fn retire(&self) -> Result<(), PluginError> {
        self.inner.shared.retire();
        self.shutdown().await.map(|_| ())
    }
}

impl Drop for SessionInner {
    fn drop(&mut self) {
        self.shared.retire();
        if self.sender.send(Command::Close).is_err() {
            tracing::debug!(
                "plugin '{}' native worker was already stopped",
                self.plugin_id
            );
        }
        let handle = match self.worker.get_mut() {
            Ok(slot) => slot.take(),
            Err(poisoned) => poisoned.into_inner().take(),
        };
        if let Some(handle) = handle
            && handle.join().is_err()
        {
            tracing::warn!(
                "plugin '{}' native worker panicked while stopping",
                self.plugin_id
            );
        }
    }
}

/// One worker's loaded library plus its private staged copy. `library` is
/// declared first so it is unloaded before the cache copy is removed.
struct LoadedPlugin {
    library: Box<dyn NativeLibrary>,
    _staged: StagedLibrary,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Lifecycle {
    Created,
    Initialized,
    ShutDown,
}

enum RequestError {
    Host(PluginError),
    Plugin(PluginError),
}

struct Worker {
    launch: NativeLaunch,
    loader: Arc<dyn NativeLibraryLoader>,
    shared: Arc<SharedState>,
    loaded: Option<LoadedPlugin>,
    lifecycle: Lifecycle,
    init_called: bool,
    shutdown_done: bool,
}

impl Worker {
    fn new(
        launch: NativeLaunch,
        loader: Arc<dyn NativeLibraryLoader>,
        shared: Arc<SharedState>,
    ) -> Self {
        Self {
            launch,
            loader,
            shared,
            loaded: None,
            lifecycle: Lifecycle::Created,
            init_called: false,
            shutdown_done: false,
        }
    }

    fn check_not_retired(&self) -> Result<(), PluginError> {
        if self.shared.is_retired() {
            return Err(PluginError::new(format!(
                "plugin '{}' native session has been retired",
                self.launch.plugin_id
            )));
        }
        Ok(())
    }

    fn call_plugin(&self, method: &str, request: &[u8]) -> Result<Vec<u8>, PluginError> {
        let plugin_id = &self.launch.plugin_id;
        let loaded = self.loaded.as_ref().ok_or_else(|| {
            PluginError::new(format!("plugin '{plugin_id}' native library is not loaded"))
        })?;
        loaded.library.call(request).map_err(|err| {
            PluginError::new(format!(
                "plugin '{plugin_id}' native {method} call failed: {err}"
            ))
        })
    }

    fn init(&mut self) -> Result<Vec<NativeEffect>, PluginError> {
        let plugin_id = self.launch.plugin_id.clone();
        let data_dir = self.launch.data_dir.clone();
        std::fs::create_dir_all(&data_dir).map_err(|err| {
            PluginError::new(format!(
                "plugin '{plugin_id}' data directory {} could not be created: {err}",
                data_dir.display()
            ))
        })?;
        let package_dir = self.launch.package_dir.to_str().ok_or_else(|| {
            PluginError::new(format!(
                "plugin '{plugin_id}' package directory {} is not valid UTF-8",
                self.launch.package_dir.display()
            ))
        })?;
        let data_dir_text = data_dir.to_str().ok_or_else(|| {
            PluginError::new(format!(
                "plugin '{plugin_id}' data directory {} is not valid UTF-8",
                data_dir.display()
            ))
        })?;

        let installed =
            cache::validate_installed_library(&self.launch.package_dir, &self.launch.library)
                .map_err(|err| PluginError::new(format!("plugin '{plugin_id}': {err}")))?;
        let staged = cache::stage_private_library(&self.launch.cache_root, &plugin_id, &installed)
            .map_err(|err| PluginError::new(format!("plugin '{plugin_id}': {err}")))?;
        let library = self.loader.load(staged.path()).map_err(|err| {
            PluginError::new(format!(
                "plugin '{plugin_id}' could not load native library: {err}"
            ))
        })?;
        let version = library.abi_version();
        if version != NATIVE_PLUGIN_ABI_VERSION {
            return Err(PluginError::new(format!(
                "plugin '{plugin_id}' native ABI version {version} is not supported (expected {NATIVE_PLUGIN_ABI_VERSION})"
            )));
        }
        self.loaded = Some(LoadedPlugin {
            library,
            _staged: staged,
        });

        let request = protocol::init_request(&plugin_id, package_dir, data_dir_text)?;
        self.init_called = true;
        let response = self.call_plugin("init", &request)?;
        let parsed = protocol::parse_response(&plugin_id, "init", &response)?;
        self.lifecycle = Lifecycle::Initialized;
        Ok(parsed.effects)
    }

    fn screen_request(
        &self,
        method: &str,
        request: Result<Vec<u8>, PluginError>,
    ) -> Result<NativeScreenUpdate, RequestError> {
        if self.lifecycle != Lifecycle::Initialized || self.loaded.is_none() {
            return Err(RequestError::Host(PluginError::new(format!(
                "plugin '{}' native plugin has not been initialized",
                self.launch.plugin_id
            ))));
        }
        let request = request.map_err(RequestError::Host)?;
        let response = self
            .call_plugin(method, &request)
            .map_err(RequestError::Plugin)?;
        let parsed = protocol::parse_response(&self.launch.plugin_id, method, &response)
            .map_err(RequestError::Plugin)?;
        protocol::screen_update(&self.launch.plugin_id, method, parsed)
            .map_err(RequestError::Plugin)
    }

    fn shutdown(&mut self) -> Result<Vec<NativeEffect>, PluginError> {
        let result = if self.loaded.is_some() && self.init_called && !self.shutdown_done {
            self.shutdown_done = true;
            let plugin_id = self.launch.plugin_id.clone();
            match protocol::shutdown_request() {
                Ok(request) => match self.call_plugin("shutdown", &request) {
                    Ok(response) => protocol::parse_response(&plugin_id, "shutdown", &response)
                        .map(|parsed| parsed.effects),
                    Err(err) => Err(err),
                },
                Err(err) => Err(err),
            }
        } else {
            Ok(Vec::new())
        };
        self.loaded = None;
        self.init_called = false;
        self.shutdown_done = true;
        self.lifecycle = Lifecycle::ShutDown;
        result
    }

    /// Best-effort shutdown before unloading after a failure or a close. A
    /// failed shutdown response is logged, not returned.
    fn cleanup_best_effort(&mut self) {
        if self.loaded.is_some() && self.init_called && !self.shutdown_done {
            self.shutdown_done = true;
            let plugin_id = self.launch.plugin_id.clone();
            match protocol::shutdown_request() {
                Ok(request) => match self.call_plugin("shutdown", &request) {
                    Ok(response) => {
                        if let Err(err) =
                            protocol::parse_response(&plugin_id, "shutdown", &response)
                        {
                            tracing::warn!(
                                "plugin '{plugin_id}' native shutdown cleanup returned an invalid response: {err}"
                            );
                        }
                    }
                    Err(err) => {
                        tracing::warn!(
                            "plugin '{plugin_id}' native shutdown cleanup failed: {err}"
                        );
                    }
                },
                Err(err) => {
                    tracing::warn!(
                        "plugin '{plugin_id}' native shutdown cleanup could not be encoded: {err}"
                    );
                }
            }
        }
        self.loaded = None;
        self.init_called = false;
        self.shutdown_done = true;
        self.lifecycle = Lifecycle::ShutDown;
    }

    fn fail(&mut self, error: PluginError) -> PluginError {
        self.cleanup_best_effort();
        error
    }
}

fn worker_main(
    launch: NativeLaunch,
    loader: Arc<dyn NativeLibraryLoader>,
    receiver: Receiver<Command>,
    shared: Arc<SharedState>,
) {
    let mut worker = Worker::new(launch, loader, Arc::clone(&shared));
    while let Ok(command) = receiver.recv() {
        match command {
            Command::Init(reply) => {
                if let Err(error) = worker.check_not_retired() {
                    let _ = reply.send(Err(error));
                    continue;
                }
                if worker.lifecycle != Lifecycle::Created
                    || worker.init_called
                    || worker.loaded.is_some()
                {
                    let _ = reply.send(Err(PluginError::new(format!(
                        "plugin '{}' init must only be called once",
                        worker.launch.plugin_id
                    ))));
                    continue;
                }
                match worker.init() {
                    Ok(effects) => {
                        let _ = reply.send(Ok(effects));
                    }
                    Err(error) => {
                        let reason = format!("initialization failed: {}", error.message());
                        worker.fail(error.clone());
                        worker.shared.finish(reason);
                        let _ = reply.send(Err(error));
                        break;
                    }
                }
            }
            Command::Ui(reply) => {
                if let Err(error) = worker.check_not_retired() {
                    let _ = reply.send(Err(error));
                    continue;
                }
                let request = protocol::ui_request();
                if !handle_screen(&mut worker, "ui", request, reply) {
                    break;
                }
            }
            Command::Invoke {
                action,
                value,
                inputs,
                now_ms,
                reply,
            } => {
                if let Err(error) = worker.check_not_retired() {
                    let _ = reply.send(Err(error));
                    continue;
                }
                let request =
                    protocol::invoke_request_with_inputs(&action, &value, &inputs, now_ms);
                if !handle_screen(&mut worker, "invoke", request, reply) {
                    break;
                }
            }
            Command::Tick { now_ms, reply } => {
                if let Err(error) = worker.check_not_retired() {
                    let _ = reply.send(Err(error));
                    continue;
                }
                let request = protocol::tick_request(now_ms);
                if !handle_screen(&mut worker, "tick", request, reply) {
                    break;
                }
            }
            Command::Shutdown(reply) => {
                let result = worker.shutdown();
                let reason = if result.is_ok() {
                    format!(
                        "native session for plugin '{}' was shut down",
                        worker.launch.plugin_id
                    )
                } else {
                    format!(
                        "native session for plugin '{}' stopped while shutting down",
                        worker.launch.plugin_id
                    )
                };
                worker.shared.finish(reason);
                let _ = reply.send(result);
                break;
            }
            Command::Close => {
                worker.cleanup_best_effort();
                worker.shared.finish(format!(
                    "native session for plugin '{}' was closed",
                    worker.launch.plugin_id
                ));
                break;
            }
        }
    }
    worker.cleanup_best_effort();
}

fn handle_screen(
    worker: &mut Worker,
    method: &str,
    request: Result<Vec<u8>, PluginError>,
    reply: oneshot::Sender<Result<NativeScreenUpdate, PluginError>>,
) -> bool {
    match worker.screen_request(method, request) {
        Ok(update) => {
            let _ = reply.send(Ok(update));
            true
        }
        Err(RequestError::Host(error)) => {
            let _ = reply.send(Err(error));
            true
        }
        Err(RequestError::Plugin(error)) => {
            let reason = format!("{method} failed: {}", error.message());
            let error = worker.fail(error);
            worker.shared.finish(reason);
            let _ = reply.send(Err(error));
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plugin::native::screen::{NATIVE_MAX_RESPONSE_BYTES, NativeBlock, NativeEffect};
    use serde_json::json;
    use std::collections::VecDeque;
    use std::path::Path;
    use std::sync::Mutex;
    use std::thread::ThreadId;

    #[derive(Clone, Debug)]
    struct FakeCall {
        thread: ThreadId,
        request: Value,
    }

    enum FakeReply {
        Json(String),
        Bytes(Vec<u8>),
    }

    impl From<&str> for FakeReply {
        fn from(text: &str) -> Self {
            Self::Json(text.to_string())
        }
    }

    impl From<String> for FakeReply {
        fn from(text: String) -> Self {
            Self::Json(text)
        }
    }

    impl From<Vec<u8>> for FakeReply {
        fn from(bytes: Vec<u8>) -> Self {
            Self::Bytes(bytes)
        }
    }

    struct FakeState {
        calls: Vec<FakeCall>,
        events: Vec<String>,
        loaded_paths: Vec<PathBuf>,
        replies: VecDeque<FakeReply>,
        abi_version: u32,
        fail_load: Option<String>,
    }

    impl Default for FakeState {
        fn default() -> Self {
            Self {
                calls: Vec::new(),
                events: Vec::new(),
                loaded_paths: Vec::new(),
                replies: VecDeque::new(),
                abi_version: 1,
                fail_load: None,
            }
        }
    }

    struct FakeLoader {
        state: Arc<Mutex<FakeState>>,
    }

    impl NativeLibraryLoader for FakeLoader {
        fn load(&self, path: &Path) -> Result<Box<dyn NativeLibrary>, PluginError> {
            let mut state = self.state.lock().expect("fake state lock");
            if let Some(message) = state.fail_load.take() {
                return Err(PluginError::new(message));
            }
            state.loaded_paths.push(path.to_path_buf());
            state.events.push(format!("load:{}", path.display()));
            let abi_version = state.abi_version;
            Ok(Box::new(FakeLibrary {
                state: Arc::clone(&self.state),
                abi_version,
            }))
        }
    }

    struct FakeLibrary {
        state: Arc<Mutex<FakeState>>,
        abi_version: u32,
    }

    impl NativeLibrary for FakeLibrary {
        fn abi_version(&self) -> u32 {
            self.abi_version
        }

        fn call(&self, request: &[u8]) -> Result<Vec<u8>, PluginError> {
            let value: Value = serde_json::from_slice(request).expect("fixture request JSON");
            let method = value["method"]
                .as_str()
                .expect("request method")
                .to_string();
            let mut state = self.state.lock().expect("fake state lock");
            state.calls.push(FakeCall {
                thread: std::thread::current().id(),
                request: value,
            });
            state.events.push(format!("call:{method}"));
            let reply = state.replies.pop_front();
            drop(state);
            match reply {
                Some(FakeReply::Json(text)) => Ok(text.into_bytes()),
                Some(FakeReply::Bytes(bytes)) => Ok(bytes),
                None => Ok(default_reply(&method).into_bytes()),
            }
        }
    }

    impl Drop for FakeLibrary {
        fn drop(&mut self) {
            if let Ok(mut state) = self.state.lock() {
                state.events.push("unload".into());
            }
        }
    }

    fn default_reply(method: &str) -> String {
        match method {
            "ui" | "invoke" | "tick" => {
                r#"{"ok":true,"result":{"blocks":[]},"effects":[]}"#.to_string()
            }
            _ => r#"{"ok":true,"result":null,"effects":[]}"#.to_string(),
        }
    }

    struct Harness {
        dir: tempfile::TempDir,
        package_dir: PathBuf,
        library: PathBuf,
        data_dir: PathBuf,
        cache_root: PathBuf,
        state: Arc<Mutex<FakeState>>,
        launch: NativeLaunch,
    }

    impl Harness {
        fn new() -> Self {
            let dir = tempfile::tempdir().expect("temp dir");
            let package_dir = dir.path().join("plugins").join("pomodoro");
            let library = package_dir.join("lib").join("libpomodoro.so");
            std::fs::create_dir_all(library.parent().expect("library parent"))
                .expect("create library directory");
            std::fs::write(&library, b"native library bytes").expect("write installed library");
            let data_dir = dir.path().join("plugin-data").join("pomodoro");
            let cache_root = dir.path().join("plugin-cache");
            let state = Arc::new(Mutex::new(FakeState::default()));
            let launch =
                NativeLaunch::new("pomodoro", &library, &package_dir, &data_dir, &cache_root);
            Self {
                dir,
                package_dir,
                library,
                data_dir,
                cache_root,
                state,
                launch,
            }
        }

        fn session(&self) -> NativeSession {
            self.session_for(self.launch.clone())
        }

        fn session_for(&self, launch: NativeLaunch) -> NativeSession {
            let loader: Arc<dyn NativeLibraryLoader> = Arc::new(FakeLoader {
                state: Arc::clone(&self.state),
            });
            NativeSession::with_loader(launch, loader).expect("spawn native session")
        }

        fn queue(&self, reply: impl Into<FakeReply>) {
            self.state
                .lock()
                .expect("fake state lock")
                .replies
                .push_back(reply.into());
        }

        fn calls(&self) -> Vec<FakeCall> {
            self.state.lock().expect("fake state lock").calls.clone()
        }

        fn requests(&self) -> Vec<Value> {
            self.calls().into_iter().map(|call| call.request).collect()
        }

        fn events(&self) -> Vec<String> {
            self.state.lock().expect("fake state lock").events.clone()
        }

        fn loaded_paths(&self) -> Vec<PathBuf> {
            self.state
                .lock()
                .expect("fake state lock")
                .loaded_paths
                .clone()
        }
    }

    #[tokio::test]
    async fn a_native_session_runs_the_serialized_lifecycle_and_validates_screens() {
        let harness = Harness::new();
        harness.queue(
            r#"{"ok":true,"result":null,"effects":[{"type":"notify","summary":"Ready","body":"Started","severity":"success"}]}"#,
        );
        harness.queue(
            r#"{"ok":true,"result":{"blocks":[{"type":"display","label":"Focus","value":"25:00"}]},"effects":[]}"#,
        );
        harness.queue(
            r#"{"ok":true,"result":{"blocks":[{"type":"status","label":"Paused"}]},"effects":[{"type":"alert"}]}"#,
        );
        harness.queue(
            r#"{"ok":true,"result":{"blocks":[{"type":"status","label":"Ticking"}]},"effects":[]}"#,
        );
        harness.queue(
            r#"{"ok":true,"result":{"blocks":[{"type":"switches","items":[{"id":"sound_enabled","label":"Alert sound","value":false}]}]},"effects":[]}"#,
        );
        harness.queue(r#"{"ok":true,"result":null,"effects":[{"type":"alert"}]}"#);
        let session = harness.session();
        let caller_thread = std::thread::current().id();

        let init_effects = session.init().await.expect("init");
        assert_eq!(
            init_effects,
            vec![NativeEffect::Notify {
                summary: "Ready".into(),
                body: "Started".into(),
                severity: crate::plugin::native::screen::NativeSeverity::Success,
            }]
        );
        let loaded = harness.loaded_paths();
        assert_eq!(loaded.len(), 1);
        assert!(
            loaded[0].starts_with(harness.cache_root.join("pomodoro")),
            "{:?}",
            loaded[0]
        );
        assert_ne!(loaded[0], harness.library);
        assert!(loaded[0].is_file());
        assert!(
            harness.data_dir.is_dir(),
            "init creates the plugin data dir"
        );
        std::fs::remove_file(&harness.library).expect("remove installed library while loaded");

        let update = session.ui().await.expect("ui");
        assert_eq!(
            update.screen.blocks,
            vec![NativeBlock::Display {
                value: "25:00".into(),
                label: Some("Focus".into()),
            }]
        );
        assert!(update.effects.is_empty());

        let update = session
            .invoke("primary", NativeActionValue::Null, 1_790_000_000_000)
            .await
            .expect("invoke");
        assert_eq!(update.effects, vec![NativeEffect::Alert {}]);

        let update = session.tick(1_790_000_000_001).await.expect("tick");
        assert_eq!(
            update.screen.blocks,
            vec![NativeBlock::Status {
                label: "Ticking".into(),
                tone: crate::plugin::PluginTone::Neutral,
            }]
        );

        let update = session
            .invoke("sound_enabled", NativeActionValue::Bool(false), 5)
            .await
            .expect("switch");
        assert!(matches!(
            update.screen.blocks[0],
            NativeBlock::Switches { .. }
        ));

        let shutdown_effects = session.shutdown().await.expect("shutdown");
        assert_eq!(shutdown_effects, vec![NativeEffect::Alert {}]);

        let calls = harness.calls();
        assert_eq!(calls.len(), 6);
        let worker_thread = calls[0].thread;
        assert!(calls.iter().all(|call| call.thread == worker_thread));
        assert_ne!(
            worker_thread, caller_thread,
            "every FFI call runs on the worker thread, never on the caller's thread"
        );
        let requests: Vec<Value> = calls.iter().map(|call| call.request.clone()).collect();
        assert_eq!(
            requests[0],
            json!({
                "method": "init",
                "params": {
                    "plugin_id": "pomodoro",
                    "package_dir": harness.package_dir.to_string_lossy(),
                    "data_dir": harness.data_dir.to_string_lossy(),
                }
            })
        );
        assert_eq!(requests[1], json!({"method": "ui", "params": {}}));
        assert_eq!(
            requests[2],
            json!({
                "method": "invoke",
                "params": {"action": "primary", "value": null, "now_ms": 1_790_000_000_000_u64}
            })
        );
        assert_eq!(
            requests[3],
            json!({"method": "tick", "params": {"now_ms": 1_790_000_000_001_u64}})
        );
        assert_eq!(
            requests[4],
            json!({
                "method": "invoke",
                "params": {"action": "sound_enabled", "value": false, "now_ms": 5}
            })
        );
        assert_eq!(requests[5], json!({"method": "shutdown", "params": {}}));

        let events = harness.events();
        let shutdown_at = events
            .iter()
            .position(|event| event == "call:shutdown")
            .expect("shutdown was called");
        let unload_at = events
            .iter()
            .position(|event| event == "unload")
            .expect("library was unloaded");
        assert!(shutdown_at < unload_at, "{events:?}");
        assert!(
            !loaded[0].exists(),
            "the cache copy was removed with the library"
        );
        assert!(!harness.cache_root.join("pomodoro").exists());
    }

    #[tokio::test]
    async fn an_unsupported_exported_abi_version_blocks_initialization_before_init() {
        let harness = Harness::new();
        harness.state.lock().expect("fake state lock").abi_version = 2;
        let session = harness.session();

        let err = session.init().await.expect_err("ABI mismatch");
        assert!(err.message().contains("ABI version 2"), "{err}");
        assert!(err.message().contains("expected 1"), "{err}");
        assert!(harness.calls().is_empty(), "init must not be called");
        assert_eq!(harness.loaded_paths().len(), 1, "the export was checked");
        assert!(session.is_stopped());
        let events = harness.events();
        assert!(events.iter().any(|event| event == "unload"), "{events:?}");
        assert!(!harness.cache_root.join("pomodoro").exists());
        session
            .shutdown()
            .await
            .expect("shutdown after ABI mismatch");
        assert!(
            harness
                .events()
                .iter()
                .all(|event| event != "call:shutdown"),
            "no plugin call happens before the ABI is accepted"
        );
    }

    #[tokio::test]
    async fn a_library_load_failure_is_reported_and_leaves_no_cache_copy() {
        let harness = Harness::new();
        harness.state.lock().expect("fake state lock").fail_load = Some("bad image".into());
        let session = harness.session();

        let err = session.init().await.expect_err("load failure");
        assert!(err.message().contains("pomodoro"), "{err}");
        assert!(
            err.message().contains("could not load native library"),
            "{err}"
        );
        assert!(err.message().contains("bad image"), "{err}");
        assert!(harness.calls().is_empty());
        assert!(!harness.cache_root.join("pomodoro").exists());
        assert!(session.is_stopped());
        session
            .shutdown()
            .await
            .expect("shutdown after load failure");
    }

    #[tokio::test]
    async fn a_missing_or_outside_installed_library_blocks_initialization() {
        let harness = Harness::new();
        std::fs::remove_file(&harness.library).expect("remove installed library");
        let session = harness.session();
        let err = session.init().await.expect_err("missing library");
        assert!(err.message().contains("pomodoro"), "{err}");
        assert!(err.message().contains("missing"), "{err}");
        assert!(harness.loaded_paths().is_empty());
        assert!(!harness.cache_root.join("pomodoro").exists());
        session
            .shutdown()
            .await
            .expect("shutdown after missing library");

        let harness = Harness::new();
        let outside = harness.dir.path().join("outside.so");
        std::fs::write(&outside, b"outside").expect("write outside library");
        let mut launch = harness.launch.clone();
        launch.library = outside;
        let session = harness.session_for(launch);
        let err = session.init().await.expect_err("library outside package");
        assert!(err.message().contains("outside the package"), "{err}");
        assert!(harness.loaded_paths().is_empty());
        session
            .shutdown()
            .await
            .expect("shutdown after outside library");
    }

    #[tokio::test]
    async fn runtime_response_failures_stop_the_worker_and_apply_nothing() {
        let cases: Vec<(&str, FakeReply)> = vec![
            ("invalid JSON", "{not json".into()),
            ("not valid UTF-8", vec![0xff, 0xfe].into()),
            ("reported an error", r#"{"ok":false,"error":"boom"}"#.into()),
            (
                "invalid JSON",
                r#"{"ok":true,"result":{"blocks":[]},"effects":[{"type":"sound"}]}"#.into(),
            ),
            (
                "invalid screen",
                r#"{"ok":true,"result":{"blocks":[{"type":"chart"}]},"effects":[{"type":"alert"}]}"#.into(),
            ),
            (
                "byte limit",
                vec![b' '; NATIVE_MAX_RESPONSE_BYTES + 1].into(),
            ),
        ];
        for (needle, reply) in cases {
            let harness = Harness::new();
            let session = harness.session();
            session.init().await.expect("init");
            harness.queue(reply);
            let err = session.ui().await.expect_err("invalid response");
            assert!(
                err.message().contains(needle),
                "expected {needle:?} in {err}"
            );
            assert!(session.is_stopped());
            let calls_before = harness.calls().len();
            let err = session.ui().await.expect_err("stopped session rejects ui");
            assert!(err.message().contains("stopped"), "{err}");
            assert_eq!(
                harness.calls().len(),
                calls_before,
                "no further call reaches the failed plugin"
            );
            let events = harness.events();
            let shutdown_at = events
                .iter()
                .position(|event| event == "call:shutdown")
                .unwrap_or_else(|| panic!("shutdown cleanup missing: {events:?}"));
            let unload_at = events
                .iter()
                .position(|event| event == "unload")
                .unwrap_or_else(|| panic!("unload missing: {events:?}"));
            assert!(shutdown_at < unload_at, "{events:?}");
            assert!(!harness.cache_root.join("pomodoro").exists());
            session.shutdown().await.expect("shutdown after failure");
        }
    }

    #[tokio::test]
    async fn a_failed_init_response_stops_the_session_and_unloads() {
        let harness = Harness::new();
        harness.queue(r#"{"ok":false,"error":"init failed"}"#);
        let session = harness.session();

        let err = session.init().await.expect_err("init error");
        assert!(err.message().contains("init failed"), "{err}");
        assert!(session.is_stopped());
        let events = harness.events();
        assert_eq!(
            events.iter().filter(|event| *event == "call:init").count(),
            1,
            "{events:?}"
        );
        assert_eq!(
            events
                .iter()
                .filter(|event| *event == "call:shutdown")
                .count(),
            1,
            "{events:?}"
        );
        assert!(events.iter().any(|event| event == "unload"), "{events:?}");
        assert!(!harness.cache_root.join("pomodoro").exists());
        session
            .shutdown()
            .await
            .expect("shutdown after init failure");
    }

    #[tokio::test]
    async fn lifecycle_misuse_is_rejected_without_stopping_the_worker() {
        let harness = Harness::new();
        let session = harness.session();

        let err = session.ui().await.expect_err("ui before init");
        assert!(err.message().contains("not been initialized"), "{err}");
        assert!(harness.calls().is_empty());

        session.init().await.expect("init");
        let err = session.init().await.expect_err("second init");
        assert!(err.message().contains("only be called once"), "{err}");
        session.ui().await.expect("ui after a rejected second init");

        let err = session
            .invoke("  ", NativeActionValue::Null, 1)
            .await
            .expect_err("empty action");
        assert!(err.message().contains("action id"), "{err}");
        let err = session
            .invoke("primary", NativeActionValue::Number(f64::NAN), 1)
            .await
            .expect_err("non-finite number");
        assert!(err.message().contains("finite"), "{err}");
        session
            .ui()
            .await
            .expect("still usable after host validation errors");

        let requests = harness.requests();
        let methods: Vec<&str> = requests
            .iter()
            .map(|request| request["method"].as_str().expect("method"))
            .collect();
        assert_eq!(methods, ["init", "ui", "ui"]);

        session.shutdown().await.expect("shutdown");
        let err = session.ui().await.expect_err("ui after shutdown");
        assert!(err.message().contains("stopped"), "{err}");
        let calls = harness.calls().len();
        session.shutdown().await.expect("idempotent shutdown");
        assert_eq!(harness.calls().len(), calls);
    }

    #[tokio::test]
    async fn closing_a_session_retires_clones_and_unloads_once() {
        let harness = Harness::new();
        let session = harness.session();
        let clone = session.clone();
        session.init().await.expect("init");

        session.close();
        assert!(session.is_retired());
        assert!(clone.is_retired());
        let err = clone.ui().await.expect_err("retired clone rejects ui");
        assert!(err.message().contains("retired"), "{err}");

        let effects = session.shutdown().await.expect("shutdown after close");
        assert!(effects.is_empty());
        let events = harness.events();
        assert_eq!(
            events
                .iter()
                .filter(|event| *event == "call:shutdown")
                .count(),
            1,
            "{events:?}"
        );
        assert_eq!(
            events.iter().filter(|event| *event == "unload").count(),
            1,
            "{events:?}"
        );
        assert!(!harness.cache_root.join("pomodoro").exists());
        let calls = harness.calls().len();
        session
            .shutdown()
            .await
            .expect("second shutdown is a no-op");
        assert_eq!(harness.calls().len(), calls);
    }

    #[tokio::test]
    async fn dropping_the_last_session_shuts_down_and_unloads() {
        let harness = Harness::new();
        let session = harness.session();
        session.init().await.expect("init");

        drop(session);

        let events = harness.events();
        assert_eq!(
            events
                .iter()
                .filter(|event| *event == "call:shutdown")
                .count(),
            1,
            "{events:?}"
        );
        assert!(events.iter().any(|event| event == "unload"), "{events:?}");
        assert!(!harness.cache_root.join("pomodoro").exists());
    }
}
