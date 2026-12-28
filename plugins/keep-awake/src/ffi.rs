//! The C ABI's request/response envelope, buffer ownership and panic boundary.
//!
//! The exported functions live in `lib.rs`; this module holds everything that
//! must not leak across the FFI border: the `#[repr(C)]` buffer type, the
//! allocation/free pair, request UTF-8 and JSON parsing, and the response
//! envelope serialization. Every failure becomes an `{"ok":false,"error":...}`
//! envelope; a panic is caught and reported the same way, never unwound into
//! the host.

use std::collections::BTreeMap;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::screen::Effect;

/// The response buffer the host receives from `warp_plugin_call`.
#[repr(C)]
pub struct WarpPluginBuffer {
    pub ptr: *mut u8,
    pub len: usize,
}

/// The request envelope: `{"method": "...", "params": {...}}`.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RequestEnvelope {
    pub method: String,
    #[serde(default)]
    pub params: Value,
}

/// `init` parameters. `plugin_id` and `package_dir` are part of the contract
/// and required, though this plugin uses neither: it owns no assets and its
/// data lives entirely under `data_dir`.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InitParams {
    #[serde(rename = "plugin_id")]
    pub _plugin_id: String,
    #[serde(rename = "package_dir")]
    pub _package_dir: String,
    pub data_dir: String,
}

/// `invoke` parameters. The page's only action is the toggle button, whose
/// value is null. `inputs` is part of the shared invoke request shape (the
/// host adds it only for screens that declare inputs); this plugin has none,
/// so it accepts and ignores the map.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InvokeParams {
    pub action: String,
    #[serde(default)]
    pub value: Value,
    #[serde(rename = "now_ms")]
    pub _now_ms: i64,
    #[serde(default, rename = "inputs")]
    pub _inputs: Option<BTreeMap<String, String>>,
}

/// `tick` parameters.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TickParams {
    #[serde(rename = "now_ms")]
    pub _now_ms: i64,
}

#[derive(Serialize)]
struct OkEnvelope<'a> {
    ok: bool,
    result: &'a Value,
    effects: &'a [Effect],
}

#[derive(Serialize)]
struct ErrorEnvelope<'a> {
    ok: bool,
    error: &'a str,
}

/// A failure envelope. The message is shown to the user.
pub fn error_response(message: &str) -> String {
    serde_json::to_string(&ErrorEnvelope {
        ok: false,
        error: message,
    })
    .unwrap_or_else(|_| "{\"ok\":false,\"error\":\"could not serialize the error\"}".to_string())
}

/// A success envelope with the current screen (or `null`) and ordered effects.
pub fn ok_response(result: &Value, effects: &[Effect]) -> String {
    serde_json::to_string(&OkEnvelope {
        ok: true,
        result,
        effects,
    })
    .unwrap_or_else(|_| error_response("could not serialize the response"))
}

/// Reads the request bytes as UTF-8. A null pointer with a non-zero length is
/// an error instead of a dereference.
///
/// # Safety
///
/// `ptr` must be null or point to `len` readable bytes for the duration of
/// the call.
pub unsafe fn request_text<'a>(ptr: *const u8, len: usize) -> Result<&'a str, String> {
    if ptr.is_null() {
        return if len == 0 {
            Ok("")
        } else {
            Err("request pointer is null".to_string())
        };
    }
    // SAFETY: the caller guarantees `ptr` is valid for `len` bytes; the
    // returned slice is only used while the request buffer is alive.
    let bytes = unsafe { std::slice::from_raw_parts(ptr, len) };
    std::str::from_utf8(bytes).map_err(|_| "request is not valid UTF-8".to_string())
}

/// Parses the request envelope, rejecting unknown top-level fields.
pub fn parse_request(text: &str) -> Result<RequestEnvelope, String> {
    if text.trim().is_empty() {
        return Err("request is empty".to_string());
    }
    serde_json::from_str::<RequestEnvelope>(text).map_err(|err| format!("invalid request: {err}"))
}

/// Deserializes a method's params, naming the method in the error.
pub fn parse_params<T: DeserializeOwned>(method: &str, params: Value) -> Result<T, String> {
    serde_json::from_value(params).map_err(|err| format!("invalid params for {method}: {err}"))
}

