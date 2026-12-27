//! Test-only native plugin for the Station probes.
//!
//! It implements the ABI v1 C surface with no dependencies so tests can build it
//! offline for the host platform. Behavior is selected by the plugin id:
//!
//! - `fixture` (or any other id): normal stateful screen and actions.
//! - `fixture-error`: valid `init`, then every screen call returns `ok:false`.
//! - `fixture-init-error`: `init` itself returns `ok:false`.
//! - `fixture-bad-json`: `init` works, screens are not JSON.
//! - `fixture-unknown-effect`: valid screen plus an unknown effect.
//! - `fixture-invoke-error`: `init`, `ui` and `tick` work; `invoke` returns `ok:false`.
//! - `fixture-tick-effects`: first tick emits one notify + alert effect.
//! - `fixture-oversize`: screen response is over 8 MiB.
//! - `fixture-empty`: valid empty screen.
//! - `fixture-slow`: valid screen after a short sleep.
//!
//! This file is a fixture, not product code; it deliberately avoids any crate
//! dependency so building it never needs the network.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Mutex;
use std::time::Duration;

const ABI_VERSION: u32 = 1;

#[repr(C)]
pub struct WarpPluginBuffer {
    pub ptr: *mut u8,
    pub len: usize,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Normal,
    Error,
    InitError,
    BadJson,
    UnknownEffect,
    InvokeError,
    TickEffects,
    Oversize,
    Empty,
    Slow,
}

impl Mode {
    fn for_id(id: &str) -> Self {
        match id {
            _ if id.ends_with("init-error") => Self::InitError,
            _ if id.ends_with("invoke-error") => Self::InvokeError,
            _ if id.ends_with("error") => Self::Error,
            _ if id.ends_with("bad-json") => Self::BadJson,
            _ if id.ends_with("unknown-effect") => Self::UnknownEffect,
            _ if id.ends_with("tick-effects") => Self::TickEffects,
            _ if id.ends_with("oversize") => Self::Oversize,
            _ if id.ends_with("empty") => Self::Empty,
            _ if id.ends_with("slow") => Self::Slow,
            _ => Self::Normal,
        }
    }
}

struct State {
    mode: Mode,
    initialized: bool,
    count: u32,
    ticks: u64,
    enabled: bool,
    tick_effect_sent: bool,
}

impl State {
    const fn new() -> Self {
        Self {
            mode: Mode::Normal,
            initialized: false,
            count: 0,
            ticks: 0,
            enabled: false,
            tick_effect_sent: false,
        }
    }

    fn screen(&self) -> String {
        match self.mode {
            Mode::Empty => {
                return "{\"ok\":true,\"result\":{\"blocks\":[]}}".to_string();
            }
            Mode::Oversize => {
                let huge = "x".repeat(8 * 1024 * 1024 + 64);
                return format!(
                    "{{\"ok\":true,\"result\":{{\"blocks\":[{{\"type\":\"markdown\",\"text\":\"{huge}\"}}]}}}}"
                );
            }
            Mode::BadJson => return "this is not json".to_string(),
            Mode::Error => return error("fixture error"),
            _ => {}
        }
        let count = self.count;
        let ticks = self.ticks;
        let enabled = self.enabled;
        let view = format!(
            concat!(
                "{{\"ok\":true,\"result\":{{\"blocks\":[",
                "{{\"type\":\"markdown\",\"text\":\"Native fixture\"}},",
                "{{\"type\":\"section\",\"title\":\"Controls\",\"blocks\":[",
                "{{\"type\":\"status\",\"label\":\"Ready\",\"tone\":\"success\"}},",
                "{{\"type\":\"display\",\"label\":\"Count\",\"value\":\"{count}\"}},",
                "{{\"type\":\"metrics\",\"items\":[",
                "{{\"label\":\"Count\",\"value\":\"{count}\"}},",
                "{{\"label\":\"Ticks\",\"value\":\"{ticks}\"}}]}},",
                "{{\"type\":\"actions\",\"items\":[",
                "{{\"id\":\"increment\",\"label\":\"Increment\",\"kind\":\"primary\"}},",
                "{{\"id\":\"decrement\",\"label\":\"Decrement\"}},",
                "{{\"id\":\"notify\",\"label\":\"Notify\"}},",
                "{{\"id\":\"alert\",\"label\":\"Alert\"}}]}},",
                "{{\"type\":\"fields\",\"items\":[",
                "{{\"id\":\"count\",\"label\":\"Count\",\"value\":{count},\"min\":0,\"max\":99}}]}},",
                "{{\"type\":\"switches\",\"items\":[",
                "{{\"id\":\"enabled\",\"label\":\"Enabled\",\"value\":{enabled}}}]}},",
                "{{\"type\":\"list\",\"items\":[",
                "{{\"title\":\"Row one\",\"action\":\"increment\"}}]}}",
                "]}}]}}}}"
            ),
            count = count,
            ticks = ticks,
            enabled = if enabled { "true" } else { "false" },
        );
        match self.mode {
            Mode::UnknownEffect => format!(
                "{{\"ok\":true,\"result\":{},\"effects\":[{{\"type\":\"bogus\"}}]}}",
                result_blocks(&view)
            ),
            _ => view,
        }
    }
}

