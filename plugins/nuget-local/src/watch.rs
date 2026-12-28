//! The NuGet watch engine: the plugin-owned worker threads, the shared state
//! they mutate, the polling scan, cache clearing, package copying, the
//! activity counter and the asynchronous `register source` command.
//!
//! The host-facing methods (`screen`, `invoke`, `shutdown`) are serialized by
//! the plugin's session lock and never wait on the 1.5 s poll or the copy
//! delays; the workers only hold the state mutex briefly. Delays are
//! interruptible through [`StopSignal`], so Stop and shutdown return quickly.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::dotnet::{
    COMMAND_TIMEOUT, CommandResult, CommandRunner, DotnetRunner, StopSignal, parse_global_packages,
};
use crate::package::{compute_copy_folder, extract_package_info, scan_packages};
use crate::screen::{self, Screen, ScreenData};
use crate::settings::{self, Settings};

/// The activity log keeps at most this many lines.
pub const LOG_CAP: usize = 200;

/// How often the watch thread rescans the watched folder.
pub const POLL_INTERVAL: Duration = Duration::from_millis(1500);

/// How many times a package copy is attempted.
pub const COPY_ATTEMPTS: u32 = 3;

/// The pause between a failed copy attempt and the next one.
pub const COPY_RETRY_DELAY: Duration = Duration::from_millis(500);

/// The NuGet source name registered for the local cache folder.
pub const SOURCE_NAME: &str = "nugets-local";

/// Runtime timing parameters. The watch and register paths use these so tests
/// can inject tiny delays without touching the settings document.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Timings {
    pub poll_interval: Duration,
    pub copy_delay: Duration,
    pub copy_retry_delay: Duration,
    pub copy_attempts: u32,
    pub count_window: Duration,
    pub command_timeout: Duration,
}

impl Timings {
    /// Builds the timings from the persisted settings: copy delay and counter
    /// window come from the document, the rest are the settled constants.
    pub fn from_settings(settings: &Settings) -> Self {
        Self {
            poll_interval: POLL_INTERVAL,
            copy_delay: Duration::from_millis(settings.file_copy_delay_ms),
            copy_retry_delay: COPY_RETRY_DELAY,
            copy_attempts: COPY_ATTEMPTS,
            count_window: Duration::from_secs(settings.count_reset_interval_seconds),
            command_timeout: COMMAND_TIMEOUT,
        }
    }
}

/// Everything the screen and the tests observe from the shared state.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Snapshot {
    pub watching: bool,
    pub count: u32,
    pub copy_folder: Option<String>,
    pub global_packages: Option<String>,
    /// Newest-first activity log, capped at [`LOG_CAP`] lines.
    pub activity: Vec<String>,
}

struct State {
    watching: bool,
    count: u32,
    last_change: Option<Instant>,
    copy_folder: Option<String>,
    global_packages: Option<String>,
    activity: Vec<String>,
}

struct Shared {
    state: Mutex<State>,
}

impl Shared {
    fn new() -> Self {
        Self {
            state: Mutex::new(State {
                watching: false,
                count: 0,
                last_change: None,
                copy_folder: None,
                global_packages: None,
                activity: Vec::new(),
            }),
        }
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn push_log(&self, line: impl Into<String>) {
        let mut state = self.lock();
        state.activity.insert(0, line.into());
        state.activity.truncate(LOG_CAP);
    }

    fn snapshot(&self) -> Snapshot {
        let state = self.lock();
        Snapshot {
            watching: state.watching,
            count: state.count,
            copy_folder: state.copy_folder.clone(),
            global_packages: state.global_packages.clone(),
            activity: state.activity.clone(),
        }
    }
}

struct WatchHandle {
    stop: Arc<StopSignal>,
    thread: JoinHandle<()>,
}

struct RegisterHandle {
    stop: Arc<StopSignal>,
    thread: JoinHandle<()>,
}

/// The NuGet plugin instance behind the ABI: settings, folder text, shared
/// worker state and the worker handles.
pub struct Engine {
    data_dir: PathBuf,
    settings: Settings,
    folder_text: String,
    shared: Arc<Shared>,
    runner: Arc<dyn CommandRunner>,
    timings: Timings,
    watch: Option<WatchHandle>,
    registers: Vec<RegisterHandle>,
}

impl Engine {
    /// Opens the engine with the production command runner and settings-derived
    /// timings.
    pub fn open(data_dir: &Path) -> Result<Self, String> {
        Self::open_with(data_dir, Arc::new(DotnetRunner), None)
    }

    /// Opens the engine with an injected command runner and optional timing
    /// overrides. An absent timing bundle is derived from the loaded settings.
    pub fn open_with(
        data_dir: &Path,
        runner: Arc<dyn CommandRunner>,
        timings: Option<Timings>,
    ) -> Result<Self, String> {
        std::fs::create_dir_all(data_dir)
            .map_err(|err| format!("could not prepare the plugin data directory: {err}"))?;
        let settings = settings::load(data_dir);
        let folder_text = settings.watch_folder.clone().unwrap_or_default();
        let timings = timings.unwrap_or_else(|| Timings::from_settings(&settings));
        Ok(Self {
            data_dir: data_dir.to_path_buf(),
            settings,
            folder_text,
            shared: Arc::new(Shared::new()),
            runner,
            timings,
            watch: None,
            registers: Vec::new(),
        })
    }

    pub fn snapshot(&self) -> Snapshot {
        self.shared.snapshot()
    }

    fn push_log(&self, line: impl Into<String>) {
        self.shared.push_log(line);
    }

    /// Builds the declarative screen from the current state.
    pub fn screen(&self) -> Screen {
        let snapshot = self.snapshot();
        let data = ScreenData {
            watching: snapshot.watching,
            count: snapshot.count,
            folder: &self.folder_text,
            copy_folder: snapshot.copy_folder.as_deref(),
            global_packages: snapshot.global_packages.as_deref(),
            activity: &snapshot.activity,
        };
        screen::build(&data)
    }

    /// Applies one host `invoke`: `folder` commits the input value, `watch`
    /// toggles the watch with the current folder text and `register` applies
    /// the folder then starts the source registration worker.
    pub fn invoke(
        &mut self,
        action: &str,
        value: &Value,
        inputs: &BTreeMap<String, String>,
    ) -> Result<Screen, String> {
        match action {
            "folder" => {
                let text = value
                    .as_str()
                    .ok_or_else(|| "action folder expects a string value".to_string())?;
                self.apply_folder(text);
            }
            "watch" => {
                if let Some(text) = inputs.get("folder") {
                    self.folder_text = text.clone();
                }
                let was_watching = self.snapshot().watching;
                let text = self.folder_text.clone();
                self.apply_folder(&text);
                if was_watching {
                    self.stop_watch();
                } else {
                    self.start_watch();
                }
            }
            "register" => {
                if let Some(text) = inputs.get("folder") {
                    self.folder_text = text.clone();
                }
                let text = self.folder_text.clone();
                self.apply_folder(&text);
                self.start_register();
            }
            other => return Err(format!("unknown action: {other}")),
        }
        Ok(self.screen())
    }

    /// Applies a folder text: trims it, persists the setting when it changed,
    /// recomputes the copy folder and restarts a running watch against the new
    /// folder. An empty text clears the persisted watch folder.
    fn apply_folder(&mut self, text: &str) {
        let trimmed = text.trim().to_string();
        let was_watching = self.snapshot().watching;
        self.folder_text = trimmed.clone();
        let watch_folder = if trimmed.is_empty() {
            None
        } else {
            Some(trimmed.clone())
        };
        if self.settings.watch_folder != watch_folder {
            self.settings.watch_folder = watch_folder;
            // A persistence failure never blocks the watch or the screen; the
            // in-memory folder stays authoritative for this session.
            let _ = settings::save(&self.data_dir, &self.settings);
        }
        let copy_folder = compute_copy_folder(&trimmed);
        self.shared.lock().copy_folder = copy_folder;
        if was_watching {
            self.stop_watch();
            self.start_watch();
        }
    }

