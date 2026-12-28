//! SnapIt native plugin for Warp Station.
//!
//! The library owns the SnapIt tool page: it reads the engine's zone layouts,
//! starts and stops the Windows engine process, reads the engine's `--version`
//! line, keeps the auto-start switch and returns the native screen and toast
//! effects. Station loads it into its own process, drives it through the C ABI
//! v1 exports below on one worker thread, and renders the declarative screen
//! itself.
//!
//! The plugin's only writable data is `settings.json` under the `data_dir` the
//! host passes to `init`; the SnapIt layouts and the suite's app registry are
//! read-only inputs. The engine process is Windows-only; everywhere else the
//! real backend reports the Windows-only stub while layouts, the registry
//! lookup, the version line and the screen stay platform-independent.

mod engine;
mod ffi;
mod layouts;
mod registry;
mod screen;
mod settings;
#[cfg(test)]
mod test_support;
mod version;

use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

use serde_json::Value;

use crate::engine::{EngineBackend, SystemEngine};
use crate::ffi::{InitParams, InvokeParams, RequestEnvelope, TickParams, WarpPluginBuffer};
use crate::layouts::SnapLayout;
use crate::screen::{Effect, Screen, ToastKind};
use crate::settings::Settings;
use crate::version::VersionInfo;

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

/// Where the plugin reads and writes, all derived from the host's `data_dir`
/// (`<suite_root>/station/plugin-data/snapit`).
struct Paths {
    data_dir: PathBuf,
    layouts_folder: PathBuf,
    apps_file: PathBuf,
}

impl Paths {
    fn from_data_dir(data_dir: &Path) -> Self {
        // An ancestor chain shorter than the conventional layout still yields
        // a deterministic local root instead of failing the session.
        let suite_root = data_dir
            .ancestors()
            .nth(3)
            .map(Path::to_path_buf)
            .unwrap_or_else(|| data_dir.to_path_buf());
        Self {
            data_dir: data_dir.to_path_buf(),
            layouts_folder: layouts::folder(&suite_root),
            apps_file: suite_root.join("apps.json"),
        }
    }
}

/// One plugin session: the files it has read, the selected layout, the cached
/// engine facts and the engine process behind the injected backend.
struct Plugin {
    paths: Paths,
    engine: Box<dyn EngineBackend>,
    settings: Settings,
    layouts: Vec<SnapLayout>,
    selected: usize,
    engine_version: Option<VersionInfo>,
}

impl Plugin {
    /// Opens a session over `data_dir`. Layouts are read now and again on
    /// every `ui`; the engine's version is probed once and cached; auto-start
    /// tries the engine once, ignoring a failure so the page still opens.
    fn open(data_dir: &Path, mut engine: Box<dyn EngineBackend>) -> Result<Self, String> {
        std::fs::create_dir_all(data_dir)
            .map_err(|err| format!("could not prepare the plugin data directory: {err}"))?;
        let paths = Paths::from_data_dir(data_dir);
        let settings = settings::load(&paths.data_dir);
        let layouts = layouts::layouts_in(&paths.layouts_folder);
        let engine_version =
            registry::resolve(&paths.apps_file).and_then(|exe| engine.version(&exe));
        let mut plugin = Self {
            paths,
            engine,
            settings,
            layouts,
            selected: 0,
            engine_version,
        };
        if plugin.settings.auto_start {
            let _ = plugin.start_engine();
        }
        Ok(plugin)
    }

    fn open_system(data_dir: &Path) -> Result<Self, String> {
        Self::open(data_dir, Box::new(SystemEngine::new()))
    }

    fn refresh_layouts(&mut self) {
        self.layouts = layouts::layouts_in(&self.paths.layouts_folder);
        self.clamp_selection();
    }

    fn clamp_selection(&mut self) {
        if self.layouts.is_empty() {
            self.selected = 0;
        } else {
            self.selected = self.selected.min(self.layouts.len() - 1);
        }
    }

    fn select(&mut self, index: usize) {
        self.selected = if self.layouts.is_empty() {
            0
        } else {
            index.min(self.layouts.len() - 1)
        };
    }

    fn screen(&mut self) -> Screen {
        let running = self.engine.is_running();
        screen::build(
            &self.layouts,
            self.selected,
            running,
            self.settings.auto_start,
            self.engine_version.as_ref(),
        )
    }

    /// Re-reads the layouts folder and returns the page. The selected layout
    /// stays selected when it still exists and clamps otherwise.
    fn ui(&mut self) -> Screen {
        self.refresh_layouts();
        self.screen()
    }

    /// Starts the engine unless it is already running. The registration is
    /// checked first so a missing app has the old installer-repair message.
    fn start_engine(&mut self) -> Result<(), String> {
        if self.engine.is_running() {
            return Ok(());
        }
        self.start_registered_engine()
    }

    fn start_registered_engine(&mut self) -> Result<(), String> {
        let exe = registry::resolve(&self.paths.apps_file)
            .ok_or_else(|| engine::NOT_REGISTERED.to_string())?;
        self.engine.start(&exe)
    }

    fn toggle(&mut self) -> Vec<Effect> {
        let result = if self.engine.is_running() {
            self.engine.stop()
        } else {
            self.start_registered_engine()
        };
        match result {
            Ok(()) => Vec::new(),
            Err(message) => vec![Effect::Toast {
                message,
                kind: ToastKind::Error,
            }],
        }
    }

    fn set_auto_start(&mut self, auto_start: bool) -> Result<(), String> {
        let previous = self.settings.auto_start;
        self.settings.auto_start = auto_start;
        if let Err(error) = settings::save(&self.paths.data_dir, auto_start) {
            self.settings.auto_start = previous;
            return Err(error);
        }
        Ok(())
    }

    /// Applies one interaction. Validation happens before any state or file
    /// changes, so a rejected action leaves the page exactly as it was.
    fn apply_action(&mut self, name: &str, value: &Value) -> Result<Vec<Effect>, String> {
        match name {
            "toggle" => {
                require_no_value(name, value)?;
                Ok(self.toggle())
            }
            "auto-start" => {
                let auto_start = value
                    .as_bool()
                    .ok_or_else(|| "action 'auto-start' requires a boolean value".to_string())?;
                self.set_auto_start(auto_start)?;
                Ok(Vec::new())
            }
            _ => {
                let index = layout_index(name).ok_or_else(|| format!("unknown action: {name}"))?;
                require_no_value(name, value)?;
                self.select(index);
                Ok(Vec::new())
            }
        }
    }

