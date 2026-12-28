//! Keep Awake native plugin for Warp Station.
//!
//! The library preserves the old Tools page: one toggle that holds the Windows
//! system and display awake through `SetThreadExecutionState`, persisted as a
//! single `enabled` flag in the data directory the host passes to `init`.
//! Station loads this library into its own process, drives it through the C
//! ABI v1 exports below on one worker thread and renders the declarative
//! screen itself.
//!
//! Data lives only in `<data_dir>/settings.json`. The plugin never reads or
//! writes a user home folder on its own and starts off when that file is
//! absent, corrupt or of an unknown schema.

mod awake;
mod ffi;
mod screen;
mod settings;
#[cfg(test)]
mod test_support;

use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

use serde_json::Value;

use crate::awake::{AwakeBackend, SystemBackend};
use crate::ffi::{InitParams, InvokeParams, RequestEnvelope, TickParams, WarpPluginBuffer};
use crate::screen::{Effect, Screen};
use crate::settings::Settings;

/// The native plugin ABI version this library implements.
pub const ABI_VERSION: u32 = 1;

/// The host's lifecycle for this one loaded instance: `init` once, then
/// `ui`/`invoke`/`tick`, then `shutdown` last.
enum Lifecycle {
    Uninitialized,
    Active(Plugin<SystemBackend>),
    ShutDown,
}

static SESSION: Mutex<Lifecycle> = Mutex::new(Lifecycle::Uninitialized);

const NOT_INITIALIZED: &str = "plugin is not initialized";
const SHUT_DOWN: &str = "plugin has been shut down";

fn session_lock() -> MutexGuard<'static, Lifecycle> {
    SESSION
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Returns the ABI version the host checks before calling anything else.
#[unsafe(no_mangle)]
pub extern "C" fn warp_plugin_abi_version() -> u32 {
    ABI_VERSION
}

/// Handles one JSON request and returns a newly allocated JSON response. The
/// host owns the returned buffer until it passes it to `warp_plugin_free`; a
/// panic never crosses this boundary and becomes an error envelope.
///
/// # Safety
///
/// `request` must be null or point to `len` readable bytes for the duration
/// of the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn warp_plugin_call(request: *const u8, len: usize) -> WarpPluginBuffer {
    let response = ffi::catch_panic(|| {
        // SAFETY: the host passes a valid pointer of `len` bytes for the
        // duration of the call, or null with a zero length.
        match unsafe { ffi::request_text(request, len) } {
            Ok(text) => handle_request(text),
            Err(error) => ffi::error_response(&error),
        }
    });
    ffi::buffer_from_bytes(response.into_bytes())
}

/// Frees a response buffer returned by `warp_plugin_call`.
#[unsafe(no_mangle)]
pub extern "C" fn warp_plugin_free(buffer: WarpPluginBuffer) {
    // SAFETY: the host passes back exactly the buffer this library returned
    // from `warp_plugin_call`, once.
    unsafe { ffi::free_buffer(buffer) };
}

fn handle_request(text: &str) -> String {
    match dispatch(text) {
        Ok(response) => response,
        Err(error) => ffi::error_response(&error),
    }
}

fn dispatch(text: &str) -> Result<String, String> {
    let request = ffi::parse_request(text)?;
    match request.method.as_str() {
        "init" => init(&request),
        "ui" => ui(&request),
        "invoke" => invoke(&request),
        "tick" => tick(&request),
        "shutdown" => shutdown(&request),
        other => Err(format!("unknown method: {other}")),
    }
}

fn init(request: &RequestEnvelope) -> Result<String, String> {
    let params: InitParams = ffi::parse_params("init", request.params.clone())?;
    if params.data_dir.is_empty() {
        return Err("init data_dir must not be empty".to_string());
    }
    let mut session = session_lock();
    match &*session {
        Lifecycle::Uninitialized => {}
        Lifecycle::Active(_) => return Err("plugin is already initialized".to_string()),
        Lifecycle::ShutDown => {
            return Err(
                "plugin has been shut down; init is not allowed after shutdown".to_string(),
            );
        }
    }
    let plugin = Plugin::open(Path::new(&params.data_dir), SystemBackend::default())?;
    let response = ffi::ok_response(&Value::Null, &[]);
    *session = Lifecycle::Active(plugin);
    Ok(response)
}