    fn start_watch(&mut self) {
        if self.snapshot().watching {
            return;
        }
        let folder = self.folder_text.trim().to_string();
        if folder.is_empty() || !Path::new(&folder).is_dir() {
            self.push_log("✗ Watch folder path is invalid or not set in settings.");
            return;
        }
        let copy_folder = compute_copy_folder(&folder);
        {
            let mut state = self.shared.lock();
            state.watching = true;
            state.copy_folder = copy_folder;
        }
        let stop = Arc::new(StopSignal::default());
        let shared = Arc::clone(&self.shared);
        let runner = Arc::clone(&self.runner);
        let config = WatchConfig {
            folder,
            filter: self.settings.filter.clone(),
            poll_interval: self.timings.poll_interval,
            copy_delay: self.timings.copy_delay,
            copy_retry_delay: self.timings.copy_retry_delay,
            copy_attempts: self.timings.copy_attempts,
            count_window: self.timings.count_window,
            command_timeout: self.timings.command_timeout,
        };
        let stop_clone = Arc::clone(&stop);
        match std::thread::Builder::new()
            .name("nuget-watch".to_string())
            .spawn(move || watch_loop(shared, runner, config, stop_clone))
        {
            Ok(thread) => self.watch = Some(WatchHandle { stop, thread }),
            Err(err) => {
                self.shared.lock().watching = false;
                self.push_log(format!("✗ Failed to start watch: {err}"));
            }
        }
    }

    /// Stops a running watch: sets the flag, wakes the worker and joins it,
    /// logging the stop line exactly once per stop.
    fn stop_watch(&mut self) {
        let Some(handle) = self.watch.take() else {
            return;
        };
        self.shared.lock().watching = false;
        handle.stop.stop();
        let _ = handle.thread.join();
        self.push_log("⏹ Stopped watching.");
    }

    fn start_register(&mut self) {
        self.registers.retain(|handle| !handle.thread.is_finished());
        let copy_folder = self.shared.lock().copy_folder.clone();
        let stop = Arc::new(StopSignal::default());
        let shared = Arc::clone(&self.shared);
        let runner = Arc::clone(&self.runner);
        let timeout = self.timings.command_timeout;
        let stop_clone = Arc::clone(&stop);
        match std::thread::Builder::new()
            .name("nuget-register".to_string())
            .spawn(move || register_loop(shared, runner, copy_folder, timeout, stop_clone))
        {
            Ok(thread) => self.registers.push(RegisterHandle { stop, thread }),
            Err(err) => self.push_log(format!("✗ Execution error: {err}")),
        }
    }

