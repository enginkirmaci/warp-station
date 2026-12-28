//! The live plugin instance: the stored encoded password, the masked input's
//! last known text, the two-step clear confirmation and the state machine that
//! turns actions into a screen and effects.
//!
//! The plaintext password exists only in memory for the duration of one copy
//! (decoded from the stored Base64) and is never written to disk or logged.

use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::clipboard::{Clipboard, SystemClipboard};
use crate::codec;
use crate::ffi::{InvokeParams, TickParams};
use crate::screen::{self, Effect, Screen, ToastKind};
use crate::settings;

/// How long the first Clear click keeps the second click armed.
pub const CLEAR_CONFIRM_WINDOW_MS: i64 = 4_000;

/// The status line's current text category. `Idle` resolves to the stored /
/// not-stored line when the screen is built.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Idle,
    Saved,
    Cleared,
    Armed,
    EmptyInput,
}

impl Status {
    /// The exact status line for this state and whether a password is stored.
    pub fn label(self, has_stored: bool) -> &'static str {
        match self {
            Self::Idle if has_stored => "Password is stored.",
            Self::Idle => "No password stored yet",
            Self::Saved => "Password saved successfully! Use Ctrl+Shift+V to paste it.",
            Self::Cleared => "Password cleared",
            Self::Armed => "Click Clear again to remove the stored password.",
            Self::EmptyInput => "Please enter a password",
        }
    }
}

/// One invoked control or input commit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Action {
    Password,
    Save,
    Copy,
    ClearStored,
    HotkeyCopy,
}

impl Action {
    fn parse(name: &str) -> Result<Self, String> {
        match name {
            "password" => Ok(Self::Password),
            "save" => Ok(Self::Save),
            "copy" => Ok(Self::Copy),
            "clear-stored" => Ok(Self::ClearStored),
            "hotkey-copy" => Ok(Self::HotkeyCopy),
            other => Err(format!("unknown action: {other}")),
        }
    }
}

/// The live plugin instance.
pub struct Plugin {
    data_dir: PathBuf,
    clipboard: Box<dyn Clipboard>,
    /// The stored password in its Base64 form; decoded only at copy time.
    encoded_password: Option<String>,
    /// When the first Clear click armed the confirmation, in host `now_ms`.
    armed_at: Option<i64>,
    /// The latest input text the host reported (or committed), used only to
    /// compute the Save button's disabled state. Never rendered back.
    input_text: String,
    status: Status,
    /// Set when an in-memory change could not be written; `shutdown` retries.
    pending_persist: bool,
}

impl Plugin {
    /// Opens the plugin in `data_dir` with the real platform clipboard.
    pub fn open(data_dir: &Path) -> Result<Self, String> {
        open_plugin(data_dir, Box::new(SystemClipboard))
    }

    /// Opens the plugin with an injected clipboard backend (tests only).
    #[cfg(test)]
    pub fn open_with_clipboard(
        data_dir: &Path,
        clipboard: Box<dyn Clipboard>,
    ) -> Result<Self, String> {
        open_plugin(data_dir, clipboard)
    }

    pub fn screen(&self) -> Screen {
        let has_stored = self.has_stored();
        screen::build(
            has_stored,
            self.armed_at.is_some(),
            self.status.label(has_stored),
        )
    }

    pub fn invoke(&mut self, params: InvokeParams) -> Result<(Screen, Vec<Effect>), String> {
        // Validate the action before any state moves; an unknown action must
        // leave the remembered input text and the timer untouched.
        let action = Action::parse(&params.action)?;
        let now_ms = params.now_ms;
        self.expire_armed(now_ms);
        let current_text = self.resolve_input(action, &params);
        let effects = match action {
            Action::Password | Action::Save => self.save(&current_text)?,
            Action::Copy | Action::HotkeyCopy => self.copy(),
            Action::ClearStored => self.clear(now_ms)?,
        };
        Ok((self.screen(), effects))
    }