static STATE: Mutex<State> = Mutex::new(State::new());

#[unsafe(no_mangle)]
pub extern "C" fn warp_plugin_abi_version() -> u32 {
    ABI_VERSION
}

#[unsafe(no_mangle)]
pub extern "C" fn warp_plugin_call(request: *const u8, request_len: usize) -> WarpPluginBuffer {
    let response = catch_unwind(AssertUnwindSafe(|| {
        if request.is_null() && request_len > 0 {
            return error("null request");
        }
        let bytes = if request_len == 0 {
            &[][..]
        } else {
            // SAFETY: the host passes a readable request buffer for request_len
            // bytes for the duration of this call.
            unsafe { std::slice::from_raw_parts(request, request_len) }
        };
        let text = match std::str::from_utf8(bytes) {
            Ok(text) => text,
            Err(_) => return error("request is not UTF-8"),
        };
        let mut state = match STATE.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        handle(text, &mut state)
    }))
    .unwrap_or_else(|_| error("fixture panicked"));
    buffer_from_string(response)
}

#[unsafe(no_mangle)]
pub extern "C" fn warp_plugin_free(buffer: WarpPluginBuffer) {
    if buffer.ptr.is_null() {
        return;
    }
    // SAFETY: the buffer was produced by buffer_from_string (a boxed slice) and
    // is freed exactly once by the host through this function.
    unsafe {
        drop(Box::from_raw(std::ptr::slice_from_raw_parts_mut(
            buffer.ptr, buffer.len,
        )));
    }
}

fn buffer_from_string(text: String) -> WarpPluginBuffer {
    let bytes = text.into_bytes().into_boxed_slice();
    let len = bytes.len();
    let ptr = Box::into_raw(bytes) as *mut u8;
    WarpPluginBuffer { ptr, len }
}

fn error(message: &str) -> String {
    format!(
        "{{\"ok\":false,\"error\":\"{}\"}}",
        message.replace('\\', "\\\\").replace('"', "\\\"")
    )
}

/// The `result` object inside a screen response; used when effect-bearing
/// responses need to wrap the screen the normal path built.
fn result_blocks(view: &str) -> &str {
    let prefix = "{\"ok\":true,\"result\":";
    let base = view.strip_prefix(prefix).unwrap_or(view);
    // Strip the closing brace of the outer envelope.
    base.strip_suffix('}').unwrap_or(base)
}

