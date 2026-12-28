//! Native plugin request/response envelopes and the typed action value.
//!
//! Every host call is a UTF-8 JSON envelope `{"method": ..., "params": ...}`;
//! every plugin answer is `{"ok": true, "result": ..., "effects": [...]}` or
//! `{"ok": false, "error": "..."}`. Responses are bounded to
//! [`NATIVE_MAX_RESPONSE_BYTES`], validated as a closed envelope with closed
//! effects, and a screen result is parsed as a [`NativeScreen`] before any
//! part is applied.

use crate::plugin::PluginError;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;

use super::screen::{NATIVE_MAX_RESPONSE_BYTES, NativeEffect, NativeScreen};

/// The value an `invoke` sends beside an interaction id: buttons send null,
/// numeric fields send a number, switches send a boolean.
#[derive(Clone, Debug, PartialEq)]
pub enum NativeActionValue {
    Null,
    Number(f64),
    Bool(bool),
    /// The committed text of a `text`, `multiline` or `password` input.
    Text(String),
}

impl NativeActionValue {
    pub(crate) fn to_json(&self) -> Result<Value, PluginError> {
        match self {
            Self::Null => Ok(Value::Null),
            Self::Bool(value) => Ok(Value::Bool(*value)),
            Self::Text(value) => Ok(Value::String(value.clone())),
            Self::Number(value) => {
                if !value.is_finite() {
                    return Err(PluginError::new(
                        "native plugin action value must be a finite number",
                    ));
                }
                if value.fract() == 0.0 && *value >= i64::MIN as f64 && *value < i64::MAX as f64 {
                    return Ok(Value::Number(serde_json::Number::from(*value as i64)));
                }
                serde_json::Number::from_f64(*value)
                    .map(Value::Number)
                    .ok_or_else(|| {
                        PluginError::new("native plugin action value must be a finite number")
                    })
            }
        }
    }
}

/// The validated parts of one successful response envelope.
#[derive(Debug)]
pub(crate) struct ParsedResponse {
    /// The response `result`, present only when the plugin sent one.
    pub(crate) result: Option<Value>,
    /// Validated effects in response order; absent means empty.
    pub(crate) effects: Vec<NativeEffect>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawResponse {
    ok: bool,
    #[serde(default)]
    result: Option<Value>,
    #[serde(default)]
    effects: Vec<NativeEffect>,
    #[serde(default)]
    error: Option<String>,
}

fn encode_request(method: &str, params: Value) -> Result<Vec<u8>, PluginError> {
    let envelope = json!({ "method": method, "params": params });
    serde_json::to_vec(&envelope).map_err(|err| {
        PluginError::new(format!(
            "native {method} request could not be encoded: {err}"
        ))
    })
}

pub(crate) fn init_request(
    plugin_id: &str,
    package_dir: &str,
    data_dir: &str,
) -> Result<Vec<u8>, PluginError> {
    encode_request(
        "init",
        json!({
            "plugin_id": plugin_id,
            "package_dir": package_dir,
            "data_dir": data_dir,
        }),
    )
}

pub(crate) fn ui_request() -> Result<Vec<u8>, PluginError> {
    encode_request("ui", json!({}))
}

pub(crate) fn invoke_request_with_inputs(
    action: &str,
    value: &Value,
    inputs: &BTreeMap<String, String>,
    now_ms: u64,
) -> Result<Vec<u8>, PluginError> {
    let mut params = json!({
        "action": action,
        "value": value,
        "now_ms": now_ms,
    });
    if !inputs.is_empty() {
        params["inputs"] = serde_json::to_value(inputs).map_err(|err| {
            PluginError::new(format!("native inputs could not be encoded: {err}"))
        })?;
    }
    encode_request("invoke", params)
}

pub(crate) fn tick_request(now_ms: u64) -> Result<Vec<u8>, PluginError> {
    encode_request("tick", json!({ "now_ms": now_ms }))
}

pub(crate) fn shutdown_request() -> Result<Vec<u8>, PluginError> {
    encode_request("shutdown", json!({}))
}

/// Parse and strictly validate one response envelope from `method`.
pub(crate) fn parse_response(
    plugin_id: &str,
    method: &str,
    bytes: &[u8],
) -> Result<ParsedResponse, PluginError> {
    if bytes.len() > NATIVE_MAX_RESPONSE_BYTES {
        return Err(PluginError::new(format!(
            "plugin '{plugin_id}' response to {method} exceeds the {NATIVE_MAX_RESPONSE_BYTES} byte limit"
        )));
    }
    let text = std::str::from_utf8(bytes).map_err(|err| {
        PluginError::new(format!(
            "plugin '{plugin_id}' response to {method} is not valid UTF-8: {err}"
        ))
    })?;
    let raw: RawResponse = serde_json::from_str(text).map_err(|err| {
        PluginError::new(format!(
            "plugin '{plugin_id}' wrote an invalid JSON response to {method}: {err}"
        ))
    })?;
    if !raw.ok {
        let message = raw.error.as_deref().map(str::trim).unwrap_or_default();
        if message.is_empty() {
            return Err(PluginError::new(format!(
                "plugin '{plugin_id}' answered {method} with ok=false but no error message"
            )));
        }
        return Err(PluginError::new(format!(
            "plugin '{plugin_id}' reported an error: {message}"
        )));
    }
    if raw.error.is_some() {
        return Err(PluginError::new(format!(
            "plugin '{plugin_id}' answered {method} with ok=true and an error message"
        )));
    }
    for effect in &raw.effects {
        effect.validate().map_err(|err| {
            PluginError::new(format!(
                "plugin '{plugin_id}' answered {method} with an invalid effect: {err}"
            ))
        })?;
    }
    Ok(ParsedResponse {
        result: raw.result,
        effects: raw.effects,
    })
}

/// Require a present, valid native screen result and return it with its
/// effects. Used for `ui`, `invoke` and `tick`.
pub(crate) fn screen_update(
    plugin_id: &str,
    method: &str,
    parsed: ParsedResponse,
) -> Result<NativeScreenUpdate, PluginError> {
    let result = parsed.result.ok_or_else(|| {
        PluginError::new(format!(
            "plugin '{plugin_id}' answered {method} without a screen result"
        ))
    })?;
    if result.is_null() {
        return Err(PluginError::new(format!(
            "plugin '{plugin_id}' answered {method} without a screen result"
        )));
    }
    let screen = NativeScreen::from_value(result).map_err(|err| {
        PluginError::new(format!(
            "plugin '{plugin_id}' response to {method} has an invalid screen: {err}"
        ))
    })?;
    Ok(NativeScreenUpdate {
        screen,
        effects: parsed.effects,
    })
}

/// A validated screen and the effects that accompanied it. The host applies
/// the effects only after `screen` parsed successfully.
#[derive(Clone, Debug, PartialEq)]
pub struct NativeScreenUpdate {
    pub screen: NativeScreen,
    pub effects: Vec<NativeEffect>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plugin::NativeToastKind;

