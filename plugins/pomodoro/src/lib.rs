//! Pomodoro native plugin for Warp Station.
//!
//! The library owns the whole timer: settings, phases, cycle, completed Focus
//! sessions, persisted state, the native screen and the `notify`/`alert`
//! effects. Station loads it into its own process, drives it through the C ABI
//! v1 exports below on one worker thread, and renders the declarative screen
//! itself.
//!
//! Data lives only in the `data_dir` the host passes to `init`:
//! `settings.json`, `state.json` and `history.json`. The plugin never reads or
//! writes a user home folder on its own, and it starts clean when those files
//! are absent.

mod ffi;
mod history;
mod screen;
mod settings;
mod state;
mod store;
#[cfg(test)]
mod test_support;
mod timer;

use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

use chrono::{DateTime, Duration, Local, Utc};
use serde_json::Value;

use crate::ffi::{InitParams, InvokeParams, RequestEnvelope, TickParams, WarpPluginBuffer};
use crate::history::History;
use crate::screen::{Effect, Screen};
use crate::settings::{
    LONG_BREAK_EVERY_MAX, LONG_BREAK_EVERY_MIN, MINUTES_MAX, MINUTES_MIN, Settings, SettingsFile,
};
use crate::state::TimerState;
use crate::timer::{Timer, Transition};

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
    let plugin = Plugin::open(Path::new(&params.data_dir), Local::now())?;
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
    let params: TickParams = ffi::parse_params("tick", request.params.clone())?;
    let mut session = session_lock();
    let plugin = match &mut *session {
        Lifecycle::Active(plugin) => plugin,
        Lifecycle::Uninitialized => return Err(NOT_INITIALIZED.to_string()),
        Lifecycle::ShutDown => return Err(SHUT_DOWN.to_string()),
    };
    let (screen, effects) = plugin.tick(params)?;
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