    fn invoke(&mut self, params: InvokeParams) -> Result<(Screen, Vec<Effect>), String> {
        let InvokeParams {
            action,
            value,
            now_ms,
            inputs,
        } = params;
        // SnapIt has no timed or text behavior; the fields belong to the
        // shared protocol and are accepted without being used.
        let _ = (now_ms, inputs);
        let effects = self.apply_action(&action, &value)?;
        Ok((self.screen(), effects))
    }

    fn tick(&mut self, params: TickParams) -> (Screen, Vec<Effect>) {
        let _ = params.now_ms;
        (self.screen(), Vec::new())
    }

    fn shutdown(&mut self) {
        // Best effort: the unload must not fail over a stop error.
        let _ = self.engine.stop();
    }
}

fn require_no_value(name: &str, value: &Value) -> Result<(), String> {
    if value.is_null() {
        Ok(())
    } else {
        Err(format!("action '{name}' does not take a value"))
    }
}

/// Parses `layout-<index>`; anything else is an unknown action.
fn layout_index(name: &str) -> Option<usize> {
    let digits = name.strip_prefix("layout-")?;
    if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    digits.parse().ok()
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
    let plugin = Plugin::open_system(Path::new(&params.data_dir))?;
    let response = ffi::ok_response(&Value::Null, &[]);
    *session = Lifecycle::Active(Box::new(plugin));
    Ok(response)
}