    /// A tick only evaluates the armed confirmation's expiry; it never toasts
    /// and never writes anything.
    pub fn tick(&mut self, params: TickParams) -> (Screen, Vec<Effect>) {
        self.expire_armed(params.now_ms);
        (self.screen(), Vec::new())
    }

    /// Persists any change that could not be written earlier. Changes that did
    /// reach disk already made this a no-op.
    pub fn shutdown(&mut self) {
        if self.pending_persist
            && settings::save(&self.data_dir, self.encoded_password.as_deref()).is_ok()
        {
            self.pending_persist = false;
        }
    }

    fn has_stored(&self) -> bool {
        self.encoded_password.is_some()
    }

    /// Resolves the text a Save/Enter acts on: `inputs["password"]` first, then
    /// the committed `value` for the `password` action, then the last known
    /// text. Any text supplied by the host is remembered for Save's disabled
    /// state.
    fn resolve_input(&mut self, action: Action, params: &InvokeParams) -> String {
        let from_inputs = params.inputs.get(screen::PASSWORD_INPUT_ID).cloned();
        let from_value = match (action, &params.value) {
            (Action::Password, Value::String(text)) => Some(text.clone()),
            _ => None,
        };
        match from_inputs.or(from_value) {
            Some(text) => {
                self.input_text = text.clone();
                text
            }
            None => self.input_text.clone(),
        }
    }

    fn save(&mut self, current_text: &str) -> Result<Vec<Effect>, String> {
        let trimmed = current_text.trim();
        if trimmed.is_empty() {
            self.status = Status::EmptyInput;
            return Ok(Vec::new());
        }
        let encoded = codec::encode(trimmed);
        self.encoded_password = Some(encoded);
        self.input_text.clear();
        self.armed_at = None;
        self.status = Status::Saved;
        self.persist()
            .map_err(|err| format!("could not save the password: {err}"))?;
        Ok(vec![Effect::Toast {
            message: "Password saved",
            kind: ToastKind::Success,
        }])
    }

    fn clear(&mut self, now_ms: i64) -> Result<Vec<Effect>, String> {
        if self.armed_at.is_some() && self.has_stored() {
            self.encoded_password = None;
            self.armed_at = None;
            self.status = Status::Cleared;
            self.persist()
                .map_err(|err| format!("could not clear the password: {err}"))?;
            return Ok(vec![Effect::Toast {
                message: "Password cleared",
                kind: ToastKind::Success,
            }]);
        }
        if self.has_stored() {
            self.armed_at = Some(now_ms);
            self.status = Status::Armed;
        }
        Ok(Vec::new())
    }

    fn copy(&mut self) -> Vec<Effect> {
        // Any copy cancels a pending clear confirmation.
        self.disarm();
        let password = self.encoded_password.as_deref().and_then(codec::decode);
        let Some(password) = password else {
            return vec![Effect::Toast {
                message: "No password stored",
                kind: ToastKind::Info,
            }];
        };
        match self.clipboard.write(&password) {
            Ok(()) => vec![Effect::Toast {
                message: "Password copied to clipboard",
                kind: ToastKind::Success,
            }],
            Err(err) => vec![Effect::Toast {
                message: err.toast_message(),
                kind: ToastKind::Error,
            }],
        }
    }

    fn disarm(&mut self) {
        self.armed_at = None;
        if self.status == Status::Armed {
            self.status = Status::Idle;
        }
    }

    fn expire_armed(&mut self, now_ms: i64) {
        let Some(armed_at) = self.armed_at else {
            return;
        };
        if now_ms.saturating_sub(armed_at) >= CLEAR_CONFIRM_WINDOW_MS {
            self.armed_at = None;
            self.status = Status::Idle;
        }
    }

    fn persist(&mut self) -> Result<(), String> {
        match settings::save(&self.data_dir, self.encoded_password.as_deref()) {
            Ok(()) => {
                self.pending_persist = false;
                Ok(())
            }
            Err(err) => {
                self.pending_persist = true;
                Err(err)
            }
        }
    }
}

