//! Formatters native plugin for Warp Station.
//!
//! The plugin owns the whole Formatters tool: one multiline input, four
//! operations (Base64 encode/decode, snake_case and PascalCase), a result log
//! and a session-only recent-results history. Station loads it into its own
//! process, drives it through the C ABI v1 exports below on one worker thread
//! and renders the declarative screen itself.
//!
//! Nothing is persisted: the mode, current text, result and history live in
//! memory for one session. The plugin never reads or writes a user folder and
//! ignores the `data_dir` passed to `init`.

mod clipboard;
mod ffi;
mod format;
mod history;
mod screen;

use std::sync::{Mutex, MutexGuard};

use serde_json::Value;

use crate::clipboard::{Clipboard, SystemClipboard};
use crate::ffi::{InitParams, InvokeParams, RequestEnvelope, TickParams, WarpPluginBuffer};
use crate::format::Mode;
use crate::history::History;
use crate::screen::{Effect, Screen, ToastKind};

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
    let _: InitParams = ffi::parse_params("init", request.params.clone())?;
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
    // The data directory is intentionally untouched: the tool keeps its whole
    // state in memory for the session.
    *session = Lifecycle::Active(Plugin::default());
    Ok(ffi::ok_response(&Value::Null, &[]))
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
    // The tool has no clock-driven behavior; the sample still has to be a
    // well-formed request.
    let _ = params.now_ms;
    let session = session_lock();
    let plugin = match &*session {
        Lifecycle::Active(plugin) => plugin,
        Lifecycle::Uninitialized => return Err(NOT_INITIALIZED.to_string()),
        Lifecycle::ShutDown => return Err(SHUT_DOWN.to_string()),
    };
    respond(&plugin.screen(), &[])
}

fn shutdown(request: &RequestEnvelope) -> Result<String, String> {
    ffi::ensure_no_params("shutdown", &request.params)?;
    let mut session = session_lock();
    match &*session {
        Lifecycle::Active(_) => {}
        Lifecycle::Uninitialized => return Err(NOT_INITIALIZED.to_string()),
        Lifecycle::ShutDown => return Err(SHUT_DOWN.to_string()),
    }
    *session = Lifecycle::ShutDown;
    Ok(ffi::ok_response(&Value::Null, &[]))
}

fn respond(screen: &Screen, effects: &[Effect]) -> Result<String, String> {
    let result = serde_json::to_value(screen)
        .map_err(|err| format!("could not serialize the current screen: {err}"))?;
    Ok(ffi::ok_response(&result, effects))
}

/// One invoked control: the Run button, the text input commit, a mode choice,
/// a history row (or its copy button), or the clear-history action.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Action {
    Run,
    Text,
    Mode(Mode),
    HistoryUse(usize),
    HistoryCopy(usize),
    ClearHistory,
}

impl Action {
    /// Validates the action id and the part of `value` the action requires,
    /// without touching any state.
    fn parse(name: &str, value: &Value) -> Result<Self, String> {
        if let Some(mode) = Mode::from_id(name) {
            return Ok(Self::Mode(mode));
        }
        match name {
            "run" => Ok(Self::Run),
            "text" => {
                if !value.is_null() && !value.is_string() {
                    return Err("action text expects a string value".to_string());
                }
                Ok(Self::Text)
            }
            "clear-history" => Ok(Self::ClearHistory),
            other => {
                if let Some(rest) = other.strip_prefix("history-use-") {
                    return parse_history_index(rest)
                        .map(Self::HistoryUse)
                        .ok_or_else(|| format!("unknown action: {other}"));
                }
                if let Some(rest) = other.strip_prefix("history-copy-") {
                    return parse_history_index(rest)
                        .map(Self::HistoryCopy)
                        .ok_or_else(|| format!("unknown action: {other}"));
                }
                Err(format!("unknown action: {other}"))
            }
        }
    }
}

fn parse_history_index(text: &str) -> Option<usize> {
    if text.is_empty() || !text.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    text.parse().ok()
}

/// The live plugin instance: the selected mode, current input text, last
/// result/error and the newest-first history.
struct Plugin {
    mode: Mode,
    text: String,
    output: String,
    history: History,
    clipboard: Box<dyn Clipboard>,
}

impl Default for Plugin {
    fn default() -> Self {
        Self::with_clipboard(Box::new(SystemClipboard))
    }
}