    /// Signals the watch and register workers to stop and joins them.
    pub fn shutdown(&mut self) {
        self.stop_watch();
        for handle in self.registers.drain(..) {
            handle.stop.stop();
            let _ = handle.thread.join();
        }
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        self.shutdown();
    }
}

struct WatchConfig {
    folder: String,
    filter: String,
    poll_interval: Duration,
    copy_delay: Duration,
    copy_retry_delay: Duration,
    copy_attempts: u32,
    count_window: Duration,
    command_timeout: Duration,
}

fn watch_loop(
    shared: Arc<Shared>,
    runner: Arc<dyn CommandRunner>,
    config: WatchConfig,
    stop: Arc<StopSignal>,
) {
    let global_packages = resolve_global_packages(runner.as_ref(), config.command_timeout, &stop);
    if stop.is_stopped() {
        return;
    }
    shared.lock().global_packages = global_packages;
    shared.push_log(format!(
        "▶ Watching '{}' for new packages...",
        config.folder
    ));
    if stop.is_stopped() {
        return;
    }

    let watch_path = PathBuf::from(&config.folder);
    let mut known = scan_watched_packages(&watch_path, &config.filter);
    loop {
        if !stop.sleep(config.poll_interval) {
            break;
        }
        let current = scan_watched_packages(&watch_path, &config.filter);
        let new_packages: Vec<PathBuf> = current.difference(&known).cloned().collect();
        known = current;
        let mut interrupted = false;
        for package in new_packages {
            if !process_package(&shared, &package, &config, &stop) {
                interrupted = true;
                break;
            }
        }
        if interrupted {
            break;
        }
    }
}

/// Scans the watched folder for candidate packages, leaving out the
/// `<watch>/nugets` copy folder so packages copied there are never
/// rediscovered and copied onto themselves.
fn scan_watched_packages(watch_path: &Path, filter: &str) -> BTreeSet<PathBuf> {
    let copy_root = watch_path.join("nugets");
    scan_packages(watch_path, filter)
        .into_iter()
        .filter(|path| !path.starts_with(&copy_root))
        .collect()
}

/// One discovered `.nupkg`: clear its global cache entry, advance the counter,
/// copy it into `<watch>/nugets`. Returns `false` when the stop signal
/// interrupted the work.
fn process_package(shared: &Shared, path: &Path, config: &WatchConfig, stop: &StopSignal) -> bool {
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    match process_package_inner(shared, path, &name, config, stop) {
        Ok(completed) => completed,
        Err(err) => {
            shared.push_log(format!("ERROR processing {}: {err}", path.display()));
            true
        }
    }
}

/// `Ok(true)` finished, `Ok(false)` cancelled, `Err` failed.
fn process_package_inner(
    shared: &Shared,
    path: &Path,
    name: &str,
    config: &WatchConfig,
    stop: &StopSignal,
) -> Result<bool, String> {
    // 1. clear the matching global-packages entry (parse/global failures only
    //    skip this step — the count and the copy still advance)
    if let Some((id, version)) = extract_package_info(name) {
        let global = shared.lock().global_packages.clone();
        if let Some(global) = global {
            let entry = Path::new(&global)
                .join(id.to_lowercase())
                .join(version.to_lowercase());
            if entry.is_dir() {
                std::fs::remove_dir_all(&entry).map_err(|err| err.to_string())?;
                shared.push_log(format!("✓ Cleared cache for {id} {version}"));
            } else {
                shared.push_log(format!("ℹ No cache found for {id} {version}"));
            }
        } else {
            shared.push_log("⚠ Could not locate NuGet global packages folder");
        }
    } else {
        shared.push_log(format!("⚠ Could not parse package info from {name}"));
    }

    // 2. sliding activity window
    {
        let mut state = shared.lock();
        let now = Instant::now();
        state.count = match state.last_change {
            Some(previous) if now.duration_since(previous) < config.count_window => state.count + 1,
            _ => 1,
        };
        state.last_change = Some(now);
    }

    // 3. copy into the local cache folder
    let Some(target_dir) = shared.lock().copy_folder.clone() else {
        shared.push_log("⚠ Copy skipped: target folder not available");
        return Ok(true);
    };
    std::fs::create_dir_all(&target_dir).map_err(|err| err.to_string())?;
    let dest = Path::new(&target_dir).join(name);
    let attempts = config.copy_attempts.max(1);
    for attempt in 0..attempts {
        if !stop.sleep(config.copy_delay) {
            return Ok(false);
        }
        match std::fs::copy(path, &dest) {
            Ok(_) => {
                shared.push_log(format!("✓ Copied to {}", dest.display()));
                return Ok(true);
            }
            Err(err) if attempt + 1 >= attempts => return Err(err.to_string()),
            Err(_) => {
                if !stop.sleep(config.copy_retry_delay) {
                    return Ok(false);
                }
            }
        }
    }
    Err("copy attempts exhausted".to_string())
}

fn resolve_global_packages(
    runner: &dyn CommandRunner,
    timeout: Duration,
    stop: &StopSignal,
) -> Option<String> {
    let args = [
        "nuget".to_string(),
        "locals".to_string(),
        "global-packages".to_string(),
        "--list".to_string(),
    ];
    match runner.run("dotnet", &args, timeout, stop) {
        CommandResult::Finished(output) => parse_global_packages(&output.stdout),
        CommandResult::Failed(_) | CommandResult::Cancelled => None,
    }
}

fn register_loop(
    shared: Arc<Shared>,
    runner: Arc<dyn CommandRunner>,
    copy_folder: Option<String>,
    timeout: Duration,
    stop: Arc<StopSignal>,
) {
    if stop.is_stopped() {
        return;
    }
    let Some(folder) = copy_folder else {
        shared.push_log(
            "✗ Computed NuGet local cache folder is not available. Ensure a valid Watch Directory is set.",
        );
        return;
    };
    if let Err(err) = std::fs::create_dir_all(&folder) {
        shared.push_log(format!("✗ Failed to create cache folder: {err}"));
        return;
    }
    if stop.is_stopped() {
        return;
    }
    shared.push_log(format!("✓ Ensured cache folder exists: {folder}"));

    let args = [
        "nuget".to_string(),
        "add".to_string(),
        "source".to_string(),
        folder.clone(),
        "--name".to_string(),
        SOURCE_NAME.to_string(),
    ];
    match runner.run("dotnet", &args, timeout, &stop) {
        CommandResult::Finished(output) => {
            if output.timed_out {
                let seconds = timeout.as_secs();
                shared.push_log(format!(
                    "✗ Timed out after {seconds}s registering NuGet source '{SOURCE_NAME}': {folder}"
                ));
            } else if output.success {
                shared.push_log(format!(
                    "✓ Registered NuGet source '{SOURCE_NAME}': {folder}"
                ));
            } else if output.stdout.to_lowercase().contains("already been added") {
                shared.push_log(format!(
                    "ℹ NuGet source '{SOURCE_NAME}' already registered: {folder}"
                ));
            } else {
                shared.push_log(format!(
                    "✗ Failed to register source: {}",
                    output.stderr.trim()
                ));
            }
        }
        CommandResult::Failed(err) => {
            shared.push_log(format!("✗ Execution error: {err}"));
        }
        CommandResult::Cancelled => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dotnet::CommandOutput;
    use crate::test_support::TempDir;
    use serde_json::{Value, json};
    use std::sync::mpsc;

    const WAIT: Duration = Duration::from_secs(3);

    fn tiny_timings() -> Timings {
        Timings {
            poll_interval: Duration::from_millis(10),
            copy_delay: Duration::from_millis(5),
            copy_retry_delay: Duration::from_millis(5),
            copy_attempts: 3,
            count_window: Duration::from_secs(60),
            command_timeout: Duration::from_secs(120),
        }
    }

    fn inputs(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs
            .iter()
            .map(|(key, value)| ((*key).to_string(), (*value).to_string()))
            .collect()
    }

    fn invoke(
        engine: &mut Engine,
        action: &str,
        value: Value,
        pairs: &[(&str, &str)],
    ) -> Result<Screen, String> {
        engine.invoke(action, &value, &inputs(pairs))
    }

    fn invoke_ok(
        engine: &mut Engine,
        action: &str,
        value: Value,
        pairs: &[(&str, &str)],
    ) -> Screen {
        invoke(engine, action, value, pairs).expect("the action succeeds")
    }

    fn has_log(snapshot: &Snapshot, needle: &str) -> bool {
        snapshot.activity.iter().any(|line| line.contains(needle))
    }

    fn log_count(snapshot: &Snapshot, line: &str) -> usize {
        snapshot
            .activity
            .iter()
            .filter(|candidate| candidate.as_str() == line)
            .count()
    }

    fn wait_for<F>(engine: &Engine, predicate: F) -> Snapshot
    where
        F: Fn(&Snapshot) -> bool,
    {
        let deadline = Instant::now() + WAIT;
        loop {
            let snapshot = engine.snapshot();
            if predicate(&snapshot) {
                return snapshot;
            }
            assert!(
                Instant::now() < deadline,
                "timed out waiting; activity: {:#?}",
                snapshot.activity
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    type Responder = dyn Fn(&str, &[String]) -> CommandResult + Send;

    struct FakeRunner {
        calls: Mutex<Vec<(String, Vec<String>)>>,
        responder: Mutex<Box<Responder>>,
    }

    impl FakeRunner {
        fn new<F>(responder: F) -> Arc<Self>
        where
            F: Fn(&str, &[String]) -> CommandResult + Send + 'static,
        {
            Arc::new(Self {
                calls: Mutex::new(Vec::new()),
                responder: Mutex::new(Box::new(responder)),
            })
        }

        fn calls(&self) -> Vec<(String, Vec<String>)> {
            self.calls
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .clone()
        }
    }

    impl CommandRunner for FakeRunner {
        fn run(
            &self,
            program: &str,
            args: &[String],
            _timeout: Duration,
            _cancel: &StopSignal,
        ) -> CommandResult {
            self.calls
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .push((program.to_string(), args.to_vec()));
            let responder = self
                .responder
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            responder(program, args)
        }
    }

    fn as_runner(fake: &Arc<FakeRunner>) -> Arc<dyn CommandRunner> {
        Arc::clone(fake) as Arc<dyn CommandRunner>
    }

    fn fake_runner(global_packages: Option<PathBuf>) -> Arc<FakeRunner> {
        FakeRunner::new(move |_, args| {
            if args.get(1).map(String::as_str) == Some("locals") {
                match &global_packages {
                    Some(global) => CommandResult::Finished(CommandOutput {
                        stdout: format!("global-packages: \"{}\"\n", global.display()),
                        success: true,
                        ..CommandOutput::default()
                    }),
                    None => CommandResult::Finished(CommandOutput::default()),
                }
            } else {
                CommandResult::Failed("unexpected command".to_string())
            }
        })
    }

    /// Starts a watch and waits until its initial scan has settled, so a
    /// package dropped afterwards is guaranteed to be a new discovery.
    fn start_watching(engine: &mut Engine, watch: &Path) {
        let watch_text = watch.to_string_lossy().to_string();
        invoke_ok(engine, "watch", Value::Null, &[("folder", &watch_text)]);
        wait_for(engine, |snapshot| {
            snapshot.watching && has_log(snapshot, "▶ Watching")
        });
        std::thread::sleep(Duration::from_millis(50));
    }

    #[test]
    fn timings_from_settings_keep_the_old_defaults_and_read_the_delays() {
        let defaults = Timings::from_settings(&Settings::default());
        assert_eq!(defaults.poll_interval, Duration::from_millis(1500));
        assert_eq!(defaults.copy_delay, Duration::from_millis(2000));
        assert_eq!(defaults.copy_retry_delay, Duration::from_millis(500));
        assert_eq!(defaults.copy_attempts, 3);
        assert_eq!(defaults.count_window, Duration::from_secs(60));
        assert_eq!(defaults.command_timeout, Duration::from_secs(120));

        let custom = Timings::from_settings(&Settings {
            file_copy_delay_ms: 25,
            count_reset_interval_seconds: 7,
            ..Settings::default()
        });
        assert_eq!(custom.copy_delay, Duration::from_millis(25));
        assert_eq!(custom.count_window, Duration::from_secs(7));
        assert_eq!(custom.poll_interval, defaults.poll_interval);
    }

    #[test]
    fn engine_loads_settings_and_folder_commits_persist_only_the_watch_folder() {
        let dir = TempDir::new("engine-settings");
        let data = dir.path().join("data");
        std::fs::create_dir_all(&data).unwrap();
        let saved = Settings {
            watch_folder: Some("/old".to_string()),
            filter: "*.pkg".to_string(),
            file_copy_delay_ms: 25,
            count_reset_interval_seconds: 7,
        };
        settings::save(&data, &saved).unwrap();
        let watch = dir.path().join("builds");
        std::fs::create_dir_all(&watch).unwrap();
        let watch_text = watch.to_string_lossy().to_string();

        let mut engine = Engine::open_with(&data, as_runner(&fake_runner(None)), None).unwrap();
        assert_eq!(engine.timings.copy_delay, Duration::from_millis(25));
        assert_eq!(engine.timings.count_window, Duration::from_secs(7));
        let screen = serde_json::to_value(engine.screen()).unwrap();
        assert_eq!(screen["blocks"][1]["items"][0]["value"], "/old");
        assert_eq!(
            screen["blocks"][3]["blocks"][0]["items"][0]["value"], "Not resolved yet",
            "init shows unresolved cache paths until an action resolves them"
        );

        invoke_ok(&mut engine, "folder", json!(watch_text), &[]);
        let loaded = settings::load(&data);
        assert_eq!(loaded.watch_folder.as_deref(), Some(watch_text.as_str()));
        assert_eq!(loaded.filter, "*.pkg");
        assert_eq!(loaded.file_copy_delay_ms, 25);
        assert_eq!(loaded.count_reset_interval_seconds, 7);
        assert_eq!(
            std::fs::read_dir(&data).unwrap().count(),
            1,
            "only settings.json is written under the data dir"
        );
        assert!(!data.join("settings.json.tmp").exists());
        engine.shutdown();
    }

    #[test]
    fn start_watch_with_an_empty_or_non_directory_folder_logs_and_stays_idle() {
        let dir = TempDir::new("invalid-folder");
        let data = dir.path().join("data");
        let fake = fake_runner(None);
        let mut engine = Engine::open_with(&data, as_runner(&fake), Some(tiny_timings())).unwrap();

        let screen =
            serde_json::to_value(invoke_ok(&mut engine, "watch", Value::Null, &[])).unwrap();
        assert_eq!(screen["blocks"][0]["label"], "Watch is idle");
        assert_eq!(screen["header_actions"][1]["label"], "Start Watch");
        let snapshot = engine.snapshot();
        assert!(!snapshot.watching);
        assert_eq!(
            snapshot.activity,
            vec!["✗ Watch folder path is invalid or not set in settings.".to_string()]
        );

        let file = dir.path().join("not-a-folder");
        std::fs::write(&file, b"x").unwrap();
        let file_text = file.to_string_lossy().to_string();
        let screen =
            serde_json::to_value(invoke_ok(&mut engine, "folder", json!(file_text), &[])).unwrap();
        assert_eq!(screen["blocks"][1]["items"][0]["value"], file_text);

        invoke_ok(&mut engine, "watch", Value::Null, &[]);
        let snapshot = engine.snapshot();
        assert!(!snapshot.watching);
        assert_eq!(
            log_count(
                &snapshot,
                "✗ Watch folder path is invalid or not set in settings."
            ),
            2
        );
        assert!(
            fake.calls().is_empty(),
            "an invalid folder never invokes dotnet"
        );
        engine.shutdown();
    }

    #[test]
    fn watch_clears_the_global_cache_copies_counts_and_logs_new_packages() {
        let dir = TempDir::new("watch-basic");
        let data = dir.path().join("data");
        let watch = dir.path().join("builds");
        std::fs::create_dir_all(&watch).unwrap();
        let global = dir.path().join("global-packages");
        let cache_entry = global.join("mylib").join("1.0.0");
        std::fs::create_dir_all(&cache_entry).unwrap();
        std::fs::write(cache_entry.join("lib.dll"), b"stale").unwrap();
        let fake = fake_runner(Some(global.clone()));
        let mut engine = Engine::open_with(&data, as_runner(&fake), Some(tiny_timings())).unwrap();
        start_watching(&mut engine, &watch);
        std::fs::write(watch.join("MyLib.1.0.0.nupkg"), b"payload").unwrap();
        let dest = watch.join("nugets").join("MyLib.1.0.0.nupkg");
        let copied_line = format!("✓ Copied to {}", dest.display());
        let snapshot = wait_for(&engine, |snapshot| {
            snapshot.activity.iter().any(|line| line == &copied_line)
        });

        assert!(
            !cache_entry.exists(),
            "the matching global cache entry is cleared"
        );
        assert_eq!(std::fs::read(&dest).unwrap(), b"payload");
        assert_eq!(snapshot.count, 1);
        assert!(has_log(&snapshot, "✓ Cleared cache for MyLib 1.0.0"));
        assert_eq!(
            snapshot.global_packages.as_deref(),
            Some(global.to_string_lossy().as_ref())
        );
        let copy_text = watch.join("nugets").to_string_lossy().to_string();
        assert_eq!(snapshot.copy_folder.as_deref(), Some(copy_text.as_str()));
        assert_eq!(snapshot.activity[0], copied_line, "newest first");
        assert_eq!(snapshot.activity[1], "✓ Cleared cache for MyLib 1.0.0");

        let screen = serde_json::to_value(engine.screen()).unwrap();
        assert_eq!(screen["blocks"][0]["label"], "Watching for new builds");
        assert_eq!(
            screen["blocks"][3]["blocks"][0]["items"][0]["value"],
            copy_text
        );
        assert_eq!(
            screen["blocks"][3]["blocks"][0]["items"][1]["value"],
            global.to_string_lossy().as_ref()
        );
        assert_eq!(screen["blocks"][5]["blocks"][0]["label"], "1 refreshed");
        assert_eq!(screen["blocks"][5]["blocks"][1]["lines"][0], copied_line);
        assert_eq!(screen["header_actions"][1]["label"], "Stop Watch");

        let calls = fake.calls();
        assert!(calls.iter().any(|(program, args)| {
            program == "dotnet"
                && args
                    == &[
                        "nuget".to_string(),
                        "locals".to_string(),
                        "global-packages".to_string(),
                        "--list".to_string(),
                    ]
        }));
        engine.shutdown();
    }

    #[test]
    fn watch_logs_no_cache_found_when_the_entry_is_absent() {
        let dir = TempDir::new("no-cache");
        let data = dir.path().join("data");
        let watch = dir.path().join("builds");
        std::fs::create_dir_all(&watch).unwrap();
        let global = dir.path().join("global-packages");
        std::fs::create_dir_all(&global).unwrap();
        let mut engine = Engine::open_with(
            &data,
            as_runner(&fake_runner(Some(global))),
            Some(tiny_timings()),
        )
        .unwrap();
        start_watching(&mut engine, &watch);
        std::fs::write(watch.join("Other.2.0.0.nupkg"), b"payload").unwrap();
        let dest = watch.join("nugets").join("Other.2.0.0.nupkg");
        let snapshot = wait_for(&engine, |snapshot| {
            snapshot
                .activity
                .iter()
                .any(|line| line == &format!("✓ Copied to {}", dest.display()))
        });
        assert!(has_log(&snapshot, "ℹ No cache found for Other 2.0.0"));
        assert_eq!(snapshot.count, 1);
        engine.shutdown();
    }

    #[test]
    fn watch_logs_a_missing_global_packages_folder_and_still_copies() {
        let dir = TempDir::new("missing-global");
        let data = dir.path().join("data");
        let watch = dir.path().join("builds");
        std::fs::create_dir_all(&watch).unwrap();
        let mut engine =
            Engine::open_with(&data, as_runner(&fake_runner(None)), Some(tiny_timings())).unwrap();
        start_watching(&mut engine, &watch);
        std::fs::write(watch.join("Pkg.1.0.0.nupkg"), b"payload").unwrap();
        let dest = watch.join("nugets").join("Pkg.1.0.0.nupkg");
        let snapshot = wait_for(&engine, |snapshot| {
            snapshot
                .activity
                .iter()
                .any(|line| line == &format!("✓ Copied to {}", dest.display()))
        });
        assert!(has_log(
            &snapshot,
            "⚠ Could not locate NuGet global packages folder"
        ));
        assert_eq!(snapshot.global_packages, None);
        assert_eq!(snapshot.count, 1);
        let screen = serde_json::to_value(engine.screen()).unwrap();
        assert_eq!(
            screen["blocks"][3]["blocks"][0]["items"][1]["value"],
            "Not resolved yet"
        );
        engine.shutdown();
    }

    #[test]
    fn watch_logs_unparseable_names_and_still_counts_and_copies() {
        let dir = TempDir::new("unparseable");
        let data = dir.path().join("data");
        let watch = dir.path().join("builds");
        std::fs::create_dir_all(&watch).unwrap();
        let mut engine =
            Engine::open_with(&data, as_runner(&fake_runner(None)), Some(tiny_timings())).unwrap();
        start_watching(&mut engine, &watch);
        std::fs::write(watch.join("NoVersion.nupkg"), b"payload").unwrap();
        let dest = watch.join("nugets").join("NoVersion.nupkg");
        let snapshot = wait_for(&engine, |snapshot| {
            snapshot
                .activity
                .iter()
                .any(|line| line == &format!("✓ Copied to {}", dest.display()))
        });
        assert!(has_log(
            &snapshot,
            "⚠ Could not parse package info from NoVersion.nupkg"
        ));
        assert_eq!(snapshot.count, 1);
        assert!(dest.exists());
        engine.shutdown();
    }

    #[test]
    fn a_failing_copy_is_retried_three_times_then_reported() {
        let dir = TempDir::new("copy-fail");
        let data = dir.path().join("data");
        let watch = dir.path().join("builds");
        std::fs::create_dir_all(&watch).unwrap();
        let collision = watch.join("nugets").join("MyLib.1.0.0.nupkg");
        std::fs::create_dir_all(&collision).unwrap();
        let mut timings = tiny_timings();
        timings.copy_delay = Duration::from_millis(2);
        timings.copy_retry_delay = Duration::from_millis(2);
        let mut engine =
            Engine::open_with(&data, as_runner(&fake_runner(None)), Some(timings)).unwrap();
        start_watching(&mut engine, &watch);
        let source = watch.join("MyLib.1.0.0.nupkg");
        std::fs::write(&source, b"payload").unwrap();
        let prefix = format!("ERROR processing {}: ", source.display());
        let snapshot = wait_for(&engine, |snapshot| {
            snapshot
                .activity
                .iter()
                .any(|line| line.starts_with(&prefix))
        });
        assert_eq!(snapshot.count, 1, "the counter still advances");
        assert!(
            !snapshot
                .activity
                .iter()
                .any(|line| line.starts_with("✓ Copied"))
        );
        assert!(collision.is_dir(), "the blocking destination is untouched");
        engine.shutdown();
    }

    #[test]
    fn copy_is_skipped_when_the_target_folder_is_not_available() {
        let dir = TempDir::new("copy-skipped");
        let data = dir.path().join("data");
        let watch = dir.path().join("builds");
        std::fs::create_dir_all(&watch).unwrap();
        let mut engine =
            Engine::open_with(&data, as_runner(&fake_runner(None)), Some(tiny_timings())).unwrap();
        start_watching(&mut engine, &watch);
        engine.shared.lock().copy_folder = None;
        std::fs::write(watch.join("Pkg.1.0.0.nupkg"), b"payload").unwrap();
        let snapshot = wait_for(&engine, |snapshot| {
            has_log(snapshot, "⚠ Copy skipped: target folder not available")
        });
        assert_eq!(snapshot.count, 1);
        engine.shutdown();
    }

    #[test]
    fn the_count_increments_within_the_window() {
        let dir = TempDir::new("count-increment");
        let data = dir.path().join("data");
        let watch = dir.path().join("builds");
        std::fs::create_dir_all(&watch).unwrap();
        let mut engine =
            Engine::open_with(&data, as_runner(&fake_runner(None)), Some(tiny_timings())).unwrap();
        start_watching(&mut engine, &watch);
        std::fs::write(watch.join("A.1.0.0.nupkg"), b"a").unwrap();
        wait_for(&engine, |snapshot| snapshot.count == 1);
        std::fs::write(watch.join("B.1.0.0.nupkg"), b"b").unwrap();
        let dest = watch.join("nugets").join("B.1.0.0.nupkg");
        let snapshot = wait_for(&engine, |snapshot| {
            snapshot.count == 2
                && snapshot
                    .activity
                    .iter()
                    .any(|line| line == &format!("✓ Copied to {}", dest.display()))
        });
        assert_eq!(snapshot.count, 2);
        let screen = serde_json::to_value(engine.screen()).unwrap();
        assert_eq!(screen["blocks"][5]["blocks"][0]["label"], "2 refreshed");
        engine.shutdown();
    }

    #[test]
    fn the_count_resets_outside_the_window() {
        let dir = TempDir::new("count-reset");
        let data = dir.path().join("data");
        let watch = dir.path().join("builds");
        std::fs::create_dir_all(&watch).unwrap();
        let mut timings = tiny_timings();
        timings.count_window = Duration::from_millis(120);
        let mut engine =
            Engine::open_with(&data, as_runner(&fake_runner(None)), Some(timings)).unwrap();
        start_watching(&mut engine, &watch);
        std::fs::write(watch.join("A.1.0.0.nupkg"), b"a").unwrap();
        let first_dest = watch.join("nugets").join("A.1.0.0.nupkg");
        wait_for(&engine, |snapshot| {
            snapshot
                .activity
                .iter()
                .any(|line| line == &format!("✓ Copied to {}", first_dest.display()))
        });
        std::thread::sleep(Duration::from_millis(250));
        std::fs::write(watch.join("B.1.0.0.nupkg"), b"b").unwrap();
        let second_dest = watch.join("nugets").join("B.1.0.0.nupkg");
        let snapshot = wait_for(&engine, |snapshot| {
            snapshot
                .activity
                .iter()
                .any(|line| line == &format!("✓ Copied to {}", second_dest.display()))
        });
        assert_eq!(snapshot.count, 1, "a change after the window restarts at 1");
        engine.shutdown();
    }

    #[test]
    fn stop_logs_once_and_stays_idle() {
        let dir = TempDir::new("stop-once");
        let data = dir.path().join("data");
        let watch = dir.path().join("builds");
        std::fs::create_dir_all(&watch).unwrap();
        let mut engine =
            Engine::open_with(&data, as_runner(&fake_runner(None)), Some(tiny_timings())).unwrap();
        start_watching(&mut engine, &watch);
        engine.stop_watch();
        let snapshot = engine.snapshot();
        assert!(!snapshot.watching);
        assert_eq!(log_count(&snapshot, "⏹ Stopped watching."), 1);
        engine.stop_watch();
        assert_eq!(log_count(&engine.snapshot(), "⏹ Stopped watching."), 1);
        let screen = serde_json::to_value(engine.screen()).unwrap();
        assert_eq!(screen["blocks"][0]["label"], "Watch is idle");
        assert_eq!(screen["header_actions"][1]["label"], "Start Watch");
        engine.shutdown();
        assert_eq!(log_count(&engine.snapshot(), "⏹ Stopped watching."), 1);
    }

    #[test]
    fn shutdown_interrupts_a_long_poll_sleep() {
        let dir = TempDir::new("shutdown-poll");
        let data = dir.path().join("data");
        let watch = dir.path().join("builds");
        std::fs::create_dir_all(&watch).unwrap();
        let mut timings = tiny_timings();
        timings.poll_interval = Duration::from_secs(30);
        let mut engine =
            Engine::open_with(&data, as_runner(&fake_runner(None)), Some(timings)).unwrap();
        let watch_text = watch.to_string_lossy().to_string();
        invoke_ok(
            &mut engine,
            "watch",
            Value::Null,
            &[("folder", &watch_text)],
        );
        wait_for(&engine, |snapshot| {
            snapshot.watching && has_log(snapshot, "▶ Watching")
        });
        let started = Instant::now();
        engine.shutdown();
        let elapsed = started.elapsed();
        assert!(
            elapsed < Duration::from_millis(500),
            "shutdown took {elapsed:?}"
        );
        let snapshot = engine.snapshot();
        assert!(!snapshot.watching);
        assert_eq!(log_count(&snapshot, "⏹ Stopped watching."), 1);
        let started = Instant::now();
        engine.shutdown();
        assert!(started.elapsed() < Duration::from_millis(200));
    }

    #[test]
    fn shutdown_interrupts_a_copy_delay_and_leaves_no_copy() {
        let dir = TempDir::new("shutdown-copy");
        let data = dir.path().join("data");
        let watch = dir.path().join("builds");
        std::fs::create_dir_all(&watch).unwrap();
        let mut timings = tiny_timings();
        timings.copy_delay = Duration::from_secs(30);
        timings.copy_retry_delay = Duration::from_secs(30);
        let mut engine =
            Engine::open_with(&data, as_runner(&fake_runner(None)), Some(timings)).unwrap();
        start_watching(&mut engine, &watch);
        std::fs::write(watch.join("MyLib.1.0.0.nupkg"), b"payload").unwrap();
        wait_for(&engine, |snapshot| snapshot.count == 1);
        let started = Instant::now();
        engine.shutdown();
        let elapsed = started.elapsed();
        assert!(
            elapsed < Duration::from_millis(500),
            "shutdown waited for the copy delay: {elapsed:?}"
        );
        let snapshot = engine.snapshot();
        assert!(!snapshot.watching);
        assert!(
            !snapshot
                .activity
                .iter()
                .any(|line| line.starts_with("✓ Copied"))
        );
        assert!(!watch.join("nugets").join("MyLib.1.0.0.nupkg").exists());
        std::thread::sleep(Duration::from_millis(30));
        assert!(
            !engine
                .snapshot()
                .activity
                .iter()
                .any(|line| line.starts_with("✓ Copied"))
        );
    }

    #[test]
    fn watch_start_returns_before_global_package_resolution_finishes() {
        let dir = TempDir::new("watch-async");
        let data = dir.path().join("data");
        let watch = dir.path().join("builds");
        std::fs::create_dir_all(&watch).unwrap();
        let (release_tx, release_rx) = mpsc::channel::<()>();
        let runner = FakeRunner::new(move |_, _| {
            let _ = release_rx.recv_timeout(Duration::from_secs(2));
            CommandResult::Finished(CommandOutput::default())
        });
        let mut engine =
            Engine::open_with(&data, as_runner(&runner), Some(tiny_timings())).unwrap();
        let watch_text = watch.to_string_lossy().to_string();
        let started = Instant::now();
        let screen = invoke_ok(
            &mut engine,
            "watch",
            Value::Null,
            &[("folder", &watch_text)],
        );
        let elapsed = started.elapsed();
        assert!(
            elapsed < Duration::from_millis(500),
            "watch start waited for dotnet: {elapsed:?}"
        );
        let screen = serde_json::to_value(screen).unwrap();
        assert_eq!(screen["blocks"][0]["label"], "Watching for new builds");
        assert_eq!(screen["header_actions"][1]["label"], "Stop Watch");
        assert!(!has_log(&engine.snapshot(), "▶ Watching"));
        release_tx.send(()).unwrap();
        wait_for(&engine, |snapshot| has_log(snapshot, "▶ Watching"));
        engine.stop_watch();
        engine.shutdown();
    }

    #[test]
    fn folder_commit_without_a_watch_updates_the_copy_folder_and_persists() {
        let dir = TempDir::new("folder-idle");
        let data = dir.path().join("data");
        let watch = dir.path().join("builds");
        std::fs::create_dir_all(&watch).unwrap();
        let mut engine =
            Engine::open_with(&data, as_runner(&fake_runner(None)), Some(tiny_timings())).unwrap();
        let watch_text = watch.to_string_lossy().to_string();
        let screen = serde_json::to_value(invoke_ok(
            &mut engine,
            "folder",
            json!(format!("  {watch_text}  ")),
            &[],
        ))
        .unwrap();
        assert_eq!(screen["blocks"][1]["items"][0]["value"], watch_text);
        let copy_text = watch.join("nugets").to_string_lossy().to_string();
        assert_eq!(
            screen["blocks"][3]["blocks"][0]["items"][0]["value"],
            copy_text
        );
        assert_eq!(screen["blocks"][0]["label"], "Watch is idle");
        assert!(!engine.snapshot().watching);
        assert_eq!(engine.snapshot().count, 0);
        assert_eq!(
            settings::load(&data).watch_folder.as_deref(),
            Some(watch_text.as_str())
        );
        assert!(!data.join("settings.json.tmp").exists());
        engine.shutdown();
    }

    #[test]
    fn folder_commit_persists_and_restarts_a_running_watch() {
        let dir = TempDir::new("folder-restart");
        let data = dir.path().join("data");
        let first = dir.path().join("first");
        let second = dir.path().join("second");
        std::fs::create_dir_all(&first).unwrap();
        std::fs::create_dir_all(&second).unwrap();
        let second_text = second.to_string_lossy().to_string();
        let mut engine =
            Engine::open_with(&data, as_runner(&fake_runner(None)), Some(tiny_timings())).unwrap();
        start_watching(&mut engine, &first);

        let screen = serde_json::to_value(invoke_ok(
            &mut engine,
            "folder",
            json!(format!("  {second_text}  ")),
            &[],
        ))
        .unwrap();
        assert_eq!(screen["blocks"][1]["items"][0]["value"], second_text);
        let watching_second = format!("▶ Watching '{second_text}' for new packages...");
        let snapshot = wait_for(&engine, |snapshot| {
            snapshot.watching
                && snapshot
                    .activity
                    .iter()
                    .any(|line| line == &watching_second)
        });
        let second_copy = second.join("nugets");
        assert_eq!(
            snapshot.copy_folder.as_deref(),
            Some(second_copy.to_string_lossy().as_ref())
        );
        assert!(has_log(&snapshot, "⏹ Stopped watching."));
        assert_eq!(
            settings::load(&data).watch_folder.as_deref(),
            Some(second_text.as_str())
        );
        std::thread::sleep(Duration::from_millis(50));

        std::fs::write(second.join("Pkg.1.0.0.nupkg"), b"payload").unwrap();
        let dest = second_copy.join("Pkg.1.0.0.nupkg");
        wait_for(&engine, |snapshot| {
            snapshot
                .activity
                .iter()
                .any(|line| line == &format!("✓ Copied to {}", dest.display()))
        });
        assert!(!first.join("nugets").join("Pkg.1.0.0.nupkg").exists());

        let screen =
            serde_json::to_value(invoke_ok(&mut engine, "folder", json!("   "), &[])).unwrap();
        assert_eq!(screen["blocks"][1]["items"][0]["value"], "");
        let snapshot = engine.snapshot();
        assert!(!snapshot.watching);
        assert_eq!(snapshot.copy_folder, None);
        assert!(has_log(
            &snapshot,
            "✗ Watch folder path is invalid or not set in settings."
        ));
        assert_eq!(settings::load(&data).watch_folder, None);
        engine.shutdown();
    }

    #[test]
    fn watch_toggle_uses_the_inputs_map_and_preserves_old_toggle_semantics() {
        let dir = TempDir::new("watch-toggle");
        let data = dir.path().join("data");
        let first = dir.path().join("first");
        let second = dir.path().join("second");
        std::fs::create_dir_all(&first).unwrap();
        std::fs::create_dir_all(&second).unwrap();
        let first_text = first.to_string_lossy().to_string();
        let second_text = second.to_string_lossy().to_string();
        let mut engine =
            Engine::open_with(&data, as_runner(&fake_runner(None)), Some(tiny_timings())).unwrap();

        let screen = serde_json::to_value(invoke_ok(
            &mut engine,
            "watch",
            Value::Null,
            &[("folder", &first_text)],
        ))
        .unwrap();
        assert_eq!(screen["blocks"][0]["label"], "Watching for new builds");
        assert_eq!(screen["header_actions"][1]["label"], "Stop Watch");
        assert_eq!(screen["blocks"][1]["items"][0]["value"], first_text);
        wait_for(&engine, |snapshot| {
            snapshot.watching && has_log(snapshot, "▶ Watching")
        });
        std::thread::sleep(Duration::from_millis(50));

        let screen = serde_json::to_value(invoke_ok(
            &mut engine,
            "watch",
            Value::Null,
            &[("folder", &second_text)],
        ))
        .unwrap();
        assert_eq!(screen["blocks"][0]["label"], "Watch is idle");
        assert_eq!(screen["header_actions"][1]["label"], "Start Watch");
        assert_eq!(screen["blocks"][1]["items"][0]["value"], second_text);
        let snapshot = engine.snapshot();
        assert!(!snapshot.watching);
        let second_copy = second.join("nugets");
        assert_eq!(
            snapshot.copy_folder.as_deref(),
            Some(second_copy.to_string_lossy().as_ref())
        );
        assert_eq!(
            settings::load(&data).watch_folder.as_deref(),
            Some(second_text.as_str())
        );

        let screen =
            serde_json::to_value(invoke_ok(&mut engine, "watch", Value::Null, &[])).unwrap();
        assert_eq!(screen["blocks"][0]["label"], "Watching for new builds");
        assert_eq!(screen["blocks"][1]["items"][0]["value"], second_text);
        std::thread::sleep(Duration::from_millis(50));
        std::fs::write(second.join("Pkg.1.0.0.nupkg"), b"payload").unwrap();
        let dest = second_copy.join("Pkg.1.0.0.nupkg");
        wait_for(&engine, |snapshot| {
            snapshot
                .activity
                .iter()
                .any(|line| line == &format!("✓ Copied to {}", dest.display()))
        });
        engine.shutdown();
    }

    #[test]
    fn watch_uses_the_loaded_filter() {
        let dir = TempDir::new("watch-filter");
        let data = dir.path().join("data");
        std::fs::create_dir_all(&data).unwrap();
        settings::save(
            &data,
            &Settings {
                filter: "*.zip".to_string(),
                ..Settings::default()
            },
        )
        .unwrap();
        let watch = dir.path().join("builds");
        std::fs::create_dir_all(&watch).unwrap();
        let mut engine =
            Engine::open_with(&data, as_runner(&fake_runner(None)), Some(tiny_timings())).unwrap();
        start_watching(&mut engine, &watch);
        std::fs::write(watch.join("Included.1.0.0.zip"), b"yes").unwrap();
        std::fs::write(watch.join("Skipped.1.0.0.nupkg"), b"no").unwrap();
        let dest = watch.join("nugets").join("Included.1.0.0.zip");
        wait_for(&engine, |snapshot| {
            snapshot
                .activity
                .iter()
                .any(|line| line == &format!("✓ Copied to {}", dest.display()))
        });
        std::thread::sleep(Duration::from_millis(60));
        assert!(!watch.join("nugets").join("Skipped.1.0.0.nupkg").exists());
        assert!(
            !engine
                .snapshot()
                .activity
                .iter()
                .any(|line| line.contains("Skipped.1.0.0"))
        );
        engine.shutdown();
    }

    #[test]
    fn the_activity_log_is_capped_at_two_hundred_newest_first() {
        let dir = TempDir::new("log-cap");
        let data = dir.path().join("data");
        let mut engine =
            Engine::open_with(&data, as_runner(&fake_runner(None)), Some(tiny_timings())).unwrap();
        for index in 0..205 {
            engine.push_log(format!("line {index}"));
        }
        let snapshot = engine.snapshot();
        assert_eq!(snapshot.activity.len(), 200);
        assert_eq!(
            snapshot.activity.first().map(String::as_str),
            Some("line 204")
        );
        assert_eq!(snapshot.activity.last().map(String::as_str), Some("line 5"));
        engine.shutdown();
    }

    #[test]
    fn invalid_invokes_are_rejected_without_mutating_state() {
        let dir = TempDir::new("invalid-invoke");
        let data = dir.path().join("data");
        let watch = dir.path().join("builds");
        std::fs::create_dir_all(&watch).unwrap();
        let mut engine =
            Engine::open_with(&data, as_runner(&fake_runner(None)), Some(tiny_timings())).unwrap();
        let watch_text = watch.to_string_lossy().to_string();
        invoke_ok(&mut engine, "folder", json!(watch_text), &[]);
        let before = engine.screen();
        let snapshot_before = engine.snapshot();

        let err = invoke(
            &mut engine,
            "nope",
            Value::Null,
            &[("folder", "/elsewhere")],
        )
        .unwrap_err();
        assert_eq!(err, "unknown action: nope");
        let err = invoke(&mut engine, "folder", json!(42), &[]).unwrap_err();
        assert!(err.contains("folder"));

        assert_eq!(engine.screen(), before);
        assert_eq!(engine.snapshot(), snapshot_before);
        assert_eq!(
            settings::load(&data).watch_folder.as_deref(),
            Some(watch_text.as_str())
        );
        engine.shutdown();
    }

    #[test]
    fn register_applies_the_folder_and_runs_add_source_asynchronously() {
        let dir = TempDir::new("register-apply");
        let data = dir.path().join("data");
        let watch = dir.path().join("builds");
        std::fs::create_dir_all(&watch).unwrap();
        let watch_text = watch.to_string_lossy().to_string();
        let copy = watch.join("nugets");
        let copy_text = copy.to_string_lossy().to_string();
        let (release_tx, release_rx) = mpsc::channel::<()>();
        let runner = FakeRunner::new(move |program: &str, args: &[String]| {
            let is_add_source = program == "dotnet"
                && args.first().map(String::as_str) == Some("nuget")
                && args.get(1).map(String::as_str) == Some("add");
            if is_add_source {
                let _ = release_rx.recv_timeout(Duration::from_secs(2));
            }
            CommandResult::Finished(CommandOutput {
                success: is_add_source,
                ..CommandOutput::default()
            })
        });
        let mut engine =
            Engine::open_with(&data, as_runner(&runner), Some(tiny_timings())).unwrap();

        let started = Instant::now();
        let screen = invoke_ok(
            &mut engine,
            "register",
            Value::Null,
            &[("folder", &watch_text)],
        );
        let elapsed = started.elapsed();
        assert!(
            elapsed < Duration::from_millis(500),
            "register waited for dotnet: {elapsed:?}"
        );
        let screen = serde_json::to_value(screen).unwrap();
        assert_eq!(screen["blocks"][1]["items"][0]["value"], watch_text);
        assert_eq!(
            screen["blocks"][3]["blocks"][0]["items"][0]["value"],
            copy_text
        );
        assert_eq!(
            settings::load(&data).watch_folder.as_deref(),
            Some(watch_text.as_str())
        );

        let ensured = format!("✓ Ensured cache folder exists: {copy_text}");
        wait_for(&engine, |snapshot| {
            snapshot.activity.iter().any(|line| line == &ensured)
        });
        assert!(
            copy.is_dir(),
            "the register worker creates the cache folder"
        );
        release_tx.send(()).unwrap();
        let registered = format!("✓ Registered NuGet source 'nugets-local': {copy_text}");
        let snapshot = wait_for(&engine, |snapshot| {
            snapshot.activity.iter().any(|line| line == &registered)
        });
        assert_eq!(snapshot.copy_folder.as_deref(), Some(copy_text.as_str()));

        let calls = runner.calls();
        let add_call = calls
            .iter()
            .find(|(program, args)| {
                program == "dotnet"
                    && args.first().map(String::as_str) == Some("nuget")
                    && args.get(1).map(String::as_str) == Some("add")
            })
            .expect("dotnet nuget add source ran");
        assert_eq!(
            add_call.1,
            vec![
                "nuget".to_string(),
                "add".to_string(),
                "source".to_string(),
                copy_text.clone(),
                "--name".to_string(),
                "nugets-local".to_string(),
            ]
        );
        engine.shutdown();
    }

    fn run_register_case(result: CommandResult) -> Vec<String> {
        let dir = TempDir::new("register-case");
        let data = dir.path().join("data");
        let watch = dir.path().join("builds");
        std::fs::create_dir_all(&watch).unwrap();
        let runner = FakeRunner::new(move |_, _| result.clone());
        let mut engine =
            Engine::open_with(&data, as_runner(&runner), Some(tiny_timings())).unwrap();
        let watch_text = watch.to_string_lossy().to_string();
        invoke_ok(
            &mut engine,
            "register",
            Value::Null,
            &[("folder", &watch_text)],
        );
        let snapshot = wait_for(&engine, |snapshot| {
            snapshot.activity.iter().any(|line| {
                line.starts_with("✓ Registered NuGet source")
                    || line.starts_with("ℹ NuGet source")
                    || line.starts_with("✗ Timed out")
                    || line.starts_with("✗ Failed to register source")
                    || line.starts_with("✗ Execution error")
            })
        });
        let activity = snapshot.activity;
        engine.shutdown();
        activity
    }

    #[test]
    fn register_success_and_already_added_log_the_old_messages() {
        let success = run_register_case(CommandResult::Finished(CommandOutput {
            success: true,
            ..CommandOutput::default()
        }));
        assert!(
            success
                .iter()
                .any(|line| line.starts_with("✓ Ensured cache folder exists: ")),
            "{success:?}"
        );
        assert!(
            success
                .iter()
                .any(|line| line.starts_with("✓ Registered NuGet source 'nugets-local': ")),
            "{success:?}"
        );

        let already = run_register_case(CommandResult::Finished(CommandOutput {
            stdout: "The source 'nugets-local' has ALREADY BEEN ADDED.".to_string(),
            ..CommandOutput::default()
        }));
        assert!(
            already
                .iter()
                .any(|line| line.starts_with("ℹ NuGet source 'nugets-local' already registered: ")),
            "{already:?}"
        );
    }

    #[test]
    fn register_failure_timeout_and_exec_error_log_the_old_messages() {
        let failure = run_register_case(CommandResult::Finished(CommandOutput {
            stderr: "  boom error  \n".to_string(),
            ..CommandOutput::default()
        }));
        assert!(
            failure
                .iter()
                .any(|line| line == "✗ Failed to register source: boom error"),
            "{failure:?}"
        );

        let timeout = run_register_case(CommandResult::Finished(CommandOutput {
            timed_out: true,
            stderr: "slow".to_string(),
            ..CommandOutput::default()
        }));
        assert!(
            timeout.iter().any(|line| {
                line.starts_with("✗ Timed out after 120s registering NuGet source 'nugets-local': ")
            }),
            "{timeout:?}"
        );

        let exec = run_register_case(CommandResult::Failed("spawn failed".to_string()));
        assert!(
            exec.iter()
                .any(|line| line == "✗ Execution error: spawn failed"),
            "{exec:?}"
        );
    }

    #[test]
    fn register_without_a_folder_logs_the_missing_cache_folder_hint() {
        let dir = TempDir::new("register-missing");
        let data = dir.path().join("data");
        let fake = fake_runner(None);
        let mut engine = Engine::open_with(&data, as_runner(&fake), Some(tiny_timings())).unwrap();
        invoke_ok(&mut engine, "register", Value::Null, &[]);
        let snapshot = wait_for(&engine, |snapshot| {
            has_log(
                snapshot,
                "✗ Computed NuGet local cache folder is not available. Ensure a valid Watch Directory is set.",
            )
        });
        assert!(snapshot.activity.iter().any(|line| {
            line == "✗ Computed NuGet local cache folder is not available. Ensure a valid Watch Directory is set."
        }));
        assert!(
            fake.calls().is_empty(),
            "no dotnet call without a cache folder"
        );
        engine.shutdown();
    }

    #[test]
    fn register_reports_a_cache_folder_creation_failure() {
        let dir = TempDir::new("register-create-fail");
        let data = dir.path().join("data");
        let watch_file = dir.path().join("watch-file");
        std::fs::write(&watch_file, b"x").unwrap();
        let fake = fake_runner(None);
        let mut engine = Engine::open_with(&data, as_runner(&fake), Some(tiny_timings())).unwrap();
        let text = watch_file.to_string_lossy().to_string();
        invoke_ok(&mut engine, "register", Value::Null, &[("folder", &text)]);
        let snapshot = wait_for(&engine, |snapshot| {
            has_log(snapshot, "✗ Failed to create cache folder:")
        });
        assert!(
            snapshot
                .activity
                .iter()
                .any(|line| line.starts_with("✗ Failed to create cache folder: "))
        );
        assert!(fake.calls().is_empty());
        engine.shutdown();
    }

    struct CancellableRunner {
        entered: Mutex<Option<mpsc::Sender<()>>>,
    }

    impl CommandRunner for CancellableRunner {
        fn run(
            &self,
            _program: &str,
            _args: &[String],
            _timeout: Duration,
            cancel: &StopSignal,
        ) -> CommandResult {
            if let Some(sender) = self
                .entered
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .take()
            {
                let _ = sender.send(());
            }
            while !cancel.is_stopped() {
                if !cancel.sleep(Duration::from_millis(5)) {
                    break;
                }
            }
            CommandResult::Cancelled
        }
    }

    #[test]
    fn shutdown_cancels_an_in_flight_register_worker_promptly() {
        let dir = TempDir::new("register-cancel");
        let data = dir.path().join("data");
        let watch = dir.path().join("builds");
        std::fs::create_dir_all(&watch).unwrap();
        let (entered_tx, entered_rx) = mpsc::channel::<()>();
        let runner = Arc::new(CancellableRunner {
            entered: Mutex::new(Some(entered_tx)),
        });
        let dyn_runner: Arc<dyn CommandRunner> = runner;
        let mut engine = Engine::open_with(&data, dyn_runner, Some(tiny_timings())).unwrap();
        let watch_text = watch.to_string_lossy().to_string();
        invoke_ok(
            &mut engine,
            "register",
            Value::Null,
            &[("folder", &watch_text)],
        );
        entered_rx
            .recv_timeout(WAIT)
            .expect("the register worker reached dotnet");
        let started = Instant::now();
        engine.shutdown();
        let elapsed = started.elapsed();
        assert!(
            elapsed < Duration::from_millis(500),
            "shutdown waited for the register worker: {elapsed:?}"
        );
        let snapshot = engine.snapshot();
        assert!(has_log(&snapshot, "✓ Ensured cache folder exists:"));
        assert!(!snapshot.activity.iter().any(|line| {
            line.starts_with("✓ Registered")
                || line.starts_with("✗")
                || line.starts_with("ℹ NuGet source")
        }));
    }
}
