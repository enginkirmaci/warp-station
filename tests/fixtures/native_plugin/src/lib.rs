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
//! - `*toolkit*`: renders every new native block (`header_actions`, `inputs`,
//!   both `choices` styles, `gallery`, `diagram`, `log`, `rows`) and emits
//!   `toast`/`hotkey` effects for the host probes.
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
    Toolkit,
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
            _ if id.contains("toolkit") => Self::Toolkit,
            _ => Self::Normal,
        }
    }
}

struct Toolkit {
    text: String,
    note: String,
    secret: String,
    mode_b: bool,
    list_b: bool,
    gallery: u8,
    log: Vec<String>,
    status: String,
}

impl Default for Toolkit {
    fn default() -> Self {
        Self {
            text: "starting".to_string(),
            note: String::new(),
            secret: String::new(),
            mode_b: false,
            list_b: false,
            gallery: 0,
            log: Vec::new(),
            status: "Ready".to_string(),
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
    toolkit: Toolkit,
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
            toolkit: Toolkit {
                text: String::new(),
                note: String::new(),
                secret: String::new(),
                mode_b: false,
                list_b: false,
                gallery: 0,
                log: Vec::new(),
                status: String::new(),
            },
        }
    }

    fn screen(&self) -> String {
        if self.mode == Mode::Toolkit {
            return toolkit_screen(self);
        }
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
                toolkit: Toolkit::default(),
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
                    if state.mode == Mode::Toolkit {
                        toolkit_invoke(&action, request, state, &mut effects);
                        let view = state.screen();
                        return with_effects(view, &effects);
                    }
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

// ---- toolkit fixture -------------------------------------------------------

fn json_string(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 2);
    out.push('"');
    for ch in value.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            other if (other as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", other as u32)),
            other => out.push(other),
        }
    }
    out.push('"');
    out
}

