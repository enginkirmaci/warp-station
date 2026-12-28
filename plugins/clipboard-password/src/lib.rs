//! Clipboard Password native plugin for Warp Station.
//!
//! The library owns one stored password: it reads and writes the Base64 form
//! in `settings.json` under the data directory the host passes to `init`,
//! renders the masked input / Save / two-step Clear / Copy screen, and copies
//! the decoded password to the system clipboard through the platform call
//! (`wl-copy` on Linux, raw Win32 clipboard APIs on Windows). Station loads it
//! into its own process, drives it through the C ABI v1 exports below on one
//! worker thread, and renders the declarative screen itself.
//!
//! Data lives only in the `data_dir` the host passes to `init`; the plugin
//! never reads or writes a user home folder on its own, and it starts clean
//! when the file is absent, corrupt or unsupported.

mod clipboard;
mod codec;
mod ffi;
mod screen;
mod settings;
mod state;
#[cfg(test)]
mod test_support;

use std::path::Path;
use std::sync::{Mutex, MutexGuard};

use serde_json::Value;

use crate::ffi::{InitParams, InvokeParams, RequestEnvelope, TickParams, WarpPluginBuffer};
use crate::screen::{Effect, HOTKEY_ACTION, Screen};
use crate::state::Plugin;

/// The native plugin ABI version this library implements.
pub const ABI_VERSION: u32 = 1;

/// The host's lifecycle for this one loaded instance: `init` once, then
/// `ui`/`invoke`/`tick`, then `shutdown` last.
enum Lifecycle {
    Uninitialized,
    Active(Plugin),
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
    // The host arms the global Ctrl+Shift+V for this session when it accepts
    // this effect; init's result is null.
    let response = ffi::ok_response(
        &Value::Null,
        &[Effect::Hotkey {
            action: HOTKEY_ACTION,
            enabled: true,
        }],
    );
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
    let params: TickParams = ffi::parse_params("tick", request.params.clone())?;
    let mut session = session_lock();
    let plugin = match &mut *session {
        Lifecycle::Active(plugin) => plugin,
        Lifecycle::Uninitialized => return Err(NOT_INITIALIZED.to_string()),
        Lifecycle::ShutDown => return Err(SHUT_DOWN.to_string()),
    };
    let (screen, effects) = plugin.tick(params);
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::TempDir;
    use serde_json::json;
    use std::fs;
    use std::path::Path;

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
                "plugin_id": "clipboard-password",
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

    fn hotkey_effect() -> Value {
        json!([{"type": "hotkey", "action": "hotkey-copy", "enabled": true}])
    }