/// `ui` and `shutdown` take no parameters: an absent/null params field or an
/// empty object is accepted, anything else is rejected.
pub fn ensure_no_params(method: &str, params: &Value) -> Result<(), String> {
    match params {
        Value::Null => Ok(()),
        Value::Object(map) if map.is_empty() => Ok(()),
        _ => Err(format!("{method} takes no params")),
    }
}

/// Allocates the response bytes the host later frees through
/// `warp_plugin_free`. The buffer is a boxed byte slice, so its pointer and
/// length come from one allocation.
pub fn buffer_from_bytes(bytes: Vec<u8>) -> WarpPluginBuffer {
    let boxed = bytes.into_boxed_slice();
    let len = boxed.len();
    let ptr = Box::into_raw(boxed) as *mut u8;
    WarpPluginBuffer { ptr, len }
}

/// Frees a buffer returned by `buffer_from_bytes`.
///
/// # Safety
///
/// `buffer` must be a buffer returned by `buffer_from_bytes` that has not
/// already been freed.
pub unsafe fn free_buffer(buffer: WarpPluginBuffer) {
    if buffer.ptr.is_null() {
        return;
    }
    let slice = std::ptr::slice_from_raw_parts_mut(buffer.ptr, buffer.len);
    // SAFETY: the pointer and length are the ones `Box::into_raw` produced
    // for the boxed slice in `buffer_from_bytes`.
    drop(unsafe { Box::from_raw(slice) });
}