    fn parsed(json: &str) -> ParsedResponse {
        parse_response("pomodoro", "ui", json.as_bytes()).expect("valid response")
    }

    #[test]
    fn request_envelopes_carry_the_specified_methods_and_params() {
        let init: Value =
            serde_json::from_slice(&init_request("pomodoro", "/pkg", "/data").expect("init"))
                .expect("json");
        assert_eq!(
            init,
            json!({
                "method": "init",
                "params": {"plugin_id": "pomodoro", "package_dir": "/pkg", "data_dir": "/data"}
            })
        );
        let ui: Value = serde_json::from_slice(&ui_request().expect("ui")).expect("json");
        assert_eq!(ui, json!({"method": "ui", "params": {}}));
        let invoke: Value = serde_json::from_slice(
            &invoke_request_with_inputs(
                "work_minutes",
                &json!(25),
                &BTreeMap::new(),
                1_790_000_000_000,
            )
            .expect("invoke"),
        )
        .expect("json");
        assert_eq!(
            invoke,
            json!({
                "method": "invoke",
                "params": {"action": "work_minutes", "value": 25, "now_ms": 1_790_000_000_000_u64}
            })
        );
        let null_invoke: Value = serde_json::from_slice(
            &invoke_request_with_inputs("primary", &json!(null), &BTreeMap::new(), 42)
                .expect("invoke"),
        )
        .expect("json");
        assert_eq!(
            null_invoke,
            json!({
                "method": "invoke",
                "params": {"action": "primary", "value": null, "now_ms": 42}
            })
        );
        let tick: Value = serde_json::from_slice(&tick_request(99).expect("tick")).expect("json");
        assert_eq!(tick, json!({"method": "tick", "params": {"now_ms": 99}}));
        let shutdown: Value =
            serde_json::from_slice(&shutdown_request().expect("shutdown")).expect("json");
        assert_eq!(shutdown, json!({"method": "shutdown", "params": {}}));
    }

