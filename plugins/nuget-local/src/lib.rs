//! NuGet Package Manager native plugin for Warp Station.
//!
//! The library owns the whole NuGet Local tool: its settings, the watch
//! worker that scans for new `.nupkg` builds, the global-packages cache
//! clearing, the package copy into `<watch>/nugets`, the activity counter and
//! log, the `dotnet nuget add source` registration and the declarative native
//! screen. Station loads it into its own process, drives it through the C ABI
//! v1 exports below on one worker thread, and renders the screen itself.
//!
//! Data lives only in the `data_dir` the host passes to `init`:
//! `settings.json`. The watch state and the activity log are session-only and
//! start clean.

mod dotnet;
mod ffi;
mod package;
mod screen;
mod settings;
#[cfg(test)]
mod test_support;
mod watch;

use std::path::Path;
use std::sync::{Mutex, MutexGuard};

use serde_json::Value;

use crate::ffi::{InitParams, InvokeParams, RequestEnvelope, TickParams, WarpPluginBuffer};
use crate::screen::Screen;

/// The native plugin ABI version this library implements.
pub const ABI_VERSION: u32 = 1;

/// The host's lifecycle for this one loaded instance: `init` once, then
/// `ui`/`invoke`/`tick`, then `shutdown` last.
enum Lifecycle {
    Uninitialized,
    Active(Box<Plugin>),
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
    let plugin = Plugin::open(Path::new(&params.data_dir))?;
    let response = ffi::ok_response(&Value::Null);
    *session = Lifecycle::Active(Box::new(plugin));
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
    respond(&plugin.screen())
}

fn invoke(request: &RequestEnvelope) -> Result<String, String> {
    let params: InvokeParams = ffi::parse_params("invoke", request.params.clone())?;
    let mut session = session_lock();
    let plugin = match &mut *session {
        Lifecycle::Active(plugin) => plugin,
        Lifecycle::Uninitialized => return Err(NOT_INITIALIZED.to_string()),
        Lifecycle::ShutDown => return Err(SHUT_DOWN.to_string()),
    };
    let screen = plugin.invoke(params)?;
    respond(&screen)
}

fn tick(request: &RequestEnvelope) -> Result<String, String> {
    let params: TickParams = ffi::parse_params("tick", request.params.clone())?;
    let mut session = session_lock();
    let plugin = match &mut *session {
        Lifecycle::Active(plugin) => plugin,
        Lifecycle::Uninitialized => return Err(NOT_INITIALIZED.to_string()),
        Lifecycle::ShutDown => return Err(SHUT_DOWN.to_string()),
    };
    let screen = plugin.tick(params)?;
    respond(&screen)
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
    Ok(ffi::ok_response(&Value::Null))
}

fn respond(screen: &Screen) -> Result<String, String> {
    let result = serde_json::to_value(screen)
        .map_err(|err| format!("could not serialize the current screen: {err}"))?;
    Ok(ffi::ok_response(&result))
}

/// The live plugin instance: the engine and its worker threads.
struct Plugin {
    engine: watch::Engine,
}

impl Plugin {
    fn open(data_dir: &Path) -> Result<Self, String> {
        Ok(Self {
            engine: watch::Engine::open(data_dir)?,
        })
    }

    fn screen(&self) -> Screen {
        self.engine.screen()
    }

    fn invoke(&mut self, params: InvokeParams) -> Result<Screen, String> {
        let _ = params.now_ms;
        self.engine
            .invoke(&params.action, &params.value, &params.inputs)
    }

    fn tick(&mut self, params: TickParams) -> Result<Screen, String> {
        let _ = params.now_ms;
        Ok(self.engine.screen())
    }