    fn settings_path(dir: &Path) -> std::path::PathBuf {
        dir.join(settings::SETTINGS_FILE)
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
        let base = 1_800_000_000_000_i64;
        assert_eq!(warp_plugin_abi_version(), 1);

        assert_error(&abi_method("ui", json!({})), "not initialized");
        assert_error(
            &abi_method("tick", json!({"now_ms": base})),
            "not initialized",
        );
        assert_error(
            &abi_method("invoke", json!({"action": "copy", "now_ms": base})),
            "not initialized",
        );
        assert_error(&abi_method("shutdown", json!({})), "not initialized");

        // Bad init params do not consume the single init.
        assert_error(
            &abi_method(
                "init",
                json!({"plugin_id":"clipboard-password","package_dir":"/p","data_dir":""}),
            ),
            "data_dir",
        );
        assert_error(
            &abi_method(
                "init",
                json!({"plugin_id":"clipboard-password","package_dir":"/p"}),
            ),
            "init",
        );
        assert_error(
            &abi_method(
                "init",
                json!({"plugin_id":"clipboard-password","package_dir":"/p","data_dir":"/tmp","extra":1}),
            ),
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
        assert_eq!(
            init["effects"],
            hotkey_effect(),
            "init arms the global hotkey"
        );
        assert_error(&abi_init(dir.path()), "already initialized");

        // `ui` is side-effect-free and creates no file.
        let ui = abi_method("ui", json!({}));
        assert_eq!(ui["ok"], true);
        assert_eq!(ui["effects"], json!([]));
        let screen = &ui["result"];
        assert_eq!(
            screen["header_actions"],
            json!([{"id": "copy", "label": "Copy", "kind": "primary", "disabled": true}])
        );
        let blocks = screen["blocks"].as_array().unwrap();
        assert_eq!(blocks.len(), 4);
        assert_eq!(blocks[0]["type"], "inputs");
        assert_eq!(blocks[1]["type"], "actions");
        assert_eq!(
            blocks[2],
            json!({"type": "status", "label": "No password stored yet", "tone": "neutral"})
        );
        assert_eq!(blocks[3]["type"], "markdown");
        assert_eq!(blocks[0]["items"][0]["id"], "password");
        assert_eq!(blocks[0]["items"][0]["kind"], "password");
        assert_eq!(blocks[0]["items"][0]["mask_toggle"], true);
        assert_eq!(blocks[0]["items"][0]["value"], "");
        assert_eq!(
            blocks[0]["items"][0]["placeholder"],
            "Type your password here…"
        );
        assert!(
            sorted_entries(dir.path()).is_empty(),
            "init and ui write nothing"
        );

        // Copy and the hotkey action share the "nothing stored" path and
        // never touch the clipboard.
        let copy = abi_method(
            "invoke",
            json!({"action": "copy", "value": null, "now_ms": base}),
        );
        assert_eq!(copy["ok"], true);
        assert_eq!(copy["result"], ui["result"]);
        assert_eq!(
            copy["effects"],
            json!([{"type": "toast", "message": "No password stored", "kind": "info"}])
        );
        let hotkey = abi_method(
            "invoke",
            json!({"action": "hotkey-copy", "value": null, "now_ms": base + 1}),
        );
        assert_eq!(hotkey["ok"], true);
        assert_eq!(hotkey["effects"], copy["effects"]);

        // Enter on the password field / Save persist the Base64 form, clear
        // the input, and return the saved status and toast.
        let saved = abi_method(
            "invoke",
            json!({
                "action": "save",
                "value": null,
                "now_ms": base + 1_000,
                "inputs": {"password": "  :pat123  "}
            }),
        );
        assert_eq!(saved["ok"], true);
        assert_eq!(
            saved["effects"],
            json!([{"type": "toast", "message": "Password saved", "kind": "success"}])
        );
        let screen = &saved["result"];
        assert_eq!(screen["header_actions"][0]["disabled"], false);
        assert_eq!(
            screen["blocks"][0]["items"][0]["placeholder"],
            "Stored — type a new password"
        );
        assert_eq!(screen["blocks"][0]["items"][0]["value"], "");
        assert_eq!(
            screen["blocks"][1]["items"][0],
            json!({"id": "save", "label": "Save Password", "kind": "secondary", "disabled": false})
        );
        assert_eq!(
            screen["blocks"][1]["items"][1],
            json!({"id": "clear-stored", "label": "Clear Stored Password", "kind": "secondary", "disabled": false})
        );
        assert_eq!(
            screen["blocks"][2]["label"],
            "Password saved successfully! Use Ctrl+Shift+V to paste it."
        );
        assert_eq!(
            serde_json::from_str::<Value>(&fs::read_to_string(settings_path(dir.path())).unwrap())
                .unwrap(),
            json!({"schema_version": 1, "encoded_password": "OnBhdDEyMw=="})
        );
        assert!(
            !fs::read_to_string(settings_path(dir.path()))
                .unwrap()
                .contains(":pat123"),
            "the plaintext is never on disk"
        );
        assert_eq!(
            sorted_entries(dir.path()),
            vec!["settings.json".to_string()]
        );

        let tick = abi_method("tick", json!({"now_ms": base + 2_000}));
        assert_eq!(tick["ok"], true);
        assert_eq!(tick["effects"], json!([]));
        assert_eq!(
            tick["result"]["blocks"][1]["items"][0]["disabled"], false,
            "the cleared input leaves Save clickable on the next tick"
        );
        assert_eq!(
            tick["result"]["blocks"][2]["label"],
            "Password saved successfully! Use Ctrl+Shift+V to paste it."
        );

        // First Clear click arms for four seconds; a tick after the window
        // resets the button and status without a toast.
        let armed = abi_method(
            "invoke",
            json!({"action": "clear-stored", "value": null, "now_ms": base + 3_000}),
        );
        assert_eq!(armed["ok"], true);
        assert_eq!(armed["effects"], json!([]));
        assert_eq!(
            armed["result"]["blocks"][1]["items"][1]["label"],
            "Confirm clear?"
        );
        assert_eq!(
            armed["result"]["blocks"][2]["label"],
            "Click Clear again to remove the stored password."
        );
        let expired = abi_method("tick", json!({"now_ms": base + 7_000}));
        assert_eq!(expired["ok"], true);
        assert_eq!(expired["effects"], json!([]));
        assert_eq!(
            expired["result"]["blocks"][1]["items"][1]["label"],
            "Clear Stored Password"
        );
        assert_eq!(
            expired["result"]["blocks"][2]["label"],
            "Password is stored."
        );
        assert_eq!(
            serde_json::from_str::<Value>(&fs::read_to_string(settings_path(dir.path())).unwrap())
                .unwrap(),
            json!({"schema_version": 1, "encoded_password": "OnBhdDEyMw=="}),
            "expiry never clears the stored password"
        );

        // A second click inside the window clears the stored password.
        assert_eq!(
            abi_method(
                "invoke",
                json!({"action": "clear-stored", "value": null, "now_ms": base + 8_000}),
            )["ok"],
            true
        );
        let cleared = abi_method(
            "invoke",
            json!({"action": "clear-stored", "value": null, "now_ms": base + 9_000}),
        );
        assert_eq!(cleared["ok"], true);
        assert_eq!(
            cleared["effects"],
            json!([{"type": "toast", "message": "Password cleared", "kind": "success"}])
        );
        let screen = &cleared["result"];
        assert_eq!(screen["header_actions"][0]["disabled"], true);
        assert_eq!(
            screen["blocks"][0]["items"][0]["placeholder"],
            "Type your password here…"
        );
        assert_eq!(
            screen["blocks"][1]["items"][1],
            json!({"id": "clear-stored", "label": "Clear Stored Password", "kind": "secondary", "disabled": true})
        );
        assert_eq!(screen["blocks"][2]["label"], "Password cleared");
        assert_eq!(
            serde_json::from_str::<Value>(&fs::read_to_string(settings_path(dir.path())).unwrap())
                .unwrap(),
            json!({"schema_version": 1, "encoded_password": null})
        );

        let no_stored = abi_method(
            "invoke",
            json!({"action": "hotkey-copy", "value": null, "now_ms": base + 10_000}),
        );
        assert_eq!(
            no_stored["effects"],
            json!([{"type": "toast", "message": "No password stored", "kind": "info"}])
        );

        let shutdown = abi_method("shutdown", json!({}));
        assert_eq!(shutdown["ok"], true);
        assert_eq!(shutdown["result"], Value::Null);
        assert_eq!(shutdown["effects"], json!([]));
        assert_error(&abi_method("ui", json!({})), "shut down");
        assert_error(
            &abi_method("tick", json!({"now_ms": base + 11_000})),
            "shut down",
        );
        assert_error(
            &abi_method("invoke", json!({"action": "copy", "now_ms": base + 11_000})),
            "shut down",
        );
        assert_error(&abi_method("shutdown", json!({})), "shut down");
        assert_error(&abi_init(dir.path()), "shut down");

        // Simulate unloading and reloading the library: the cleared document
        // reopens as "no password stored yet".
        reset_session_for_test();
        let reinit = abi_init(dir.path());
        assert_eq!(reinit["ok"], true);
        assert_eq!(reinit["effects"], hotkey_effect());
        let resumed = abi_method("ui", json!({}));
        assert_eq!(resumed["ok"], true);
        assert_eq!(
            resumed["result"]["blocks"][2]["label"],
            "No password stored yet"
        );
        assert_eq!(
            sorted_entries(dir.path()),
            vec!["settings.json".to_string()]
        );
    }

    #[test]
    fn a_saved_password_survives_shutdown_and_reload() {
        let _guard = AbiGuard::new();
        let dir = TempDir::new("abi-reload");
        let base = 1_800_000_000_000_i64;
        assert_eq!(abi_init(dir.path())["ok"], true);
        let saved = abi_method(
            "invoke",
            json!({
                "action": "password",
                "value": "  survive-me  ",
                "now_ms": base
            }),
        );
        assert_eq!(saved["ok"], true);
        assert_eq!(
            saved["effects"],
            json!([{"type": "toast", "message": "Password saved", "kind": "success"}])
        );
        let shutdown = abi_method("shutdown", json!({}));
        assert_eq!(shutdown["ok"], true);
        assert_eq!(shutdown["result"], Value::Null);

        reset_session_for_test();
        let reinit = abi_init(dir.path());
        assert_eq!(reinit["effects"], hotkey_effect());
        let ui = abi_method("ui", json!({}));
        assert_eq!(ui["ok"], true);
        assert_eq!(ui["result"]["header_actions"][0]["disabled"], false);
        assert_eq!(
            ui["result"]["blocks"][0]["items"][0]["placeholder"],
            "Stored — type a new password"
        );
        assert_eq!(ui["result"]["blocks"][2]["label"], "Password is stored.");
        assert_eq!(
            serde_json::from_str::<Value>(&fs::read_to_string(settings_path(dir.path())).unwrap())
                .unwrap(),
            json!({"schema_version": 1, "encoded_password": "c3Vydml2ZS1tZQ=="})
        );
        assert_eq!(abi_method("shutdown", json!({}))["ok"], true);
    }

    #[test]
    fn malformed_requests_return_errors_and_do_not_mutate_state() {
        let _guard = AbiGuard::new();
        let dir = TempDir::new("abi-malformed");
        let base = 1_800_000_000_000_i64;
        assert_eq!(abi_init(dir.path())["ok"], true);
        let default_screen = abi_method("ui", json!({}));
        assert_eq!(default_screen["ok"], true);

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

        let errors = [
            (abi_method("nope", json!({})), "unknown method: nope"),
            (abi_method("ui", json!({"x": 1})), "ui takes no params"),
            (abi_method("tick", json!({})), "tick"),
            (abi_method("tick", json!({"now_ms": "later"})), "tick"),
            (
                abi_method("tick", json!({"now_ms": base, "extra": 1})),
                "tick",
            ),
            (abi_method("invoke", json!({"action": "copy"})), "invoke"),
            (
                abi_method("invoke", json!({"action": "copy", "now_ms": "later"})),
                "invoke",
            ),
            (
                abi_method(
                    "invoke",
                    json!({"action": "copy", "now_ms": base, "extra": 1}),
                ),
                "invoke",
            ),
            (
                abi_method("invoke", json!({"action": "nope", "now_ms": base})),
                "unknown action: nope",
            ),
            (
                abi_method(
                    "invoke",
                    json!({"action": "save", "now_ms": base, "inputs": "nope"}),
                ),
                "invoke",
            ),
            (
                abi_method("shutdown", json!({"x": 1})),
                "shutdown takes no params",
            ),
        ];
        for (response, fragment) in errors {
            assert_error(&response, fragment);
        }

        // Rejected requests changed nothing: same screen, still no file.
        assert_eq!(abi_method("ui", json!({})), default_screen);
        assert!(sorted_entries(dir.path()).is_empty());

        // An absent value is the same as null for buttons; with no stored
        // password copy answers with an info toast without touching the
        // clipboard.
        let copy_none = abi_method("invoke", json!({"action": "copy", "now_ms": base}));
        assert_eq!(copy_none["ok"], true);
        assert_eq!(
            copy_none["effects"],
            json!([{"type": "toast", "message": "No password stored", "kind": "info"}])
        );

        // A rejected action carrying inputs must not remember that text.
        assert_error(
            &abi_method(
                "invoke",
                json!({
                    "action": "nope",
                    "now_ms": base,
                    "inputs": {"password": "should-not-stick"}
                }),
            ),
            "unknown action: nope",
        );
        let empty_save = abi_method("invoke", json!({"action": "save", "now_ms": base}));
        assert_eq!(empty_save["ok"], true);
        assert!(empty_save["effects"].as_array().unwrap().is_empty());
        assert_eq!(
            empty_save["result"]["blocks"][2]["label"],
            "Please enter a password"
        );
        assert!(
            !settings_path(dir.path()).exists(),
            "an empty save writes nothing"
        );

        assert_eq!(abi_method("shutdown", json!({}))["ok"], true);
    }
}