    #[test]
    fn action_values_encode_null_numbers_and_booleans_only() {
        assert_eq!(
            NativeActionValue::Null.to_json().expect("null"),
            json!(null)
        );
        assert_eq!(
            NativeActionValue::Bool(true).to_json().expect("bool"),
            json!(true)
        );
        let integral = NativeActionValue::Number(25.0)
            .to_json()
            .expect("integral number");
        assert_eq!(
            integral,
            json!(25),
            "an integral value encodes as a JSON integer"
        );
        assert_eq!(integral.as_i64(), Some(25));
        assert!(
            !integral.is_f64(),
            "the plugin must see an integer number, not 25.0"
        );
        assert_eq!(
            NativeActionValue::Number(-7.0)
                .to_json()
                .expect("negative integral"),
            json!(-7)
        );
        assert_eq!(
            NativeActionValue::Number(2.5)
                .to_json()
                .expect("fractional number"),
            json!(2.5)
        );
        let beyond_i64 = NativeActionValue::Number(9_300_000_000_000_000_000.0)
            .to_json()
            .expect("finite out-of-range integral number");
        assert!(
            beyond_i64.is_f64(),
            "an integral value outside i64 stays a float: {beyond_i64}"
        );
        assert!(NativeActionValue::Number(f64::NAN).to_json().is_err());
        assert!(NativeActionValue::Number(f64::INFINITY).to_json().is_err());
    }

    #[test]
    fn a_successful_response_parses_result_and_optional_effects() {
        let response = parsed(r#"{"ok":true,"result":{"blocks":[]},"effects":[]}"#);
        assert_eq!(response.result, Some(json!({"blocks": []})));
        assert!(response.effects.is_empty());

        let response = parsed(r#"{"ok":true,"result":null}"#);
        assert!(response.result.is_none());
        assert!(response.effects.is_empty());

        let response = parsed(
            r#"{"ok":true,"result":{"blocks":[]},"effects":[
                {"type":"notify","summary":"Work session complete","body":"A short break is next."},
                {"type":"alert"}
            ]}"#,
        );
        assert_eq!(response.effects.len(), 2);
        assert!(matches!(
            response.effects[0],
            NativeEffect::Notify { ref summary, .. } if summary == "Work session complete"
        ));
        assert_eq!(response.effects[1], NativeEffect::Alert {});
    }