fn ui(request: &RequestEnvelope) -> Result<String, String> {
    ffi::ensure_no_params("ui", &request.params)?;
    let mut session = session_lock();
    let plugin = match &mut *session {
        Lifecycle::Active(plugin) => plugin,
        Lifecycle::Uninitialized => return Err(NOT_INITIALIZED.to_string()),
        Lifecycle::ShutDown => return Err(SHUT_DOWN.to_string()),
    };
    let screen = plugin.ui();
    respond(&screen, &[])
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
    use serde_json::{Value, json};
    use std::collections::BTreeSet;
    use std::fs;
    use std::sync::{Arc, MutexGuard};

    struct Scratch {
        dir: TempDir,
    }

    impl Scratch {
        fn new(tag: &str) -> Self {
            Self {
                dir: TempDir::new(tag),
            }
        }

        fn root(&self) -> &Path {
            self.dir.path()
        }

        fn data_dir(&self) -> PathBuf {
            self.root()
                .join("station")
                .join("plugin-data")
                .join("snapit")
        }

        fn layouts_dir(&self) -> PathBuf {
            self.root().join("snapit").join("layouts")
        }

        fn apps_file(&self) -> PathBuf {
            self.root().join("apps.json")
        }

        fn settings_file(&self) -> PathBuf {
            self.data_dir().join("settings.json")
        }

        fn prepare(&self) {
            fs::create_dir_all(self.data_dir()).unwrap();
        }

        fn write_settings(&self, text: &str) {
            fs::create_dir_all(self.data_dir()).unwrap();
            fs::write(self.settings_file(), text).unwrap();
        }

        fn settings(&self) -> Value {
            serde_json::from_str(&fs::read_to_string(self.settings_file()).unwrap()).unwrap()
        }

        fn write_apps(&self, exe: &Path) {
            let body = json!({
                "schema_version": 1,
                "apps": {"warp-snapit": exe.to_string_lossy()}
            });
            fs::write(self.apps_file(), body.to_string()).unwrap();
        }

        fn make_executable(&self, name: &str) -> PathBuf {
            let path = self.root().join(name);
            fs::write(&path, b"fake executable").unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt as _;
                let mut permissions = fs::metadata(&path).unwrap().permissions();
                permissions.set_mode(0o755);
                fs::set_permissions(&path, permissions).unwrap();
            }
            path
        }

        fn write_layout(
            &self,
            file: &str,
            name: &str,
            width: f32,
            height: f32,
            lines: &[(f32, f32, f32, f32)],
        ) {
            fs::create_dir_all(self.layouts_dir()).unwrap();
            let lines: Vec<Value> = lines
                .iter()
                .map(|&(x, y, width, height)| {
                    json!({
                        "point": format!("{x},{y}"),
                        "size": format!("{width},{height}")
                    })
                })
                .collect();
            let body = json!({
                "schema_version": 1,
                "name": name,
                "size": format!("{width},{height}"),
                "layout_lines": lines
            });
            fs::write(self.layouts_dir().join(file), body.to_string()).unwrap();
        }

        fn remove_layout(&self, file: &str) {
            fs::remove_file(self.layouts_dir().join(file)).unwrap();
        }
    }

    #[derive(Clone, Default)]
    struct FakeHandle(Arc<Mutex<FakeState>>);

    #[derive(Default)]
    struct FakeState {
        running: bool,
        version: Option<VersionInfo>,
        start_error: Option<String>,
        stop_error: Option<String>,
        starts: Vec<PathBuf>,
        stops: usize,
        probes: Vec<PathBuf>,
    }

    impl FakeHandle {
        fn new() -> Self {
            Self::default()
        }

        fn engine(&self) -> FakeEngine {
            FakeEngine(self.clone())
        }

        fn state(&self) -> MutexGuard<'_, FakeState> {
            self.0
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
        }
    }

    struct FakeEngine(FakeHandle);

    impl EngineBackend for FakeEngine {
        fn start(&mut self, exe: &Path) -> Result<(), String> {
            let mut state = self.0.state();
            state.starts.push(exe.to_path_buf());
            let error = state.start_error.clone();
            if let Some(error) = error {
                state.running = false;
                return Err(error);
            }
            state.running = true;
            Ok(())
        }

        fn stop(&mut self) -> Result<(), String> {
            let mut state = self.0.state();
            state.stops += 1;
            state.running = false;
            let error = state.stop_error.clone();
            if let Some(error) = error {
                return Err(error);
            }
            Ok(())
        }

        fn is_running(&mut self) -> bool {
            self.0.state().running
        }

        fn version(&mut self, exe: &Path) -> Option<VersionInfo> {
            let mut state = self.0.state();
            state.probes.push(exe.to_path_buf());
            state.version.clone()
        }
    }

    fn open_fake(scratch: &Scratch, handle: &FakeHandle) -> Plugin {
        Plugin::open(&scratch.data_dir(), Box::new(handle.engine())).expect("the plugin opens")
    }

    fn invoke_params(action: &str, value: Value) -> InvokeParams {
        InvokeParams {
            action: action.to_string(),
            value,
            now_ms: 0,
            inputs: None,
        }
    }

    fn tick_params() -> TickParams {
        TickParams { now_ms: 0 }
    }

    fn engine_facts() -> VersionInfo {
        VersionInfo {
            version: "1.2.3".to_string(),
            commit: "abc1234".to_string(),
            channel: "stable".to_string(),
        }
    }

    fn value_of<T: serde::Serialize>(item: &T) -> Value {
        serde_json::to_value(item).expect("JSON")
    }

    /// The value of the page's single `auto-start` switch, wherever the
    /// preceding blocks ended.
    fn switch_value(screen: &Value) -> &Value {
        let blocks = screen["blocks"].as_array().expect("blocks");
        let switches = blocks.last().expect("a switches block");
        assert_eq!(switches["type"], "switches");
        assert_eq!(switches["items"][0]["id"], "auto-start");
        &switches["items"][0]["value"]
    }

    /// The page's engine support line among its markdown blocks.
    fn version_line(screen: &Value) -> &str {
        screen["blocks"]
            .as_array()
            .expect("blocks")
            .iter()
            .filter_map(|block| block.get("text").and_then(Value::as_str))
            .find(|text| text.starts_with("SnapIt"))
            .expect("the version line")
    }

    fn validate_figure(figure: &Value) {
        let width = figure["width"].as_f64().expect("figure width");
        let height = figure["height"].as_f64().expect("figure height");
        assert!(width.is_finite() && width > 0.0, "width {width}");
        assert!(height.is_finite() && height > 0.0, "height {height}");
        let rects = figure["rects"].as_array().expect("figure rects");
        assert!(rects.len() <= 64, "at most 64 rectangles");
        for rect in rects {
            let x = rect["x"].as_f64().expect("rect x");
            let y = rect["y"].as_f64().expect("rect y");
            let width = rect["width"].as_f64().expect("rect width");
            let height = rect["height"].as_f64().expect("rect height");
            assert!(x.is_finite() && x >= 0.0, "rect x {x}");
            assert!(y.is_finite() && y >= 0.0, "rect y {y}");
            assert!(width.is_finite() && width >= 0.0, "rect width {width}");
            assert!(height.is_finite() && height >= 0.0, "rect height {height}");
        }
    }

    fn validate_action(action: &Value, ids: &mut BTreeSet<String>) {
        let id = action["id"].as_str().expect("action id");
        assert!(!id.trim().is_empty(), "action id must not be empty");
        assert!(ids.insert(id.to_string()), "duplicate id {id}");
        assert!(
            action["label"]
                .as_str()
                .is_some_and(|label| !label.is_empty()),
            "action label"
        );
        if let Some(kind) = action.get("kind") {
            assert!(
                matches!(kind.as_str(), Some("primary" | "secondary")),
                "action kind {kind}"
            );
        }
        if let Some(disabled) = action.get("disabled") {
            assert!(disabled.is_boolean(), "disabled {disabled}");
        }
    }

    /// Mirrors the host's closed native screen schema for the blocks SnapIt
    /// emits: closed fields, required types, unique interaction ids and valid
    /// figure geometry.
    fn validate_screen_shape(screen: &Value) {
        let object = screen.as_object().expect("screen object");
        assert!(
            object
                .keys()
                .all(|key| key == "blocks" || key == "header_actions"),
            "unexpected top-level field: {screen}"
        );
        let mut ids = BTreeSet::new();
        if let Some(actions) = object.get("header_actions") {
            let actions = actions.as_array().expect("header actions array");
            for action in actions {
                validate_action(action, &mut ids);
            }
        }
        let blocks = object
            .get("blocks")
            .and_then(Value::as_array)
            .expect("blocks array");
        for block in blocks {
            match block["type"].as_str().expect("block type") {
                "status" => {
                    assert!(
                        block["label"]
                            .as_str()
                            .is_some_and(|label| !label.is_empty()),
                        "status label"
                    );
                    let tone = block["tone"].as_str().expect("status tone");
                    assert!(
                        matches!(tone, "success" | "neutral" | "warning" | "danger"),
                        "status tone {tone}"
                    );
                }
                "markdown" => {
                    assert!(block["text"].is_string(), "markdown text");
                }
                "switches" => {
                    let items = block["items"].as_array().expect("switch items");
                    for item in items {
                        let id = item["id"].as_str().expect("switch id");
                        assert!(!id.trim().is_empty(), "switch id");
                        assert!(ids.insert(id.to_string()), "duplicate id {id}");
                        assert!(
                            item["label"]
                                .as_str()
                                .is_some_and(|label| !label.is_empty()),
                            "switch label"
                        );
                        assert!(item["value"].is_boolean(), "switch value");
                    }
                }
                "gallery" => {
                    let items = block["items"].as_array().expect("gallery items");
                    let mut selected = 0;
                    for item in items {
                        let id = item["id"].as_str().expect("gallery id");
                        assert!(!id.trim().is_empty(), "gallery id");
                        assert!(ids.insert(id.to_string()), "duplicate id {id}");
                        assert!(item["label"].is_string(), "gallery label");
                        let is_selected = item["selected"].as_bool().expect("gallery selected");
                        if is_selected {
                            selected += 1;
                        }
                        validate_figure(&item["figure"]);
                    }
                    assert!(selected <= 1, "at most one gallery item is selected");
                }
                "diagram" => validate_figure(block),
                other => panic!("unexpected block type {other}"),
            }
        }
    }

    #[test]
    fn the_package_manifest_declares_the_windows_tools_plugin() {
        let manifest: Value =
            serde_json::from_str(include_str!("../plugin.json")).expect("valid plugin.json");
        assert_eq!(
            manifest,
            json!({
                "schema_version": 1,
                "id": "snapit",
                "name": "SnapIt",
                "description": "Snap windows into zone layouts",
                "version": "1.0.0",
                "surface": "tools",
                "platforms": ["windows"],
                "requires": ["app:warp-snapit"],
                "library": {"windows": "lib/snapit.dll"},
                "abi_version": 1
            })
        );
    }

    #[test]
    fn the_shared_paths_hang_off_the_data_dir() {
        let scratch = Scratch::new("paths");
        let paths = Paths::from_data_dir(&scratch.data_dir());
        assert_eq!(paths.data_dir, scratch.data_dir());
        assert_eq!(paths.layouts_folder, scratch.layouts_dir());
        assert_eq!(paths.apps_file, scratch.apps_file());
    }

    #[test]
    fn a_missing_registry_toggle_reports_the_registration_error() {
        let scratch = Scratch::new("toggle-missing");
        let handle = FakeHandle::new();
        let mut plugin = open_fake(&scratch, &handle);

        let (screen, effects) = plugin
            .invoke(invoke_params("toggle", Value::Null))
            .expect("toggle is valid");
        let screen = value_of(&screen);
        validate_screen_shape(&screen);
        assert_eq!(
            screen["blocks"][0],
            json!({"type": "status", "label": "Stopped", "tone": "neutral"})
        );
        assert_eq!(screen["header_actions"][0]["label"], "Start SnapIt");
        assert_eq!(
            value_of(&effects),
            json!([{
                "type": "toast",
                "message": engine::NOT_REGISTERED,
                "kind": "error"
            }])
        );
        let state = handle.state();
        assert!(state.starts.is_empty(), "no engine was started");
        assert!(
            state.probes.is_empty(),
            "no version probe ran without an app"
        );
        drop(state);
        assert!(!scratch.settings_file().exists());
    }

    #[test]
    fn toggle_starts_then_stops_the_registered_engine() {
        let scratch = Scratch::new("toggle");
        let exe = scratch.make_executable("warp-snapit");
        scratch.write_apps(&exe);
        let handle = FakeHandle::new();
        handle.state().version = Some(engine_facts());
        let mut plugin = open_fake(&scratch, &handle);

        {
            let state = handle.state();
            assert_eq!(state.probes, vec![exe.clone()]);
            assert!(state.starts.is_empty(), "auto-start is off by default");
            assert!(!state.running);
        }

        let (screen, effects) = plugin
            .invoke(invoke_params("toggle", Value::Null))
            .expect("toggle");
        let screen = value_of(&screen);
        validate_screen_shape(&screen);
        assert!(effects.is_empty());
        assert_eq!(
            screen["blocks"][0],
            json!({"type": "status", "label": "Running", "tone": "success"})
        );
        assert_eq!(
            screen["header_actions"],
            json!([{"id": "toggle", "label": "Stop SnapIt", "kind": "primary"}])
        );
        {
            let state = handle.state();
            assert_eq!(state.starts, vec![exe.clone()]);
            assert!(state.running);
        }

        let ui = value_of(&plugin.ui());
        validate_screen_shape(&ui);
        assert_eq!(ui["blocks"][0]["label"], "Running");
        assert_eq!(handle.state().probes, vec![exe.clone()]);

        let (screen, effects) = plugin
            .invoke(invoke_params("toggle", Value::Null))
            .expect("toggle");
        let screen = value_of(&screen);
        validate_screen_shape(&screen);
        assert!(effects.is_empty());
        assert_eq!(
            screen["blocks"][0],
            json!({"type": "status", "label": "Stopped", "tone": "neutral"})
        );
        assert_eq!(
            screen["header_actions"],
            json!([{"id": "toggle", "label": "Start SnapIt", "kind": "primary"}])
        );
        let state = handle.state();
        assert_eq!(state.stops, 1);
        assert!(!state.running);
        assert_eq!(state.starts.len(), 1, "stop did not start another engine");
    }

    #[test]
    fn a_start_failure_becomes_an_error_toast_and_stays_stopped() {
        let scratch = Scratch::new("start-error");
        let exe = scratch.make_executable("warp-snapit");
        scratch.write_apps(&exe);
        let handle = FakeHandle::new();
        handle.state().start_error = Some("could not start SnapIt: boom".to_string());
        let mut plugin = open_fake(&scratch, &handle);

        let (screen, effects) = plugin
            .invoke(invoke_params("toggle", Value::Null))
            .expect("toggle");
        let screen = value_of(&screen);
        validate_screen_shape(&screen);
        assert_eq!(screen["blocks"][0]["label"], "Stopped");
        assert_eq!(
            value_of(&effects),
            json!([{
                "type": "toast",
                "message": "could not start SnapIt: boom",
                "kind": "error"
            }])
        );
        let state = handle.state();
        assert_eq!(state.starts, vec![exe]);
        assert!(!state.running);
    }

    #[test]
    fn a_stop_failure_becomes_an_error_toast_and_clears_running() {
        let scratch = Scratch::new("stop-error");
        let exe = scratch.make_executable("warp-snapit");
        scratch.write_apps(&exe);
        let handle = FakeHandle::new();
        handle.state().running = true;
        handle.state().stop_error = Some("could not stop SnapIt: boom".to_string());
        let mut plugin = open_fake(&scratch, &handle);

        let before = value_of(&plugin.ui());
        assert_eq!(before["blocks"][0]["label"], "Running");

        let (screen, effects) = plugin
            .invoke(invoke_params("toggle", Value::Null))
            .expect("toggle");
        let screen = value_of(&screen);
        validate_screen_shape(&screen);
        assert_eq!(screen["blocks"][0]["label"], "Stopped");
        assert_eq!(
            value_of(&effects),
            json!([{
                "type": "toast",
                "message": "could not stop SnapIt: boom",
                "kind": "error"
            }])
        );
        let state = handle.state();
        assert_eq!(state.stops, 1);
        assert!(!state.running);
    }

    #[test]
    fn starting_while_already_running_is_a_no_op() {
        let scratch = Scratch::new("start-noop");
        let exe = scratch.make_executable("warp-snapit");
        scratch.write_apps(&exe);
        let handle = FakeHandle::new();
        handle.state().running = true;
        let mut plugin = open_fake(&scratch, &handle);

        assert_eq!(plugin.start_engine(), Ok(()));
        assert!(handle.state().starts.is_empty());

        handle.state().running = false;
        assert_eq!(plugin.start_engine(), Ok(()));
        {
            let state = handle.state();
            assert_eq!(state.starts, vec![exe]);
            assert!(state.running);
        }
    }

    #[test]
    fn auto_start_at_init_starts_the_engine() {
        let scratch = Scratch::new("auto-start-init");
        let exe = scratch.make_executable("warp-snapit");
        scratch.write_apps(&exe);
        scratch.write_settings(r#"{"schema_version":1,"auto_start":true}"#);
        let handle = FakeHandle::new();
        let mut plugin = open_fake(&scratch, &handle);

        {
            let state = handle.state();
            assert_eq!(state.starts, vec![exe]);
            assert!(state.running);
        }
        let screen = value_of(&plugin.ui());
        validate_screen_shape(&screen);
        assert_eq!(screen["blocks"][0]["label"], "Running");
        assert_eq!(*switch_value(&screen), json!(true));
        assert_eq!(
            screen["blocks"][4]["items"][0]["label"],
            "Start SnapIt automatically"
        );
    }

    #[test]
    fn auto_start_failures_at_init_are_ignored() {
        let missing = Scratch::new("auto-start-missing");
        missing.write_settings(r#"{"schema_version":1,"auto_start":true}"#);
        let missing_handle = FakeHandle::new();
        let mut missing_plugin = open_fake(&missing, &missing_handle);
        assert!(missing_handle.state().starts.is_empty());
        assert!(!missing_handle.state().running);
        let screen = value_of(&missing_plugin.ui());
        validate_screen_shape(&screen);
        assert_eq!(screen["blocks"][0]["label"], "Stopped");
        assert_eq!(*switch_value(&screen), json!(true));

        let failing = Scratch::new("auto-start-error");
        let exe = failing.make_executable("warp-snapit");
        failing.write_apps(&exe);
        failing.write_settings(r#"{"schema_version":1,"auto_start":true}"#);
        let handle = FakeHandle::new();
        handle.state().start_error = Some("could not start SnapIt: boom".to_string());
        let mut plugin = open_fake(&failing, &handle);
        {
            let state = handle.state();
            assert_eq!(state.starts.len(), 1);
            assert!(!state.running);
        }
        let screen = value_of(&plugin.ui());
        validate_screen_shape(&screen);
        assert_eq!(screen["blocks"][0]["label"], "Stopped");
        assert_eq!(*switch_value(&screen), json!(true));
    }

    #[test]
    fn the_auto_start_switch_persists_and_reaches_the_next_session() {
        let scratch = Scratch::new("auto-start-switch");
        let exe = scratch.make_executable("warp-snapit");
        scratch.write_apps(&exe);
        let handle = FakeHandle::new();
        let mut plugin = open_fake(&scratch, &handle);

        let initial = value_of(&plugin.ui());
        assert_eq!(*switch_value(&initial), json!(false));
        assert!(
            !scratch.settings_file().exists(),
            "opening and rendering write nothing"
        );

        let (screen, effects) = plugin
            .invoke(invoke_params("auto-start", json!(true)))
            .expect("auto-start switch");
        assert!(effects.is_empty());
        let screen = value_of(&screen);
        validate_screen_shape(&screen);
        assert_eq!(*switch_value(&screen), json!(true));
        assert_eq!(
            scratch.settings(),
            json!({"schema_version": 1, "auto_start": true})
        );
        {
            let state = handle.state();
            assert!(
                state.starts.is_empty(),
                "the switch does not start the engine"
            );
        }

        let (screen, _) = plugin
            .invoke(invoke_params("auto-start", json!(false)))
            .expect("auto-start switch");
        assert_eq!(*switch_value(&value_of(&screen)), json!(false));
        assert_eq!(
            scratch.settings(),
            json!({"schema_version": 1, "auto_start": false})
        );

        // Turning it back on persists for the next plugin session, which
        // starts the engine on init.
        plugin
            .invoke(invoke_params("auto-start", json!(true)))
            .expect("auto-start switch");
        plugin.shutdown();
        assert_eq!(handle.state().stops, 1);

        let next = FakeHandle::new();
        let mut next_plugin = open_fake(&scratch, &next);
        {
            let state = next.state();
            assert_eq!(state.starts, vec![exe]);
            assert!(state.running);
        }
        let screen = value_of(&next_plugin.ui());
        assert_eq!(screen["blocks"][0]["label"], "Running");
        assert_eq!(*switch_value(&screen), json!(true));
    }

    #[test]
    fn invalid_auto_start_values_are_rejected_without_writing() {
        let scratch = Scratch::new("auto-start-invalid");
        let mut plugin = open_fake(&scratch, &FakeHandle::new());

        for value in [Value::Null, json!(1), json!("true"), json!([])] {
            let result = plugin.invoke(invoke_params("auto-start", value));
            let error = result.expect_err("a non-boolean auto-start is invalid");
            assert!(
                error.contains("boolean"),
                "the error names the value type: {error}"
            );
            assert!(!scratch.settings_file().exists());
        }
    }

    #[test]
    fn corrupt_settings_are_ignored_and_auto_start_stays_off() {
        let scratch = Scratch::new("auto-start-corrupt");
        let exe = scratch.make_executable("warp-snapit");
        scratch.write_apps(&exe);
        scratch.write_settings("{ not json");
        let handle = FakeHandle::new();
        let mut plugin = open_fake(&scratch, &handle);
        assert!(handle.state().starts.is_empty());
        let screen = value_of(&plugin.ui());
        assert_eq!(screen["blocks"][0]["label"], "Stopped");
        assert_eq!(*switch_value(&screen), json!(false));
        assert_eq!(
            fs::read_to_string(scratch.settings_file()).unwrap(),
            "{ not json",
            "a render does not rewrite the corrupt file"
        );
    }

    #[test]
    fn shutdown_stops_the_running_engine_and_ignores_a_stop_error() {
        let scratch = Scratch::new("shutdown");
        let exe = scratch.make_executable("warp-snapit");
        scratch.write_apps(&exe);

        let handle = FakeHandle::new();
        handle.state().running = true;
        let mut plugin = open_fake(&scratch, &handle);
        assert_eq!(value_of(&plugin.ui())["blocks"][0]["label"], "Running");
        plugin.shutdown();
        {
            let state = handle.state();
            assert_eq!(state.stops, 1);
            assert!(!state.running);
        }

        let failing = FakeHandle::new();
        failing.state().running = true;
        failing.state().stop_error = Some("could not stop SnapIt: boom".to_string());
        let mut plugin = open_fake(&scratch, &failing);
        plugin.shutdown();
        {
            let state = failing.state();
            assert_eq!(state.stops, 1);
            assert!(!state.running);
        }
    }

    #[test]
    fn ui_rereads_layouts_clamps_selection_and_updates_the_diagram() {
        let scratch = Scratch::new("layouts-reread");
        scratch.write_layout("b.json", "Beta", 200.0, 100.0, &[(100.0, 0.0, 0.0, 100.0)]);
        scratch.write_layout("a.json", "Alpha", 100.0, 50.0, &[(50.0, 0.0, 0.0, 50.0)]);
        let handle = FakeHandle::new();
        let mut plugin = open_fake(&scratch, &handle);

        let screen = value_of(&plugin.ui());
        validate_screen_shape(&screen);
        let gallery = screen["blocks"][1]["items"].as_array().unwrap();
        assert_eq!(gallery.len(), 2);
        assert_eq!(gallery[0]["id"], "layout-0");
        assert_eq!(gallery[0]["label"], "Alpha");
        assert_eq!(gallery[0]["selected"], true);
        assert_eq!(gallery[1]["label"], "Beta");
        assert_eq!(gallery[1]["selected"], false);
        assert_eq!(screen["blocks"][2]["width"], 100.0);

        let (screen, effects) = plugin
            .invoke(invoke_params("layout-1", Value::Null))
            .expect("select the second layout");
        assert!(effects.is_empty());
        let screen = value_of(&screen);
        validate_screen_shape(&screen);
        assert_eq!(screen["blocks"][1]["items"][0]["selected"], false);
        assert_eq!(screen["blocks"][1]["items"][1]["selected"], true);
        assert_eq!(screen["blocks"][2]["width"], 200.0);
        assert_eq!(screen["blocks"][2]["height"], 100.0);

        let (screen, _) = plugin
            .invoke(invoke_params("layout-99", Value::Null))
            .expect("an out-of-range selection clamps");
        let screen = value_of(&screen);
        assert_eq!(screen["blocks"][1]["items"][1]["selected"], true);
        assert_eq!(screen["blocks"][2]["width"], 200.0);

        // Removing the selected layout clamps the selection to the last one.
        scratch.remove_layout("b.json");
        let screen = value_of(&plugin.ui());
        validate_screen_shape(&screen);
        let gallery = screen["blocks"][1]["items"].as_array().unwrap();
        assert_eq!(gallery.len(), 1);
        assert_eq!(gallery[0]["selected"], true);
        assert_eq!(screen["blocks"][2]["width"], 100.0);

        // Removing every layout shows the empty-folder hint and no preview.
        scratch.remove_layout("a.json");
        let screen = value_of(&plugin.ui());
        validate_screen_shape(&screen);
        let blocks = screen["blocks"].as_array().unwrap();
        assert!(
            blocks
                .iter()
                .all(|block| block["type"] != "gallery" && block["type"] != "diagram")
        );
        assert_eq!(
            screen["blocks"][1]["text"],
            "No layouts yet. SnapIt writes its defaults the first time it starts."
        );
        let (screen, _) = plugin
            .invoke(invoke_params("layout-5", Value::Null))
            .expect("a layout action on an empty folder clamps to zero");
        assert_eq!(
            value_of(&screen)["blocks"][1]["text"],
            "No layouts yet. SnapIt writes its defaults the first time it starts."
        );
    }

    #[test]
    fn ui_maps_layouts_version_line_and_switches() {
        let scratch = Scratch::new("screen-content");
        scratch.write_layout(
            "a.json",
            "3 Part Horizontal",
            2752.0,
            1104.0,
            &[(917.5, 0.0, 0.0, 1104.0)],
        );
        let exe = scratch.make_executable("warp-snapit");
        scratch.write_apps(&exe);
        let handle = FakeHandle::new();
        handle.state().version = Some(engine_facts());
        let mut plugin = open_fake(&scratch, &handle);

        let screen = value_of(&plugin.ui());
        validate_screen_shape(&screen);
        assert_eq!(
            screen["header_actions"],
            json!([{"id": "toggle", "label": "Start SnapIt", "kind": "primary"}])
        );
        let gallery = &screen["blocks"][1]["items"][0];
        assert_eq!(gallery["id"], "layout-0");
        assert_eq!(gallery["label"], "3 Part Horizontal");
        assert_eq!(gallery["selected"], true);
        assert_eq!(
            gallery["figure"],
            json!({
                "width": 2752.0,
                "height": 1104.0,
                "rects": [{"x": 917.5, "y": 0.0, "width": 0.0, "height": 1104.0}]
            })
        );
        assert_eq!(
            screen["blocks"][2],
            json!({
                "type": "diagram",
                "width": 2752.0,
                "height": 1104.0,
                "rects": [{"x": 917.5, "y": 0.0, "width": 0.0, "height": 1104.0}]
            })
        );
        assert_eq!(
            screen["blocks"][3],
            json!({
                "type": "markdown",
                "text": "The engine snaps a dragged window into the zones these lines make."
            })
        );
        assert_eq!(
            version_line(&screen),
            "SnapIt 1.2.3 (abc1234) · stable · GPL-3.0"
        );
        assert_eq!(
            screen["blocks"][5],
            json!({
                "type": "switches",
                "items": [{
                    "id": "auto-start",
                    "label": "Start SnapIt automatically",
                    "value": false
                }]
            })
        );
    }

    #[test]
    fn layout_actions_validate_their_id_and_value() {
        let scratch = Scratch::new("layout-actions");
        scratch.write_layout("a.json", "Alpha", 100.0, 50.0, &[]);
        let mut plugin = open_fake(&scratch, &FakeHandle::new());
        let _ = plugin.ui();

        let err = plugin
            .invoke(invoke_params("layout-abc", Value::Null))
            .expect_err("an unreadable index is unknown");
        assert!(err.contains("unknown action: layout-abc"), "{err}");

        let err = plugin
            .invoke(invoke_params("layout-", Value::Null))
            .expect_err("an empty index is unknown");
        assert!(err.contains("unknown action: layout-"), "{err}");

        let err = plugin
            .invoke(invoke_params("layout-0", json!(1)))
            .expect_err("layout actions take no value");
        assert!(err.contains("does not take a value"), "{err}");

        let err = plugin
            .invoke(invoke_params("toggle", json!(true)))
            .expect_err("toggle takes no value");
        assert!(err.contains("does not take a value"), "{err}");

        let err = plugin
            .invoke(invoke_params("nope", Value::Null))
            .expect_err("unknown action");
        assert!(err.contains("unknown action: nope"), "{err}");
    }

    #[test]
    fn tick_refreshes_running_without_effects_or_rereading_layouts() {
        let scratch = Scratch::new("tick");
        scratch.write_layout("a.json", "Alpha", 100.0, 50.0, &[]);
        let handle = FakeHandle::new();
        let mut plugin = open_fake(&scratch, &handle);
        let screen = value_of(&plugin.ui());
        assert_eq!(screen["blocks"][1]["items"].as_array().unwrap().len(), 1);

        scratch.write_layout("b.json", "Beta", 200.0, 100.0, &[]);
        handle.state().running = true;
        let (screen, effects) = plugin.tick(tick_params());
        let screen = value_of(&screen);
        validate_screen_shape(&screen);
        assert!(effects.is_empty());
        assert_eq!(screen["blocks"][0]["label"], "Running");
        assert_eq!(
            screen["blocks"][1]["items"].as_array().unwrap().len(),
            1,
            "tick keeps the layouts the last ui read"
        );

        handle.state().running = false;
        let (screen, _) = plugin.tick(tick_params());
        assert_eq!(value_of(&screen)["blocks"][0]["label"], "Stopped");

        let next_ui = value_of(&plugin.ui());
        assert_eq!(next_ui["blocks"][1]["items"].as_array().unwrap().len(), 2);
    }

    #[test]
    fn the_version_is_probed_once_per_session() {
        let scratch = Scratch::new("version-cache");
        let exe = scratch.make_executable("warp-snapit");
        scratch.write_apps(&exe);
        let handle = FakeHandle::new();
        handle.state().version = Some(engine_facts());
        let mut plugin = open_fake(&scratch, &handle);
        {
            let state = handle.state();
            assert_eq!(state.probes, vec![exe]);
        }
        let _ = plugin.ui();
        let _ = plugin.tick(tick_params());
        let _ = plugin
            .invoke(invoke_params("auto-start", json!(false)))
            .expect("switch");
        assert_eq!(handle.state().probes.len(), 1);
    }

    #[cfg(unix)]
    #[test]
    fn the_version_line_comes_from_the_registered_engine() {
        use std::os::unix::fs::PermissionsExt as _;

        let scratch = Scratch::new("version-integration");
        let exe = scratch.root().join("warp-snapit");
        fs::write(
            &exe,
            "#!/bin/sh\nprintf 'SnapIt 2.3.4 (def5678) · stable\\n'\n",
        )
        .unwrap();
        let mut permissions = fs::metadata(&exe).unwrap().permissions();
        permissions.set_mode(0o755);
        fs::set_permissions(&exe, permissions).unwrap();
        scratch.write_apps(&exe);

        let mut plugin = Plugin::open_system(&scratch.data_dir()).expect("opens");
        let screen = value_of(&plugin.ui());
        validate_screen_shape(&screen);
        assert_eq!(
            version_line(&screen),
            "SnapIt 2.3.4 (def5678) · stable · GPL-3.0"
        );
        plugin.shutdown();
    }

    #[cfg(unix)]
    #[test]
    fn auto_start_on_other_platforms_stays_persisted_and_stopped() {
        use std::os::unix::fs::PermissionsExt as _;

        let scratch = Scratch::new("auto-start-stub");
        scratch.write_settings(r#"{"schema_version":1,"auto_start":true}"#);
        let exe = scratch.root().join("warp-snapit");
        fs::write(&exe, "#!/bin/sh\nexit 0\n").unwrap();
        let mut permissions = fs::metadata(&exe).unwrap().permissions();
        permissions.set_mode(0o755);
        fs::set_permissions(&exe, permissions).unwrap();
        scratch.write_apps(&exe);

        let mut plugin = Plugin::open_system(&scratch.data_dir()).expect("opens");
        let screen = value_of(&plugin.ui());
        validate_screen_shape(&screen);
        assert_eq!(
            screen["blocks"][0],
            json!({"type": "status", "label": "Stopped", "tone": "neutral"})
        );
        assert_eq!(*switch_value(&screen), json!(true));
        assert_eq!(
            version_line(&screen),
            "SnapIt · the engine is not installed · GPL-3.0"
        );
        assert_eq!(scratch.settings()["auto_start"], true);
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

    fn abi_init(scratch: &Scratch) -> Value {
        abi_method(
            "init",
            json!({
                "plugin_id": "snapit",
                "package_dir": scratch.root().join("package").to_string_lossy(),
                "data_dir": scratch.data_dir().to_string_lossy(),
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
        let scratch = Scratch::new("abi-lifecycle");
        scratch.prepare();
        assert_eq!(warp_plugin_abi_version(), 1);

        assert_error(&abi_method("ui", json!({})), "not initialized");
        assert_error(&abi_method("shutdown", json!({})), "not initialized");
        assert_error(
            &abi_method(
                "init",
                json!({"plugin_id":"snapit","package_dir":"/p","data_dir":""}),
            ),
            "data_dir",
        );
        assert_error(
            &abi_method("init", json!({"plugin_id":"snapit","package_dir":"/p"})),
            "init",
        );
        assert_error(&abi_call("{ not json"), "invalid request");
        assert_error(
            &abi_call(r#"{"method":"nope","params":{}}"#),
            "unknown method: nope",
        );

        let init = abi_init(&scratch);
        assert_eq!(init["ok"], true);
        assert_eq!(init["result"], Value::Null);
        assert_eq!(init["effects"], json!([]));
        assert_error(&abi_init(&scratch), "already initialized");

        // `ui` re-reads the layouts folder and writes nothing.
        let ui = abi_method("ui", json!({}));
        assert_eq!(ui["ok"], true);
        validate_screen_shape(&ui["result"]);
        assert_eq!(ui["result"]["blocks"][0]["label"], "Stopped");
        assert_eq!(
            ui["result"]["blocks"][1]["text"],
            "No layouts yet. SnapIt writes its defaults the first time it starts."
        );
        assert!(
            sorted_entries(&scratch.data_dir()).is_empty(),
            "init and ui write nothing until an edge"
        );

        let toggle = abi_method("invoke", json!({"action":"toggle","value":null,"now_ms":0}));
        assert_eq!(toggle["ok"], true);
        validate_screen_shape(&toggle["result"]);
        assert_eq!(toggle["result"]["blocks"][0]["label"], "Stopped");
        assert_eq!(
            toggle["effects"],
            json!([{
                "type": "toast",
                "message": engine::NOT_REGISTERED,
                "kind": "error"
            }])
        );

        let tick = abi_method("tick", json!({"now_ms": 1000}));
        assert_eq!(tick["ok"], true);
        validate_screen_shape(&tick["result"]);
        assert_eq!(tick["effects"], json!([]));

        let shutdown = abi_method("shutdown", json!({}));
        assert_eq!(shutdown["ok"], true);
        assert_eq!(shutdown["result"], Value::Null);
        assert_eq!(shutdown["effects"], json!([]));
        assert_error(&abi_method("ui", json!({})), "shut down");
        assert_error(&abi_method("tick", json!({"now_ms": 2000})), "shut down");
        assert_error(&abi_method("shutdown", json!({})), "shut down");
        assert_error(&abi_init(&scratch), "shut down");
        assert!(
            sorted_entries(&scratch.data_dir()).is_empty(),
            "no session wrote a settings file"
        );

        // Simulate unloading and reloading the library.
        reset_session_for_test();
        assert_eq!(abi_init(&scratch)["ok"], true);
        assert_eq!(abi_method("ui", json!({}))["ok"], true);
        assert_eq!(abi_method("shutdown", json!({}))["ok"], true);
    }

    #[test]
    fn malformed_requests_return_errors_and_do_not_mutate_state() {
        let _guard = AbiGuard::new();
        let scratch = Scratch::new("abi-malformed");
        scratch.prepare();
        let base = 1_800_000_000_000_i64;
        assert_eq!(abi_init(&scratch)["ok"], true);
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

        // Bad init params and unknown methods never consume or replace the
        // active session.
        assert_error(&abi_method("init", json!({})), "init");
        assert_error(
            &abi_method(
                "init",
                json!({"plugin_id":"snapit","package_dir":"/p","data_dir":"/tmp","extra":1}),
            ),
            "init",
        );

        let errors = [
            (abi_method("nope", json!({})), "unknown method: nope"),
            (abi_method("ui", json!({"x": 1})), "ui takes no params"),
            (
                abi_method("shutdown", json!({"x": 1})),
                "shutdown takes no params",
            ),
            (abi_method("tick", json!({})), "tick"),
            (abi_method("tick", json!({"now_ms": "later"})), "tick"),
            (
                abi_method("invoke", json!({"action":"nope","now_ms": base})),
                "unknown action: nope",
            ),
            (
                abi_method(
                    "invoke",
                    json!({"action":"toggle","value":1,"now_ms": base}),
                ),
                "does not take a value",
            ),
            (
                abi_method(
                    "invoke",
                    json!({"action":"toggle","value":true,"now_ms": base}),
                ),
                "does not take a value",
            ),
            (
                abi_method(
                    "invoke",
                    json!({"action":"auto-start","value":1,"now_ms": base}),
                ),
                "boolean",
            ),
            (
                abi_method(
                    "invoke",
                    json!({"action":"auto-start","value":null,"now_ms": base}),
                ),
                "boolean",
            ),
            (
                abi_method(
                    "invoke",
                    json!({"action":"auto-start","value":"true","now_ms": base}),
                ),
                "boolean",
            ),
            (
                abi_method(
                    "invoke",
                    json!({"action":"layout-abc","value":null,"now_ms": base}),
                ),
                "unknown action: layout-abc",
            ),
            (
                abi_method(
                    "invoke",
                    json!({"action":"layout-0","value":true,"now_ms": base}),
                ),
                "does not take a value",
            ),
            (
                abi_method("invoke", json!({"action":"toggle","value":null})),
                "invoke",
            ),
            (
                abi_method(
                    "invoke",
                    json!({"action":"toggle","value":null,"now_ms": base,"extra":1}),
                ),
                "invoke",
            ),
        ];
        for (response, fragment) in errors {
            assert_error(&response, fragment);
        }

        // A layout action with the protocol's optional `inputs` map is still
        // accepted; SnapIt simply ignores the map.
        let with_inputs = abi_method(
            "invoke",
            json!({
                "action":"layout-0",
                "value":null,
                "now_ms":base,
                "inputs":{"text":"hello"}
            }),
        );
        assert_eq!(with_inputs["ok"], true);
        validate_screen_shape(&with_inputs["result"]);

        // Rejected requests changed neither the screen nor the files.
        assert_eq!(abi_method("ui", json!({})), default_screen);
        assert!(sorted_entries(&scratch.data_dir()).is_empty());
        assert_eq!(abi_method("shutdown", json!({}))["ok"], true);
    }

    #[test]
    fn the_abi_auto_start_switch_persists_and_is_read_on_reopen() {
        let _guard = AbiGuard::new();
        let scratch = Scratch::new("abi-auto-start");
        scratch.prepare();
        assert_eq!(abi_init(&scratch)["ok"], true);

        let enabled = abi_method(
            "invoke",
            json!({"action":"auto-start","value":true,"now_ms":0}),
        );
        assert_eq!(enabled["ok"], true);
        validate_screen_shape(&enabled["result"]);
        assert_eq!(*switch_value(&enabled["result"]), json!(true));
        assert_eq!(
            scratch.settings(),
            json!({"schema_version": 1, "auto_start": true})
        );
        assert_eq!(abi_method("shutdown", json!({}))["ok"], true);

        // Reopening with auto-start on tries the engine; the missing registry
        // is ignored at init and leaves the page stopped with the switch on.
        reset_session_for_test();
        assert_eq!(abi_init(&scratch)["ok"], true);
        let ui = abi_method("ui", json!({}));
        validate_screen_shape(&ui["result"]);
        assert_eq!(ui["result"]["blocks"][0]["label"], "Stopped");
        assert_eq!(*switch_value(&ui["result"]), json!(true));

        let disabled = abi_method(
            "invoke",
            json!({"action":"auto-start","value":false,"now_ms":0}),
        );
        assert_eq!(disabled["ok"], true);
        assert_eq!(*switch_value(&disabled["result"]), json!(false));
        assert_eq!(
            scratch.settings(),
            json!({"schema_version": 1, "auto_start": false})
        );
        assert_eq!(abi_method("shutdown", json!({}))["ok"], true);
    }
}