fn handle(request: &str, state: &mut State) -> String {
    let method = field_string(request, "method").unwrap_or_default();
    match method.as_str() {
        "init" => {
            let plugin_id = field_string(request, "plugin_id").unwrap_or_default();
            let mode = Mode::for_id(&plugin_id);
            if mode == Mode::InitError {
                return error("fixture init failed");
            }
            *state = State {
                mode,
                initialized: true,
                count: 0,
                ticks: 0,
                enabled: false,
                tick_effect_sent: false,
            };
            "{\"ok\":true,\"result\":null}".to_string()
        }
        "shutdown" => "{\"ok\":true,\"result\":null}".to_string(),
        "ui" | "invoke" | "tick" => {
            if !state.initialized {
                return error("fixture is not initialized");
            }
            if state.mode == Mode::Slow {
                std::thread::sleep(Duration::from_millis(120));
            }
            let mut effects = Vec::new();
            match method.as_str() {
                "invoke" => {
                    if state.mode == Mode::InvokeError {
                        return error("fixture invoke failed");
                    }
                    let action = field_string(request, "action").unwrap_or_default();
                    let value = field_value(request, "value");
                    match action.as_str() {
                        "increment" => state.count = (state.count + 1).min(99),
                        "decrement" => state.count = state.count.saturating_sub(1),
                        "count" => {
                            if let Some(value) = value.as_deref().and_then(parse_u32) {
                                state.count = value.min(99);
                            }
                        }
                        "enabled" => {
                            if let Some(value) = value.as_deref().and_then(parse_bool) {
                                state.enabled = value;
                            }
                        }
                        "notify" => effects.push(notify_effect()),
                        "alert" => effects.push("{\"type\":\"alert\"}".to_string()),
                        _ => {}
                    }
                }
                "tick" => {
                    state.ticks += 1;
                    if state.mode == Mode::TickEffects && !state.tick_effect_sent {
                        state.tick_effect_sent = true;
                        effects.push(notify_effect());
                        effects.push("{\"type\":\"alert\"}".to_string());
                    }
                }
                _ => {}
            }
            let view = state.screen();
            with_effects(view, &effects)
        }
        _ => error("unknown fixture method"),
    }
}

fn notify_effect() -> String {
    "{\"type\":\"notify\",\"summary\":\"Fixture notice\",\"body\":\"Fixture body\",\"severity\":\"info\"}"
        .to_string()
}

fn with_effects(view: String, effects: &[String]) -> String {
    if effects.is_empty() {
        return view;
    }
    let prefix = "{\"ok\":true,\"result\":";
    let outer = view.strip_prefix(prefix).unwrap_or(&view);
    let result = outer.strip_suffix('}').unwrap_or(outer);
    format!(
        "{{\"ok\":true,\"result\":{result},\"effects\":[{}]}}",
        effects.join(",")
    )
}

/// Extract a top-level request field's string value. The host serializes with
/// `serde_json`; the helper is intentionally tolerant of spaces.
fn field_string(request: &str, key: &str) -> Option<String> {
    let needle = format!("\"{key}\"");
    let start = request.find(&needle)? + needle.len();
    let rest = &request[start..];
    let colon = rest.find(':')?;
    let after = &rest[colon + 1..];
    let quote = after.find('"')?;
    let tail = &after[quote + 1..];
    let mut out = String::new();
    let mut chars = tail.chars();
    while let Some(ch) = chars.next() {
        match ch {
            '"' => return Some(out),
            '\\' => {
                if let Some(escaped) = chars.next() {
                    out.push(escaped);
                }
            }
            other => out.push(other),
        }
    }
    None
}

/// Extract a request field's raw JSON value (number or boolean), for
/// `invoke` field/switch values.
fn field_value(request: &str, key: &str) -> Option<String> {
    let needle = format!("\"{key}\"");
    let start = request.find(&needle)? + needle.len();
    let rest = &request[start..];
    let colon = rest.find(':')?;
    let after = &rest[colon + 1..];
    let value = after.trim_start();
    if value.starts_with("true") {
        return Some("true".to_string());
    }
    if value.starts_with("false") {
        return Some("false".to_string());
    }
    if value.starts_with("null") {
        return Some("null".to_string());
    }
    let end = value
        .find(|ch: char| !(ch.is_ascii_digit() || ch == '-'))
        .unwrap_or(value.len());
    if end == 0 {
        None
    } else {
        Some(value[..end].to_string())
    }
}

fn parse_u32(value: &str) -> Option<u32> {
    value.trim().parse().ok()
}

fn parse_bool(value: &str) -> Option<bool> {
    match value {
        "true" => Some(true),
        "false" => Some(false),
        _ => None,
    }
}