impl Plugin {
    fn with_clipboard(clipboard: Box<dyn Clipboard>) -> Self {
        Self {
            mode: Mode::DEFAULT,
            text: String::new(),
            output: String::new(),
            history: History::new(),
            clipboard,
        }
    }

    fn screen(&self) -> Screen {
        screen::build(self.mode, &self.text, &self.output, self.history.items())
    }

    fn invoke(&mut self, params: InvokeParams) -> Result<(Screen, Vec<Effect>), String> {
        let action = Action::parse(&params.action, &params.value)?;
        let _ = params.now_ms;

        // Reject an out-of-range history click before any state moves.
        if let Action::HistoryUse(index) | Action::HistoryCopy(index) = action
            && index >= self.history.len()
        {
            return Err(format!("history item {index} does not exist"));
        }

        // Every invoke carries the current text of the input fields when the
        // host has them, so Run and mode clicks see unsent edits too.
        if let Some(text) = params.inputs.get("text") {
            self.text = text.clone();
        }

        let mut effects = Vec::new();
        match action {
            Action::Run => self.run_conversion(),
            Action::Text => {
                // Older hosts send the committed input text only as `value`.
                if !params.inputs.contains_key("text")
                    && let Some(text) = params.value.as_str()
                {
                    self.text = text.to_string();
                }
                self.run_conversion();
            }
            Action::Mode(mode) => self.mode = mode,
            Action::HistoryUse(index) => {
                if let Some(value) = self.history.get(index).map(str::to_string) {
                    self.text = value;
                }
            }
            Action::HistoryCopy(index) => {
                if let Some(item) = self.history.get(index).map(str::to_string) {
                    effects.push(self.copy_to_clipboard(&item));
                }
            }
            Action::ClearHistory => self.history.clear(),
        }
        Ok((self.screen(), effects))
    }

    /// Converts the current text line by line. A blank input does nothing; a
    /// success clears the input and records the result, while an error only
    /// replaces the shown output.
    fn run_conversion(&mut self) {
        if self.text.trim().is_empty() {
            return;
        }
        match self.mode.run(&self.text) {
            Ok(result) => {
                self.output = result.clone();
                self.history.record(&result);
                self.text.clear();
            }
            Err(error) => self.output = error,
        }
    }