    fn shutdown(&mut self) {
        self.engine.shutdown();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::TempDir;
    use serde_json::json;
    use std::fs;

    #[test]
    fn the_crate_never_references_the_legacy_app_folder_or_the_home_variable() {
        // Built from pieces so this test's own source does not contain the
        // strings it searches for.
        let legacy_folder = concat!("~/", ".warp");
        let home_env = ['H', 'O', 'M', 'E'].into_iter().collect::<String>();
        let sources = [
            ("lib.rs", include_str!("lib.rs")),
            ("ffi.rs", include_str!("ffi.rs")),
            ("screen.rs", include_str!("screen.rs")),
            ("settings.rs", include_str!("settings.rs")),
            ("watch.rs", include_str!("watch.rs")),
            ("dotnet.rs", include_str!("dotnet.rs")),
            ("package.rs", include_str!("package.rs")),
            ("test_support.rs", include_str!("test_support.rs")),
        ];
        for (name, source) in sources {
            assert!(
                !source.contains(legacy_folder),
                "{name} must not reference the legacy application folder"
            );
            assert!(
                !source.contains(&home_env),
                "{name} must not consult the home directory"
            );
        }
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
                "plugin_id": "nuget-local",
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
        let data = dir.path().join("data");
        assert_eq!(warp_plugin_abi_version(), 1);

        assert_error(&abi_method("ui", json!({})), "not initialized");
        assert_error(&abi_method("shutdown", json!({})), "not initialized");
        assert_error(&abi_method("tick", json!({"now_ms": 1})), "not initialized");
        assert_error(
            &abi_method(
                "invoke",
                json!({"action": "folder", "value": "/tmp", "now_ms": 1}),
            ),
            "not initialized",
        );
        assert_error(
            &abi_method(
                "init",
                json!({"plugin_id":"nuget-local","package_dir":"/p","data_dir":""}),
            ),
            "data_dir",
        );
        assert_error(
            &abi_method(
                "init",
                json!({"plugin_id":"nuget-local","package_dir":"/p"}),
            ),
            "init",
        );
        assert_error(&abi_call("{ not json"), "invalid request");
        assert_error(
            &abi_call(r#"{"method":"nope","params":{}}"#),
            "unknown method: nope",
        );

        let init = abi_init(&data);
        assert_eq!(init["ok"], true);
        assert_eq!(init["result"], Value::Null);
        assert_eq!(init["effects"], json!([]));
        assert_error(&abi_init(&data), "already initialized");

        // `ui` is side-effect-free and writes no file.
        let ui = abi_method("ui", json!({}));
        assert_eq!(ui["ok"], true);
        assert_eq!(ui["effects"], json!([]));
        let screen = &ui["result"];
        assert_eq!(screen["blocks"][0]["label"], "Watch is idle");
        assert_eq!(screen["header_actions"][0]["label"], "Register source");
        assert_eq!(screen["header_actions"][1]["label"], "Start Watch");
        assert_eq!(screen["blocks"][1]["items"][0]["id"], "folder");
        assert_eq!(screen["blocks"][1]["items"][0]["value"], "");
        assert_eq!(
            screen["blocks"][3]["blocks"][0]["items"][0]["value"],
            "Not resolved yet"
        );
        assert_eq!(
            screen["blocks"][3]["blocks"][0]["items"][1]["value"],
            "Not resolved yet"
        );
        assert_eq!(
            sorted_entries(&data),
            Vec::<String>::new(),
            "init and ui write nothing until a folder changes"
        );
        let ui_again = abi_method("ui", json!({}));
        assert_eq!(ui_again["result"], ui["result"]);

        // A folder commit persists the setting and updates the local cache path.
        let watch = dir.path().join("builds");
        fs::create_dir_all(&watch).unwrap();
        let watch_text = watch.to_string_lossy().to_string();
        let folder = abi_method(
            "invoke",
            json!({"action": "folder", "value": format!("  {watch_text}  "), "now_ms": 1}),
        );
        assert_eq!(folder["ok"], true);
        assert_eq!(folder["effects"], json!([]));
        assert_eq!(
            folder["result"]["blocks"][1]["items"][0]["value"],
            watch_text
        );
        assert_eq!(
            folder["result"]["blocks"][3]["blocks"][0]["items"][0]["value"],
            watch.join("nugets").to_string_lossy().as_ref()
        );
        assert_eq!(sorted_entries(&data), vec!["settings.json"]);
        let saved: Value =
            serde_json::from_str(&fs::read_to_string(data.join("settings.json")).unwrap()).unwrap();
        assert_eq!(saved["schema_version"], 1);
        assert_eq!(saved["watch_folder"], watch_text);
        assert_eq!(saved["filter"], "*.nupkg");
        assert_eq!(saved["file_copy_delay_ms"], 2000);
        assert_eq!(saved["count_reset_interval_seconds"], 60);

        // Watching a non-directory stays idle, logs the invalid folder and
        // never invokes dotnet.
        let file = dir.path().join("not-a-folder");
        fs::write(&file, b"x").unwrap();
        let file_text = file.to_string_lossy().to_string();
        let watch_invoke = abi_method(
            "invoke",
            json!({
                "action": "watch",
                "value": null,
                "now_ms": 1,
                "inputs": {"folder": file_text}
            }),
        );
        assert_eq!(watch_invoke["ok"], true);
        assert_eq!(
            watch_invoke["result"]["blocks"][0]["label"],
            "Watch is idle"
        );
        assert_eq!(
            watch_invoke["result"]["header_actions"][1]["label"],
            "Start Watch"
        );
        assert_eq!(
            watch_invoke["result"]["blocks"][5]["blocks"][1]["lines"][0],
            "✗ Watch folder path is invalid or not set in settings."
        );

        // `tick` returns the current screen without changing state.
        let tick = abi_method("tick", json!({"now_ms": 1000}));
        assert_eq!(tick["ok"], true);
        assert_eq!(tick["effects"], json!([]));
        assert_eq!(tick["result"], watch_invoke["result"]);
        let invoke_again = abi_method(
            "invoke",
            json!({"action": "folder", "value": file_text, "now_ms": 2000}),
        );
        assert_eq!(invoke_again["ok"], true);
        assert_eq!(invoke_again["result"], tick["result"]);

        let shutdown = abi_method("shutdown", json!({}));
        assert_eq!(shutdown["ok"], true);
        assert_eq!(shutdown["result"], Value::Null);
        assert_eq!(shutdown["effects"], json!([]));
        assert_error(&abi_method("ui", json!({})), "shut down");
        assert_error(&abi_method("tick", json!({"now_ms": 3000})), "shut down");
        assert_error(
            &abi_method(
                "invoke",
                json!({"action": "folder", "value": "/tmp", "now_ms": 3000}),
            ),
            "shut down",
        );
        assert_error(&abi_method("shutdown", json!({})), "shut down");
        assert_error(&abi_init(&data), "shut down");
        assert_eq!(sorted_entries(&data), vec!["settings.json"]);
    }

    #[test]
    fn malformed_requests_and_bad_pointers_become_error_envelopes() {
        let _guard = AbiGuard::new();

        let empty = abi_call_bytes(b"");
        assert_error(&empty, "request is empty");
        let malformed = abi_call("{ not json");
        assert_error(&malformed, "invalid request");
        let unknown = abi_method("nope", json!({}));
        assert_error(&unknown, "unknown method: nope");
        let extra = abi_call(r#"{"method":"ui","params":{},"extra":1}"#);
        assert_error(&extra, "invalid request");

        let null_zero = parse_response(unsafe { warp_plugin_call(std::ptr::null(), 0) });
        assert_error(&null_zero, "request is empty");
        let null_len = parse_response(unsafe { warp_plugin_call(std::ptr::null(), 5) });
        assert_error(&null_len, "null");
        let bad_utf8 = [0xff_u8, 0xfe];
        let invalid_utf8 = abi_call_bytes(&bad_utf8);
        assert_error(&invalid_utf8, "UTF-8");
    }
}