/// Runs a request handler behind a panic boundary. A panic that would cross
/// the C ABI is caught and becomes an error envelope instead.
pub fn catch_panic<F>(handler: F) -> String
where
    F: FnOnce() -> String,
{
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(handler)) {
        Ok(response) => response,
        Err(_) => error_response("plugin panicked while handling the request"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::screen::error_toast;
    use serde_json::json;

    #[test]
    fn request_text_decodes_utf8_and_rejects_bad_pointers_or_encoding() {
        let text = "hello";
        let decoded = unsafe { request_text(text.as_ptr(), text.len()) }.unwrap();
        assert_eq!(decoded, "hello");

        let empty = unsafe { request_text(std::ptr::null(), 0) }.unwrap();
        assert_eq!(empty, "");
        assert!(unsafe { request_text(std::ptr::null(), 3) }.is_err());

        let bad = [0xff_u8, 0xfe];
        assert!(unsafe { request_text(bad.as_ptr(), bad.len()) }.is_err());
    }

    #[test]
    fn the_request_envelope_requires_a_method_and_closed_fields() {
        let parsed = parse_request(r#"{"method":"ui","params":{}}"#).unwrap();
        assert_eq!(parsed.method, "ui");
        assert_eq!(parsed.params, json!({}));

        let without_params = parse_request(r#"{"method":"shutdown"}"#).unwrap();
        assert_eq!(without_params.params, Value::Null);

        assert!(parse_request("").is_err());
        assert!(parse_request("   ").is_err());
        assert!(parse_request("{ not json").is_err());
        assert!(parse_request("[]").is_err());
        assert!(parse_request(r#"{"method":"ui","extra":1}"#).is_err());
        assert!(parse_request(r#"{"params":{}}"#).is_err());
        assert!(parse_request(r#"{"method":7}"#).is_err());
    }

    #[test]
    fn method_params_are_parsed_closed_and_named_in_errors() {
        let init: InitParams = parse_params(
            "init",
            json!({
                "plugin_id": "keep-awake",
                "package_dir": "/tmp/pkg",
                "data_dir": "/tmp/data"
            }),
        )
        .unwrap();
        assert_eq!(init._plugin_id, "keep-awake");
        assert_eq!(init._package_dir, "/tmp/pkg");
        assert_eq!(init.data_dir, "/tmp/data");
        assert!(parse_params::<InitParams>("init", json!({"data_dir": "/tmp"})).is_err());
        assert!(
            parse_params::<InitParams>(
                "init",
                json!({
                    "plugin_id": "keep-awake",
                    "package_dir": "/tmp/pkg",
                    "data_dir": "/tmp/data",
                    "extra": 1
                }),
            )
            .is_err()
        );

        let invoke: InvokeParams =
            parse_params("invoke", json!({"action": "toggle", "now_ms": 1000})).unwrap();
        assert_eq!(invoke.action, "toggle");
        assert_eq!(invoke.value, Value::Null, "an absent value is null");
        assert_eq!(invoke._now_ms, 1000);
        assert!(invoke._inputs.is_none());

        let with_inputs: InvokeParams = parse_params(
            "invoke",
            json!({
                "action": "toggle",
                "value": null,
                "now_ms": 1000,
                "inputs": {"folder": "  /tmp  "}
            }),
        )
        .unwrap();
        assert_eq!(
            with_inputs
                ._inputs
                .as_ref()
                .and_then(|inputs| inputs.get("folder"))
                .map(String::as_str),
            Some("  /tmp  ")
        );

        for bad in [
            json!({"action": "toggle"}),
            json!({"action": "toggle", "now_ms": "soon"}),
            json!({"action": "toggle", "now_ms": 1000, "extra": 1}),
            json!({"action": "toggle", "now_ms": 1000, "inputs": ["x"]}),
            json!({"action": "toggle", "now_ms": 1000, "inputs": {"folder": 1}}),
        ] {
            assert!(
                parse_params::<InvokeParams>("invoke", bad.clone()).is_err(),
                "{bad}"
            );
        }

        let tick: TickParams = parse_params("tick", json!({"now_ms": 1000})).unwrap();
        assert_eq!(tick._now_ms, 1000);
        assert!(parse_params::<TickParams>("tick", json!({})).is_err());
        let err = parse_params::<TickParams>("tick", json!({"now_ms": "soon"})).unwrap_err();
        assert!(err.contains("tick"), "{err}");
    }

    #[test]
    fn empty_params_accept_only_absent_or_an_empty_object() {
        assert!(ensure_no_params("ui", &Value::Null).is_ok());
        assert!(ensure_no_params("ui", &json!({})).is_ok());
        assert!(ensure_no_params("ui", &json!({"x": 1})).is_err());
        assert!(ensure_no_params("shutdown", &json!([])).is_err());
    }

    #[test]
    fn success_and_error_envelopes_have_the_contract_shape() {
        let result = json!({"blocks": []});
        let effects = vec![error_toast("SetThreadExecutionState failed")];
        let response: Value = serde_json::from_str(&ok_response(&result, &effects)).unwrap();
        assert_eq!(
            response,
            json!({
                "ok": true,
                "result": {"blocks": []},
                "effects": [
                    {
                        "type": "toast",
                        "message": "SetThreadExecutionState failed",
                        "kind": "error"
                    }
                ]
            })
        );

        let error: Value = serde_json::from_str(&error_response("boom")).unwrap();
        assert_eq!(error, json!({"ok": false, "error": "boom"}));
        assert!(error.get("result").is_none());
        assert!(error.get("effects").is_none());
    }

    #[test]
    fn a_panic_in_the_handler_becomes_an_error_envelope() {
        let response: Value = serde_json::from_str(&catch_panic(|| panic!("test panic"))).unwrap();
        assert_eq!(response["ok"], false);
        assert_eq!(
            response["error"],
            "plugin panicked while handling the request"
        );
        assert!(response.get("result").is_none());

        let normal = catch_panic(|| "{\"ok\":true}".to_string());
        assert_eq!(normal, "{\"ok\":true}");
    }

    #[test]
    fn buffers_carry_their_bytes_and_are_freed() {
        let buffer = buffer_from_bytes(b"response".to_vec());
        assert_eq!(buffer.len, 8);
        assert!(!buffer.ptr.is_null());
        let copied = unsafe { std::slice::from_raw_parts(buffer.ptr, buffer.len) }.to_vec();
        assert_eq!(copied, b"response");
        unsafe { free_buffer(buffer) };

        let empty = buffer_from_bytes(Vec::new());
        assert_eq!(empty.len, 0);
        unsafe { free_buffer(empty) };
        unsafe {
            free_buffer(WarpPluginBuffer {
                ptr: std::ptr::null_mut(),
                len: 0,
            });
        }
    }
}