fn toolkit_screen(state: &State) -> String {
    let t = &state.toolkit;
    let mut blocks: Vec<String> = Vec::new();
    blocks.push("{\"type\":\"markdown\",\"text\":\"Toolkit fixture\"}".to_string());
    blocks.push(format!(
        "{{\"type\":\"status\",\"label\":{},\"tone\":\"success\"}}",
        json_string(&t.status)
    ));
    blocks.push(format!(
        concat!(
            "{{\"type\":\"inputs\",\"items\":[",
            "{{\"id\":\"text\",\"label\":\"Text\",\"value\":{},\"kind\":\"text\",\"placeholder\":\"Type here\"}},",
            "{{\"id\":\"note\",\"label\":\"Note\",\"value\":{},\"kind\":\"multiline\",\"rows\":3,\"placeholder\":\"Write a note\"}},",
            "{{\"id\":\"secret\",\"label\":\"Secret\",\"value\":{},\"kind\":\"password\",\"mask_toggle\":true}}",
            "]}}"
        ),
        json_string(&t.text),
        json_string(&t.note),
        json_string(&t.secret),
    ));
    blocks.push(format!(
        concat!(
            "{{\"type\":\"choices\",\"style\":\"segmented\",\"items\":[",
            "{{\"id\":\"mode-a\",\"label\":\"Mode A\",\"selected\":{}}},",
            "{{\"id\":\"mode-b\",\"label\":\"Mode B\",\"selected\":{}}}",
            "]}}"
        ),
        !t.mode_b,
        t.mode_b,
    ));
    blocks.push(format!(
        concat!(
            "{{\"type\":\"choices\",\"style\":\"list\",\"items\":[",
            "{{\"id\":\"list-a\",\"label\":\"List A\",\"description\":\"First list choice\",\"selected\":{}}},",
            "{{\"id\":\"list-b\",\"label\":\"List B\",\"selected\":{}}}",
            "]}}"
        ),
        !t.list_b,
        t.list_b,
    ));
    blocks.push(format!(
        concat!(
            "{{\"type\":\"gallery\",\"items\":[",
            "{{\"id\":\"gallery-0\",\"label\":\"One box\",\"selected\":{},\"figure\":{{\"width\":100.0,\"height\":50.0,\"rects\":[{{\"x\":50.0,\"y\":0.0,\"width\":0.0,\"height\":50.0}}]}}}},",
            "{{\"id\":\"gallery-1\",\"label\":\"Two lines\",\"selected\":{},\"figure\":{{\"width\":100.0,\"height\":50.0,\"rects\":[{{\"x\":50.0,\"y\":0.0,\"width\":0.0,\"height\":50.0}},{{\"x\":0.0,\"y\":25.0,\"width\":100.0,\"height\":0.0}}]}}}}",
            "]}}"
        ),
        t.gallery == 0,
        t.gallery == 1,
    ));
    let rects = if t.gallery == 0 {
        "[{\"x\":50.0,\"y\":0.0,\"width\":0.0,\"height\":50.0}]"
    } else {
        "[{\"x\":50.0,\"y\":0.0,\"width\":0.0,\"height\":50.0},{\"x\":0.0,\"y\":25.0,\"width\":100.0,\"height\":0.0}]"
    };
    blocks.push(format!(
        "{{\"type\":\"diagram\",\"width\":100.0,\"height\":50.0,\"rects\":{rects}}}"
    ));
    let lines = t
        .log
        .iter()
        .map(|line| json_string(line))
        .collect::<Vec<_>>()
        .join(",");
    blocks.push(format!(
        "{{\"type\":\"log\",\"lines\":[{lines}],\"empty\":\"Nothing logged\"}}"
    ));
    blocks.push(
        concat!(
            "{\"type\":\"rows\",\"items\":[",
            "{\"id\":\"row-0\",\"title\":\"Row one\",\"subtitle\":\"first row\",\"badge\":\"new\",\"tone\":\"success\",\"action\":\"row-use-0\",\"buttons\":[{\"id\":\"row-copy-0\",\"label\":\"copy\"}]},",
            "{\"id\":\"row-1\",\"title\":\"Row two\",\"selected\":true,\"action\":\"row-use-1\"}",
            "]}"
        )
        .to_string(),
    );
    blocks.push(
        concat!(
            "{\"type\":\"actions\",\"items\":[",
            "{\"id\":\"toast-info\",\"label\":\"Info toast\"},",
            "{\"id\":\"toast-success\",\"label\":\"Success toast\"},",
            "{\"id\":\"toast-error\",\"label\":\"Error toast\"},",
            "{\"id\":\"hotkey-on\",\"label\":\"Arm hotkey\"},",
            "{\"id\":\"hotkey-off\",\"label\":\"Disarm hotkey\"},",
            "{\"id\":\"clear-inputs\",\"label\":\"Clear inputs\"}",
            "]}"
        )
        .to_string(),
    );
    format!(
        "{{\"ok\":true,\"result\":{{\"blocks\":[{}],\"header_actions\":[{{\"id\":\"toolkit-run\",\"label\":\"Run Toolkit\",\"kind\":\"primary\"}},{{\"id\":\"toolkit-slow\",\"label\":\"Slow action\"}}]}}}}",
        blocks.join(",")
    )
}

fn toolkit_invoke(action: &str, request: &str, state: &mut State, effects: &mut Vec<String>) {
    let inputs = inputs_map(request);
    let input = |key: &str| -> Option<String> {
        inputs
            .iter()
            .find(|(name, _)| name == key)
            .map(|(_, value)| value.clone())
    };
    let log = |state: &mut State, line: String| {
        state.toolkit.log.insert(0, line);
    };
    match action {
        "toolkit-run" => {
            let text = input("text").unwrap_or_else(|| state.toolkit.text.clone());
            let note = input("note").unwrap_or_else(|| state.toolkit.note.clone());
            let secret = input("secret").unwrap_or_else(|| state.toolkit.secret.clone());
            log(state, format!("run:{text}|{note}|{secret}"));
            state.toolkit.text.clear();
            state.toolkit.status = "Ran".to_string();
        }
        "toolkit-slow" => {
            std::thread::sleep(Duration::from_millis(500));
            log(state, "slow".to_string());
            state.toolkit.status = "Slow done".to_string();
        }
        "text" | "note" | "secret" => {
            let value = input(action)
                .or_else(|| value_string(request))
                .unwrap_or_default();
            match action {
                "text" => state.toolkit.text = value.clone(),
                "note" => state.toolkit.note = value.clone(),
                _ => state.toolkit.secret = value.clone(),
            }
            log(state, format!("{action}-submit:{value}"));
        }
        "clear-inputs" => {
            state.toolkit.text.clear();
            state.toolkit.note.clear();
            state.toolkit.secret.clear();
            log(state, "cleared".to_string());
        }
        "toast-info" | "toast-success" | "toast-error" => {
            let kind = action.trim_start_matches("toast-");
            let text = input("text").unwrap_or_default();
            let note = input("note").unwrap_or_default();
            let secret = input("secret").unwrap_or_default();
            log(
                state,
                format!("toast-inputs:{text}|{note}|{secret}"),
            );
            effects.push(format!(
                "{{\"type\":\"toast\",\"message\":{},\"kind\":\"{kind}\"}}",
                json_string(&format!("Toolkit {kind} toast"))
            ));
        }
        "hotkey-on" => {
            effects.push("{\"type\":\"hotkey\",\"action\":\"hotkey-action\",\"enabled\":true}".to_string());
        }
        "hotkey-off" => {
            effects.push("{\"type\":\"hotkey\",\"action\":\"hotkey-action\",\"enabled\":false}".to_string());
        }
        "hotkey-action" => {
            log(state, "hotkey-action".to_string());
            effects.push(
                "{\"type\":\"toast\",\"message\":\"Toolkit hotkey fired\",\"kind\":\"success\"}"
                    .to_string(),
            );
        }
        "mode-a" => state.toolkit.mode_b = false,
        "mode-b" => state.toolkit.mode_b = true,
        "list-a" => state.toolkit.list_b = false,
        "list-b" => state.toolkit.list_b = true,
        "gallery-0" => state.toolkit.gallery = 0,
        "gallery-1" => state.toolkit.gallery = 1,
        "row-use-0" | "row-use-1" | "row-copy-0" => {
            log(state, action.to_string());
        }
        _ => {}
    }
}