fn open_plugin(data_dir: &Path, clipboard: Box<dyn Clipboard>) -> Result<Plugin, String> {
    std::fs::create_dir_all(data_dir)
        .map_err(|err| format!("could not prepare the plugin data directory: {err}"))?;
    let encoded_password = settings::load(data_dir);
    Ok(Plugin {
        data_dir: data_dir.to_path_buf(),
        clipboard,
        encoded_password,
        armed_at: None,
        input_text: String::new(),
        status: Status::Idle,
        pending_persist: false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clipboard::ClipboardError;
    use crate::test_support::{FakeClipboard, TempDir};
    use serde_json::{Value, json};
    use std::fs;

    const T0: i64 = 1_800_000_000_000;

    fn open(dir: &TempDir, fake: &FakeClipboard) -> Plugin {
        Plugin::open_with_clipboard(dir.path(), Box::new(fake.clone())).expect("plugin opens")
    }

    fn call(
        plugin: &mut Plugin,
        action: &str,
        value: Value,
        now_ms: i64,
        inputs: &[(&str, &str)],
    ) -> Result<(Screen, Vec<Effect>), String> {
        let inputs = inputs
            .iter()
            .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
            .collect();
        plugin.invoke(InvokeParams {
            action: action.to_owned(),
            value,
            now_ms,
            inputs,
        })
    }

    fn screen_value(screen: &Screen) -> Value {
        serde_json::to_value(screen).unwrap()
    }

    fn toast(message: &str, kind: ToastKind) -> Value {
        json!({"type": "toast", "message": message, "kind": kind})
    }

    fn effects_value(effects: &[Effect]) -> Value {
        serde_json::to_value(effects).unwrap()
    }

    fn saved_effects() -> Value {
        json!([toast("Password saved", ToastKind::Success)])
    }

    fn settings_path(dir: &TempDir) -> PathBuf {
        dir.path().join(settings::SETTINGS_FILE)
    }

    #[test]
    fn a_fresh_plugin_renders_the_empty_screen_and_writes_nothing() {
        let dir = TempDir::new("state-fresh");
        let fake = FakeClipboard::new();
        let plugin = open(&dir, &fake);

        let value = screen_value(&plugin.screen());
        assert_eq!(value["header_actions"][0]["disabled"], true);
        assert_eq!(
            value["blocks"][0]["items"][0]["placeholder"],
            "Type your password here…"
        );
        assert_eq!(
            value["blocks"][2],
            json!({"type": "status", "label": "No password stored yet", "tone": "neutral"})
        );
        assert_eq!(value["blocks"][1]["items"][0]["disabled"], false);
        assert_eq!(value["blocks"][1]["items"][1]["disabled"], true);
        assert!(
            fs::read_dir(dir.path()).unwrap().next().is_none(),
            "opening the plugin writes no file"
        );
    }

    #[test]
    fn saving_with_inputs_persists_only_the_base64_and_clears_the_input() {
        let dir = TempDir::new("state-save-inputs");
        let fake = FakeClipboard::new();
        let mut plugin = open(&dir, &fake);

        let (screen, effects) = call(
            &mut plugin,
            "save",
            Value::Null,
            T0,
            &[("password", "  :pat123  ")],
        )
        .unwrap();
        assert_eq!(effects_value(&effects), saved_effects());
        let value = screen_value(&screen);
        assert_eq!(value["header_actions"][0]["disabled"], false);
        assert_eq!(
            value["blocks"][0]["items"][0]["placeholder"],
            "Stored — type a new password"
        );
        assert_eq!(value["blocks"][0]["items"][0]["value"], "");
        assert_eq!(value["blocks"][1]["items"][0]["disabled"], false);
        assert_eq!(value["blocks"][1]["items"][1]["disabled"], false);
        assert_eq!(
            value["blocks"][2]["label"],
            "Password saved successfully! Use Ctrl+Shift+V to paste it."
        );

        let raw = fs::read_to_string(settings_path(&dir)).unwrap();
        assert_eq!(
            serde_json::from_str::<Value>(&raw).unwrap(),
            json!({"schema_version": 1, "encoded_password": "OnBhdDEyMw=="})
        );
        assert!(!raw.contains(":pat123"), "the plaintext is not on disk");
        assert_eq!(fake.copied(), Vec::<String>::new());

        // Save stays clickable after the successful save clears the input.
        let (tick_screen, tick_effects) = plugin.tick(TickParams { now_ms: T0 + 1_000 });
        assert!(tick_effects.is_empty());
        assert_eq!(
            screen_value(&tick_screen)["blocks"][1]["items"][0]["disabled"],
            false
        );
    }

    #[test]
    fn input_enter_commits_the_value_and_the_inputs_map_wins() {
        let dir = TempDir::new("state-input-enter");
        let fake = FakeClipboard::new();
        let mut plugin = open(&dir, &fake);

        let (screen, effects) =
            call(&mut plugin, "password", json!("  secret  "), T0, &[]).unwrap();
        assert_eq!(effects_value(&effects), saved_effects());
        assert_eq!(
            screen_value(&screen)["blocks"][2]["label"],
            "Password saved successfully! Use Ctrl+Shift+V to paste it."
        );
        assert_eq!(
            settings::load(dir.path()).as_deref(),
            Some(codec::encode("secret").as_str())
        );

        let (_, effects) = call(
            &mut plugin,
            "password",
            json!("ignored-value"),
            T0 + 1_000,
            &[("password", " from-map ")],
        )
        .unwrap();
        assert_eq!(effects_value(&effects), saved_effects());
        assert_eq!(
            settings::load(dir.path()).as_deref(),
            Some(codec::encode("from-map").as_str())
        );

        // A button's `value` is not an input commit: only the `password`
        // action takes text from `value`, everything else uses `inputs` or
        // the last known text (cleared by the successful save above).
        let (screen, effects) = call(
            &mut plugin,
            "save",
            json!("value-is-not-an-input"),
            T0 + 2_000,
            &[],
        )
        .unwrap();
        assert!(effects.is_empty());
        assert_eq!(
            screen_value(&screen)["blocks"][2]["label"],
            "Please enter a password"
        );
        assert_eq!(
            settings::load(dir.path()).as_deref(),
            Some(codec::encode("from-map").as_str())
        );
    }

    #[test]
    fn saving_empty_reports_the_status_and_keeps_the_stored_password() {
        let dir = TempDir::new("state-save-empty");
        let fake = FakeClipboard::new();
        let mut plugin = open(&dir, &fake);

        let (screen, effects) =
            call(&mut plugin, "save", Value::Null, T0, &[("password", "   ")]).unwrap();
        assert!(effects.is_empty());
        assert_eq!(
            screen_value(&screen)["blocks"][2]["label"],
            "Please enter a password"
        );
        assert_eq!(
            screen_value(&screen)["blocks"][0]["items"][0]["placeholder"],
            "Type your password here…"
        );
        assert!(!settings_path(&dir).exists(), "nothing is written");

        call(
            &mut plugin,
            "save",
            Value::Null,
            T0 + 1_000,
            &[("password", "storedpw")],
        )
        .unwrap();
        let before = fs::read_to_string(settings_path(&dir)).unwrap();

        let (screen, effects) = call(
            &mut plugin,
            "save",
            Value::Null,
            T0 + 2_000,
            &[("password", "   ")],
        )
        .unwrap();
        assert!(effects.is_empty());
        let value = screen_value(&screen);
        assert_eq!(value["blocks"][2]["label"], "Please enter a password");
        assert_eq!(value["header_actions"][0]["disabled"], false);
        assert_eq!(
            value["blocks"][0]["items"][0]["placeholder"],
            "Stored — type a new password"
        );
        assert_eq!(value["blocks"][1]["items"][0]["disabled"], false);
        assert_eq!(
            fs::read_to_string(settings_path(&dir)).unwrap(),
            before,
            "the stored password is untouched"
        );

        // A later tick keeps Save clickable; only an actual Save reports the
        // blank input.
        let (tick_screen, tick_effects) = plugin.tick(TickParams { now_ms: T0 + 3_000 });
        assert!(tick_effects.is_empty());
        assert_eq!(
            screen_value(&tick_screen)["blocks"][1]["items"][0]["disabled"],
            false
        );
    }

    #[test]
    fn copy_without_a_stored_password_is_an_info_toast_and_touches_no_clipboard() {
        let dir = TempDir::new("state-copy-none");
        let fake = FakeClipboard::new();
        let mut plugin = open(&dir, &fake);

        for action in ["copy", "hotkey-copy"] {
            let (screen, effects) = call(&mut plugin, action, Value::Null, T0, &[]).unwrap();
            assert_eq!(
                effects_value(&effects),
                json!([toast("No password stored", ToastKind::Info)])
            );
            assert_eq!(
                screen_value(&screen)["blocks"][2]["label"],
                "No password stored yet"
            );
        }
        assert!(fake.copied().is_empty(), "no clipboard write was attempted");
        assert!(!settings_path(&dir).exists());
    }

    #[test]
    fn copy_decodes_the_stored_password_at_copy_time() {
        let dir = TempDir::new("state-copy-decode");
        let fake = FakeClipboard::new();
        let mut plugin = open(&dir, &fake);

        call(
            &mut plugin,
            "save",
            Value::Null,
            T0,
            &[("password", ":pat123")],
        )
        .unwrap();
        let (screen, effects) = call(&mut plugin, "copy", Value::Null, T0 + 1_000, &[]).unwrap();
        assert_eq!(
            effects_value(&effects),
            json!([toast("Password copied to clipboard", ToastKind::Success)])
        );
        assert_eq!(fake.copied(), vec![":pat123".to_string()]);
        assert_eq!(
            screen_value(&screen)["blocks"][2]["label"],
            "Password saved successfully! Use Ctrl+Shift+V to paste it."
        );

        call(
            &mut plugin,
            "save",
            Value::Null,
            T0 + 2_000,
            &[("password", "pä123 🎲")],
        )
        .unwrap();
        let (_, effects) = call(&mut plugin, "copy", Value::Null, T0 + 3_000, &[]).unwrap();
        assert_eq!(
            effects_value(&effects),
            json!([toast("Password copied to clipboard", ToastKind::Success)])
        );
        assert_eq!(
            fake.copied(),
            vec![":pat123".to_string(), "pä123 🎲".to_string()]
        );
    }

    #[test]
    fn copy_failures_become_error_toasts() {
        let dir = TempDir::new("state-copy-fail");
        let fake = FakeClipboard::new();
        let mut plugin = open(&dir, &fake);
        call(&mut plugin, "save", Value::Null, T0, &[("password", "abc")]).unwrap();

        fake.fail_with(ClipboardError::Failed);
        let (_, effects) = call(&mut plugin, "copy", Value::Null, T0 + 1_000, &[]).unwrap();
        assert_eq!(
            effects_value(&effects),
            json!([toast("Clipboard copy failed", ToastKind::Error)])
        );

        fake.fail_with(ClipboardError::NotInstalled);
        let (_, effects) = call(&mut plugin, "copy", Value::Null, T0 + 2_000, &[]).unwrap();
        assert_eq!(
            effects_value(&effects),
            json!([toast(
                "Clipboard copy failed (wl-copy not installed)",
                ToastKind::Error
            )])
        );
        assert!(fake.copied().is_empty());

        fake.clear_failure();
        let (_, effects) = call(&mut plugin, "copy", Value::Null, T0 + 3_000, &[]).unwrap();
        assert_eq!(
            effects_value(&effects),
            json!([toast("Password copied to clipboard", ToastKind::Success)])
        );
        assert_eq!(fake.copied(), vec!["abc".to_string()]);
    }

    #[test]
    fn hotkey_copy_behaves_like_copy() {
        let dir = TempDir::new("state-hotkey-copy");
        let fake = FakeClipboard::new();
        let mut plugin = open(&dir, &fake);

        call(
            &mut plugin,
            "save",
            Value::Null,
            T0,
            &[("password", ":pat123")],
        )
        .unwrap();
        let (hotkey_screen, hotkey_effects) =
            call(&mut plugin, "hotkey-copy", Value::Null, T0 + 1_000, &[]).unwrap();
        let (copy_screen, copy_effects) =
            call(&mut plugin, "copy", Value::Null, T0 + 2_000, &[]).unwrap();
        assert_eq!(effects_value(&hotkey_effects), effects_value(&copy_effects));
        assert_eq!(
            effects_value(&hotkey_effects),
            json!([toast("Password copied to clipboard", ToastKind::Success)])
        );
        assert_eq!(screen_value(&hotkey_screen), screen_value(&copy_screen));
        assert_eq!(
            fake.copied(),
            vec![":pat123".to_string(), ":pat123".to_string()]
        );

        fake.fail_with(ClipboardError::Failed);
        let (_, hotkey_failure) =
            call(&mut plugin, "hotkey-copy", Value::Null, T0 + 3_000, &[]).unwrap();
        let (_, copy_failure) = call(&mut plugin, "copy", Value::Null, T0 + 4_000, &[]).unwrap();
        assert_eq!(effects_value(&hotkey_failure), effects_value(&copy_failure));
        assert_eq!(
            effects_value(&hotkey_failure),
            json!([toast("Clipboard copy failed", ToastKind::Error)])
        );
    }

    #[test]
    fn clear_stored_is_a_two_step_action_that_expires_after_four_seconds() {
        let dir = TempDir::new("state-clear");
        let fake = FakeClipboard::new();
        let mut plugin = open(&dir, &fake);
        call(&mut plugin, "save", Value::Null, T0, &[("password", "abc")]).unwrap();
        let stored_file = fs::read_to_string(settings_path(&dir)).unwrap();

        let (screen, effects) =
            call(&mut plugin, "clear-stored", Value::Null, T0 + 1_000, &[]).unwrap();
        assert!(effects.is_empty());
        let value = screen_value(&screen);
        assert_eq!(
            value["blocks"][1]["items"][1],
            json!({"id": "clear-stored", "label": "Confirm clear?", "kind": "secondary", "disabled": false})
        );
        assert_eq!(
            value["blocks"][2]["label"],
            "Click Clear again to remove the stored password."
        );
        assert_eq!(
            fs::read_to_string(settings_path(&dir)).unwrap(),
            stored_file
        );

        // Still armed just before the window closes.
        let (screen, effects) = plugin.tick(TickParams { now_ms: T0 + 4_999 });
        assert!(effects.is_empty());
        assert_eq!(
            screen_value(&screen)["blocks"][1]["items"][1]["label"],
            "Confirm clear?"
        );

        // At four seconds the armed look and status reset without a toast.
        let (screen, effects) = plugin.tick(TickParams { now_ms: T0 + 5_000 });
        assert!(effects.is_empty());
        let value = screen_value(&screen);
        assert_eq!(
            value["blocks"][1]["items"][1]["label"],
            "Clear Stored Password"
        );
        assert_eq!(value["blocks"][2]["label"], "Password is stored.");
        assert_eq!(value["header_actions"][0]["disabled"], false);
        assert_eq!(
            fs::read_to_string(settings_path(&dir)).unwrap(),
            stored_file
        );

        // A second click inside the window really clears it.
        call(&mut plugin, "clear-stored", Value::Null, T0 + 6_000, &[]).unwrap();
        let (screen, effects) =
            call(&mut plugin, "clear-stored", Value::Null, T0 + 7_000, &[]).unwrap();
        assert_eq!(
            effects_value(&effects),
            json!([toast("Password cleared", ToastKind::Success)])
        );
        let value = screen_value(&screen);
        assert_eq!(value["blocks"][2]["label"], "Password cleared");
        assert_eq!(value["header_actions"][0]["disabled"], true);
        assert_eq!(
            value["blocks"][1]["items"][1]["label"],
            "Clear Stored Password"
        );
        assert_eq!(value["blocks"][1]["items"][1]["disabled"], true);
        assert_eq!(
            value["blocks"][0]["items"][0]["placeholder"],
            "Type your password here…"
        );
        assert_eq!(
            serde_json::from_str::<Value>(&fs::read_to_string(settings_path(&dir)).unwrap())
                .unwrap(),
            json!({"schema_version": 1, "encoded_password": null})
        );
        assert_eq!(settings::load(dir.path()), None);
        assert!(fake.copied().is_empty());

        // A click with nothing stored is a no-op.
        let (screen, effects) =
            call(&mut plugin, "clear-stored", Value::Null, T0 + 8_000, &[]).unwrap();
        assert!(effects.is_empty());
        assert_eq!(
            screen_value(&screen)["blocks"][2]["label"],
            "Password cleared"
        );

        // A second click after the window (even without an intervening tick)
        // counts as a fresh first click and does not clear.
        call(
            &mut plugin,
            "save",
            Value::Null,
            T0 + 9_000,
            &[("password", "new")],
        )
        .unwrap();
        let new_file = fs::read_to_string(settings_path(&dir)).unwrap();
        call(&mut plugin, "clear-stored", Value::Null, T0 + 10_000, &[]).unwrap();
        let (screen, effects) =
            call(&mut plugin, "clear-stored", Value::Null, T0 + 14_000, &[]).unwrap();
        assert!(effects.is_empty());
        let value = screen_value(&screen);
        assert_eq!(value["blocks"][1]["items"][1]["label"], "Confirm clear?");
        assert_eq!(
            value["blocks"][2]["label"],
            "Click Clear again to remove the stored password."
        );
        assert_eq!(
            fs::read_to_string(settings_path(&dir)).unwrap(),
            new_file,
            "the password is still stored"
        );
    }

    #[test]
    fn copy_and_hotkey_copy_cancel_a_pending_clear() {
        let dir = TempDir::new("state-copy-disarms");
        let fake = FakeClipboard::new();
        let mut plugin = open(&dir, &fake);
        call(&mut plugin, "save", Value::Null, T0, &[("password", "abc")]).unwrap();
        call(&mut plugin, "clear-stored", Value::Null, T0 + 1_000, &[]).unwrap();

        let (screen, effects) = call(&mut plugin, "copy", Value::Null, T0 + 2_000, &[]).unwrap();
        assert_eq!(
            effects_value(&effects),
            json!([toast("Password copied to clipboard", ToastKind::Success)])
        );
        let value = screen_value(&screen);
        assert_eq!(
            value["blocks"][1]["items"][1]["label"],
            "Clear Stored Password"
        );
        assert_eq!(value["blocks"][2]["label"], "Password is stored.");
        assert_eq!(
            settings::load(dir.path()).as_deref(),
            Some(codec::encode("abc").as_str()),
            "copy never clears the stored password"
        );

        // Since the prior arm was cancelled, the next clear click only arms.
        let (screen, effects) =
            call(&mut plugin, "clear-stored", Value::Null, T0 + 3_000, &[]).unwrap();
        assert!(effects.is_empty());
        assert_eq!(
            screen_value(&screen)["blocks"][1]["items"][1]["label"],
            "Confirm clear?"
        );

        let (screen, effects) =
            call(&mut plugin, "hotkey-copy", Value::Null, T0 + 4_000, &[]).unwrap();
        assert_eq!(
            effects_value(&effects),
            json!([toast("Password copied to clipboard", ToastKind::Success)])
        );
        let value = screen_value(&screen);
        assert_eq!(
            value["blocks"][1]["items"][1]["label"],
            "Clear Stored Password"
        );
        assert_eq!(value["blocks"][2]["label"], "Password is stored.");
    }

    #[test]
    fn saving_a_new_password_replaces_the_old_one_and_disarms_clear() {
        let dir = TempDir::new("state-replace");
        let fake = FakeClipboard::new();
        let mut plugin = open(&dir, &fake);

        call(&mut plugin, "save", Value::Null, T0, &[("password", "one")]).unwrap();
        call(&mut plugin, "clear-stored", Value::Null, T0 + 1_000, &[]).unwrap();
        let (screen, effects) = call(
            &mut plugin,
            "save",
            Value::Null,
            T0 + 2_000,
            &[("password", "two")],
        )
        .unwrap();
        assert_eq!(effects_value(&effects), saved_effects());
        let value = screen_value(&screen);
        assert_eq!(
            value["blocks"][1]["items"][1]["label"],
            "Clear Stored Password"
        );
        assert_eq!(
            value["blocks"][2]["label"],
            "Password saved successfully! Use Ctrl+Shift+V to paste it."
        );
        assert_eq!(value["blocks"][1]["items"][0]["disabled"], false);
        assert_eq!(
            settings::load(dir.path()).as_deref(),
            Some(codec::encode("two").as_str())
        );
    }

    #[test]
    fn a_password_survives_reload_and_a_corrupt_document_reads_as_empty() {
        let dir = TempDir::new("state-reload");
        let fake = FakeClipboard::new();
        {
            let mut plugin = open(&dir, &fake);
            call(
                &mut plugin,
                "save",
                Value::Null,
                T0,
                &[("password", "persist")],
            )
            .unwrap();
        }

        let fake2 = FakeClipboard::new();
        let mut reopened = open(&dir, &fake2);
        let value = screen_value(&reopened.screen());
        assert_eq!(value["header_actions"][0]["disabled"], false);
        assert_eq!(
            value["blocks"][0]["items"][0]["placeholder"],
            "Stored — type a new password"
        );
        assert_eq!(value["blocks"][2]["label"], "Password is stored.");
        call(&mut reopened, "copy", Value::Null, T0 + 1_000, &[]).unwrap();
        assert_eq!(fake2.copied(), vec!["persist".to_string()]);

        fs::write(settings_path(&dir), "{ this is not json").unwrap();
        let fake3 = FakeClipboard::new();
        let mut corrupt = open(&dir, &fake3);
        let value = screen_value(&corrupt.screen());
        assert_eq!(value["header_actions"][0]["disabled"], true);
        assert_eq!(value["blocks"][2]["label"], "No password stored yet");
        let (_, effects) = call(&mut corrupt, "copy", Value::Null, T0 + 2_000, &[]).unwrap();
        assert_eq!(
            effects_value(&effects),
            json!([toast("No password stored", ToastKind::Info)])
        );
        assert_eq!(
            fs::read_to_string(settings_path(&dir)).unwrap(),
            "{ this is not json",
            "reading a bad document never rewrites it"
        );
        assert!(fake3.copied().is_empty());
    }

    #[test]
    fn shutdown_retries_a_pending_persist_and_is_a_noop_when_nothing_is_pending() {
        let dir = TempDir::new("state-shutdown");
        let fake = FakeClipboard::new();
        let mut plugin = open(&dir, &fake);
        plugin.shutdown();
        assert!(
            fs::read_dir(dir.path()).unwrap().next().is_none(),
            "a clean shutdown writes nothing"
        );

        // Replace the data directory with a regular file so the save fails;
        // the in-memory change stays pending for shutdown to retry.
        fs::remove_dir_all(dir.path()).unwrap();
        fs::write(dir.path(), b"blocked").unwrap();
        let result = call(
            &mut plugin,
            "save",
            Value::Null,
            T0,
            &[("password", "pending-secret")],
        );
        let error = result.expect_err("the blocked save fails");
        assert!(error.contains("could not save the password"), "{error}");
        assert!(plugin.pending_persist);
        assert!(
            !plugin.screen().header_actions[0].disabled,
            "the in-memory state is authoritative until a write lands"
        );

        fs::remove_file(dir.path()).unwrap();
        fs::create_dir_all(dir.path()).unwrap();
        plugin.shutdown();
        assert!(!plugin.pending_persist);
        assert_eq!(
            settings::load(dir.path()).as_deref(),
            Some(codec::encode("pending-secret").as_str())
        );
    }
}