    #[test]
    fn an_error_envelope_reports_the_plugin_message() {
        let err = parse_response(
            "pomodoro",
            "invoke",
            br#"{"ok":false,"error":"unknown action"}"#,
        )
        .expect_err("error envelope");
        assert_eq!(
            err.message(),
            "plugin 'pomodoro' reported an error: unknown action"
        );

        let err = parse_response("pomodoro", "ui", br#"{"ok":false}"#)
            .expect_err("missing error message");
        assert!(err.message().contains("no error message"), "{err}");

        let err = parse_response("pomodoro", "ui", br#"{"ok":false,"error":"   "}"#)
            .expect_err("blank error message");
        assert!(err.message().contains("no error message"), "{err}");
    }

    #[test]
    fn response_envelopes_are_closed_and_strict() {
        let invalids: &[&[u8]] = &[
            br#"{"ok":true,"result":{"blocks":[]},"extra":1}"#,
            br#"{"ok":true,"result":{"blocks":[]},"effects":null}"#,
            br#"{"ok":true,"result":{"blocks":[]},"effects":[{"type":"sound"}]}"#,
            br#"{"ok":true,"result":{"blocks":[]},"effects":[{"type":"alert","volume":1}]}"#,
            br#"{"ok":true,"result":{"blocks":[]},"error":"nope"}"#,
            br#"{"ok":"yes","result":{"blocks":[]}}"#,
            br#"{"ok":true"#,
            b"not json",
        ];
        for raw in invalids {
            let err = parse_response("pomodoro", "ui", raw).expect_err("invalid response");
            assert!(err.message().contains("pomodoro"), "{raw:?}: {err}");
        }
        let err = parse_response("pomodoro", "ui", &[0xff, 0xfe]).expect_err("invalid utf8");
        assert!(err.message().contains("not valid UTF-8"), "{err}");
    }

    #[test]
    fn responses_over_the_size_limit_are_rejected() {
        let oversized = vec![b' '; NATIVE_MAX_RESPONSE_BYTES + 1];
        let err = parse_response("pomodoro", "tick", &oversized).expect_err("oversized response");
        assert!(err.message().contains("exceeds"), "{err}");
        assert!(err.message().contains("byte limit"), "{err}");

        let mut exact = vec![b' '; NATIVE_MAX_RESPONSE_BYTES - 23];
        exact.extend_from_slice(br#"{"ok":true,"result":{}}"#);
        // The exact-limit payload is syntactically valid JSON but has no blocks.
        let err = screen_update(
            "pomodoro",
            "ui",
            parse_response("pomodoro", "ui", &exact).expect("exact limit accepted"),
        )
        .expect_err("missing screen blocks");
        assert!(err.message().contains("invalid screen"), "{err}");
    }

    #[test]
    fn screen_updates_require_a_valid_screen_for_screen_methods() {
        let update = screen_update(
            "pomodoro",
            "ui",
            parsed(
                r#"{"ok":true,"result":{"blocks":[{"type":"display","value":"25:00"}]},"effects":[{"type":"alert"}]}"#,
            ),
        )
        .expect("valid screen update");
        assert_eq!(update.screen.blocks.len(), 1);
        assert_eq!(update.effects, vec![NativeEffect::Alert {}]);

        let err =
            screen_update("pomodoro", "ui", parsed(r#"{"ok":true}"#)).expect_err("missing result");
        assert!(err.message().contains("without a screen result"), "{err}");
        let err = screen_update("pomodoro", "ui", parsed(r#"{"ok":true,"result":null}"#))
            .expect_err("null result");
        assert!(err.message().contains("without a screen result"), "{err}");
        let err = screen_update(
            "pomodoro",
            "tick",
            parsed(r#"{"ok":true,"result":{"blocks":[{"type":"chart"}]}}"#),
        )
        .expect_err("invalid screen");
        assert!(err.message().contains("invalid screen"), "{err}");
        assert!(err.message().contains("pomodoro"), "{err}");
    }

    #[test]
    fn lifecycle_responses_may_omit_or_null_the_result() {
        let response = parsed(r#"{"ok":true,"result":null}"#);
        assert!(response.result.is_none());
        assert!(response.effects.is_empty());

        let response = parsed(r#"{"ok":true,"result":{"ignored":true}}"#);
        assert_eq!(response.result, Some(json!({"ignored": true})));
    }

    #[test]
    fn text_action_values_and_inputs_encode_without_touching_old_invokes() {
        assert_eq!(
            NativeActionValue::Text("hello".into())
                .to_json()
                .expect("text"),
            json!("hello")
        );

        let mut inputs = BTreeMap::new();
        inputs.insert("text".to_string(), "hello world".to_string());
        let with_inputs: Value = serde_json::from_slice(
            &invoke_request_with_inputs("run", &json!(null), &inputs, 7).expect("invoke"),
        )
        .expect("json");
        assert_eq!(
            with_inputs,
            json!({
                "method": "invoke",
                "params": {
                    "action": "run",
                    "value": null,
                    "now_ms": 7,
                    "inputs": {"text": "hello world"}
                }
            })
        );

        let without_inputs: Value = serde_json::from_slice(
            &invoke_request_with_inputs("run", &json!(null), &BTreeMap::new(), 7).expect("invoke"),
        )
        .expect("json");
        assert!(
            without_inputs["params"].get("inputs").is_none(),
            "{without_inputs}"
        );
    }

    #[test]
    fn toast_and_hotkey_effects_parse_and_invalid_effect_values_are_rejected() {
        let response = parsed(
            r#"{"ok":true,"result":{"blocks":[]},"effects":[
                {"type":"toast","message":"Saved","kind":"success"},
                {"type":"hotkey","action":"hotkey-copy","enabled":true}
            ]}"#,
        );
        assert_eq!(response.effects.len(), 2);
        assert!(matches!(
            &response.effects[0],
            NativeEffect::Toast { message, kind: NativeToastKind::Success } if message == "Saved"
        ));
        assert_eq!(
            response.effects[1],
            NativeEffect::Hotkey {
                action: "hotkey-copy".into(),
                enabled: true,
            }
        );

        let err = parse_response(
            "clipboard-password",
            "ui",
            br#"{"ok":true,"result":{"blocks":[]},"effects":[{"type":"toast","message":"   "}]}"#,
        )
        .expect_err("blank toast");
        assert!(err.message().contains("invalid effect"), "{err}");
        let err = parse_response(
            "clipboard-password",
            "ui",
            br#"{"ok":true,"result":{"blocks":[]},"effects":[{"type":"hotkey","action":" ","enabled":true}]}"#,
        )
        .expect_err("blank hotkey action");
        assert!(err.message().contains("invalid effect"), "{err}");
    }
}