fn value_string(request: &str) -> Option<String> {
    let start = request.find("\"value\"")? + "\"value\"".len();
    let rest = &request[start..];
    let colon = rest.find(':')?;
    let mut index = start + colon + 1;
    parse_json_string(request, &mut index)
}

fn inputs_map(request: &str) -> Vec<(String, String)> {
    let Some(start) = request.find("\"inputs\"") else {
        return Vec::new();
    };
    let rest = &request[start + "\"inputs\"".len()..];
    let Some(open) = rest.find('{') else {
        return Vec::new();
    };
    let mut bytes = start + "\"inputs\"".len() + open + 1;
    let mut out = Vec::new();
    loop {
        skip_json_space(request, &mut bytes);
        let Some(next) = request[bytes..].chars().next() else {
            break;
        };
        if next == '}' {
            break;
        }
        if next == ',' {
            bytes += 1;
            continue;
        }
        let Some(key) = parse_json_string(request, &mut bytes) else {
            break;
        };
        skip_json_space(request, &mut bytes);
        if request[bytes..].starts_with(':') {
            bytes += 1;
        }
        skip_json_space(request, &mut bytes);
        let value = if request[bytes..].starts_with('"') {
            parse_json_string(request, &mut bytes).unwrap_or_default()
        } else {
            let end = request[bytes..]
                .find(|ch: char| ch == ',' || ch == '}')
                .unwrap_or(request.len() - bytes);
            let raw = request[bytes..bytes + end].trim().to_string();
            bytes += end;
            raw
        };
        out.push((key, value));
    }
    out
}

fn skip_json_space(text: &str, index: &mut usize) {
    while let Some(ch) = text[*index..].chars().next() {
        if ch.is_ascii_whitespace() {
            *index += ch.len_utf8();
        } else {
            break;
        }
    }
}

fn parse_json_string(text: &str, index: &mut usize) -> Option<String> {
    skip_json_space(text, index);
    if !text[*index..].starts_with('"') {
        return None;
    }
    *index += 1;
    let mut out = String::new();
    loop {
        let ch = text[*index..].chars().next()?;
        *index += ch.len_utf8();
        match ch {
            '"' => return Some(out),
            '\\' => {
                let esc = text[*index..].chars().next()?;
                *index += esc.len_utf8();
                match esc {
                    '"' => out.push('"'),
                    '\\' => out.push('\\'),
                    '/' => out.push('/'),
                    'n' => out.push('\n'),
                    'r' => out.push('\r'),
                    't' => out.push('\t'),
                    'b' => out.push('\u{0008}'),
                    'f' => out.push('\u{000c}'),
                    'u' => {
                        let hex = &text[*index..*index + 4];
                        *index += 4;
                        if let Ok(code) = u32::from_str_radix(hex, 16)
                            && let Some(decoded) = char::from_u32(code)
                        {
                            out.push(decoded);
                        }
                    }
                    other => out.push(other),
                }
            }
            other => out.push(other),
        }
    }
}