/// One invoked control: a button, a settings field or a settings switch.
enum Action {
    Primary,
    Skip,
    Reset,
    Field(SettingField, u32),
    Switch(SettingSwitch, bool),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SettingField {
    WorkMinutes,
    ShortBreakMinutes,
    LongBreakMinutes,
    LongBreakEvery,
}

impl SettingField {
    fn set(self, settings: &mut Settings, value: u32) {
        match self {
            Self::WorkMinutes => settings.set_work_minutes(value),
            Self::ShortBreakMinutes => settings.set_short_break_minutes(value),
            Self::LongBreakMinutes => settings.set_long_break_minutes(value),
            Self::LongBreakEvery => settings.set_long_break_every(value),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SettingSwitch {
    AutoStartBreaks,
    AutoStartWork,
    DesktopNotifications,
    SoundEnabled,
}

impl SettingSwitch {
    fn set(self, settings: &mut Settings, value: bool) {
        match self {
            Self::AutoStartBreaks => settings.auto_start_breaks = value,
            Self::AutoStartWork => settings.auto_start_work = value,
            Self::DesktopNotifications => settings.desktop_notifications = value,
            Self::SoundEnabled => settings.sound_enabled = value,
        }
    }
}

impl Action {
    /// Validates the action id and its value without touching any state; an
    /// invalid invocation must leave the timer exactly as it was.
    fn parse(name: &str, value: &Value) -> Result<Self, String> {
        match name {
            "primary" => {
                require_button_value(name, value)?;
                Ok(Self::Primary)
            }
            "skip" => {
                require_button_value(name, value)?;
                Ok(Self::Skip)
            }
            "reset" => {
                require_button_value(name, value)?;
                Ok(Self::Reset)
            }
            "work_minutes" => Ok(Self::Field(
                SettingField::WorkMinutes,
                clamp_setting_number(name, value, MINUTES_MIN, MINUTES_MAX)?,
            )),
            "short_break_minutes" => Ok(Self::Field(
                SettingField::ShortBreakMinutes,
                clamp_setting_number(name, value, MINUTES_MIN, MINUTES_MAX)?,
            )),
            "long_break_minutes" => Ok(Self::Field(
                SettingField::LongBreakMinutes,
                clamp_setting_number(name, value, MINUTES_MIN, MINUTES_MAX)?,
            )),
            "long_break_every" => Ok(Self::Field(
                SettingField::LongBreakEvery,
                clamp_setting_number(name, value, LONG_BREAK_EVERY_MIN, LONG_BREAK_EVERY_MAX)?,
            )),
            "auto_start_breaks" => Ok(Self::Switch(
                SettingSwitch::AutoStartBreaks,
                switch_value(name, value)?,
            )),
            "auto_start_work" => Ok(Self::Switch(
                SettingSwitch::AutoStartWork,
                switch_value(name, value)?,
            )),
            "desktop_notifications" => Ok(Self::Switch(
                SettingSwitch::DesktopNotifications,
                switch_value(name, value)?,
            )),
            "sound_enabled" => Ok(Self::Switch(
                SettingSwitch::SoundEnabled,
                switch_value(name, value)?,
            )),
            other => Err(format!("unknown action: {other}")),
        }
    }
}

fn require_button_value(name: &str, value: &Value) -> Result<(), String> {
    if value.is_null() {
        Ok(())
    } else {
        Err(format!("button action {name} does not take a value"))
    }
}

fn switch_value(name: &str, value: &Value) -> Result<bool, String> {
    value
        .as_bool()
        .ok_or_else(|| format!("action {name} expects a boolean value"))
}

/// Fields are integer settings. Out-of-range integers are clamped into the
/// field's bounds; a non-integer value is rejected.
fn clamp_setting_number(name: &str, value: &Value, min: u32, max: u32) -> Result<u32, String> {
    if let Some(number) = value.as_i64() {
        return Ok(number.clamp(i64::from(min), i64::from(max)) as u32);
    }
    if let Some(number) = value.as_u64() {
        return Ok(number.clamp(u64::from(min), u64::from(max)) as u32);
    }
    Err(format!("action {name} expects an integer value"))
}

fn local_from_ms(now_ms: i64) -> Option<DateTime<Local>> {
    DateTime::<Utc>::from_timestamp_millis(now_ms).map(|utc| utc.with_timezone(&Local))
}

/// The live plugin instance: settings, timer, history and the clock state the
/// host's `now_ms` samples drive.
struct Plugin {
    data_dir: PathBuf,
    settings: SettingsFile,
    timer: Timer,
    history: History,
    /// The previous host timestamp; the first sample only establishes the
    /// baseline, so time while Station was closed is never counted.
    last_now_ms: Option<i64>,
    /// Sub-second remainder carried between ticks so a fast or late tick
    /// still accounts for the whole elapsed time.
    carry_ms: i64,
    /// The local time the plugin opened at, used for the screen's daily
    /// counts before the first tick arrives.
    fallback_now: DateTime<Local>,
}

impl Plugin {
    fn open(data_dir: &Path, now: DateTime<Local>) -> Result<Self, String> {
        std::fs::create_dir_all(data_dir)
            .map_err(|err| format!("could not prepare the plugin data directory: {err}"))?;
        let settings = SettingsFile::load(data_dir);
        let history = History::load(data_dir);
        let saved = state::load(data_dir);
        let timer = state::restore(settings.settings(), saved, now.date_naive());
        Ok(Self {
            data_dir: data_dir.to_path_buf(),
            settings,
            timer,
            history,
            last_now_ms: None,
            carry_ms: 0,
            fallback_now: now,
        })
    }

    /// The local time the plugin currently knows: the last host sample, or
    /// the time it opened before any sample arrived.
    fn current_local(&self) -> DateTime<Local> {
        self.last_now_ms
            .and_then(local_from_ms)
            .unwrap_or(self.fallback_now)
    }

    fn screen(&self) -> Screen {
        let counts = self.history.counts(self.current_local().date_naive());
        screen::build(&self.timer, counts)
    }

    /// Applies the elapsed whole seconds since the previous sample to a
    /// running timer, carrying the sub-second remainder forward. A `now_ms`
    /// that goes backwards is treated as a clock adjustment: nothing advances
    /// and the new sample becomes the baseline. Sub-second time is only
    /// carried while the timer keeps running, so a pause never banks time.
    fn advance_to(&mut self, now_ms: i64, now: DateTime<Local>) -> Vec<Transition> {
        let Some(last) = self.last_now_ms else {
            self.last_now_ms = Some(now_ms);
            return Vec::new();
        };
        self.last_now_ms = Some(now_ms);
        if !self.timer.running() {
            self.carry_ms = 0;
            return Vec::new();
        }
        let delta = now_ms.saturating_sub(last);
        if delta <= 0 {
            if delta < 0 {
                self.carry_ms = 0;
            }
            return Vec::new();
        }
        let total = self.carry_ms.saturating_add(delta);
        let seconds = total / 1000;
        let carry = total % 1000;
        if seconds == 0 {
            self.carry_ms = carry;
            return Vec::new();
        }
        // The countdown reached the end of these seconds `carry` ms before
        // the tick's own sample; stamp transitions with that instant.
        let effective_now = now - Duration::milliseconds(carry);
        let transitions = self.timer.advance(seconds as u64, effective_now);
        self.carry_ms = if self.timer.running() { carry } else { 0 };
        transitions
    }

    /// Records completed Focus sessions from the transitions and saves the
    /// history when one landed. Breaks are never recorded.
    fn record_transitions(&mut self, transitions: &[Transition]) {
        let mut recorded = false;
        for transition in transitions {
            if transition.ended.is_work() {
                self.history
                    .record_work(transition.ended_at, transition.seconds);
                recorded = true;
            }
        }
        if recorded {
            // A write failure never stops the timer: the in-memory history is
            // authoritative for this session and the next record retries.
            let _ = self.history.save(&self.data_dir);
        }
    }

    /// Writes the timer's current persisted state. Persistence failures never
    /// block the timer or hide the screen; the next edge rewrites the whole
    /// document.
    fn write_state(&self, now: DateTime<Local>) {
        let snapshot = TimerState::capture(&self.timer, now);
        let _ = state::save(&self.data_dir, &snapshot);
    }

    fn settings_changed(&mut self) {
        self.timer.apply_settings(self.settings.settings());
        // A settings change is an edge; a write failure never blocks the
        // timer and the next save rewrites the whole document.
        let _ = self.settings.save(&self.data_dir);
    }

    fn apply_action(&mut self, action: Action) {
        match action {
            Action::Primary => self.timer.toggle(),
            Action::Skip => self.timer.skip(),
            Action::Reset => self.timer.reset(),
            Action::Field(field, value) => {
                field.set(self.settings.settings_mut(), value);
                self.settings_changed();
            }
            Action::Switch(switch, value) => {
                switch.set(self.settings.settings_mut(), value);
                self.settings_changed();
            }
        }
    }

    fn invoke(&mut self, params: InvokeParams) -> Result<(Screen, Vec<Effect>), String> {
        // Validate the action before the timer or the clock state moves.
        let action = Action::parse(&params.action, &params.value)?;
        let now =
            local_from_ms(params.now_ms).ok_or_else(|| "now_ms is out of range".to_string())?;
        let transitions = self.advance_to(params.now_ms, now);
        self.record_transitions(&transitions);
        // Effects belong to the natural completions that happened before this
        // action, under the settings in force when they completed.
        let effects = screen::phase_effects(&transitions, self.settings.settings());
        self.apply_action(action);
        // Every invoke is an edge (start, pause, reset, skip, settings).
        self.write_state(now);
        Ok((self.screen(), effects))
    }

    fn tick(&mut self, params: TickParams) -> Result<(Screen, Vec<Effect>), String> {
        let now =
            local_from_ms(params.now_ms).ok_or_else(|| "now_ms is out of range".to_string())?;
        let transitions = self.advance_to(params.now_ms, now);
        self.record_transitions(&transitions);
        let effects = screen::phase_effects(&transitions, self.settings.settings());
        if !transitions.is_empty() {
            // A natural phase end is an edge; an ordinary second is not.
            self.write_state(now);
        }
        Ok((self.screen(), effects))
    }

    fn shutdown(&mut self) {
        // The state is saved exactly as it stands, including a running state:
        // a same-day restore continues from the remaining time, and the time
        // Station was closed is never counted because no sample is taken. The
        // date uses the last host-clock sample (or the open time), so the
        // document stays consistent with the timer's own clock.
        let now = self.current_local();
        self.write_state(now);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::TempDir;
    use crate::timer::Phase;
    use chrono::NaiveDate;
    use serde_json::json;
    use std::fs;
    use std::path::Path;

    fn local_at(
        year: i32,
        month: u32,
        day: u32,
        hour: u32,
        minute: u32,
        second: u32,
    ) -> DateTime<Local> {
        NaiveDate::from_ymd_opt(year, month, day)
            .unwrap()
            .and_hms_opt(hour, minute, second)
            .unwrap()
            .and_local_timezone(Local)
            .single()
            .expect("an unambiguous local time")
    }

    fn at_ms(at: DateTime<Local>) -> i64 {
        at.timestamp_millis()
    }

    fn open_at(dir: &Path, at: DateTime<Local>) -> Plugin {
        Plugin::open(dir, at).expect("the plugin opens")
    }

    fn invoke_action(
        plugin: &mut Plugin,
        action: &str,
        value: Value,
        at: DateTime<Local>,
    ) -> Result<(Screen, Vec<Effect>), String> {
        plugin.invoke(InvokeParams {
            action: action.to_string(),
            value,
            now_ms: at_ms(at),
        })
    }

    fn invoke_ok(
        plugin: &mut Plugin,
        action: &str,
        value: Value,
        at: DateTime<Local>,
    ) -> (Screen, Vec<Effect>) {
        invoke_action(plugin, action, value, at).expect("the action succeeds")
    }

    fn tick_at(plugin: &mut Plugin, at: DateTime<Local>) -> (Screen, Vec<Effect>) {
        plugin
            .tick(TickParams { now_ms: at_ms(at) })
            .expect("the tick succeeds")
    }

    fn screen_json(screen: &Screen) -> Value {
        serde_json::to_value(screen).unwrap()
    }

    fn timer_block(screen: &Screen, index: usize) -> Value {
        screen_json(screen)["blocks"][0]["blocks"][index].clone()
    }

    fn status(screen: &Screen) -> String {
        timer_block(screen, 0)["label"]
            .as_str()
            .unwrap()
            .to_string()
    }

    fn display_label(screen: &Screen) -> String {
        timer_block(screen, 1)["label"]
            .as_str()
            .unwrap()
            .to_string()
    }

    fn remaining(screen: &Screen) -> String {
        timer_block(screen, 1)["value"]
            .as_str()
            .unwrap()
            .to_string()
    }

    fn metric(screen: &Screen, index: usize) -> String {
        timer_block(screen, 2)["items"][index]["value"]
            .as_str()
            .unwrap()
            .to_string()
    }

    fn action_label(screen: &Screen, index: usize) -> String {
        timer_block(screen, 3)["items"][index]["label"]
            .as_str()
            .unwrap()
            .to_string()
    }

    fn skip_disabled(screen: &Screen) -> bool {
        timer_block(screen, 3)["items"][1]["disabled"]
            .as_bool()
            .unwrap_or(false)
    }

    fn field_value(screen: &Screen, index: usize) -> u64 {
        screen_json(screen)["blocks"][1]["blocks"][0]["items"][index]["value"]
            .as_u64()
            .unwrap()
    }

    fn switch_value(screen: &Screen, index: usize) -> bool {
        screen_json(screen)["blocks"][1]["blocks"][1]["items"][index]["value"]
            .as_bool()
            .unwrap()
    }

    fn read_json(path: &Path) -> Value {
        serde_json::from_str(&fs::read_to_string(path).expect("the file exists"))
            .expect("valid JSON")
    }

    fn state_file(dir: &Path) -> Value {
        read_json(&dir.join("state.json"))
    }

    fn settings_file(dir: &Path) -> Value {
        read_json(&dir.join("settings.json"))
    }

    fn history_file(dir: &Path) -> Value {
        read_json(&dir.join("history.json"))
    }

    fn stamp(at: DateTime<Local>) -> String {
        at.to_rfc3339_opts(chrono::SecondsFormat::Secs, false)
    }

    #[test]
    fn a_clean_start_is_paused_focus_with_zero_counts() {
        let dir = TempDir::new("clean-start");
        let t0 = local_at(2026, 11, 15, 9, 0, 0);
        let plugin = open_at(dir.path(), t0);
        let screen = plugin.screen();
        assert_eq!(status(&screen), "Paused");
        assert_eq!(display_label(&screen), "Focus");
        assert_eq!(remaining(&screen), "25:00");
        assert_eq!(metric(&screen, 0), "0 of 4");
        assert_eq!(metric(&screen, 1), "0");
        assert_eq!(metric(&screen, 2), "0");
        assert_eq!(action_label(&screen, 0), "Start");
        assert!(skip_disabled(&screen));
        assert_eq!(field_value(&screen, 0), 25);
        assert_eq!(field_value(&screen, 1), 5);
        assert_eq!(field_value(&screen, 2), 15);
        assert_eq!(field_value(&screen, 3), 4);
        assert!(switch_value(&screen, 0));
        assert!(!switch_value(&screen, 1));
        assert!(switch_value(&screen, 2));
        assert!(switch_value(&screen, 3));
        assert_eq!(plugin.timer.phase(), Phase::Work);
        assert_eq!(plugin.timer.remaining_seconds(), 1500);
        assert_eq!(plugin.timer.completed_in_cycle(), 0);
        assert!(!plugin.timer.running());

        // Reading the screen is side-effect-free and creates no file.
        assert_eq!(screen_json(&screen), screen_json(&plugin.screen()));
        assert!(
            fs::read_dir(dir.path()).unwrap().next().is_none(),
            "a fresh data dir stays empty until an edge is written"
        );
    }

    #[test]
    fn elapsed_time_comes_from_now_ms_with_subsecond_remainder_carried() {
        let dir = TempDir::new("advance");
        let t0 = local_at(2026, 11, 15, 9, 0, 0);
        let mut plugin = open_at(dir.path(), t0);

        let (screen, effects) = invoke_ok(&mut plugin, "primary", Value::Null, t0);
        assert!(effects.is_empty());
        assert_eq!(status(&screen), "Running");
        assert_eq!(remaining(&screen), "25:00");
        assert_eq!(action_label(&screen, 0), "Pause");
        assert!(!skip_disabled(&screen));

        let (screen, _) = tick_at(&mut plugin, t0 + Duration::milliseconds(1000));
        assert_eq!(remaining(&screen), "24:59");
        let (screen, _) = tick_at(&mut plugin, t0 + Duration::milliseconds(2500));
        assert_eq!(remaining(&screen), "24:58");
        let (screen, _) = tick_at(&mut plugin, t0 + Duration::milliseconds(2500));
        assert_eq!(
            remaining(&screen),
            "24:58",
            "a repeated sample adds nothing"
        );
        let (screen, _) = tick_at(&mut plugin, t0 + Duration::milliseconds(3000));
        assert_eq!(remaining(&screen), "24:57");

        // Pausing freezes the countdown and a paused interval is not banked.
        let (screen, _) = invoke_ok(
            &mut plugin,
            "primary",
            Value::Null,
            t0 + Duration::milliseconds(3000),
        );
        assert_eq!(status(&screen), "Paused");
        assert_eq!(remaining(&screen), "24:57");
        let (screen, _) = tick_at(&mut plugin, t0 + Duration::milliseconds(60_000));
        assert_eq!(remaining(&screen), "24:57");
        let (screen, _) = invoke_ok(
            &mut plugin,
            "primary",
            Value::Null,
            t0 + Duration::milliseconds(60_000),
        );
        assert_eq!(status(&screen), "Running");
        let (screen, _) = tick_at(&mut plugin, t0 + Duration::milliseconds(61_000));
        assert_eq!(remaining(&screen), "24:56");
    }

    #[test]
    fn a_backwards_clock_sample_does_not_advance_and_rebases() {
        let dir = TempDir::new("backwards");
        let t0 = local_at(2026, 11, 15, 9, 0, 0);
        let mut plugin = open_at(dir.path(), t0);
        invoke_ok(&mut plugin, "primary", Value::Null, t0);
        let (screen, _) = tick_at(&mut plugin, t0 + Duration::seconds(5));
        assert_eq!(remaining(&screen), "24:55");
        let (screen, _) = tick_at(&mut plugin, t0 + Duration::seconds(2));
        assert_eq!(remaining(&screen), "24:55");
        let (screen, _) = tick_at(&mut plugin, t0 + Duration::seconds(3));
        assert_eq!(remaining(&screen), "24:54");
    }

    #[test]
    fn invoke_applies_elapsed_time_before_the_action() {
        let dir = TempDir::new("invoke-elapsed");
        let t0 = local_at(2026, 11, 15, 9, 0, 0);
        let mut plugin = open_at(dir.path(), t0);
        invoke_ok(&mut plugin, "primary", Value::Null, t0);

        let (screen, effects) = invoke_ok(
            &mut plugin,
            "primary",
            Value::Null,
            t0 + Duration::seconds(10),
        );
        assert!(effects.is_empty());
        assert_eq!(status(&screen), "Paused");
        assert_eq!(remaining(&screen), "24:50");
        let state = state_file(dir.path());
        assert_eq!(state["remaining_seconds"], 1490);
        assert_eq!(state["running"], false);

        invoke_ok(
            &mut plugin,
            "primary",
            Value::Null,
            t0 + Duration::seconds(10),
        );
        let (screen, _) = invoke_ok(&mut plugin, "skip", Value::Null, t0 + Duration::seconds(20));
        assert_eq!(status(&screen), "Running");
        assert_eq!(display_label(&screen), "Short break");
        assert_eq!(remaining(&screen), "5:00");
        assert_eq!(metric(&screen, 0), "0 of 4");
    }

    #[test]
    fn primary_skip_and_reset_match_the_old_timer_semantics() {
        let dir = TempDir::new("buttons");
        let t0 = local_at(2026, 11, 15, 9, 0, 0);
        let mut plugin = open_at(dir.path(), t0);

        // Reset at the start keeps a full paused Focus phase.
        let (screen, effects) = invoke_ok(&mut plugin, "reset", Value::Null, t0);
        assert!(effects.is_empty());
        assert_eq!(status(&screen), "Paused");
        assert_eq!(remaining(&screen), "25:00");
        assert_eq!(action_label(&screen, 0), "Start");
        assert!(skip_disabled(&screen));
        assert_eq!(timer_block(&screen, 3)["items"][2]["disabled"], Value::Null);

        // Start runs, Pause freezes, Reset returns to the full phase paused.
        invoke_ok(&mut plugin, "primary", Value::Null, t0);
        let (screen, _) = tick_at(&mut plugin, t0 + Duration::seconds(10));
        assert_eq!(remaining(&screen), "24:50");
        let (screen, _) = invoke_ok(
            &mut plugin,
            "primary",
            Value::Null,
            t0 + Duration::seconds(10),
        );
        assert_eq!(status(&screen), "Paused");
        assert_eq!(remaining(&screen), "24:50");
        assert_eq!(action_label(&screen, 0), "Start");
        assert!(skip_disabled(&screen));
        let (screen, _) = invoke_ok(
            &mut plugin,
            "reset",
            Value::Null,
            t0 + Duration::seconds(10),
        );
        assert_eq!(status(&screen), "Paused");
        assert_eq!(remaining(&screen), "25:00");

        // A running Skip advances without counting and keeps running.
        invoke_ok(
            &mut plugin,
            "primary",
            Value::Null,
            t0 + Duration::seconds(10),
        );
        let (screen, _) = tick_at(&mut plugin, t0 + Duration::seconds(20));
        assert_eq!(remaining(&screen), "24:50");
        let (screen, effects) =
            invoke_ok(&mut plugin, "skip", Value::Null, t0 + Duration::seconds(20));
        assert!(effects.is_empty(), "a skip is not a natural completion");
        assert_eq!(status(&screen), "Running");
        assert_eq!(display_label(&screen), "Short break");
        assert_eq!(remaining(&screen), "5:00");
        assert_eq!(metric(&screen, 0), "0 of 4");
        assert_eq!(metric(&screen, 1), "0");
        assert_eq!(metric(&screen, 2), "0");
        assert!(
            !dir.path().join("history.json").exists(),
            "a skip records nothing"
        );
        let state = state_file(dir.path());
        assert_eq!(state["phase"], "short_break");
        assert_eq!(state["running"], true);

        let (screen, _) = invoke_ok(&mut plugin, "skip", Value::Null, t0 + Duration::seconds(20));
        assert_eq!(status(&screen), "Running");
        assert_eq!(display_label(&screen), "Focus");
        assert_eq!(remaining(&screen), "25:00");

        // A paused Skip advances but leaves the timer paused and Skip disabled.
        let (screen, _) = invoke_ok(
            &mut plugin,
            "primary",
            Value::Null,
            t0 + Duration::seconds(20),
        );
        assert_eq!(status(&screen), "Paused");
        let (screen, _) = invoke_ok(&mut plugin, "skip", Value::Null, t0 + Duration::seconds(20));
        assert_eq!(status(&screen), "Paused");
        assert_eq!(display_label(&screen), "Short break");
        assert_eq!(remaining(&screen), "5:00");
        assert!(skip_disabled(&screen));
    }

    #[test]
    fn skipping_a_long_break_starts_the_next_cycle() {
        let dir = TempDir::new("skip-long-break");
        let t0 = local_at(2026, 11, 15, 9, 0, 0);
        let mut plugin = open_at(dir.path(), t0);
        invoke_ok(&mut plugin, "work_minutes", json!(1), t0);
        invoke_ok(&mut plugin, "short_break_minutes", json!(1), t0);
        invoke_ok(&mut plugin, "long_break_every", json!(1), t0);
        invoke_ok(&mut plugin, "primary", Value::Null, t0);
        let (screen, effects) = tick_at(&mut plugin, t0 + Duration::seconds(60));
        assert_eq!(display_label(&screen), "Long break");
        assert_eq!(metric(&screen, 0), "1 of 1");
        assert_eq!(effects.len(), 2);
        assert_eq!(metric(&screen, 1), "1");

        let (screen, effects) =
            invoke_ok(&mut plugin, "skip", Value::Null, t0 + Duration::seconds(60));
        assert!(effects.is_empty());
        assert_eq!(status(&screen), "Running");
        assert_eq!(display_label(&screen), "Focus");
        assert_eq!(remaining(&screen), "1:00");
        assert_eq!(metric(&screen, 0), "0 of 1");
        assert_eq!(
            history_file(dir.path())["sessions"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
    }

    #[test]
    fn a_natural_work_completion_records_history_and_emits_effects_once() {
        let dir = TempDir::new("work-completion");
        let t0 = local_at(2026, 11, 15, 9, 0, 0);
        let mut plugin = open_at(dir.path(), t0);
        invoke_ok(&mut plugin, "work_minutes", json!(1), t0);
        invoke_ok(&mut plugin, "primary", Value::Null, t0);

        let completed_at = t0 + Duration::seconds(60);
        let (screen, effects) = tick_at(&mut plugin, completed_at);
        assert_eq!(
            status(&screen),
            "Running",
            "auto-start breaks is on by default"
        );
        assert_eq!(display_label(&screen), "Short break");
        assert_eq!(remaining(&screen), "5:00");
        assert_eq!(metric(&screen, 0), "1 of 4");
        assert_eq!(metric(&screen, 1), "1");
        assert_eq!(metric(&screen, 2), "1");
        assert_eq!(
            serde_json::to_value(&effects).unwrap(),
            json!([
                {
                    "type": "notify",
                    "summary": "Warp Pomodoro: Work session complete",
                    "body": "A short break is next.",
                    "severity": "info"
                },
                {"type": "alert"}
            ])
        );

        let history = history_file(dir.path());
        assert_eq!(history["schema_version"], 1);
        assert_eq!(history["sessions"].as_array().unwrap().len(), 1);
        assert_eq!(history["sessions"][0]["kind"], "work");
        assert_eq!(history["sessions"][0]["seconds"], 60);
        assert_eq!(history["sessions"][0]["ended_at"], stamp(completed_at));

        let state = state_file(dir.path());
        assert_eq!(state["schema_version"], 1);
        assert_eq!(state["phase"], "short_break");
        assert_eq!(state["running"], true);
        assert_eq!(state["remaining_seconds"], 300);
        assert_eq!(state["completed_in_cycle"], 1);
        assert_eq!(state["session_date"], "2026-11-15");
        assert_eq!(state["updated_at"], stamp(completed_at));

        // The same sample again does not repeat the transition or the effects.
        let (screen, effects) = tick_at(&mut plugin, completed_at);
        assert!(effects.is_empty());
        assert_eq!(metric(&screen, 1), "1");
        assert_eq!(
            history_file(dir.path())["sessions"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
    }

    #[test]
    fn a_break_completion_uses_break_words_and_respects_auto_start_work() {
        let dir = TempDir::new("break-completion");
        let t0 = local_at(2026, 11, 15, 9, 0, 0);
        let mut plugin = open_at(dir.path(), t0);
        invoke_ok(&mut plugin, "work_minutes", json!(1), t0);
        invoke_ok(&mut plugin, "short_break_minutes", json!(1), t0);
        invoke_ok(&mut plugin, "primary", Value::Null, t0);
        tick_at(&mut plugin, t0 + Duration::seconds(60));

        let (screen, effects) = tick_at(&mut plugin, t0 + Duration::seconds(120));
        assert_eq!(status(&screen), "Paused", "auto-start focus defaults off");
        assert_eq!(display_label(&screen), "Focus");
        assert_eq!(remaining(&screen), "1:00");
        assert_eq!(metric(&screen, 0), "1 of 4");
        assert_eq!(metric(&screen, 1), "1");
        assert_eq!(
            serde_json::to_value(&effects).unwrap(),
            json!([
                {
                    "type": "notify",
                    "summary": "Warp Pomodoro: Break over",
                    "body": "Back to work.",
                    "severity": "info"
                },
                {"type": "alert"}
            ])
        );
        assert_eq!(
            history_file(dir.path())["sessions"]
                .as_array()
                .unwrap()
                .len(),
            1,
            "a break is never written to history"
        );

        // Turning auto-start focus on lets the next break roll into work.
        invoke_ok(
            &mut plugin,
            "auto_start_work",
            json!(true),
            t0 + Duration::seconds(120),
        );
        invoke_ok(
            &mut plugin,
            "primary",
            Value::Null,
            t0 + Duration::seconds(120),
        );
        let (screen, _) = tick_at(&mut plugin, t0 + Duration::seconds(180));
        assert_eq!(display_label(&screen), "Short break");
        assert_eq!(status(&screen), "Running");
        assert_eq!(metric(&screen, 1), "2");
        let (screen, effects) = tick_at(&mut plugin, t0 + Duration::seconds(240));
        assert_eq!(status(&screen), "Running");
        assert_eq!(display_label(&screen), "Focus");
        assert_eq!(remaining(&screen), "1:00");
        assert_eq!(metric(&screen, 0), "2 of 4");
        assert_eq!(metric(&screen, 1), "2");
        assert_eq!(effects.len(), 2);
        assert_eq!(
            serde_json::to_value(&effects[0]).unwrap()["body"],
            "Back to work."
        );
    }

    #[test]
    fn every_fourth_work_completion_takes_a_long_break_that_closes_the_cycle() {
        let dir = TempDir::new("long-break-cycle");
        let t0 = local_at(2026, 11, 15, 9, 0, 0);
        let mut plugin = open_at(dir.path(), t0);
        invoke_ok(&mut plugin, "work_minutes", json!(1), t0);
        invoke_ok(&mut plugin, "short_break_minutes", json!(1), t0);
        invoke_ok(&mut plugin, "long_break_minutes", json!(1), t0);
        invoke_ok(&mut plugin, "auto_start_work", json!(true), t0);
        invoke_ok(&mut plugin, "primary", Value::Null, t0);

        // Four work phases and the three short breaks between them: 7 minutes.
        let (screen, effects) = tick_at(&mut plugin, t0 + Duration::seconds(420));
        assert_eq!(status(&screen), "Running");
        assert_eq!(display_label(&screen), "Long break");
        assert_eq!(remaining(&screen), "1:00");
        assert_eq!(metric(&screen, 0), "4 of 4");
        assert_eq!(metric(&screen, 1), "4");
        assert_eq!(metric(&screen, 2), "4");
        assert_eq!(
            effects.len(),
            14,
            "seven natural completions, two effects each"
        );
        assert_eq!(
            serde_json::to_value(&effects[12]).unwrap(),
            json!({
                "type": "notify",
                "summary": "Warp Pomodoro: Work session complete",
                "body": "A long break is next.",
                "severity": "info"
            })
        );
        assert_eq!(
            serde_json::to_value(&effects[13]).unwrap(),
            json!({"type": "alert"})
        );
        let history = history_file(dir.path());
        let sessions = history["sessions"].as_array().unwrap();
        assert_eq!(sessions.len(), 4);
        assert!(sessions.iter().all(|session| session["kind"] == "work"));

        // The long break ends and closes the cycle; auto-start work runs again.
        let (screen, effects) = tick_at(&mut plugin, t0 + Duration::seconds(480));
        assert_eq!(status(&screen), "Running");
        assert_eq!(display_label(&screen), "Focus");
        assert_eq!(remaining(&screen), "1:00");
        assert_eq!(metric(&screen, 0), "0 of 4");
        assert_eq!(metric(&screen, 1), "4");
        assert_eq!(
            serde_json::to_value(&effects).unwrap(),
            json!([
                {
                    "type": "notify",
                    "summary": "Warp Pomodoro: Break over",
                    "body": "Back to work.",
                    "severity": "info"
                },
                {"type": "alert"}
            ])
        );
        assert_eq!(
            history_file(dir.path())["sessions"]
                .as_array()
                .unwrap()
                .len(),
            4,
            "the long break is not a Focus session"
        );
    }

    #[test]
    fn the_auto_start_switches_decide_the_phase_after_a_completion() {
        let dir = TempDir::new("auto-start");
        let t0 = local_at(2026, 11, 15, 9, 0, 0);
        let mut plugin = open_at(dir.path(), t0);
        invoke_ok(&mut plugin, "work_minutes", json!(1), t0);
        invoke_ok(&mut plugin, "short_break_minutes", json!(1), t0);
        invoke_ok(&mut plugin, "auto_start_breaks", json!(false), t0);
        invoke_ok(&mut plugin, "auto_start_work", json!(true), t0);
        invoke_ok(&mut plugin, "primary", Value::Null, t0);

        let (screen, effects) = tick_at(&mut plugin, t0 + Duration::seconds(60));
        assert_eq!(status(&screen), "Paused", "auto-start breaks is off");
        assert_eq!(display_label(&screen), "Short break");
        assert_eq!(remaining(&screen), "1:00");
        assert!(skip_disabled(&screen));
        assert_eq!(
            effects.len(),
            2,
            "a paused next phase still emits the phase-end effects"
        );

        invoke_ok(
            &mut plugin,
            "primary",
            Value::Null,
            t0 + Duration::seconds(60),
        );
        let (screen, _) = tick_at(&mut plugin, t0 + Duration::seconds(120));
        assert_eq!(status(&screen), "Running", "auto-start focus is on");
        assert_eq!(display_label(&screen), "Focus");
        assert_eq!(remaining(&screen), "1:00");

        // With both switches off each completion parks paused.
        invoke_ok(
            &mut plugin,
            "auto_start_work",
            json!(false),
            t0 + Duration::seconds(120),
        );
        let (screen, effects) = tick_at(&mut plugin, t0 + Duration::seconds(180));
        assert_eq!(status(&screen), "Paused");
        assert_eq!(display_label(&screen), "Short break");
        assert_eq!(effects.len(), 2);
        assert_eq!(metric(&screen, 1), "2");

        invoke_ok(
            &mut plugin,
            "primary",
            Value::Null,
            t0 + Duration::seconds(180),
        );
        let (screen, effects) = tick_at(&mut plugin, t0 + Duration::seconds(240));
        assert_eq!(status(&screen), "Paused");
        assert_eq!(display_label(&screen), "Focus");
        assert_eq!(effects.len(), 2);
        assert_eq!(metric(&screen, 1), "2");
    }

    #[test]
    fn settings_changes_clamp_and_retune_the_current_phase() {
        let dir = TempDir::new("settings-invoke");
        let t0 = local_at(2026, 11, 15, 9, 0, 0);
        let mut plugin = open_at(dir.path(), t0);

        let (screen, _) = invoke_ok(&mut plugin, "work_minutes", json!(30), t0);
        assert_eq!(field_value(&screen, 0), 30);
        assert_eq!(remaining(&screen), "30:00");
        assert_eq!(state_file(dir.path())["remaining_seconds"], 1800);
        let (screen, _) = invoke_ok(&mut plugin, "work_minutes", json!(0), t0);
        assert_eq!(field_value(&screen, 0), 1);
        assert_eq!(remaining(&screen), "1:00");
        let (screen, _) = invoke_ok(&mut plugin, "work_minutes", json!(99_999), t0);
        assert_eq!(field_value(&screen, 0), 1440);
        assert_eq!(remaining(&screen), "24:00:00");
        let (screen, _) = invoke_ok(&mut plugin, "work_minutes", json!(-5), t0);
        assert_eq!(field_value(&screen, 0), 1);
        let (screen, _) = invoke_ok(&mut plugin, "long_break_every", json!(0), t0);
        assert_eq!(field_value(&screen, 3), 1);
        assert_eq!(metric(&screen, 0), "0 of 1");
        let (screen, _) = invoke_ok(&mut plugin, "long_break_every", json!(99), t0);
        assert_eq!(field_value(&screen, 3), 12);
        assert_eq!(metric(&screen, 0), "0 of 12");
        invoke_ok(&mut plugin, "long_break_every", json!(4), t0);

        // Invalid values are rejected and change nothing.
        let before = screen_json(&plugin.screen());
        for (action, value) in [
            ("work_minutes", json!(5.5)),
            ("work_minutes", json!("30")),
            ("work_minutes", json!(null)),
            ("work_minutes", json!(true)),
            ("long_break_every", json!(3.0)),
            ("short_break_minutes", json!({})),
            ("auto_start_breaks", json!(1)),
            ("auto_start_breaks", json!("false")),
            ("auto_start_breaks", json!(null)),
        ] {
            assert!(
                invoke_action(&mut plugin, action, value, t0).is_err(),
                "{action} rejects a bad value"
            );
        }
        assert_eq!(
            screen_json(&plugin.screen()),
            before,
            "rejected invokes mutate nothing"
        );

        // Switches flip their value and are saved.
        let (screen, _) = invoke_ok(&mut plugin, "auto_start_breaks", json!(false), t0);
        assert!(!switch_value(&screen, 0));
        let (screen, _) = invoke_ok(&mut plugin, "auto_start_work", json!(true), t0);
        assert!(switch_value(&screen, 1));
        let (screen, _) = invoke_ok(&mut plugin, "desktop_notifications", json!(false), t0);
        assert!(!switch_value(&screen, 2));
        let (screen, _) = invoke_ok(&mut plugin, "sound_enabled", json!(false), t0);
        assert!(!switch_value(&screen, 3));
        let saved = settings_file(dir.path());
        assert_eq!(saved["schema_version"], 1);
        assert_eq!(saved["auto_start_breaks"], false);
        assert_eq!(saved["auto_start_work"], true);
        assert_eq!(saved["desktop_notifications"], false);
        assert_eq!(saved["sound_enabled"], false);

        // A paused phase halfway keeps its remaining time, capped by a
        // shorter full length; a full phase takes the new full length.
        invoke_ok(&mut plugin, "work_minutes", json!(10), t0);
        invoke_ok(&mut plugin, "primary", Value::Null, t0);
        let (screen, _) = tick_at(&mut plugin, t0 + Duration::seconds(300));
        assert_eq!(remaining(&screen), "5:00");
        let (screen, _) = invoke_ok(
            &mut plugin,
            "primary",
            Value::Null,
            t0 + Duration::seconds(300),
        );
        assert_eq!(status(&screen), "Paused");
        let (screen, _) = invoke_ok(
            &mut plugin,
            "work_minutes",
            json!(3),
            t0 + Duration::seconds(300),
        );
        assert_eq!(field_value(&screen, 0), 3);
        assert_eq!(remaining(&screen), "3:00");
        let (screen, _) = invoke_ok(
            &mut plugin,
            "reset",
            Value::Null,
            t0 + Duration::seconds(300),
        );
        assert_eq!(remaining(&screen), "3:00");
        assert_eq!(status(&screen), "Paused");
        let (screen, _) = invoke_ok(
            &mut plugin,
            "work_minutes",
            json!(5),
            t0 + Duration::seconds(300),
        );
        assert_eq!(
            remaining(&screen),
            "5:00",
            "a full phase takes the new full length"
        );

        // The cycle count is capped by a shorter long-break frequency.
        invoke_ok(
            &mut plugin,
            "work_minutes",
            json!(1),
            t0 + Duration::seconds(300),
        );
        invoke_ok(
            &mut plugin,
            "short_break_minutes",
            json!(1),
            t0 + Duration::seconds(300),
        );
        invoke_ok(
            &mut plugin,
            "long_break_every",
            json!(4),
            t0 + Duration::seconds(300),
        );
        invoke_ok(
            &mut plugin,
            "auto_start_breaks",
            json!(true),
            t0 + Duration::seconds(300),
        );
        invoke_ok(
            &mut plugin,
            "auto_start_work",
            json!(true),
            t0 + Duration::seconds(300),
        );
        invoke_ok(
            &mut plugin,
            "reset",
            Value::Null,
            t0 + Duration::seconds(300),
        );
        invoke_ok(
            &mut plugin,
            "primary",
            Value::Null,
            t0 + Duration::seconds(300),
        );
        let (screen, _) = tick_at(&mut plugin, t0 + Duration::seconds(720));
        assert_eq!(display_label(&screen), "Long break");
        assert_eq!(metric(&screen, 0), "4 of 4");
        let (screen, _) = invoke_ok(
            &mut plugin,
            "long_break_every",
            json!(2),
            t0 + Duration::seconds(720),
        );
        assert_eq!(field_value(&screen, 3), 2);
        assert_eq!(metric(&screen, 0), "2 of 2");
    }

    #[test]
    fn the_state_file_is_written_on_edges_and_not_on_ordinary_ticks() {
        let dir = TempDir::new("state-edges");
        let t0 = local_at(2026, 11, 15, 9, 0, 0);
        let mut plugin = open_at(dir.path(), t0);
        invoke_ok(&mut plugin, "work_minutes", json!(1), t0);

        let state = state_file(dir.path());
        assert_eq!(state["schema_version"], 1);
        assert_eq!(state["phase"], "work");
        assert_eq!(state["running"], false);
        assert_eq!(state["remaining_seconds"], 60);
        assert_eq!(state["completed_in_cycle"], 0);
        assert_eq!(state["session_date"], "2026-11-15");
        assert_eq!(state["updated_at"], stamp(t0));
        assert!(!dir.path().join("history.json").exists());

        invoke_ok(&mut plugin, "primary", Value::Null, t0);
        let state = state_file(dir.path());
        assert_eq!(state["running"], true);
        assert_eq!(state["remaining_seconds"], 60);

        // An ordinary tick moves the timer but leaves the file at its edge.
        let (screen, _) = tick_at(&mut plugin, t0 + Duration::seconds(10));
        assert_eq!(remaining(&screen), "0:50");
        let state = state_file(dir.path());
        assert_eq!(state["remaining_seconds"], 60);
        assert_eq!(state["updated_at"], stamp(t0));

        // A natural phase end is an edge and rewrites the file.
        tick_at(&mut plugin, t0 + Duration::seconds(60));
        let state = state_file(dir.path());
        assert_eq!(state["phase"], "short_break");
        assert_eq!(state["running"], true);
        assert_eq!(state["remaining_seconds"], 300);
        assert_eq!(state["completed_in_cycle"], 1);
        assert_eq!(state["updated_at"], stamp(t0 + Duration::seconds(60)));
        assert_eq!(
            history_file(dir.path())["sessions"]
                .as_array()
                .unwrap()
                .len(),
            1
        );

        // A tick that only runs the clock moves the timer, not the file.
        let (screen, _) = tick_at(&mut plugin, t0 + Duration::seconds(61));
        assert_eq!(remaining(&screen), "4:59");
        let state = state_file(dir.path());
        assert_eq!(state["remaining_seconds"], 300);
        assert_eq!(state["updated_at"], stamp(t0 + Duration::seconds(60)));

        // A settings change is an edge.
        invoke_ok(
            &mut plugin,
            "sound_enabled",
            json!(false),
            t0 + Duration::seconds(61),
        );
        let state = state_file(dir.path());
        assert_eq!(state["remaining_seconds"], 299);
        assert_eq!(state["updated_at"], stamp(t0 + Duration::seconds(61)));
        assert_eq!(settings_file(dir.path())["sound_enabled"], false);

        tick_at(&mut plugin, t0 + Duration::seconds(62));
        let state = state_file(dir.path());
        assert_eq!(state["remaining_seconds"], 299);
        assert_eq!(state["updated_at"], stamp(t0 + Duration::seconds(61)));

        // Pause is an edge.
        invoke_ok(
            &mut plugin,
            "primary",
            Value::Null,
            t0 + Duration::seconds(62),
        );
        let state = state_file(dir.path());
        assert_eq!(state["running"], false);
        assert_eq!(state["remaining_seconds"], 298);
        assert_eq!(state["updated_at"], stamp(t0 + Duration::seconds(62)));
    }

    #[test]
    fn shutdown_saves_running_state_and_same_day_restore_continues() {
        let dir = TempDir::new("shutdown-resume");
        let t0 = local_at(2026, 11, 15, 9, 0, 0);
        let mut plugin = open_at(dir.path(), t0);
        invoke_ok(&mut plugin, "primary", Value::Null, t0);
        let (screen, _) = tick_at(&mut plugin, t0 + Duration::seconds(5));
        assert_eq!(remaining(&screen), "24:55");
        plugin.shutdown();

        let state = state_file(dir.path());
        assert_eq!(state["phase"], "work");
        assert_eq!(state["running"], true);
        assert_eq!(state["remaining_seconds"], 1495);
        assert_eq!(state["session_date"], "2026-11-15");

        // Reopening on the same day continues from the saved remainder; the
        // hour Station was closed is not counted.
        let later = local_at(2026, 11, 15, 10, 0, 0);
        let mut reopened = open_at(dir.path(), later);
        let (screen, effects) = tick_at(&mut reopened, later);
        assert!(effects.is_empty());
        assert_eq!(status(&screen), "Running");
        assert_eq!(remaining(&screen), "24:55");
        let (screen, _) = tick_at(&mut reopened, later + Duration::seconds(1));
        assert_eq!(remaining(&screen), "24:54");

        // A paused state stays paused across a clean shutdown and restore.
        let (screen, _) = invoke_ok(
            &mut reopened,
            "primary",
            Value::Null,
            later + Duration::seconds(1),
        );
        assert_eq!(status(&screen), "Paused");
        assert_eq!(remaining(&screen), "24:54");
        reopened.shutdown();
        let again = open_at(dir.path(), later + Duration::minutes(5));
        let screen = again.screen();
        assert_eq!(status(&screen), "Paused");
        assert_eq!(remaining(&screen), "24:54");
    }

    #[test]
    fn a_previous_day_state_resets_but_history_and_the_week_count_survive() {
        let dir = TempDir::new("previous-day");
        let day_one = local_at(2026, 11, 15, 9, 0, 0);
        let mut plugin = open_at(dir.path(), day_one);
        invoke_ok(&mut plugin, "work_minutes", json!(1), day_one);
        invoke_ok(&mut plugin, "primary", Value::Null, day_one);
        tick_at(&mut plugin, day_one + Duration::seconds(60));
        plugin.shutdown();
        assert_eq!(state_file(dir.path())["session_date"], "2026-11-15");
        assert_eq!(state_file(dir.path())["phase"], "short_break");
        assert_eq!(
            history_file(dir.path())["sessions"]
                .as_array()
                .unwrap()
                .len(),
            1
        );

        let day_two = local_at(2026, 11, 16, 10, 0, 0);
        let mut reopened = open_at(dir.path(), day_two);
        let screen = reopened.screen();
        assert_eq!(status(&screen), "Paused");
        assert_eq!(display_label(&screen), "Focus");
        assert_eq!(
            remaining(&screen),
            "1:00",
            "the saved work duration is kept"
        );
        assert_eq!(metric(&screen, 0), "0 of 4", "the cycle resets to zero");
        assert_eq!(metric(&screen, 1), "0", "today starts over");
        assert_eq!(metric(&screen, 2), "1", "the seven-day history survives");
        assert_eq!(
            history_file(dir.path())["sessions"]
                .as_array()
                .unwrap()
                .len(),
            1
        );

        reopened.shutdown();
        let state = state_file(dir.path());
        assert_eq!(state["phase"], "work");
        assert_eq!(state["running"], false);
        assert_eq!(state["remaining_seconds"], 60);
        assert_eq!(state["completed_in_cycle"], 0);
        assert_eq!(state["session_date"], "2026-11-16");
    }

    #[test]
    fn a_session_running_across_midnight_is_not_reset_and_counts_follow_the_date() {
        let dir = TempDir::new("midnight-running");
        let start = local_at(2026, 11, 15, 23, 50, 0);
        let mut plugin = open_at(dir.path(), start);
        invoke_ok(&mut plugin, "primary", Value::Null, start);

        // Fifteen minutes in, after midnight, the same Focus session runs on.
        let after_midnight = local_at(2026, 11, 16, 0, 5, 0);
        let (screen, effects) = tick_at(&mut plugin, after_midnight);
        assert!(effects.is_empty());
        assert_eq!(status(&screen), "Running");
        assert_eq!(display_label(&screen), "Focus");
        assert_eq!(remaining(&screen), "10:00");
        assert_eq!(metric(&screen, 0), "0 of 4");
        assert_eq!(metric(&screen, 1), "0");
        assert_eq!(metric(&screen, 2), "0");
        assert!(!dir.path().join("history.json").exists());

        // The work session completes on the new day and is counted there.
        let finish = local_at(2026, 11, 16, 0, 15, 0);
        let (screen, effects) = tick_at(&mut plugin, finish);
        assert_eq!(display_label(&screen), "Short break");
        assert_eq!(status(&screen), "Running");
        assert_eq!(metric(&screen, 0), "1 of 4");
        assert_eq!(metric(&screen, 1), "1");
        assert_eq!(metric(&screen, 2), "1");
        assert_eq!(effects.len(), 2);
        let history = history_file(dir.path());
        let sessions = history["sessions"].as_array().unwrap();
        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0]["ended_at"], stamp(finish));
        assert_eq!(state_file(dir.path())["session_date"], "2026-11-16");
        assert_eq!(state_file(dir.path())["completed_in_cycle"], 1);
    }

    #[test]
    fn a_work_session_that_ended_before_midnight_is_counted_on_the_old_day() {
        let dir = TempDir::new("midnight-ended");
        let start = local_at(2026, 11, 15, 23, 40, 0);
        let mut plugin = open_at(dir.path(), start);
        invoke_ok(&mut plugin, "work_minutes", json!(15), start);
        invoke_ok(&mut plugin, "primary", Value::Null, start);

        // A late tick at 00:10: work ran 23:40-23:55, the short break
        // 23:55-00:00, then auto-start focus parked the next work session.
        let late = local_at(2026, 11, 16, 0, 10, 0);
        let (screen, effects) = tick_at(&mut plugin, late);
        assert_eq!(status(&screen), "Paused");
        assert_eq!(display_label(&screen), "Focus");
        assert_eq!(remaining(&screen), "15:00");
        assert_eq!(
            effects.len(),
            4,
            "both crossed phase ends emit their effects"
        );
        assert_eq!(metric(&screen, 0), "1 of 4");
        assert_eq!(
            metric(&screen, 1),
            "0",
            "the work session belongs to the day it ended"
        );
        assert_eq!(metric(&screen, 2), "1");

        let history = history_file(dir.path());
        let sessions = history["sessions"].as_array().unwrap();
        assert_eq!(sessions.len(), 1);
        assert_eq!(
            sessions[0]["ended_at"],
            stamp(local_at(2026, 11, 15, 23, 55, 0))
        );
    }

    #[test]
    fn a_fresh_data_dir_ignores_and_leaves_untouched_lookalike_legacy_files() {
        let root = TempDir::new("lookalike");
        let legacy = root.path().join("home").join(".warp").join("pomodoro");
        fs::create_dir_all(&legacy).unwrap();
        let legacy_settings = legacy.join("settings.json");
        let legacy_history = legacy.join("history.json");
        let legacy_state = legacy.join("state.json");
        fs::write(
            &legacy_settings,
            r#"{"schema_version":1,"work_minutes":99,"long_break_every":12}"#,
        )
        .unwrap();
        fs::write(
            &legacy_history,
            r#"{"schema_version":1,"sessions":[{"kind":"work","started_at":"2026-11-15T09:00:00+03:00","ended_at":"2026-11-15T09:25:00+03:00","seconds":1500}]}"#,
        )
        .unwrap();
        fs::write(
            &legacy_state,
            r#"{"schema_version":1,"phase":"long_break","running":true,"remaining_seconds":600,"completed_in_cycle":4,"session_date":"2026-11-15"}"#,
        )
        .unwrap();
        let before = [
            fs::read(&legacy_settings).unwrap(),
            fs::read(&legacy_history).unwrap(),
            fs::read(&legacy_state).unwrap(),
        ];

        let data_dir = root.path().join("plugin-data");
        let t0 = local_at(2026, 11, 15, 9, 0, 0);
        let mut plugin = open_at(&data_dir, t0);
        let screen = plugin.screen();
        assert_eq!(status(&screen), "Paused");
        assert_eq!(display_label(&screen), "Focus");
        assert_eq!(remaining(&screen), "25:00");
        assert_eq!(metric(&screen, 1), "0");
        assert_eq!(metric(&screen, 2), "0");
        assert_eq!(field_value(&screen, 0), 25);
        assert_eq!(field_value(&screen, 3), 4);

        invoke_ok(&mut plugin, "work_minutes", json!(1), t0);
        invoke_ok(&mut plugin, "primary", Value::Null, t0);
        tick_at(&mut plugin, t0 + Duration::seconds(60));
        plugin.shutdown();

        let after = [
            fs::read(&legacy_settings).unwrap(),
            fs::read(&legacy_history).unwrap(),
            fs::read(&legacy_state).unwrap(),
        ];
        assert_eq!(
            before, after,
            "the lookalike legacy files are never touched"
        );

        let mut entries: Vec<String> = fs::read_dir(&data_dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        entries.sort();
        assert_eq!(entries, vec!["history.json", "settings.json", "state.json"]);
        assert_eq!(
            history_file(&data_dir)["sessions"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
    }

    #[test]
    fn the_crate_never_references_the_retired_app_or_a_home_directory() {
        // Built from pieces so this test's own source does not contain the
        // strings it searches for.
        let legacy_path = concat!("~/.warp/", "pomodoro");
        let legacy_repo = concat!("warp-", "pomodoro");
        let legacy_crate = concat!("warp_", "pomodoro");
        let home_env = ['H', 'O', 'M', 'E'].into_iter().collect::<String>();
        let sources = [
            ("lib.rs", include_str!("lib.rs")),
            ("timer.rs", include_str!("timer.rs")),
            ("settings.rs", include_str!("settings.rs")),
            ("history.rs", include_str!("history.rs")),
            ("state.rs", include_str!("state.rs")),
            ("screen.rs", include_str!("screen.rs")),
            ("ffi.rs", include_str!("ffi.rs")),
            ("store.rs", include_str!("store.rs")),
            ("test_support.rs", include_str!("test_support.rs")),
        ];
        for (name, source) in sources {
            assert!(
                !source.contains(legacy_path),
                "{name} must not reference the retired application data folder"
            );
            assert!(
                !source.contains(legacy_repo),
                "{name} must not reference the retired application"
            );
            assert!(
                !source.contains(legacy_crate),
                "{name} must not reference the retired application crate"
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
                "plugin_id": "pomodoro",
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
        assert_error(&abi_method("shutdown", json!({})), "not initialized");
        assert_error(
            &abi_method(
                "init",
                json!({"plugin_id":"pomodoro","package_dir":"/p","data_dir":""}),
            ),
            "data_dir",
        );
        assert_error(
            &abi_method("init", json!({"plugin_id":"pomodoro","package_dir":"/p"})),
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

        // `ui` is side-effect-free and creates no file.
        let ui = abi_method("ui", json!({}));
        assert_eq!(ui["ok"], true);
        let screen = &ui["result"];
        assert_eq!(screen["blocks"][0]["title"], "Timer");
        assert_eq!(screen["blocks"][0]["blocks"][0]["label"], "Paused");
        assert_eq!(screen["blocks"][1]["title"], "Settings");
        assert!(
            sorted_entries(dir.path()).is_empty(),
            "init and ui write nothing until an edge"
        );

        let base = Local::now().timestamp_millis();
        let primary = abi_method("invoke", json!({"action":"primary","now_ms": base}));
        assert_eq!(primary["ok"], true);
        assert_eq!(
            primary["result"]["blocks"][0]["blocks"][0]["label"],
            "Running"
        );
        assert_eq!(primary["effects"], json!([]));

        let tick = abi_method("tick", json!({"now_ms": base + 1000}));
        assert_eq!(tick["ok"], true);
        assert_eq!(tick["result"]["blocks"][0]["blocks"][1]["value"], "24:59");
        assert_eq!(tick["effects"], json!([]));

        let pause = abi_method(
            "invoke",
            json!({"action":"primary","value":null,"now_ms": base + 1000}),
        );
        assert_eq!(pause["ok"], true);
        assert_eq!(pause["result"]["blocks"][0]["blocks"][0]["label"], "Paused");
        assert_eq!(pause["result"]["blocks"][0]["blocks"][1]["value"], "24:59");

        let shutdown = abi_method("shutdown", json!({}));
        assert_eq!(shutdown["ok"], true);
        assert_eq!(shutdown["result"], Value::Null);
        assert_eq!(shutdown["effects"], json!([]));
        assert_error(&abi_method("ui", json!({})), "shut down");
        assert_error(
            &abi_method("tick", json!({"now_ms": base + 2000})),
            "shut down",
        );
        assert_error(&abi_method("shutdown", json!({})), "shut down");
        assert_error(&abi_init(dir.path()), "shut down");

        let state = state_file(dir.path());
        assert_eq!(state["running"], false);
        assert_eq!(state["remaining_seconds"], 1499);
        assert_eq!(sorted_entries(dir.path()), vec!["state.json"]);

        // Simulate unloading and reloading the library: the same-day state
        // restores the paused remainder and writes nothing by itself.
        reset_session_for_test();
        let reinit = abi_init(dir.path());
        assert_eq!(reinit["ok"], true);
        let resumed = abi_method("ui", json!({}));
        assert_eq!(resumed["ok"], true);
        assert_eq!(
            resumed["result"]["blocks"][0]["blocks"][0]["label"],
            "Paused"
        );
        assert_eq!(
            resumed["result"]["blocks"][0]["blocks"][1]["value"],
            "24:59"
        );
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
                json!({"plugin_id":"pomodoro","package_dir":"/p","data_dir":"/tmp","extra":1}),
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
                abi_method("tick", json!({"now_ms": i64::MAX})),
                "out of range",
            ),
            (
                abi_method("tick", json!({"now_ms": i64::MIN})),
                "out of range",
            ),
            (
                abi_method("invoke", json!({"action":"nope","now_ms": base})),
                "unknown action: nope",
            ),
            (
                abi_method(
                    "invoke",
                    json!({"action":"primary","value":1,"now_ms": base}),
                ),
                "does not take a value",
            ),
            (
                abi_method(
                    "invoke",
                    json!({"action":"skip","value":true,"now_ms": base}),
                ),
                "does not take a value",
            ),
            (
                abi_method("invoke", json!({"action":"reset","value":0,"now_ms": base})),
                "does not take a value",
            ),
            (
                abi_method(
                    "invoke",
                    json!({"action":"work_minutes","value":5.5,"now_ms": base}),
                ),
                "integer",
            ),
            (
                abi_method(
                    "invoke",
                    json!({"action":"work_minutes","value":"30","now_ms": base}),
                ),
                "integer",
            ),
            (
                abi_method(
                    "invoke",
                    json!({"action":"work_minutes","value":null,"now_ms": base}),
                ),
                "integer",
            ),
            (
                abi_method(
                    "invoke",
                    json!({"action":"work_minutes","value":true,"now_ms": base}),
                ),
                "integer",
            ),
            (
                abi_method(
                    "invoke",
                    json!({"action":"auto_start_breaks","value":1,"now_ms": base}),
                ),
                "boolean",
            ),
            (
                abi_method(
                    "invoke",
                    json!({"action":"auto_start_breaks","value":null,"now_ms": base}),
                ),
                "boolean",
            ),
            (
                abi_method(
                    "invoke",
                    json!({"action":"sound_enabled","value":"true","now_ms": base}),
                ),
                "boolean",
            ),
            (
                abi_method("invoke", json!({"action":"primary","value":null})),
                "invoke",
            ),
            (
                abi_method(
                    "invoke",
                    json!({"action":"primary","value":null,"now_ms": base,"extra":1}),
                ),
                "invoke",
            ),
            (
                abi_method(
                    "invoke",
                    json!({"action":"primary","value":null,"now_ms": i64::MAX}),
                ),
                "out of range",
            ),
        ];
        for (response, fragment) in errors {
            assert_error(&response, fragment);
        }

        // Rejected requests changed neither the timer, settings, nor files.
        assert_eq!(abi_method("ui", json!({})), default_screen);
        assert!(sorted_entries(dir.path()).is_empty());

        // An absent value is the same as null for buttons.
        let start = abi_method("invoke", json!({"action":"primary","now_ms": base}));
        assert_eq!(start["ok"], true);
        assert_eq!(
            start["result"]["blocks"][0]["blocks"][0]["label"],
            "Running"
        );
        assert_eq!(abi_method("shutdown", json!({}))["ok"], true);
    }

    #[test]
    fn the_abi_returns_the_contract_screen_and_emits_effects_on_completion() {
        let _guard = AbiGuard::new();
        let dir = TempDir::new("abi-screen-effects");
        let base = 1_800_000_000_000_i64;
        assert_eq!(abi_init(dir.path())["ok"], true);

        let set = abi_method(
            "invoke",
            json!({"action":"work_minutes","value":1,"now_ms": base}),
        );
        assert_eq!(set["ok"], true);
        assert_eq!(
            set["result"]["blocks"][1]["blocks"][0]["items"][0]["value"],
            1
        );
        assert_eq!(set["result"]["blocks"][0]["blocks"][1]["value"], "1:00");
        assert_eq!(set["effects"], json!([]));

        let start = abi_method("invoke", json!({"action":"primary","now_ms": base}));
        assert_eq!(
            start["result"]["blocks"][0]["blocks"][0]["label"],
            "Running"
        );
        assert_eq!(start["result"]["blocks"][0]["blocks"][0]["tone"], "success");

        let completed_at = base + 60_000;
        let completed = abi_method("tick", json!({"now_ms": completed_at}));
        assert_eq!(completed["ok"], true);
        let screen = &completed["result"];
        assert_eq!(
            screen["blocks"][0]["blocks"][0],
            json!({"type":"status","label":"Running","tone":"success"})
        );
        assert_eq!(
            screen["blocks"][0]["blocks"][1],
            json!({"type":"display","label":"Short break","value":"5:00"})
        );
        assert_eq!(
            screen["blocks"][0]["blocks"][2]["items"],
            json!([
                {"label":"Cycle","value":"1 of 4"},
                {"label":"Today","value":"1"},
                {"label":"Last 7 days","value":"1"}
            ])
        );
        assert_eq!(
            screen["blocks"][0]["blocks"][3]["items"],
            json!([
                {"id":"primary","label":"Pause","kind":"primary"},
                {"id":"skip","label":"Skip"},
                {"id":"reset","label":"Reset"}
            ])
        );
        assert_eq!(
            completed["effects"],
            json!([
                {
                    "type":"notify",
                    "summary":"Warp Pomodoro: Work session complete",
                    "body":"A short break is next.",
                    "severity":"info"
                },
                {"type":"alert"}
            ])
        );

        let history = history_file(dir.path());
        assert_eq!(history["sessions"].as_array().unwrap().len(), 1);
        assert_eq!(history["sessions"][0]["kind"], "work");
        assert_eq!(history["sessions"][0]["seconds"], 60);
        let state = state_file(dir.path());
        assert_eq!(state["phase"], "short_break");
        assert_eq!(state["running"], true);
        assert_eq!(state["remaining_seconds"], 300);
        assert_eq!(state["completed_in_cycle"], 1);
        let local_date = local_from_ms(completed_at)
            .unwrap()
            .date_naive()
            .format("%Y-%m-%d")
            .to_string();
        assert_eq!(state["session_date"], local_date);
        let settings = settings_file(dir.path());
        assert_eq!(settings["schema_version"], 1);
        assert_eq!(settings["work_minutes"], 1);
        for retired in [
            "sound_volume",
            "sound_path",
            "reduce_motion",
            "window_mode",
            "always_on_top",
        ] {
            assert!(settings.get(retired).is_none(), "{retired} is gone");
        }

        // The same sample again emits nothing new and does not count twice.
        let repeated = abi_method("tick", json!({"now_ms": completed_at}));
        assert_eq!(repeated["ok"], true);
        assert_eq!(repeated["effects"], json!([]));
        assert_eq!(
            repeated["result"]["blocks"][0]["blocks"][2]["items"][1]["value"],
            "1"
        );

        // With notifications and sound both off a completion is silent.
        let off_notify = abi_method(
            "invoke",
            json!({"action":"desktop_notifications","value":false,"now_ms": completed_at}),
        );
        assert_eq!(
            off_notify["result"]["blocks"][1]["blocks"][1]["items"][2]["value"],
            false
        );
        let off_sound = abi_method(
            "invoke",
            json!({"action":"sound_enabled","value":false,"now_ms": completed_at}),
        );
        assert_eq!(
            off_sound["result"]["blocks"][1]["blocks"][1]["items"][3]["value"],
            false
        );
        let break_over = abi_method("tick", json!({"now_ms": completed_at + 300_000}));
        assert_eq!(break_over["ok"], true);
        assert_eq!(break_over["effects"], json!([]));
        assert_eq!(
            break_over["result"]["blocks"][0]["blocks"][0]["label"],
            "Paused"
        );
        assert_eq!(
            break_over["result"]["blocks"][0]["blocks"][1],
            json!({"type":"display","label":"Focus","value":"1:00"})
        );
        assert_eq!(
            break_over["result"]["blocks"][0]["blocks"][2]["items"][0]["value"],
            "1 of 4"
        );
        assert_eq!(
            break_over["result"]["blocks"][0]["blocks"][2]["items"][1]["value"],
            "1"
        );

        // Auto-start focus lets the next work session roll on, still silently.
        let started_again_at = completed_at + 300_000;
        let auto = abi_method(
            "invoke",
            json!({"action":"auto_start_work","value":true,"now_ms": started_again_at}),
        );
        assert_eq!(
            auto["result"]["blocks"][1]["blocks"][1]["items"][1]["value"],
            true
        );
        let restart = abi_method(
            "invoke",
            json!({"action":"primary","now_ms": started_again_at}),
        );
        assert_eq!(
            restart["result"]["blocks"][0]["blocks"][0]["label"],
            "Running"
        );
        let second_work = abi_method("tick", json!({"now_ms": started_again_at + 60_000}));
        assert_eq!(second_work["ok"], true);
        assert_eq!(second_work["effects"], json!([]));
        assert_eq!(
            second_work["result"]["blocks"][0]["blocks"][1]["label"],
            "Short break"
        );
        assert_eq!(
            second_work["result"]["blocks"][0]["blocks"][2]["items"][0]["value"],
            "2 of 4"
        );
        assert_eq!(
            second_work["result"]["blocks"][0]["blocks"][2]["items"][1]["value"],
            "2"
        );
        assert_eq!(
            history_file(dir.path())["sessions"]
                .as_array()
                .unwrap()
                .len(),
            2
        );
    }

    #[test]
    fn the_abi_clamps_settings_and_persists_them_in_the_data_dir() {
        let _guard = AbiGuard::new();
        let dir = TempDir::new("abi-settings");
        let base = 1_800_000_000_000_i64;
        assert_eq!(abi_init(dir.path())["ok"], true);

        let low = abi_method(
            "invoke",
            json!({"action":"work_minutes","value":0,"now_ms": base}),
        );
        assert_eq!(
            low["result"]["blocks"][1]["blocks"][0]["items"][0]["value"],
            1
        );
        assert_eq!(low["result"]["blocks"][0]["blocks"][1]["value"], "1:00");
        let high = abi_method(
            "invoke",
            json!({"action":"short_break_minutes","value":5000,"now_ms": base}),
        );
        assert_eq!(
            high["result"]["blocks"][1]["blocks"][0]["items"][1]["value"],
            1440
        );
        let negative = abi_method(
            "invoke",
            json!({"action":"long_break_minutes","value":-5,"now_ms": base}),
        );
        assert_eq!(
            negative["result"]["blocks"][1]["blocks"][0]["items"][2]["value"],
            1
        );
        let too_often = abi_method(
            "invoke",
            json!({"action":"long_break_every","value":99,"now_ms": base}),
        );
        assert_eq!(
            too_often["result"]["blocks"][1]["blocks"][0]["items"][3]["value"],
            12
        );
        assert_eq!(
            too_often["result"]["blocks"][0]["blocks"][2]["items"][0]["value"],
            "0 of 12"
        );

        for (action, value, index) in [
            ("auto_start_breaks", false, 0),
            ("auto_start_work", true, 1),
            ("sound_enabled", false, 3),
        ] {
            let response = abi_method(
                "invoke",
                json!({"action":action,"value":value,"now_ms": base}),
            );
            assert_eq!(response["ok"], true);
            assert_eq!(
                response["result"]["blocks"][1]["blocks"][1]["items"][index]["value"],
                value
            );
        }

        assert_eq!(
            sorted_entries(dir.path()),
            vec!["settings.json", "state.json"]
        );
        let settings = settings_file(dir.path());
        assert_eq!(settings["schema_version"], 1);
        assert_eq!(settings["work_minutes"], 1);
        assert_eq!(settings["short_break_minutes"], 1440);
        assert_eq!(settings["long_break_minutes"], 1);
        assert_eq!(settings["long_break_every"], 12);
        assert_eq!(settings["auto_start_breaks"], false);
        assert_eq!(settings["auto_start_work"], true);
        assert_eq!(settings["desktop_notifications"], true);
        assert_eq!(settings["sound_enabled"], false);
        let mut keys: Vec<&str> = settings
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        keys.sort_unstable();
        assert_eq!(
            keys,
            vec![
                "auto_start_breaks",
                "auto_start_work",
                "desktop_notifications",
                "long_break_every",
                "long_break_minutes",
                "schema_version",
                "short_break_minutes",
                "sound_enabled",
                "work_minutes",
            ]
        );
        let state = state_file(dir.path());
        assert_eq!(state["phase"], "work");
        assert_eq!(state["running"], false);
        assert_eq!(state["remaining_seconds"], 60);
        assert_eq!(state["completed_in_cycle"], 0);
        assert!(!dir.path().join("history.json").exists());

        // The persisted settings reach the next session in the same data dir.
        assert_eq!(abi_method("shutdown", json!({}))["ok"], true);
        reset_session_for_test();
        assert_eq!(abi_init(dir.path())["ok"], true);
        let ui = abi_method("ui", json!({}));
        let fields = &ui["result"]["blocks"][1]["blocks"][0]["items"];
        assert_eq!(fields[0]["value"], 1);
        assert_eq!(fields[1]["value"], 1440);
        assert_eq!(fields[2]["value"], 1);
        assert_eq!(fields[3]["value"], 12);
        let switches = &ui["result"]["blocks"][1]["blocks"][1]["items"];
        assert_eq!(switches[0]["value"], false);
        assert_eq!(switches[1]["value"], true);
        assert_eq!(switches[2]["value"], true);
        assert_eq!(switches[3]["value"], false);
        assert_eq!(ui["result"]["blocks"][0]["blocks"][0]["label"], "Paused");
        assert_eq!(ui["result"]["blocks"][0]["blocks"][1]["value"], "1:00");
    }

    #[test]
    fn the_abi_resets_a_previous_day_state_but_keeps_the_history() {
        let _guard = AbiGuard::new();
        let dir = TempDir::new("abi-previous-day");
        let today = Local::now().date_naive();
        let yesterday = today.pred_opt().expect("a previous local day");
        let past = yesterday
            .and_hms_opt(12, 0, 0)
            .unwrap()
            .and_local_timezone(Local)
            .single()
            .expect("an unambiguous local noon");
        let base = past.timestamp_millis();
        let yesterday_text = yesterday.format("%Y-%m-%d").to_string();

        assert_eq!(abi_init(dir.path())["ok"], true);
        assert_eq!(
            abi_method(
                "invoke",
                json!({"action":"work_minutes","value":1,"now_ms":base})
            )["ok"],
            true
        );
        assert_eq!(
            abi_method("invoke", json!({"action":"primary","now_ms":base}))["ok"],
            true
        );
        let completed = abi_method("tick", json!({"now_ms": base + 60_000}));
        assert_eq!(completed["ok"], true);
        assert_eq!(
            completed["result"]["blocks"][0]["blocks"][2]["items"][1]["value"],
            "1"
        );
        let state = state_file(dir.path());
        assert_eq!(state["session_date"], yesterday_text);
        assert_eq!(state["phase"], "short_break");
        assert_eq!(abi_method("shutdown", json!({}))["ok"], true);

        // The last host-clock sample, not the wall clock of the test run, is
        // the date the state was saved for; reloading today resets the stale
        // session while the history row keeps the week count.
        assert_eq!(state_file(dir.path())["session_date"], yesterday_text);
        reset_session_for_test();
        assert_eq!(abi_init(dir.path())["ok"], true);
        let ui = abi_method("ui", json!({}));
        assert_eq!(ui["ok"], true);
        let timer = &ui["result"]["blocks"][0]["blocks"];
        assert_eq!(timer[0]["label"], "Paused");
        assert_eq!(
            timer[1],
            json!({"type":"display","label":"Focus","value":"1:00"})
        );
        assert_eq!(
            timer[2]["items"],
            json!([
                {"label":"Cycle","value":"0 of 4"},
                {"label":"Today","value":"0"},
                {"label":"Last 7 days","value":"1"}
            ])
        );
        assert_eq!(
            history_file(dir.path())["sessions"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
    }
}