fn ui(request: &RequestEnvelope) -> Result<String, String> {
    ffi::ensure_no_params("ui", &request.params)?;
    let session = session_lock();
    let plugin = match &*session {
        Lifecycle::Active(plugin) => plugin,
        Lifecycle::Uninitialized => return Err(NOT_INITIALIZED.to_string()),
        Lifecycle::ShutDown => return Err(SHUT_DOWN.to_string()),
    };
    respond(&plugin.screen(), &[])
}

fn invoke(request: &RequestEnvelope) -> Result<String, String> {
    let params: InvokeParams = ffi::parse_params("invoke", request.params.clone())?;
    let mut session = session_lock();
    let plugin = match &mut *session {
        Lifecycle::Active(plugin) => plugin,
        Lifecycle::Uninitialized => return Err(NOT_INITIALIZED.to_string()),
        Lifecycle::ShutDown => return Err(SHUT_DOWN.to_string()),
    };
    let (screen, effects) = plugin.invoke(params)?;
    respond(&screen, &effects)
}

fn tick(request: &RequestEnvelope) -> Result<String, String> {
    let _params: TickParams = ffi::parse_params("tick", request.params.clone())?;
    let session = session_lock();
    let plugin = match &*session {
        Lifecycle::Active(plugin) => plugin,
        Lifecycle::Uninitialized => return Err(NOT_INITIALIZED.to_string()),
        Lifecycle::ShutDown => return Err(SHUT_DOWN.to_string()),
    };
    let (screen, effects) = plugin.tick();
    respond(&screen, &effects)
}

fn shutdown(request: &RequestEnvelope) -> Result<String, String> {
    ffi::ensure_no_params("shutdown", &request.params)?;
    let mut session = session_lock();
    {
        let plugin = match &mut *session {
            Lifecycle::Active(plugin) => plugin,
            Lifecycle::Uninitialized => return Err(NOT_INITIALIZED.to_string()),
            Lifecycle::ShutDown => return Err(SHUT_DOWN.to_string()),
        };
        plugin.shutdown();
    }
    *session = Lifecycle::ShutDown;
    Ok(ffi::ok_response(&Value::Null, &[]))
}

fn respond(screen: &Screen, effects: &[Effect]) -> Result<String, String> {
    let result = serde_json::to_value(screen)
        .map_err(|err| format!("could not serialize the current screen: {err}"))?;
    Ok(ffi::ok_response(&result, effects))
}

/// One invoked interaction: the page's only control is the toggle button.
enum Action {
    Toggle,
}

impl Action {
    /// Validates the action id and value without touching state or the OS.
    fn parse(name: &str, value: &Value) -> Result<Self, String> {
        match name {
            "toggle" => {
                if value.is_null() {
                    Ok(Self::Toggle)
                } else {
                    Err("action toggle does not take a value".to_string())
                }
            }
            other => Err(format!("unknown action: {other}")),
        }
    }
}

/// The live plugin instance: the persisted toggle state and the platform
/// backend that actually holds or releases the machine.
struct Plugin<B: AwakeBackend> {
    data_dir: PathBuf,
    settings: Settings,
    backend: B,
}

impl<B: AwakeBackend> Plugin<B> {
    /// Opens the plugin over `data_dir`. The saved `enabled` flag is the
    /// desired state and is re-applied to the backend here; a refused enable
    /// is corrected on disk so the file never claims a state the OS does not
    /// hold.
    fn open(data_dir: &Path, mut backend: B) -> Result<Self, String> {
        std::fs::create_dir_all(data_dir)
            .map_err(|err| format!("could not prepare the Keep Awake data directory: {err}"))?;
        let mut settings = Settings::load(data_dir);
        if settings.enabled && backend.enable().is_err() {
            settings.enabled = false;
            let _ = settings.save(data_dir);
        }
        Ok(Self {
            data_dir: data_dir.to_path_buf(),
            settings,
            backend,
        })
    }