    fn copy_to_clipboard(&self, text: &str) -> Effect {
        match self.clipboard.copy(text) {
            Ok(()) => Effect::Toast {
                message: "Copied to clipboard".to_string(),
                kind: ToastKind::Success,
            },
            Err(error) => {
                let message = if error.trim().is_empty() {
                    "Clipboard copy failed".to_string()
                } else if error.contains("Clipboard copy failed") {
                    error
                } else {
                    format!("Clipboard copy failed: {error}")
                };
                Effect::Toast {
                    message,
                    kind: ToastKind::Error,
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clipboard::testing::FakeClipboard;
    use serde_json::json;
    use std::collections::BTreeMap;
    use std::sync::MutexGuard;

    fn plugin_with_fake() -> (Plugin, FakeClipboard) {
        let fake = FakeClipboard::new();
        let plugin = Plugin::with_clipboard(Box::new(fake.clone()));
        (plugin, fake)
    }

    fn invoke_params(action: &str, value: Value, inputs: &[(&str, &str)]) -> InvokeParams {
        InvokeParams {
            action: action.to_string(),
            value,
            now_ms: 1_700_000_000_000,
            inputs: inputs
                .iter()
                .map(|(key, text)| (key.to_string(), text.to_string()))
                .collect::<BTreeMap<_, _>>(),
        }
    }

    fn invoke_plugin(
        plugin: &mut Plugin,
        action: &str,
        value: Value,
        inputs: &[(&str, &str)],
    ) -> Result<(Screen, Vec<Effect>), String> {
        plugin.invoke(invoke_params(action, value, inputs))
    }

    fn screen_json(screen: &Screen) -> Value {
        serde_json::to_value(screen).unwrap()
    }

    fn invoke_screen(
        plugin: &mut Plugin,
        action: &str,
        value: Value,
        inputs: &[(&str, &str)],
    ) -> Value {
        let (screen, effects) = invoke_plugin(plugin, action, value, inputs).expect("invoke ok");
        assert!(effects.is_empty(), "unexpected effects: {effects:?}");
        screen_json(&screen)
    }

    #[test]
    fn a_fresh_plugin_starts_empty_and_run_uses_the_current_inputs() {
        let (mut plugin, fake) = plugin_with_fake();
        let initial = screen_json(&plugin.screen());
        assert_eq!(
            initial,
            screen_json(&screen::build(Mode::Base64Encode, "", "", &[]))
        );
        assert_eq!(
            initial["header_actions"][0].get("disabled"),
            None,
            "Run stays clickable while the field is empty"
        );
        assert_eq!(initial["blocks"][2]["lines"], json!([]));

        let screen = invoke_screen(
            &mut plugin,
            "run",
            Value::Null,
            &[("text", "hello warp-station")],
        );
        assert_eq!(screen["blocks"][1]["items"][0]["value"], "");
        assert_eq!(
            screen["blocks"][2]["lines"],
            json!(["aGVsbG8gd2FycC1zdGF0aW9u"])
        );
        assert_eq!(
            screen["blocks"][3],
            json!({"type": "markdown", "text": "Recent"})
        );
        assert_eq!(
            screen["blocks"][4]["items"][0]["title"],
            "aGVsbG8gd2FycC1zdGF0aW9u"
        );
        assert_eq!(screen["blocks"][4]["items"][0]["action"], "history-use-0");
        assert_eq!(
            screen["blocks"][4]["items"][0]["buttons"],
            json!([{"id": "history-copy-0", "label": "copy"}])
        );
        assert_eq!(
            screen["blocks"][5]["items"],
            json!([{"id": "clear-history", "label": "Clear history"}])
        );
        assert_eq!(
            screen["header_actions"][0].get("disabled"),
            None,
            "Run stays clickable after a successful run clears the field"
        );
        assert!(fake.copied().is_empty());
    }

    #[test]
    fn text_submit_runs_from_value_without_inputs_and_from_inputs() {
        let (mut plugin, _) = plugin_with_fake();
        let screen = invoke_screen(&mut plugin, "text", json!("abc"), &[]);
        assert_eq!(screen["blocks"][2]["lines"], json!(["YWJj"]));
        assert_eq!(screen["blocks"][1]["items"][0]["value"], "");
        assert_eq!(screen["blocks"][4]["items"][0]["title"], "YWJj");

        // When the host sends the inputs map, its current text wins.
        let (mut plugin, _) = plugin_with_fake();
        let screen = invoke_screen(&mut plugin, "text", json!("ignored"), &[("text", "a")]);
        assert_eq!(screen["blocks"][2]["lines"], json!(["YQ=="]));

        // A null value is fine when the inputs map carries the text.
        let (mut plugin, _) = plugin_with_fake();
        let screen = invoke_screen(&mut plugin, "text", Value::Null, &[("text", "a")]);
        assert_eq!(screen["blocks"][2]["lines"], json!(["YQ=="]));

        let (mut plugin, _) = plugin_with_fake();
        let error = invoke_plugin(&mut plugin, "text", json!(5), &[]).unwrap_err();
        assert!(error.contains("action text"), "{error}");
        let error = invoke_plugin(&mut plugin, "text", json!(true), &[]).unwrap_err();
        assert!(error.contains("action text"), "{error}");
    }

    #[test]
    fn empty_or_whitespace_input_does_nothing() {
        let (mut plugin, _) = plugin_with_fake();
        let before = screen_json(&plugin.screen());
        let (screen, effects) =
            invoke_plugin(&mut plugin, "run", Value::Null, &[]).expect("blank run is a no-op");
        assert!(effects.is_empty());
        assert_eq!(screen_json(&screen), before);
        assert!(plugin.history.items().is_empty());

        invoke_screen(&mut plugin, "run", Value::Null, &[("text", "a")]);
        let before = screen_json(&plugin.screen());
        let (screen, effects) =
            invoke_plugin(&mut plugin, "run", Value::Null, &[("text", "   \n\t")])
                .expect("blank run is a no-op");
        assert!(effects.is_empty());
        let after = screen_json(&screen);
        assert_eq!(after["blocks"][1]["items"][0]["value"], "   \n\t");
        assert_eq!(after["blocks"][2], before["blocks"][2]);
        assert_eq!(after["blocks"][4], before["blocks"][4]);
        assert_eq!(after["blocks"][5], before["blocks"][5]);
        assert_eq!(plugin.history.items(), ["YQ=="]);
    }

    #[test]
    fn success_clears_the_input_and_failure_keeps_input_and_history() {
        let (mut plugin, _) = plugin_with_fake();
        invoke_screen(&mut plugin, "run", Value::Null, &[("text", "a")]);
        assert_eq!(plugin.history.items(), ["YQ=="]);
        assert_eq!(plugin.text, "");
        assert_eq!(plugin.output, "YQ==");

        let mode_screen = invoke_screen(
            &mut plugin,
            "mode-base64-decode",
            Value::Null,
            &[("text", "not@base64!")],
        );
        assert_eq!(mode_screen["blocks"][0]["items"][1]["selected"], true);
        assert_eq!(mode_screen["blocks"][1]["items"][0]["value"], "not@base64!");
        assert_eq!(mode_screen["blocks"][2]["lines"], json!(["YQ=="]));
        assert_eq!(plugin.history.items(), ["YQ=="]);

        let error_screen =
            invoke_screen(&mut plugin, "run", Value::Null, &[("text", "not@base64!")]);
        assert_eq!(
            error_screen["blocks"][2]["lines"],
            json!(["[Invalid Base64: not@base64!]"])
        );
        assert_eq!(
            error_screen["blocks"][1]["items"][0]["value"],
            "not@base64!"
        );
        assert_eq!(plugin.history.items(), ["YQ=="]);
        assert_eq!(error_screen["blocks"][4]["items"][0]["title"], "YQ==");

        let success_screen = invoke_screen(&mut plugin, "run", Value::Null, &[("text", " YQ== ")]);
        assert_eq!(success_screen["blocks"][1]["items"][0]["value"], "");
        assert_eq!(success_screen["blocks"][2]["lines"], json!(["a"]));
        assert_eq!(plugin.history.items(), ["a", "YQ=="]);
        assert_eq!(success_screen["blocks"][4]["items"][0]["title"], "a");
        assert_eq!(success_screen["blocks"][4]["items"][1]["title"], "YQ==");
    }

    #[test]
    fn mode_changes_keep_input_output_and_history() {
        let (mut plugin, _) = plugin_with_fake();
        invoke_screen(&mut plugin, "run", Value::Null, &[("text", "abc")]);
        assert_eq!(plugin.history.items(), ["YWJj"]);

        let screen = invoke_screen(
            &mut plugin,
            "mode-snake",
            Value::Null,
            &[("text", "keep me")],
        );
        assert_eq!(screen["blocks"][1]["items"][0]["value"], "keep me");
        assert_eq!(screen["blocks"][2]["lines"], json!(["YWJj"]));
        assert_eq!(plugin.history.items(), ["YWJj"]);

        for mode in Mode::ALL {
            let screen = invoke_screen(&mut plugin, mode.id(), Value::Null, &[]);
            let items = screen["blocks"][0]["items"].as_array().unwrap();
            let selected: Vec<&str> = items
                .iter()
                .filter(|item| item["selected"] == true)
                .map(|item| item["id"].as_str().unwrap())
                .collect();
            assert_eq!(selected, [mode.id()]);
            assert_eq!(screen["blocks"][1]["items"][0]["value"], "keep me");
            assert_eq!(screen["blocks"][2]["lines"], json!(["YWJj"]));
            assert_eq!(plugin.history.items(), ["YWJj"]);
        }
    }

    #[test]
    fn snake_and_pascal_modes_convert_through_invoke() {
        let (mut plugin, _) = plugin_with_fake();
        invoke_screen(&mut plugin, "mode-snake", Value::Null, &[]);
        let screen = invoke_screen(
            &mut plugin,
            "run",
            Value::Null,
            &[("text", "DeviceIdentifier\nFooBar")],
        );
        assert_eq!(
            screen["blocks"][2]["lines"],
            json!(["device_identifier", "foo_bar"])
        );
        assert_eq!(screen["blocks"][1]["items"][0]["value"], "");
        assert_eq!(plugin.history.items(), ["device_identifier", "foo_bar"]);

        invoke_screen(&mut plugin, "mode-pascal", Value::Null, &[]);
        let screen = invoke_screen(
            &mut plugin,
            "run",
            Value::Null,
            &[("text", "device_identifier\nhello world")],
        );
        assert_eq!(
            screen["blocks"][2]["lines"],
            json!(["DeviceIdentifier", "HelloWorld"])
        );
        assert_eq!(
            plugin.history.items(),
            [
                "DeviceIdentifier",
                "HelloWorld",
                "device_identifier",
                "foo_bar"
            ]
        );
    }

    #[test]
    fn run_without_inputs_uses_the_stored_text() {
        let (mut plugin, _) = plugin_with_fake();
        invoke_screen(&mut plugin, "mode-base64-decode", Value::Null, &[]);
        invoke_screen(&mut plugin, "run", Value::Null, &[("text", "not@base64!")]);
        assert_eq!(plugin.text, "not@base64!");

        invoke_screen(&mut plugin, "mode-base64-encode", Value::Null, &[]);
        let screen = invoke_screen(&mut plugin, "run", Value::Null, &[]);
        assert_eq!(
            screen["blocks"][2]["lines"],
            json!([encode_bytes(b"not@base64!")])
        );
        assert_eq!(plugin.text, "");
        assert_eq!(plugin.output, encode_bytes(b"not@base64!"));
    }

    #[test]
    fn history_use_loads_the_selected_row_without_changing_output() {
        let (mut plugin, _) = plugin_with_fake();
        invoke_screen(&mut plugin, "run", Value::Null, &[("text", "a\nb")]);
        assert_eq!(plugin.history.items(), ["YQ==", "Yg=="]);
        let output_before = plugin.output.clone();

        let screen = invoke_screen(
            &mut plugin,
            "history-use-1",
            Value::Null,
            &[("text", "draft")],
        );
        assert_eq!(screen["blocks"][1]["items"][0]["value"], "Yg==");
        assert_eq!(screen["blocks"][2]["lines"], json!(["YQ==", "Yg=="]));
        assert_eq!(plugin.output, output_before);
        assert_eq!(plugin.history.items(), ["YQ==", "Yg=="]);
        assert_eq!(plugin.mode, Mode::Base64Encode);

        let before = screen_json(&plugin.screen());
        for action in [
            "history-use-2",
            "history-copy-2",
            "history-use-x",
            "history-use-",
        ] {
            let error = invoke_plugin(&mut plugin, action, Value::Null, &[("text", "changed")])
                .unwrap_err();
            assert!(
                error.contains("does not exist") || error.contains("unknown action"),
                "{action}: {error}"
            );
            assert_eq!(
                plugin.text, "Yg==",
                "an invalid invoke leaves the input alone"
            );
            assert_eq!(screen_json(&plugin.screen()), before);
        }
    }

    #[test]
    fn history_copy_writes_the_selected_row_and_toasts() {
        let (mut plugin, fake) = plugin_with_fake();
        invoke_screen(&mut plugin, "run", Value::Null, &[("text", "a\nb")]);

        let (screen, effects) = invoke_plugin(
            &mut plugin,
            "history-copy-1",
            Value::Null,
            &[("text", "draft")],
        )
        .expect("copy invokes");
        assert_eq!(
            effects,
            [Effect::Toast {
                message: "Copied to clipboard".to_string(),
                kind: ToastKind::Success,
            }]
        );
        assert_eq!(fake.copied(), ["Yg=="]);
        assert_eq!(
            screen_json(&screen)["blocks"][1]["items"][0]["value"],
            "draft"
        );
        assert_eq!(plugin.output, "YQ==\nYg==");
        assert_eq!(plugin.history.items(), ["YQ==", "Yg=="]);

        fake.set_failure("Clipboard copy failed (wl-copy not installed)");
        let (screen, effects) =
            invoke_plugin(&mut plugin, "history-copy-0", Value::Null, &[]).expect("copy invokes");
        assert_eq!(
            effects,
            [Effect::Toast {
                message: "Clipboard copy failed (wl-copy not installed)".to_string(),
                kind: ToastKind::Error,
            }]
        );
        assert_eq!(fake.copied(), ["Yg=="]);
        assert_eq!(plugin.output, "YQ==\nYg==");
        assert_eq!(plugin.history.items(), ["YQ==", "Yg=="]);
        assert_eq!(
            screen_json(&screen)["blocks"][2]["lines"],
            json!(["YQ==", "Yg=="])
        );

        let failing = FakeClipboard::failing("boom");
        let mut plugin = Plugin::with_clipboard(Box::new(failing.clone()));
        invoke_screen(&mut plugin, "run", Value::Null, &[("text", "a")]);
        let (_, effects) =
            invoke_plugin(&mut plugin, "history-copy-0", Value::Null, &[]).expect("copy invokes");
        match &effects[..] {
            [Effect::Toast { message, kind }] => {
                assert_eq!(*kind, ToastKind::Error);
                assert!(
                    message.starts_with("Clipboard copy failed"),
                    "message: {message}"
                );
                assert!(message.contains("boom"), "message: {message}");
            }
            other => panic!("expected one error toast, got {other:?}"),
        }
        assert!(failing.copied().is_empty());
    }

    #[test]
    fn clear_history_removes_only_the_history_blocks() {
        let (mut plugin, _) = plugin_with_fake();
        invoke_screen(&mut plugin, "run", Value::Null, &[("text", "a")]);

        let screen = invoke_screen(
            &mut plugin,
            "clear-history",
            Value::Null,
            &[("text", "typed")],
        );
        let blocks = screen["blocks"].as_array().unwrap();
        assert_eq!(blocks.len(), 3);
        assert_eq!(blocks[0]["type"], "choices");
        assert_eq!(blocks[1]["items"][0]["value"], "typed");
        assert_eq!(blocks[2]["lines"], json!(["YQ=="]));
        assert!(screen.get("header_actions").is_some());
        assert!(plugin.history.items().is_empty());
        assert_eq!(plugin.output, "YQ==");
        assert_eq!(plugin.text, "typed");
    }

    #[test]
    fn batch_results_are_joined_newest_first_and_capped_at_one_hundred() {
        let (mut plugin, _) = plugin_with_fake();
        let screen = invoke_screen(&mut plugin, "run", Value::Null, &[("text", "a\n\n  \nb")]);
        assert_eq!(screen["blocks"][2]["lines"], json!(["YQ==", "Yg=="]));
        assert_eq!(plugin.history.items(), ["YQ==", "Yg=="]);

        let batch: String = (0..120).map(|n| format!("{n}\n")).collect();
        let screen = invoke_screen(&mut plugin, "run", Value::Null, &[("text", &batch)]);
        assert_eq!(screen["blocks"][2]["lines"].as_array().unwrap().len(), 120);
        assert_eq!(plugin.history.len(), 100);
        assert_eq!(plugin.history.items()[0], encode_bytes(b"0"));
        assert_eq!(plugin.history.items()[99], encode_bytes(b"99"));
        assert_eq!(plugin.history.items()[0], "MA==");
        assert_eq!(plugin.history.items()[99], "OTk=");
        let rows = screen["blocks"][4]["items"].as_array().unwrap();
        assert_eq!(rows.len(), 100);
        assert_eq!(rows[0]["id"], "history-0");
        assert_eq!(rows[99]["id"], "history-99");
    }

    #[test]
    fn unknown_actions_are_rejected_without_touching_state() {
        let (mut plugin, _) = plugin_with_fake();
        invoke_screen(&mut plugin, "run", Value::Null, &[("text", "a")]);
        let before = screen_json(&plugin.screen());

        let error =
            invoke_plugin(&mut plugin, "bogus", Value::Null, &[("text", "changed")]).unwrap_err();
        assert_eq!(error, "unknown action: bogus");
        assert_eq!(plugin.text, "");
        assert_eq!(screen_json(&plugin.screen()), before);
    }

    // ---- C ABI -----------------------------------------------------------------

    use crate::format::encode_bytes;

    static ABI_TEST_LOCK: Mutex<()> = Mutex::new(());

    fn abi_guard() -> MutexGuard<'static, ()> {
        let guard = ABI_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        *session_lock() = Lifecycle::Uninitialized;
        guard
    }

    fn read_and_free(response: WarpPluginBuffer) -> Value {
        assert!(!response.ptr.is_null(), "response buffer is null");
        let bytes = unsafe { std::slice::from_raw_parts(response.ptr, response.len) };
        let value: Value = serde_json::from_slice(bytes).expect("response is JSON");
        warp_plugin_free(response);
        value
    }

    fn call_abi(request: &str) -> Value {
        let response = unsafe { warp_plugin_call(request.as_ptr(), request.len()) };
        read_and_free(response)
    }

    fn unique_data_dir() -> std::path::PathBuf {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let index = NEXT.fetch_add(1, Ordering::Relaxed);
        std::env::temp_dir().join(format!(
            "warp-formatters-test-{}-{index}",
            std::process::id()
        ))
    }

    fn init_abi(data_dir: &std::path::Path) -> Value {
        let request = json!({
            "method": "init",
            "params": {
                "plugin_id": "formatters",
                "package_dir": "/tmp/formatters-pkg",
                "data_dir": data_dir.to_string_lossy(),
            }
        })
        .to_string();
        call_abi(&request)
    }

    #[test]
    fn abi_version_is_one() {
        assert_eq!(ABI_VERSION, 1);
        assert_eq!(warp_plugin_abi_version(), 1);
    }

    #[test]
    fn plugin_manifest_matches_the_tools_package() {
        let manifest: Value =
            serde_json::from_str(include_str!("../plugin.json")).expect("manifest is JSON");
        assert_eq!(
            manifest,
            json!({
                "schema_version": 1,
                "id": "formatters",
                "name": "Formatters",
                "description": "Base64 and case conversion",
                "version": "1.0.0",
                "surface": "tools",
                "library": {
                    "linux": "lib/libformatters.so",
                    "windows": "lib/formatters.dll"
                },
                "abi_version": 1
            })
        );
    }

    #[test]
    fn malformed_requests_become_error_envelopes() {
        let _guard = abi_guard();

        let empty = call_abi("");
        assert_eq!(empty["ok"], false);
        assert_eq!(empty["error"], "request is empty");

        let malformed = call_abi("{ not json");
        assert_eq!(malformed["ok"], false);
        assert!(
            malformed["error"]
                .as_str()
                .unwrap()
                .contains("invalid request")
        );

        let extra = call_abi(r#"{"method":"ui","params":{},"extra":1}"#);
        assert_eq!(extra["ok"], false);

        let unknown = call_abi(r#"{"method":"nope","params":{}}"#);
        assert_eq!(unknown["ok"], false);
        assert_eq!(unknown["error"], "unknown method: nope");

        let bad_ui = call_abi(r#"{"method":"ui","params":{"x":1}}"#);
        assert_eq!(bad_ui["error"], "ui takes no params");

        let bad_init = call_abi(r#"{"method":"init","params":{}}"#);
        assert!(
            bad_init["error"]
                .as_str()
                .unwrap()
                .contains("invalid params for init")
        );

        let bad_tick = call_abi(r#"{"method":"tick","params":{}}"#);
        assert!(
            bad_tick["error"]
                .as_str()
                .unwrap()
                .contains("invalid params for tick")
        );

        let bad_invoke = call_abi(
            r#"{"method":"invoke","params":{"action":"run","value":null,"now_ms":1,"inputs":{"text":5}}}"#,
        );
        assert_eq!(bad_invoke["ok"], false);
        assert!(
            bad_invoke["error"]
                .as_str()
                .unwrap()
                .contains("invalid params for invoke")
        );

        let bad_utf8 = [0xff_u8, 0xfe];
        let response = unsafe { warp_plugin_call(bad_utf8.as_ptr(), bad_utf8.len()) };
        let value = read_and_free(response);
        assert_eq!(value["ok"], false);
        assert!(value["error"].as_str().unwrap().contains("not valid UTF-8"));

        let null_empty = unsafe { warp_plugin_call(std::ptr::null(), 0) };
        let value = read_and_free(null_empty);
        assert_eq!(value["ok"], false);
        assert_eq!(value["error"], "request is empty");

        let null_len = unsafe { warp_plugin_call(std::ptr::null(), 5) };
        let value = read_and_free(null_len);
        assert_eq!(value["ok"], false);
        assert_eq!(value["error"], "request pointer is null");
    }

    #[test]
    fn the_abi_lifecycle_init_ui_invoke_tick_shutdown() {
        let _guard = abi_guard();

        let before_init = [
            r#"{"method":"ui","params":{}}"#,
            r#"{"method":"invoke","params":{"action":"run","value":null,"now_ms":1}}"#,
            r#"{"method":"tick","params":{"now_ms":1}}"#,
            r#"{"method":"shutdown","params":{}}"#,
        ];
        for request in before_init {
            let value = call_abi(request);
            assert_eq!(value["ok"], false, "{request}");
            assert_eq!(value["error"], "plugin is not initialized", "{request}");
        }

        let data_dir = unique_data_dir();
        let existed = data_dir.exists();
        let init = init_abi(&data_dir);
        assert_eq!(init, json!({"ok": true, "result": null, "effects": []}));
        assert_eq!(data_dir.exists(), existed, "init must not create data_dir");

        let twice = init_abi(&data_dir);
        assert_eq!(twice["ok"], false);
        assert_eq!(twice["error"], "plugin is already initialized");

        let ui = call_abi(r#"{"method":"ui","params":{}}"#);
        assert_eq!(ui["ok"], true);
        assert_eq!(ui["effects"], json!([]));
        assert_eq!(ui["result"]["header_actions"][0]["id"], "run");
        assert_eq!(
            ui["result"]["header_actions"][0].get("disabled"),
            None,
            "Run is clickable on the initial empty screen"
        );
        assert_eq!(ui["result"]["blocks"][0]["type"], "choices");
        assert_eq!(ui["result"]["blocks"][1]["items"][0]["id"], "text");
        assert_eq!(ui["result"]["blocks"][2]["type"], "log");

        let run = call_abi(
            r#"{"method":"invoke","params":{"action":"run","value":null,"now_ms":42,"inputs":{"text":"a"}}}"#,
        );
        assert_eq!(run["ok"], true);
        assert_eq!(run["effects"], json!([]));
        assert_eq!(run["result"]["blocks"][1]["items"][0]["value"], "");
        assert_eq!(run["result"]["blocks"][2]["lines"], json!(["YQ=="]));
        assert_eq!(run["result"]["blocks"][4]["items"][0]["title"], "YQ==");

        let tick = call_abi(r#"{"method":"tick","params":{"now_ms":43}}"#);
        assert_eq!(tick["ok"], true);
        assert_eq!(tick["effects"], json!([]));
        assert_eq!(tick["result"], run["result"], "tick is a no-op");

        let shutdown = call_abi(r#"{"method":"shutdown","params":{}}"#);
        assert_eq!(shutdown, json!({"ok": true, "result": null, "effects": []}));

        let after_shutdown = [
            (
                r#"{"method":"ui","params":{}}"#,
                "plugin has been shut down",
            ),
            (
                r#"{"method":"invoke","params":{"action":"run","value":null,"now_ms":44}}"#,
                "plugin has been shut down",
            ),
            (
                r#"{"method":"tick","params":{"now_ms":44}}"#,
                "plugin has been shut down",
            ),
            (
                r#"{"method":"shutdown","params":{}}"#,
                "plugin has been shut down",
            ),
        ];
        for (request, expected) in after_shutdown {
            let value = call_abi(request);
            assert_eq!(value["ok"], false, "{request}");
            assert_eq!(value["error"], expected, "{request}");
        }
        let init_after = init_abi(&data_dir);
        assert_eq!(init_after["ok"], false);
        assert!(
            init_after["error"]
                .as_str()
                .unwrap()
                .contains("not allowed after shutdown")
        );
    }

    #[test]
    fn abi_invoke_text_commit_and_mode_click_without_inputs() {
        let _guard = abi_guard();
        let data_dir = unique_data_dir();
        assert_eq!(init_abi(&data_dir)["ok"], true);

        // An older host sends the committed text only as `value`.
        let text =
            call_abi(r#"{"method":"invoke","params":{"action":"text","value":"a","now_ms":1}}"#);
        assert_eq!(text["ok"], true);
        assert_eq!(text["result"]["blocks"][2]["lines"], json!(["YQ=="]));

        let mode = call_abi(
            r#"{"method":"invoke","params":{"action":"mode-base64-decode","value":null,"now_ms":2,"inputs":{"text":"keep"}}}"#,
        );
        assert_eq!(mode["ok"], true);
        assert_eq!(mode["result"]["blocks"][0]["items"][1]["selected"], true);
        assert_eq!(mode["result"]["blocks"][1]["items"][0]["value"], "keep");
        assert_eq!(mode["result"]["blocks"][2]["lines"], json!(["YQ=="]));
        assert_eq!(mode["result"]["blocks"][4]["items"][0]["title"], "YQ==");

        let error =
            call_abi(r#"{"method":"invoke","params":{"action":"bogus","value":null,"now_ms":3}}"#);
        assert_eq!(error["ok"], false);
        assert_eq!(error["error"], "unknown action: bogus");

        let shutdown = call_abi(r#"{"method":"shutdown","params":{}}"#);
        assert_eq!(shutdown["ok"], true);
    }
}