    fn screen(&self) -> Screen {
        screen::build(self.settings.enabled)
    }

    fn invoke(&mut self, params: InvokeParams) -> Result<(Screen, Vec<Effect>), String> {
        let action = Action::parse(&params.action, &params.value)?;
        match action {
            Action::Toggle => {
                let wanted = !self.settings.enabled;
                // The backend acts first: only a successful platform call
                // changes the persisted state and the returned screen.
                let outcome = if wanted {
                    self.backend.enable()
                } else {
                    self.backend.disable()
                };
                match outcome {
                    Ok(()) => {
                        self.settings.enabled = wanted;
                        // The backend holds the new state; a failed save only
                        // means the next launch cannot restore it, so it never
                        // flips what the page reports or the OS is doing.
                        let _ = self.settings.save(&self.data_dir);
                        Ok((self.screen(), Vec::new()))
                    }
                    Err(message) => Ok((self.screen(), vec![screen::error_toast(message)])),
                }
            }
        }
    }

    fn tick(&self) -> (Screen, Vec<Effect>) {
        (self.screen(), Vec::new())
    }

    /// Releases a held state without rewriting the saved flag, so the next
    /// launch restores it.
    fn shutdown(&mut self) {
        if self.settings.enabled {
            let _ = self.backend.disable();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ffi::InvokeParams;
    use crate::screen::{Effect, ToastKind};
    use crate::test_support::{FakeBackend, TempDir};
    use serde_json::{Value, json};
    use std::collections::BTreeMap;
    use std::fs;
    use std::path::Path;

    fn open(dir: &Path, backend: FakeBackend) -> Plugin<FakeBackend> {
        Plugin::open(dir, backend).expect("the plugin opens")
    }

    fn invoke_raw(
        plugin: &mut Plugin<FakeBackend>,
        action: &str,
        value: Value,
        inputs: Option<BTreeMap<String, String>>,
    ) -> Result<(Screen, Vec<Effect>), String> {
        plugin.invoke(InvokeParams {
            action: action.to_string(),
            value,
            _now_ms: 1_800_000_000_000,
            _inputs: inputs,
        })
    }

    fn toggle(plugin: &mut Plugin<FakeBackend>) -> (Screen, Vec<Effect>) {
        invoke_raw(plugin, "toggle", Value::Null, None).expect("toggle succeeds")
    }

    fn screen_json(screen: &Screen) -> Value {
        serde_json::to_value(screen).unwrap()
    }

    fn effects_json(effects: &[Effect]) -> Value {
        serde_json::to_value(effects).unwrap()
    }

    fn status(screen: &Screen) -> String {
        screen_json(screen)["blocks"][0]["label"]
            .as_str()
            .unwrap()
            .to_string()
    }

    fn toggle_label(screen: &Screen) -> String {
        screen_json(screen)["header_actions"][0]["label"]
            .as_str()
            .unwrap()
            .to_string()
    }

    fn settings_path(dir: &Path) -> PathBuf {
        dir.join(crate::settings::SETTINGS_FILE)
    }

    fn settings_file(dir: &Path) -> Value {
        serde_json::from_str(&fs::read_to_string(settings_path(dir)).expect("settings exist"))
            .expect("valid JSON")
    }

    #[test]
    fn a_clean_start_is_off_with_the_old_page_copy() {
        let dir = TempDir::new("clean-start");
        let backend = FakeBackend::default();
        let observer = backend.clone();
        let plugin = open(dir.path(), backend);

        let screen = plugin.screen();
        assert_eq!(
            screen_json(&screen),
            json!({
                "blocks": [
                    {"type": "status", "label": "Off", "tone": "neutral"},
                    {"type": "markdown", "text": "Holds the system and the display awake"}
                ],
                "header_actions": [
                    {"id": "toggle", "label": "Keep awake", "kind": "primary"}
                ]
            })
        );
        assert_eq!(status(&screen), "Off");
        assert_eq!(toggle_label(&screen), "Keep awake");

        let state = observer.state();
        assert_eq!(state.enable_calls, 0);
        assert_eq!(state.disable_calls, 0);
        assert!(!state.enabled);
        assert!(
            fs::read_dir(dir.path()).unwrap().next().is_none(),
            "a fresh data dir stays empty until a change is saved"
        );
    }

    #[test]
    fn init_applies_a_persisted_on_state() {
        let dir = TempDir::new("init-on");
        fs::write(
            settings_path(dir.path()),
            r#"{"schema_version":1,"enabled":true}"#,
        )
        .unwrap();
        let backend = FakeBackend::default();
        let observer = backend.clone();
        let plugin = open(dir.path(), backend);

        let state = observer.state();
        assert_eq!(state.enable_calls, 1);
        assert_eq!(state.disable_calls, 0);
        assert!(state.enabled);
        assert_eq!(status(&plugin.screen()), "On");
        assert_eq!(toggle_label(&plugin.screen()), "Let it sleep");
        assert_eq!(plugin.screen(), crate::screen::build(true));
        assert_eq!(
            settings_file(dir.path()),
            json!({"schema_version": 1, "enabled": true}),
            "the persisted choice is left as it was"
        );
    }

    #[test]
    fn init_resets_a_persisted_on_state_when_the_backend_refuses() {
        let dir = TempDir::new("init-failure");
        fs::write(
            settings_path(dir.path()),
            r#"{"schema_version":1,"enabled":true}"#,
        )
        .unwrap();
        let backend = FakeBackend::failing_enable();
        let observer = backend.clone();
        let plugin = open(dir.path(), backend);

        let state = observer.state();
        assert_eq!(state.enable_calls, 1);
        assert!(!state.enabled);
        assert!(!plugin.settings.enabled, "state is the truth");
        assert_eq!(status(&plugin.screen()), "Off");
        assert_eq!(toggle_label(&plugin.screen()), "Keep awake");
        assert_eq!(
            settings_file(dir.path()),
            json!({"schema_version": 1, "enabled": false}),
            "the refused state is corrected on disk"
        );
    }

    #[test]
    fn toggle_turns_on_and_off_and_persists_after_the_backend_succeeds() {
        let dir = TempDir::new("toggle");
        let backend = FakeBackend::default();
        let observer = backend.clone();
        let mut plugin = open(dir.path(), backend);

        let (screen, effects) = toggle(&mut plugin);
        assert!(effects.is_empty());
        assert_eq!(status(&screen), "On");
        assert_eq!(toggle_label(&screen), "Let it sleep");
        assert_eq!(
            screen_json(&screen)["header_actions"][0],
            json!({"id": "toggle", "label": "Let it sleep", "kind": "primary"})
        );
        let state = observer.state();
        assert!(state.enabled);
        assert_eq!(state.enable_calls, 1);
        assert_eq!(state.disable_calls, 0);
        assert_eq!(
            settings_file(dir.path()),
            json!({"schema_version": 1, "enabled": true})
        );

        let (screen, effects) = toggle(&mut plugin);
        assert!(effects.is_empty());
        assert_eq!(status(&screen), "Off");
        assert_eq!(toggle_label(&screen), "Keep awake");
        let state = observer.state();
        assert!(!state.enabled);
        assert_eq!(state.enable_calls, 1);
        assert_eq!(state.disable_calls, 1);
        assert_eq!(
            settings_file(dir.path()),
            json!({"schema_version": 1, "enabled": false})
        );
        assert!(!dir.path().join("settings.json.tmp").exists());

        // An invoke carrying the shared optional `inputs` map is accepted; the
        // map is ignored because this screen has no inputs.
        let mut inputs = BTreeMap::new();
        inputs.insert("unused".to_string(), "value".to_string());
        let (screen, effects) =
            invoke_raw(&mut plugin, "toggle", Value::Null, Some(inputs)).expect("toggle succeeds");
        assert!(effects.is_empty());
        assert_eq!(status(&screen), "On");
        assert_eq!(observer.state().enable_calls, 2);

        // `tick` and `ui` both return the current screen without effects.
        assert_eq!(plugin.tick(), (plugin.screen(), Vec::new()));
    }

    #[test]
    fn toggle_failure_keeps_the_old_state_and_returns_an_error_toast() {
        // Enabling fails: Off stays Off, nothing is persisted.
        let dir = TempDir::new("toggle-enable-fail");
        let backend = FakeBackend::failing_enable();
        let observer = backend.clone();
        let mut plugin = open(dir.path(), backend);
        let (screen, effects) = toggle(&mut plugin);
        assert_eq!(
            screen_json(&screen),
            screen_json(&crate::screen::build(false))
        );
        assert_eq!(
            effects_json(&effects),
            json!([{
                "type": "toast",
                "message": "SetThreadExecutionState failed",
                "kind": "error"
            }])
        );
        assert!(!plugin.settings.enabled);
        let state = observer.state();
        assert_eq!(state.enable_calls, 1);
        assert!(!state.enabled);
        assert!(
            !settings_path(dir.path()).exists(),
            "a failed enable persists nothing"
        );

        // Once the platform call succeeds again, the retry persists On.
        observer.set_fail_enable(false);
        let (screen, effects) = toggle(&mut plugin);
        assert!(effects.is_empty());
        assert_eq!(status(&screen), "On");
        assert_eq!(
            settings_file(dir.path()),
            json!({"schema_version": 1, "enabled": true})
        );

        // Disabling fails: On stays On and the saved flag is untouched.
        let dir = TempDir::new("toggle-disable-fail");
        let backend = FakeBackend::default();
        let observer = backend.clone();
        let mut plugin = open(dir.path(), backend);
        let (screen, effects) = toggle(&mut plugin);
        assert!(effects.is_empty());
        assert_eq!(status(&screen), "On");
        observer.set_fail_disable(true);
        let (screen, effects) = toggle(&mut plugin);
        assert_eq!(
            screen_json(&screen),
            screen_json(&crate::screen::build(true))
        );
        assert_eq!(
            effects_json(&effects),
            json!([{
                "type": "toast",
                "message": "SetThreadExecutionState failed",
                "kind": "error"
            }])
        );
        assert!(plugin.settings.enabled);
        let state = observer.state();
        assert!(state.enabled);
        assert_eq!(state.enable_calls, 1);
        assert_eq!(state.disable_calls, 1);
        assert_eq!(
            settings_file(dir.path()),
            json!({"schema_version": 1, "enabled": true})
        );

        // Once the platform call succeeds again, the retry persists Off.
        observer.set_fail_disable(false);
        let (screen, effects) = toggle(&mut plugin);
        assert!(effects.is_empty());
        assert_eq!(status(&screen), "Off");
        assert_eq!(
            settings_file(dir.path()),
            json!({"schema_version": 1, "enabled": false})
        );
    }

    #[test]
    fn unknown_and_malformed_actions_never_touch_state_or_the_backend() {
        let dir = TempDir::new("bad-actions");
        let backend = FakeBackend::default();
        let observer = backend.clone();
        let mut plugin = open(dir.path(), backend);
        let before = screen_json(&plugin.screen());

        assert_eq!(
            invoke_raw(&mut plugin, "nope", Value::Null, None).unwrap_err(),
            "unknown action: nope"
        );
        assert_eq!(
            invoke_raw(&mut plugin, "toggle", json!(true), None).unwrap_err(),
            "action toggle does not take a value"
        );
        assert_eq!(
            invoke_raw(&mut plugin, "toggle", json!("on"), None).unwrap_err(),
            "action toggle does not take a value"
        );

        assert_eq!(screen_json(&plugin.screen()), before);
        let state = observer.state();
        assert_eq!(state.enable_calls, 0);
        assert_eq!(state.disable_calls, 0);
        assert!(!plugin.settings.enabled);
        assert!(!settings_path(dir.path()).exists());
    }

    #[test]
    fn shutdown_releases_the_backend_but_keeps_the_persisted_state() {
        let dir = TempDir::new("shutdown");
        let backend = FakeBackend::default();
        let observer = backend.clone();
        let mut plugin = open(dir.path(), backend);

        // Off: shutdown leaves the backend alone.
        plugin.shutdown();
        assert_eq!(observer.state().disable_calls, 0);

        let (_, effects) = toggle(&mut plugin);
        assert!(effects.is_empty());
        assert!(plugin.settings.enabled);
        plugin.shutdown();
        let state = observer.state();
        assert!(!state.enabled);
        assert_eq!(state.disable_calls, 1);
        assert!(
            plugin.settings.enabled,
            "the saved choice survives the release"
        );
        assert_eq!(
            settings_file(dir.path()),
            json!({"schema_version": 1, "enabled": true})
        );

        // The next launch restores the held state from the untouched file.
        let reopened_backend = FakeBackend::default();
        let reopened_observer = reopened_backend.clone();
        let reopened = open(dir.path(), reopened_backend);
        assert_eq!(reopened_observer.state().enable_calls, 1);
        assert_eq!(status(&reopened.screen()), "On");
    }

    #[test]
    fn the_error_toast_kind_serializes_as_error() {
        let effect = screen::error_toast("SetThreadExecutionState failed");
        assert_eq!(
            effect,
            Effect::Toast {
                message: "SetThreadExecutionState failed".to_string(),
                kind: ToastKind::Error,
            }
        );
    }

    #[cfg(not(windows))]
    #[test]
    fn the_non_windows_backend_reports_a_clear_error_and_keeps_the_saved_state_off() {
        let dir = TempDir::new("non-windows");
        fs::write(
            settings_path(dir.path()),
            r#"{"schema_version":1,"enabled":true}"#,
        )
        .unwrap();
        let mut plugin =
            Plugin::open(dir.path(), SystemBackend::default()).expect("the plugin opens");

        // A saved On state cannot be applied on a non-Windows host, so init
        // corrects the file to Off instead of claiming a state it cannot hold.
        assert!(!plugin.settings.enabled);
        assert_eq!(status(&plugin.screen()), "Off");
        assert_eq!(
            settings_file(dir.path()),
            json!({"schema_version": 1, "enabled": false})
        );

        // A toggle reports the platform error as an error toast and changes
        // neither the state nor the file.
        let (screen, effects) = plugin
            .invoke(InvokeParams {
                action: "toggle".to_string(),
                value: Value::Null,
                _now_ms: 0,
                _inputs: None,
            })
            .expect("the invoke itself succeeds");
        assert_eq!(status(&screen), "Off");
        assert_eq!(
            effects_json(&effects),
            json!([{
                "type": "toast",
                "message": "Keep Awake is Windows-only",
                "kind": "error"
            }])
        );
        assert_eq!(
            settings_file(dir.path()),
            json!({"schema_version": 1, "enabled": false})
        );
        plugin.shutdown();
    }

    static ABI_TEST_LOCK: Mutex<()> = Mutex::new(());

    fn reset_session_for_test() {
        *session_lock() = Lifecycle::Uninitialized;
    }

    /// Holds the crate-wide ABI lock and leaves the single instance
    /// uninitialized both before and after the test.
    struct AbiGuard {
        _lock: MutexGuard<'static, ()>,
    }

    impl AbiGuard {
        fn new() -> Self {
            let lock = ABI_TEST_LOCK
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            reset_session_for_test();
            Self { _lock: lock }
        }
    }

    impl Drop for AbiGuard {
        fn drop(&mut self) {
            reset_session_for_test();
        }
    }

    fn parse_response(buffer: WarpPluginBuffer) -> Value {
        assert!(!buffer.ptr.is_null(), "a response buffer has a pointer");
        // SAFETY: the buffer is the one `warp_plugin_call` just returned and
        // stays live until `warp_plugin_free` below.
        let bytes = unsafe { std::slice::from_raw_parts(buffer.ptr, buffer.len) };
        let value: Value = serde_json::from_slice(bytes).expect("the response is JSON");
        warp_plugin_free(buffer);
        value
    }

    fn abi_call_bytes(request: &[u8]) -> Value {
        // SAFETY: `request` is a live slice for the duration of the call.
        parse_response(unsafe { warp_plugin_call(request.as_ptr(), request.len()) })
    }

    fn abi_call(request: &str) -> Value {
        abi_call_bytes(request.as_bytes())
    }

    fn abi_method(method: &str, params: Value) -> Value {
        abi_call(&json!({"method": method, "params": params}).to_string())
    }

    fn abi_init(dir: &Path) -> Value {
        abi_method(
            "init",
            json!({
                "plugin_id": "keep-awake",
                "package_dir": dir.join("package").to_string_lossy(),
                "data_dir": dir.to_string_lossy(),
            }),
        )
    }

    fn assert_error(response: &Value, fragment: &str) {
        assert_eq!(response["ok"], false, "{response}");
        let error = response["error"].as_str().expect("an error string");
        assert!(!error.is_empty());
        assert!(
            error.contains(fragment),
            "{error:?} does not contain {fragment:?}"
        );
        assert!(response.get("result").is_none(), "{response}");
        assert!(response.get("effects").is_none(), "{response}");
    }

    fn sorted_entries(dir: &Path) -> Vec<String> {
        let mut entries: Vec<String> = fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        entries.sort();
        entries
    }

    #[test]
    fn the_abi_version_is_one() {
        assert_eq!(warp_plugin_abi_version(), 1);
        assert_eq!(ABI_VERSION, 1);
    }

    #[test]
    fn the_envelope_lifecycle_round_trips_through_the_c_abi() {
        let _guard = AbiGuard::new();
        let dir = TempDir::new("abi-lifecycle");
        assert_eq!(warp_plugin_abi_version(), 1);

        assert_error(&abi_method("ui", json!({})), "not initialized");
        assert_error(&abi_method("tick", json!({"now_ms": 1})), "not initialized");
        assert_error(&abi_method("shutdown", json!({})), "not initialized");
        assert_error(
            &abi_method(
                "init",
                json!({"plugin_id":"keep-awake","package_dir":"/p","data_dir":""}),
            ),
            "data_dir",
        );
        assert_error(
            &abi_method("init", json!({"plugin_id":"keep-awake","package_dir":"/p"})),
            "init",
        );
        assert_error(&abi_call("{ not json"), "invalid request");
        assert_error(
            &abi_call(r#"{"method":"nope","params":{}}"#),
            "unknown method: nope",
        );

        let init = abi_init(dir.path());
        assert_eq!(init["ok"], true);
        assert_eq!(init["result"], Value::Null);
        assert_eq!(init["effects"], json!([]));
        assert_error(&abi_init(dir.path()), "already initialized");

        // `ui` and `tick` are side-effect-free and create no file; the screen
        // is the same Off page the old Keep Awake page rendered.
        let ui = abi_method("ui", json!({}));
        assert_eq!(ui["ok"], true);
        assert_eq!(
            ui["result"],
            json!({
                "blocks": [
                    {"type": "status", "label": "Off", "tone": "neutral"},
                    {"type": "markdown", "text": "Holds the system and the display awake"}
                ],
                "header_actions": [
                    {"id": "toggle", "label": "Keep awake", "kind": "primary"}
                ]
            })
        );
        let base = 1_800_000_000_000_i64;
        let tick = abi_method("tick", json!({"now_ms": base}));
        assert_eq!(tick["ok"], true);
        assert_eq!(tick["result"], ui["result"]);
        assert_eq!(tick["effects"], json!([]));
        assert!(
            sorted_entries(dir.path()).is_empty(),
            "init, ui and tick write nothing"
        );

        // Unknown actions and bad button values are error envelopes, not
        // toasts; none of them reaches the platform backend.
        assert_error(
            &abi_method(
                "invoke",
                json!({"action":"nope","value":null,"now_ms":base}),
            ),
            "unknown action: nope",
        );
        assert_error(
            &abi_method(
                "invoke",
                json!({"action":"toggle","value":true,"now_ms":base}),
            ),
            "does not take a value",
        );
        // The shared optional `inputs` map is accepted and ignored.
        assert_error(
            &abi_method(
                "invoke",
                json!({
                    "action":"nope",
                    "value":null,
                    "now_ms":base,
                    "inputs":{"folder":"unused"}
                }),
            ),
            "unknown action: nope",
        );
        assert_eq!(abi_method("ui", json!({}))["result"], ui["result"]);
        assert!(sorted_entries(dir.path()).is_empty());

        let shutdown = abi_method("shutdown", json!({}));
        assert_eq!(shutdown["ok"], true);
        assert_eq!(shutdown["result"], Value::Null);
        assert_eq!(shutdown["effects"], json!([]));
        assert_error(&abi_method("ui", json!({})), "shut down");
        assert_error(&abi_method("tick", json!({"now_ms": 2})), "shut down");
        assert_error(&abi_method("shutdown", json!({})), "shut down");
        assert_error(&abi_init(dir.path()), "shut down");
        assert!(
            sorted_entries(dir.path()).is_empty(),
            "a disabled lifecycle never writes settings"
        );

        // Simulate unloading and reloading the library: the plugin
        // initializes cleanly again from the same data directory.
        reset_session_for_test();
        let reinit = abi_init(dir.path());
        assert_eq!(reinit["ok"], true);
        assert_eq!(abi_method("ui", json!({}))["result"], ui["result"]);
        assert_eq!(abi_method("shutdown", json!({}))["ok"], true);
    }

    #[test]
    fn malformed_requests_return_errors_and_do_not_mutate_state() {
        let _guard = AbiGuard::new();
        let dir = TempDir::new("abi-malformed");
        let base = 1_800_000_000_000_i64;

        // Bad pointers and encoding become error envelopes, not crashes.
        // SAFETY: a null pointer with a zero length is an explicitly allowed
        // empty request by the ABI contract.
        let null_zero = parse_response(unsafe { warp_plugin_call(std::ptr::null(), 0) });
        assert_error(&null_zero, "request is empty");
        // SAFETY: the null pointer with a non-zero length must be rejected
        // before any dereference.
        let null_len = parse_response(unsafe { warp_plugin_call(std::ptr::null(), 5) });
        assert_error(&null_len, "null");
        assert_error(&abi_call_bytes(&[0xff, 0xfe, 0xfd]), "UTF-8");
        assert_error(&abi_call(""), "empty");
        assert_error(&abi_call("[1,2,3]"), "invalid request");
        assert_error(&abi_call(r#"{"method":"ui","extra":1}"#), "invalid request");
        assert_error(&abi_call(r#"{"params":{}}"#), "invalid request");

        // Bad init params do not consume the single init.
        assert_error(&abi_method("init", json!({})), "init");
        assert_error(
            &abi_method(
                "init",
                json!({"plugin_id":"keep-awake","package_dir":"/p","data_dir":"/tmp","extra":1}),
            ),
            "init",
        );
        assert_eq!(abi_init(dir.path())["ok"], true);
        let default_screen = abi_method("ui", json!({}));
        assert_eq!(default_screen["ok"], true);

        let errors = [
            (abi_method("nope", json!({})), "unknown method: nope"),
            (abi_method("ui", json!({"x": 1})), "ui takes no params"),
            (abi_method("tick", json!({})), "tick"),
            (abi_method("tick", json!({"now_ms": "later"})), "tick"),
            (
                abi_method("tick", json!({"now_ms": 1, "extra": true})),
                "tick",
            ),
            (
                abi_method("shutdown", json!({"x": 1})),
                "shutdown takes no params",
            ),
            (
                abi_method("invoke", json!({"action":"toggle","value":null})),
                "invoke",
            ),
            (
                abi_method(
                    "invoke",
                    json!({"action":"toggle","value":null,"now_ms":base,"extra":1}),
                ),
                "invoke",
            ),
            (
                abi_method(
                    "invoke",
                    json!({"action":"toggle","value":null,"now_ms":base,"inputs":["bad"]}),
                ),
                "invoke",
            ),
            (
                abi_method(
                    "invoke",
                    json!({"action":"nope","value":null,"now_ms":base}),
                ),
                "unknown action: nope",
            ),
            (
                abi_method("invoke", json!({"action":"toggle","value":0,"now_ms":base})),
                "does not take a value",
            ),
        ];
        for (response, fragment) in errors {
            assert_error(&response, fragment);
        }

        // Rejected requests changed neither the screen nor the data directory.
        assert_eq!(abi_method("ui", json!({})), default_screen);
        assert!(sorted_entries(dir.path()).is_empty());

        assert_eq!(abi_method("shutdown", json!({}))["ok"], true);
    }
}
