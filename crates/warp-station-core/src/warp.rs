//! The warp-agent door client. Warp Station's AI surface (wands, summary,
//! tagging, model catalog) runs in the headless `warp-agent-cli` host over its
//! token-authenticated loopback door. Background actions ensure the companion
//! on demand; passive reads never start a host, and no background path launches
//! the Warp Agent GUI.

use anyhow::{Context as _, Result, anyhow};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;
use warpui_kit_platform::agent::{self, AgentError, START_DEADLINE};
use warpui_kit_platform::door::{self, ANSWER_TIMEOUT, MAX_LINE, cmd};
use warpui_kit_platform::registry;

use crate::opencode::{CatalogHarness, CatalogModel, ModelCatalog, default_harnesses};
use crate::process::{DetachedSpawn, hide_console};
use crate::settings::AppSettings;

/// Names warp-agent's built-in General workspace on the wire.
pub const GENERAL: &str = "general";

/// The harness/model/variant every Warp Station AI run asks warp-agent for. One
/// selection drives the wands, commit messages and the daily summary.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ModelChoice {
    pub harness: Option<String>,
    pub model: Option<String>,
    pub variant: Option<String>,
}

/// One enabled harness as the door's `harness metadata` call reports it. The
/// station AI card uses this list instead of the two fixed defaults.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DoorHarness {
    pub id: String,
    pub label: String,
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub available: bool,
    #[serde(default)]
    pub state: String,
    #[serde(default)]
    pub connection: String,
    #[serde(default)]
    pub capabilities: Value,
}

impl ModelChoice {
    /// The persisted selection. An empty model leaves warp-agent's default
    /// in place; a variant without a model has nothing to attach to, so it is
    /// dropped.
    pub fn from_settings(settings: &AppSettings) -> Self {
        let model = settings.opencode.model.trim().to_string();
        let model = (!model.is_empty()).then_some(model);
        let variant = model.as_ref().and_then(|_| {
            settings
                .warp_agent
                .variant
                .as_deref()
                .map(str::trim)
                .filter(|variant| !variant.is_empty())
                .map(str::to_string)
        });
        Self {
            harness: Some(settings.warp_agent.selected_harness().to_string()),
            model,
            variant,
        }
    }

    /// The door fields shared by new-chat and run-prompt.
    fn apply(&self, params: &mut Value) {
        if let Some(harness) = self.harness.as_deref().filter(|value| !value.is_empty()) {
            params["harness"] = json!(harness);
        }
        if let Some(model) = self.model.as_deref().filter(|value| !value.is_empty()) {
            params["model"] = json!(model);
        }
        if let Some(variant) = self
            .variant
            .as_deref()
            .filter(|value| !value.trim().is_empty())
        {
            params["variant"] = json!(variant);
        }
    }
}

/// One durable protocol-4 run state as the door reports it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RunState {
    Queued,
    Running,
    Waiting,
    Completed,
    Failed,
    Cancelled,
    Interrupted,
}

impl RunState {
    pub fn from_wire(value: &str) -> Option<Self> {
        match value {
            "queued" => Some(Self::Queued),
            "running" => Some(Self::Running),
            "waiting" => Some(Self::Waiting),
            "completed" => Some(Self::Completed),
            "failed" => Some(Self::Failed),
            "cancelled" => Some(Self::Cancelled),
            "interrupted" => Some(Self::Interrupted),
            _ => None,
        }
    }

    pub fn is_terminal(self) -> bool {
        matches!(
            self,
            Self::Completed | Self::Failed | Self::Cancelled | Self::Interrupted
        )
    }
}

/// The typed terminal outcome of one durable prompt run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RunOutcome {
    Completed { run: String, text: String },
    Failed { run: String, reason: String },
    Cancelled { run: String },
    Interrupted { run: String, reason: String },
}

/// One background prompt submission with a stable idempotency key.
#[derive(Clone, Debug)]
pub struct PromptRun {
    pub workspace: String,
    pub prompt: String,
    pub choice: ModelChoice,
    pub background: bool,
    pub idempotency: String,
}

impl PromptRun {
    /// A background run with a fresh process-unique idempotency key. The key
    /// stays with this value across reconnects and resubmissions.
    pub fn new(workspace: &str, prompt: &str, choice: &ModelChoice, background: bool) -> Self {
        static NEXT_KEY: AtomicU64 = AtomicU64::new(0);
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let seq = NEXT_KEY.fetch_add(1, Ordering::SeqCst);
        Self {
            workspace: workspace.to_string(),
            prompt: prompt.to_string(),
            choice: choice.clone(),
            background,
            idempotency: format!("warp-station-{}-{nanos}-{seq}", std::process::id()),
        }
    }

    pub fn with_idempotency(mut self, key: impl Into<String>) -> Self {
        self.idempotency = key.into();
        self
    }
}

/// The `app` a protocol-4 door must identify itself as on `ping`.
const DOOR_APP: &str = "warp-agent";
/// How long a passive connect and handshake may take.
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
/// Delay between retryable connection attempts while a host starts or rotates
/// its token.
const CONNECT_POLL: Duration = Duration::from_millis(50);
/// Every sleep/timeout passed to the network or timer APIs must be positive.
const MIN_WAIT: Duration = Duration::from_millis(1);
/// How long a window action waits for the registered Warp Agent GUI to attach
/// after it is launched.
pub const UI_ATTACH_DEADLINE: Duration = Duration::from_secs(15);
/// Poll cadence while a window action waits for the GUI attachment.
const UI_ATTACH_POLL: Duration = Duration::from_millis(200);
/// How long a cancelled run waits for the door's final answer. The door
/// persists the cancel intent, but a wedged or half-closed connection may never
/// deliver the terminal frame; the client must not wait forever.
const CANCEL_GRACE: Duration = Duration::from_secs(30);
/// How often a live run is requeried when no push arrives.
const RUN_QUERY_INTERVAL: Duration = Duration::from_millis(250);
/// Unsolicited pushes skipped while waiting for the handshake ping answer.
const MAX_HANDSHAKE_SKIPPED: usize = 64;
/// A completed run without any assistant text is terminal in protocol 4. It
/// is surfaced as a named failure; no second run is started.
const NO_TEXT: &str = "the model returned no text";

fn config_dir() -> PathBuf {
    // the door endpoint lives in warp-agent's own folder under the suite root
    warpui_kit_platform::paths::app_dir("agent")
}

/// The door endpoint as published by the running host.
pub fn read_endpoint() -> Option<(u16, String)> {
    door::read_endpoint_in(&config_dir())
}

/// One failed pre-session connection attempt.
#[derive(Debug)]
enum ConnectFailure {
    /// No endpoint was published, the host is not listening, or a socket
    /// failed while a host may still be starting.
    Unavailable(String),
    /// A live listener explicitly refused the token.
    AuthRefused,
    /// A live door speaks an old/unknown protocol, another app owns it, or its
    /// handshake frame was malformed.
    OldDoor { version: Option<u32> },
    /// The handshake deadline expired.
    HandshakeTimeout(String),
}

impl ConnectFailure {
    fn retryable(&self) -> bool {
        matches!(
            self,
            Self::Unavailable(_) | Self::AuthRefused | Self::HandshakeTimeout(_)
        )
    }

    fn message(&self) -> String {
        match self {
            Self::Unavailable(reason) | Self::HandshakeTimeout(reason) => reason.clone(),
            Self::AuthRefused => "the Warp Agent door refused the token".into(),
            Self::OldDoor {
                version: Some(version),
            } => format!(
                "an old Warp Agent door speaks protocol {version}; restart or update Warp Agent"
            ),
            Self::OldDoor { version: None } => {
                "an unknown process owns the Warp Agent door; restart or update Warp Agent".into()
            }
        }
    }

    fn into_anyhow(self) -> anyhow::Error {
        anyhow!("{}", self.message())
    }
}

/// The structured shape of a `run` answer or a `run-state` push.
#[derive(Clone, Debug)]
struct RunSnapshot {
    run: String,
    state: RunState,
    result: Option<String>,
    error: Option<String>,
    last_progress: Option<String>,
}

impl RunSnapshot {
    fn from_frame(frame: &Value) -> Option<Self> {
        let run = frame.get("run").and_then(Value::as_str)?.trim().to_string();
        if run.is_empty() {
            return None;
        }
        let state = RunState::from_wire(frame.get("state").and_then(Value::as_str)?)?;
        let text = |key: &str| frame.get(key).and_then(Value::as_str).map(str::to_string);
        Some(Self {
            run,
            state,
            result: text("result"),
            error: text("error"),
            last_progress: text("last_progress"),
        })
    }

    fn outcome(self) -> Option<RunOutcome> {
        let reason = |error: Option<String>, fallback: &str| {
            error
                .filter(|reason| !reason.trim().is_empty())
                .unwrap_or_else(|| fallback.to_string())
        };
        match self.state {
            RunState::Completed => Some(RunOutcome::Completed {
                run: self.run,
                text: self.result.unwrap_or_default(),
            }),
            RunState::Failed => Some(RunOutcome::Failed {
                run: self.run,
                reason: reason(self.error, "the run failed"),
            }),
            RunState::Cancelled => Some(RunOutcome::Cancelled { run: self.run }),
            RunState::Interrupted => Some(RunOutcome::Interrupted {
                run: self.run,
                reason: reason(self.error, "the run was interrupted"),
            }),
            RunState::Queued | RunState::Running | RunState::Waiting => None,
        }
    }
}

/// Test/production timings for the durable run loop.
#[derive(Clone, Copy)]
struct RunTuning {
    cap: Duration,
    cancel_grace: Duration,
    query_interval: Duration,
    reconnect_timeout: Duration,
}

impl Default for RunTuning {
    fn default() -> Self {
        Self {
            cap: crate::opencode::RUN_CAP,
            cancel_grace: CANCEL_GRACE,
            query_interval: RUN_QUERY_INTERVAL,
            reconnect_timeout: START_DEADLINE,
        }
    }
}

fn note_progress(line: Option<&str>, last: &mut Option<String>, on_log: &mut impl FnMut(String)) {
    let Some(line) = line.map(str::trim).filter(|line| !line.is_empty()) else {
        return;
    };
    if last.as_deref() != Some(line) {
        *last = Some(line.to_string());
        on_log(line.to_string());
    }
}

fn outcome_text(outcome: RunOutcome) -> Result<String> {
    match outcome {
        RunOutcome::Completed { text, .. } => {
            let text = text.trim().to_string();
            if text.is_empty() {
                Err(anyhow!(NO_TEXT))
            } else {
                Ok(text)
            }
        }
        RunOutcome::Failed { reason, .. } | RunOutcome::Interrupted { reason, .. } => {
            Err(anyhow!("{reason}"))
        }
        RunOutcome::Cancelled { .. } => Err(anyhow!("cancelled")),
    }
}

async fn read_line_limited(reader: &mut BufReader<TcpStream>) -> std::io::Result<Option<String>> {
    let mut limited = (&mut *reader).take(MAX_LINE as u64 + 1);
    let mut line = String::new();
    if limited.read_line(&mut line).await? == 0 {
        return Ok(None);
    }
    if line.len() > MAX_LINE {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "warp-agent frame exceeds MAX_LINE",
        ));
    }
    Ok(Some(line))
}

async fn handshake_frame(
    reader: &mut BufReader<TcpStream>,
) -> std::result::Result<Option<Value>, ConnectFailure> {
    match read_line_limited(reader).await {
        Ok(Some(line)) => serde_json::from_str(line.trim())
            .map(Some)
            .map_err(|_| ConnectFailure::OldDoor { version: None }),
        Ok(None) => Ok(None),
        Err(error) if error.kind() == std::io::ErrorKind::InvalidData => {
            Err(ConnectFailure::OldDoor { version: None })
        }
        Err(error) => Err(ConnectFailure::Unavailable(format!(
            "reading the warp-agent handshake failed: {error}"
        ))),
    }
}

/// One authenticated door connection. Line frames: requests out, responses
/// and server pushes in, matched by id. A connection created passively never
/// starts a host on reconnect; one created by [`connect_or_start_within`] may
/// re-ensure the companion after an unexpected host loss.
pub struct Client {
    reader: BufReader<TcpStream>,
    next_id: u64,
    agent_dir: PathBuf,
    registry_file: PathBuf,
    allow_start: bool,
}

async fn open_client_in(
    dir: &Path,
    registry_file: &Path,
    allow_start: bool,
    timeout: Duration,
) -> std::result::Result<Client, ConnectFailure> {
    let timeout = timeout.max(MIN_WAIT);
    let (port, token) = door::read_endpoint_in(dir).ok_or_else(|| {
        ConnectFailure::Unavailable("warp-agent is not running (no door endpoint)".into())
    })?;
    let attempt = async move {
        let stream = TcpStream::connect(("127.0.0.1", port))
            .await
            .map_err(|error| {
                ConnectFailure::Unavailable(format!(
                    "could not connect to warp-agent door: {error}"
                ))
            })?;
        stream.set_nodelay(true).ok();
        let mut client = Client {
            reader: BufReader::new(stream),
            next_id: 1,
            agent_dir: dir.to_path_buf(),
            registry_file: registry_file.to_path_buf(),
            allow_start,
        };
        client
            .write(&json!({ "auth": token }))
            .await
            .map_err(|error| {
                ConnectFailure::Unavailable(format!(
                    "could not send the warp-agent door auth: {error}"
                ))
            })?;
        let welcome = match handshake_frame(&mut client.reader).await? {
            Some(welcome) => welcome,
            None => {
                return Err(ConnectFailure::Unavailable(
                    "warp-agent closed the door during the handshake".into(),
                ));
            }
        };
        if !welcome.is_object() {
            return Err(ConnectFailure::OldDoor { version: None });
        }
        if welcome.get("ok").and_then(Value::as_bool) != Some(true) {
            return Err(ConnectFailure::AuthRefused);
        }
        let id = client.alloc_id();
        let ping = door::request_frame(id, cmd::PING, json!({}));
        client.write(&ping).await.map_err(|error| {
            ConnectFailure::Unavailable(format!("could not send the warp-agent ping: {error}"))
        })?;
        for _ in 0..MAX_HANDSHAKE_SKIPPED {
            let Some(frame) = handshake_frame(&mut client.reader).await? else {
                return Err(ConnectFailure::Unavailable(
                    "warp-agent closed the door during the handshake".into(),
                ));
            };
            if frame.get("id").and_then(Value::as_u64) != Some(id) {
                continue;
            }
            if frame.get("ok").and_then(Value::as_bool) != Some(true) {
                return Err(ConnectFailure::OldDoor { version: None });
            }
            let version = frame
                .get("version")
                .and_then(Value::as_u64)
                .and_then(|version| u32::try_from(version).ok());
            let app = frame.get("app").and_then(Value::as_str);
            return if version == Some(door::PROTOCOL) && app == Some(DOOR_APP) {
                Ok(client)
            } else if version == Some(door::PROTOCOL) {
                Err(ConnectFailure::OldDoor { version: None })
            } else {
                Err(ConnectFailure::OldDoor { version })
            };
        }
        Err(ConnectFailure::OldDoor { version: None })
    };
    match tokio::time::timeout(timeout, attempt).await {
        Ok(result) => result,
        Err(_) => Err(ConnectFailure::HandshakeTimeout(format!(
            "warp-agent door did not answer the handshake within {:.1} s",
            timeout.as_secs_f64()
        ))),
    }
}

/// Retry a passive reconnect until the deadline; this never spawns a host.
async fn connect_passive_within(
    dir: &Path,
    registry_file: &Path,
    timeout: Duration,
) -> Result<Client> {
    let budget = timeout.max(MIN_WAIT);
    let deadline = Instant::now() + budget;
    let mut last_failure: Option<ConnectFailure> = None;
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            if let Some(failure) = last_failure {
                return Err(failure.into_anyhow());
            }
            return Err(anyhow!(
                "no protocol-4 Warp Agent door answered within {:.1} s",
                budget.as_secs_f64()
            ));
        }
        match open_client_in(dir, registry_file, false, remaining.min(HANDSHAKE_TIMEOUT)).await {
            Ok(client) => return Ok(client),
            Err(failure) if failure.retryable() => {
                last_failure = Some(failure);
                let now = Instant::now();
                if now >= deadline {
                    if let Some(failure) = last_failure {
                        return Err(failure.into_anyhow());
                    }
                    return Err(anyhow!(
                        "no protocol-4 Warp Agent door answered within {:.1} s",
                        budget.as_secs_f64()
                    ));
                }
                tokio::time::sleep((deadline - now).min(CONNECT_POLL)).await;
            }
            Err(failure) => return Err(failure.into_anyhow()),
        }
    }
}

impl Client {
    /// Connect passively to the published door. This never starts a host; a
    /// missing, closed, old or unknown door is a named error.
    pub async fn connect() -> Result<Self> {
        Self::connect_in(&config_dir()).await
    }

    /// Test seam for [`Client::connect`]: the endpoint files live in `dir`.
    pub async fn connect_in(dir: &Path) -> Result<Self> {
        open_client_in(dir, &registry::file(), false, HANDSHAKE_TIMEOUT)
            .await
            .map_err(ConnectFailure::into_anyhow)
    }

    /// True when a running protocol-4 warp-agent answered an authenticated
    /// ping.
    pub async fn probe() -> bool {
        match Self::connect().await {
            Ok(mut client) => client.request(cmd::PING, json!({})).await.is_ok(),
            Err(_) => false,
        }
    }

    fn alloc_id(&mut self) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        id
    }

    async fn write(&mut self, frame: &Value) -> Result<()> {
        let raw = self.reader.get_mut();
        raw.write_all(format!("{frame}\n").as_bytes()).await?;
        raw.flush().await?;
        Ok(())
    }

    /// Reads one NDJSON frame; an oversized line drops the connection (the
    /// door promises the same cap on its side).
    async fn read_frame(&mut self) -> Result<Value> {
        let Some(line) = read_line_limited(&mut self.reader).await? else {
            return Err(anyhow!("warp-agent closed the door"));
        };
        serde_json::from_str(line.trim())
            .map_err(|error| anyhow!("malformed frame from warp-agent: {error}"))
    }

    /// Reads the next raw frame (a push event or an answer); the status
    /// watcher rides this until the door drops.
    pub async fn next_frame(&mut self) -> Result<Value> {
        self.read_frame().await
    }

    /// Sends one command and waits for its answer, ignoring pushes.
    pub async fn request(&mut self, cmd: &str, params: Value) -> Result<Value> {
        let id = self.alloc_id();
        // frame building (id/cmd + params merge) is the protocol crate's
        let frame = door::request_frame(id, cmd, params);
        self.write(&frame).await?;
        let deadline = tokio::time::sleep(ANSWER_TIMEOUT);
        tokio::pin!(deadline);
        loop {
            let answer = tokio::select! {
                _ = &mut deadline => return Err(anyhow!("warp-agent did not answer {cmd} in time")),
                frame = self.read_frame() => frame?,
            };
            if answer.get("id").and_then(Value::as_u64) != Some(id) {
                continue;
            }
            if answer.get("ok").and_then(Value::as_bool).unwrap_or(false) {
                return Ok(answer);
            }
            let error = answer
                .get("error")
                .and_then(Value::as_str)
                .unwrap_or("unknown error");
            return Err(anyhow!("{error}"));
        }
    }

    pub async fn open_workspace(&mut self, path: &Path) -> Result<()> {
        self.request(cmd::OPEN_WORKSPACE, json!({"path": path.to_string_lossy()}))
            .await
            .map(|_| ())
    }

    /// Asks for a new chat inside `folder`: the CLI proxies it to an attached
    /// GUI, which opens that folder as a workspace and creates the chat there.
    pub async fn new_chat(&mut self, folder: &str) -> Result<()> {
        self.request(cmd::NEW_CHAT, json!({ "workspace": folder }))
            .await
            .map(|_| ())
    }

    /// The harness's model catalog with the variants each model offers. The
    /// door starts that harness when it has no catalog yet, so this can take
    /// as long as a server boot.
    pub async fn models(&mut self, harness: &str, refresh: bool) -> Result<ModelCatalog> {
        let answer = self
            .request(cmd::MODELS, json!({"harness": harness, "refresh": refresh}))
            .await?;
        Ok(catalog_from_answer(&answer, harness))
    }

    pub async fn status(&mut self) -> Result<Value> {
        self.request(cmd::STATUS, json!({})).await.map(|answer| {
            answer
                .get("workspaces")
                .cloned()
                .unwrap_or(Value::Array(Vec::new()))
        })
    }

    /// Whether a Warp Agent window is currently attached to the door. Protocol
    /// 4 exposes this in every `status` payload; a door without the field is
    /// treated as unattached.
    pub async fn gui_attached(&mut self) -> Result<bool> {
        self.gui_attached_within(ANSWER_TIMEOUT).await
    }

    /// [`Self::gui_attached`] bounded by the caller's remaining budget. UI
    /// actions use this so a silent door cannot outlive their attach deadline.
    pub async fn gui_attached_within(&mut self, timeout: Duration) -> Result<bool> {
        let answer =
            tokio::time::timeout(timeout.max(MIN_WAIT), self.request(cmd::STATUS, json!({})))
                .await
                .map_err(|_| anyhow!("warp-agent did not answer status in time"))??;
        Ok(answer
            .get("gui_attached")
            .and_then(Value::as_bool)
            .unwrap_or(false))
    }

    /// The protocol version this door speaks.
    pub async fn protocol_version(&mut self) -> Result<u32> {
        let answer = self.request(cmd::PING, json!({})).await?;
        let version = answer
            .get("version")
            .and_then(Value::as_u64)
            .ok_or_else(|| anyhow!("warp-agent did not report its protocol version"))?;
        Ok(version as u32)
    }

    /// Every enabled harness with its availability and capabilities.
    pub async fn harnesses(&mut self) -> Result<Vec<DoorHarness>> {
        let answer = self
            .request(cmd::HARNESS, json!({"method": "metadata"}))
            .await?;
        let harnesses = answer
            .get("harnesses")
            .cloned()
            .unwrap_or_else(|| Value::Array(Vec::new()));
        Ok(serde_json::from_value(harnesses)?)
    }

    /// Opens one filtered harness-event subscription; the answer is the
    /// subscription id echoed by the door. Events then arrive through
    /// [`Client::next_frame`] with `"subscription"` set.
    pub async fn subscribe(&mut self, subscription: &str, filter: Value) -> Result<()> {
        let mut params = json!({"subscription": subscription});
        if let Some(filter) = filter.as_object() {
            for (key, value) in filter {
                params[key] = value.clone();
            }
        }
        self.request(cmd::SUBSCRIBE, params).await.map(|_| ())
    }

    pub async fn unsubscribe(&mut self, subscription: &str) -> Result<()> {
        self.request(cmd::UNSUBSCRIBE, json!({"subscription": subscription}))
            .await
            .map(|_| ())
    }

    /// Runs a background prompt in a fresh warp-agent chat and returns the
    /// final assistant text. `background` keeps the run out of warp-agent's
    /// UI — no tile, no focus, no sidebar row — which every Warp Station
    /// consumer wants: the result is parsed here, not read off a chat there.
    pub async fn run_prompt(
        &mut self,
        run: PromptRun,
        on_log: impl FnMut(String),
        cancel: async_channel::Receiver<()>,
    ) -> Result<String> {
        self.run_prompt_with_harness_events(run, on_log, |_| {}, cancel)
            .await
    }

    /// [`Client::run_prompt`] that also surfaces harness events (permissions,
    /// forms) raised while the run is in flight.
    pub async fn run_prompt_with_harness_events(
        &mut self,
        run: PromptRun,
        on_log: impl FnMut(String),
        on_harness: impl FnMut(Value),
        cancel: async_channel::Receiver<()>,
    ) -> Result<String> {
        let outcome = self
            .run_prompt_durable_tuned(run, on_log, on_harness, cancel, RunTuning::default())
            .await?;
        outcome_text(outcome)
    }

    /// Submits one runtime-owned durable prompt run and observes its terminal
    /// state through pushes and `run` queries. A lost connection is
    /// reconnected, re-ensured when this client owns background starts, and
    /// either requeried by durable id or resubmitted with the same idempotency
    /// key, so no second turn is created.
    pub async fn run_prompt_durable(
        &mut self,
        run: PromptRun,
        on_log: impl FnMut(String),
        on_harness: impl FnMut(Value),
        cancel: async_channel::Receiver<()>,
    ) -> Result<RunOutcome> {
        self.run_prompt_durable_tuned(run, on_log, on_harness, cancel, RunTuning::default())
            .await
    }

    async fn reconnect_within(&mut self, deadline: Instant) -> Result<()> {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(anyhow!("warp-agent did not come back before the deadline"));
        }
        let dir = self.agent_dir.clone();
        let registry_file = self.registry_file.clone();
        let client = if self.allow_start {
            connect_or_start_within(&dir, &registry_file, remaining).await?
        } else {
            connect_passive_within(&dir, &registry_file, remaining).await?
        };
        *self = client;
        Ok(())
    }

    async fn run_prompt_durable_tuned(
        &mut self,
        run: PromptRun,
        mut on_log: impl FnMut(String),
        mut on_harness: impl FnMut(Value),
        cancel: async_channel::Receiver<()>,
        tuning: RunTuning,
    ) -> Result<RunOutcome> {
        let started = Instant::now();
        let cap_deadline = started + tuning.cap;
        let mut run_id: Option<String> = None;
        let mut cancelled = false;
        let mut cancel_open = true;
        let mut cancel_deadline: Option<Instant> = None;
        let mut last_progress: Option<String> = None;
        let mut subscription_seq: u64 = 0;

        let mut harness_sub = false;
        let mut submit_id: Option<u64> = None;
        let mut query_id: Option<u64> = None;
        let mut run_sub_for: Option<String> = None;
        let mut cancel_sent = false;
        let mut next_query = Instant::now();
        let mut needs_reconnect = false;

        loop {
            if needs_reconnect {
                let now = Instant::now();
                if now >= cap_deadline {
                    return Err(anyhow!("the wand run exceeded its time cap"));
                }
                let deadline = now
                    + cap_deadline
                        .saturating_duration_since(now)
                        .min(tuning.reconnect_timeout);
                self.reconnect_within(deadline).await?;
                needs_reconnect = false;
                harness_sub = false;
                submit_id = None;
                query_id = None;
                run_sub_for = None;
                cancel_sent = false;
                next_query = Instant::now();
                if cancelled {
                    // Give the cancel a fresh grace window on the new host.
                    cancel_deadline = Some(Instant::now() + tuning.cancel_grace);
                }
            }

            // Subscribe to the harness before submitting so early harness
            // events (permission cards) are not lost.
            if !harness_sub {
                subscription_seq += 1;
                let subscription =
                    format!("station-harness-{}-{subscription_seq}", run.idempotency);
                let mut params = json!({"subscription": subscription});
                if let Some(harness) = run
                    .choice
                    .harness
                    .as_deref()
                    .filter(|harness| !harness.is_empty())
                {
                    params["harness"] = json!(harness);
                }
                let id = self.alloc_id();
                let frame = door::request_frame(id, cmd::SUBSCRIBE, params);
                if self.write(&frame).await.is_err() {
                    needs_reconnect = true;
                    continue;
                }
                harness_sub = true;
            }

            if run_id.is_none() && submit_id.is_none() {
                let id = self.alloc_id();
                let mut params = json!({
                    "workspace": run.workspace.as_str(),
                    "prompt": run.prompt.as_str(),
                    "background": run.background,
                    "idempotency": run.idempotency.as_str(),
                });
                run.choice.apply(&mut params);
                let frame = door::request_frame(id, cmd::RUN_PROMPT, params);
                if self.write(&frame).await.is_err() {
                    needs_reconnect = true;
                    continue;
                }
                submit_id = Some(id);
            }

            if let Some(id) = run_id.as_deref() {
                if run_sub_for.as_deref() != Some(id) {
                    subscription_seq += 1;
                    let subscription =
                        format!("station-run-{}-{subscription_seq}", run.idempotency);
                    let request_id = self.alloc_id();
                    let frame = door::request_frame(
                        request_id,
                        cmd::SUBSCRIBE,
                        json!({"subscription": subscription, "run": id}),
                    );
                    if self.write(&frame).await.is_err() {
                        needs_reconnect = true;
                        continue;
                    }
                    run_sub_for = Some(id.to_string());
                }
                if cancelled && !cancel_sent {
                    let request_id = self.alloc_id();
                    let frame = door::request_frame(request_id, cmd::CANCEL, json!({"run": id}));
                    if self.write(&frame).await.is_err() {
                        needs_reconnect = true;
                        continue;
                    }
                    cancel_sent = true;
                }
            }

            let now = Instant::now();
            if now >= cap_deadline {
                if let Some(id) = run_id.as_deref() {
                    let request_id = self.alloc_id();
                    let frame = door::request_frame(request_id, cmd::CANCEL, json!({"run": id}));
                    let _ = self.write(&frame).await;
                }
                return Err(anyhow!("the wand run exceeded its time cap"));
            }
            if cancelled && cancel_deadline.is_some_and(|deadline| now >= deadline) {
                return Err(anyhow!(
                    "the wand run did not answer the cancel within {}s",
                    tuning.cancel_grace.as_secs_f32()
                ));
            }

            let query_ready = run_id.is_some() && query_id.is_none();
            let query_at = next_query;
            let cancel_at = cancel_deadline;
            let cap_sleep = tokio::time::sleep_until(tokio::time::Instant::from_std(cap_deadline));
            tokio::pin!(cap_sleep);
            let cancel_sleep = async {
                match cancel_at {
                    Some(deadline) => {
                        tokio::time::sleep_until(tokio::time::Instant::from_std(deadline)).await;
                    }
                    None => std::future::pending::<()>().await,
                }
            };
            tokio::pin!(cancel_sleep);
            let query_sleep = async {
                if query_ready {
                    tokio::time::sleep_until(tokio::time::Instant::from_std(query_at)).await;
                } else {
                    std::future::pending::<()>().await;
                }
            };
            tokio::pin!(query_sleep);

            tokio::select! {
                biased;
                _ = &mut cap_sleep => {
                    if let Some(id) = run_id.as_deref() {
                        let request_id = self.alloc_id();
                        let frame = door::request_frame(request_id, cmd::CANCEL, json!({"run": id}));
                        let _ = self.write(&frame).await;
                    }
                    return Err(anyhow!("the wand run exceeded its time cap"));
                }
                _ = &mut cancel_sleep, if cancelled => {
                    return Err(anyhow!(
                        "the wand run did not answer the cancel within {}s",
                        tuning.cancel_grace.as_secs_f32()
                    ));
                }
                stopped = cancel.recv(), if !cancelled && cancel_open => {
                    match stopped {
                        Ok(()) => {
                            cancelled = true;
                            cancel_deadline = Some(Instant::now() + tuning.cancel_grace);
                        }
                        // the control channel closed: nothing can cancel the
                        // run any more, and polling a closed channel would spin
                        Err(_) => cancel_open = false,
                    }
                    continue;
                }
                _ = &mut query_sleep, if query_ready => {
                    if let Some(id) = run_id.clone() {
                        let request_id = self.alloc_id();
                        let frame = door::request_frame(request_id, cmd::RUN, json!({"run": id}));
                        if self.write(&frame).await.is_err() {
                            needs_reconnect = true;
                            continue;
                        }
                        query_id = Some(request_id);
                        next_query = Instant::now() + tuning.query_interval;
                    }
                    continue;
                }
                frame = self.read_frame() => {
                    let frame = match frame {
                        Ok(frame) => frame,
                        Err(_) => {
                            needs_reconnect = true;
                            continue;
                        }
                    };
                    let frame_id = frame.get("id").and_then(Value::as_u64);
                    if query_id.is_some() && frame_id == query_id {
                        query_id = None;
                        if frame.get("ok").and_then(Value::as_bool) == Some(true) {
                            if let Some(snapshot) = RunSnapshot::from_frame(&frame) {
                                note_progress(snapshot.last_progress.as_deref(), &mut last_progress, &mut on_log);
                                if let Some(outcome) = snapshot.outcome() {
                                    return Ok(outcome);
                                }
                            }
                        } else {
                            let error = frame
                                .get("error")
                                .and_then(Value::as_str)
                                .unwrap_or("unknown error")
                                .to_string();
                            if error.starts_with("not-found:") {
                                // The host does not know this durable id anymore.
                                // Resubmitting the same idempotency key either
                                // returns the existing run or creates the one a
                                // lost host never accepted.
                                run_id = None;
                                submit_id = None;
                                query_id = None;
                                run_sub_for = None;
                                cancel_sent = false;
                                next_query = Instant::now();
                            } else {
                                return Err(anyhow!("{error}"));
                            }
                        }
                        continue;
                    }
                    if submit_id.is_some() && frame_id == submit_id {
                        submit_id = None;
                        if frame.get("ok").and_then(Value::as_bool) == Some(true) {
                            let id = frame
                                .get("run")
                                .and_then(Value::as_str)
                                .unwrap_or("")
                                .trim()
                                .to_string();
                            if id.is_empty() {
                                return Err(anyhow!("warp-agent did not return a durable run id"));
                            }
                            run_id = Some(id);
                            next_query = Instant::now();
                        } else {
                            let error = frame
                                .get("error")
                                .and_then(Value::as_str)
                                .unwrap_or("unknown error");
                            return Err(anyhow!("{error}"));
                        }
                        continue;
                    }
                    match frame.get("event").and_then(Value::as_str) {
                        Some("harness-event") => on_harness(frame),
                        Some("run-state") => {
                            if let Some(expected) = run_id.as_deref()
                                && let Some(snapshot) = RunSnapshot::from_frame(&frame)
                                && snapshot.run == expected
                            {
                                note_progress(snapshot.last_progress.as_deref(), &mut last_progress, &mut on_log);
                                if let Some(outcome) = snapshot.outcome() {
                                    return Ok(outcome);
                                }
                            }
                        }
                        Some("run-progress") => {
                            if let Some(expected) = run_id.as_deref()
                                && frame.get("run").and_then(Value::as_str) == Some(expected)
                            {
                                note_progress(
                                    frame.get("progress").and_then(Value::as_str),
                                    &mut last_progress,
                                    &mut on_log,
                                );
                                if frame
                                    .get("state")
                                    .and_then(Value::as_str)
                                    .and_then(RunState::from_wire)
                                    .is_some_and(RunState::is_terminal)
                                {
                                    next_query = Instant::now();
                                }
                            }
                        }
                        Some("subscribe-overflow") => {
                            next_query = Instant::now();
                        }
                        _ => {}
                    }
                }
            }
        }
    }
}

/// Parses one `models` answer: the door sends the harness options beside the
/// per-model `catalog`.
fn catalog_from_answer(answer: &Value, harness: &str) -> ModelCatalog {
    let mut harnesses: Vec<CatalogHarness> = answer
        .get("harnesses")
        .and_then(|value| serde_json::from_value(value.clone()).ok())
        .unwrap_or_default();
    if harnesses.is_empty() {
        harnesses = default_harnesses();
    }
    let mut models: Vec<CatalogModel> = answer
        .get("catalog")
        .and_then(|value| serde_json::from_value(value.clone()).ok())
        .unwrap_or_default();
    for model in &mut models {
        model.key = model.key.trim().to_string();
        if model.harness.trim().is_empty() {
            model.harness = harness.to_string();
        }
    }
    models.retain(|model| !model.key.is_empty() && !model.key.starts_with('('));
    ModelCatalog { harnesses, models }
}

fn agent_error(error: AgentError) -> anyhow::Error {
    match error {
        AgentError::MissingCompanion => anyhow!(
            "warp-agent-cli is missing beside the registered warp-agent executable; update or reinstall Warp Agent"
        ),
        AgentError::SpawnFailed { path, message } => {
            anyhow!("could not start {}: {message}", path.display())
        }
        AgentError::OldDoor {
            version: Some(version),
        } => anyhow!(
            "an old Warp Agent door speaks protocol {version}; restart or update Warp Agent"
        ),
        AgentError::OldDoor { version: None } => {
            anyhow!("an unknown process owns the Warp Agent door; restart or update Warp Agent")
        }
        AgentError::AuthRefused => anyhow!("the Warp Agent door refused the token"),
        AgentError::Timeout { waited } => anyhow!(
            "no protocol-4 Warp Agent door answered within {:.1} s",
            waited.as_secs_f64()
        ),
        AgentError::Aborted => anyhow!("the Warp Agent start attempt was aborted"),
    }
}

/// Spawns the registered Warp Agent GUI detached with null stdio. A folder
/// argument is passed straight through when the caller's UX expects it.
fn spawn_gui(gui_exe: &Path, folder: Option<&Path>) -> Result<()> {
    let mut command = std::process::Command::new(gui_exe);
    if let Some(folder) = folder {
        command.arg(folder);
    }
    command
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    hide_console(&mut command);
    command
        .spawn_detached()
        .with_context(|| format!("'{}' failed to start", gui_exe.display()))
}

/// Launches the Warp Agent GUI for the titlebar window action: no companion
/// ensure and no door call, so the window opens (or focuses an already-running
/// instance) even when the headless runtime is missing. Focusing relies on the
/// GUI's own single-instance behavior; Station only launches the registered
/// executable again.
pub fn launch_gui_window(gui_exe: &Path, folder: Option<&Path>) -> Result<()> {
    spawn_gui(gui_exe, folder)
        .map_err(|error| anyhow!("Warp Agent window could not be opened: {error:#}"))
}

/// Waits boundedly for the launched GUI to attach. A door without an attached
/// window reads `gui_attached: false`; the timeout error still names both the
/// failed window and the door's `gui-required:` state.
async fn wait_for_gui_attach(client: &mut Client, deadline: Instant) -> Result<()> {
    let mut last_state = "gui-required: no Warp Agent window is attached".to_string();
    loop {
        match gui_attached_before(client, deadline).await {
            Ok(true) => return Ok(()),
            Ok(false) => {
                last_state = "gui-required: no Warp Agent window is attached".to_string();
            }
            Err(error) => {
                let text = format!("{error:#}");
                if !text.trim().is_empty() {
                    last_state = text;
                }
            }
        }
        let now = Instant::now();
        if now >= deadline {
            return Err(anyhow!(
                "Warp Agent window could not be opened ({last_state})"
            ));
        }
        tokio::time::sleep((deadline - now).min(UI_ATTACH_POLL).max(MIN_WAIT)).await;
    }
}

async fn gui_attached_before(client: &mut Client, deadline: Instant) -> Result<bool> {
    let remaining = deadline.saturating_duration_since(Instant::now());
    if remaining.is_zero() {
        return Err(anyhow!("gui-required: no Warp Agent window is attached"));
    }
    client.gui_attached_within(remaining).await
}

async fn ensure_window_client(
    agent_dir: &Path,
    registry_file: &Path,
    deadline: Instant,
) -> Result<Client> {
    let remaining = deadline
        .saturating_duration_since(Instant::now())
        .max(MIN_WAIT);
    connect_or_start_within(agent_dir, registry_file, remaining).await
}

/// Opens one workspace in the Warp Agent window. An already-attached GUI gets
/// the door's `open-workspace` command; otherwise the GUI is launched with the
/// folder argument (which opens that workspace itself) and the action waits
/// for it to attach without sending a duplicate command. Success after a folder
/// launch assumes the GUI honors its folder argument and opens that workspace.
pub async fn open_workspace_window(gui_exe: &Path, folder: &Path) -> Result<()> {
    open_workspace_window_within(
        gui_exe,
        folder,
        &config_dir(),
        &registry::file(),
        UI_ATTACH_DEADLINE,
    )
    .await
}

/// Test seam for [`open_workspace_window`] with explicit paths and deadline.
pub async fn open_workspace_window_within(
    gui_exe: &Path,
    folder: &Path,
    agent_dir: &Path,
    registry_file: &Path,
    timeout: Duration,
) -> Result<()> {
    let deadline = Instant::now() + timeout.max(MIN_WAIT);
    let mut client = ensure_window_client(agent_dir, registry_file, deadline).await?;
    let attached = gui_attached_before(&mut client, deadline)
        .await
        .map_err(|error| anyhow!("Warp Agent window could not be opened ({error:#})"))?;
    if attached {
        return client.open_workspace(folder).await;
    }
    launch_gui_window(gui_exe, Some(folder))?;
    wait_for_gui_attach(&mut client, deadline).await
}

/// Creates a chat inside the worktree checkout folder in the Warp Agent
/// window. The GUI is ensured/launched and attached first; the single
/// `new-chat` call keeps `workspace: <checkout folder>` so the attached GUI
/// adds the workspace row for the user.
pub async fn new_chat_window(gui_exe: &Path, folder: &str) -> Result<()> {
    new_chat_window_within(
        gui_exe,
        folder,
        &config_dir(),
        &registry::file(),
        UI_ATTACH_DEADLINE,
    )
    .await
}

/// Test seam for [`new_chat_window`] with explicit paths and deadline.
pub async fn new_chat_window_within(
    gui_exe: &Path,
    folder: &str,
    agent_dir: &Path,
    registry_file: &Path,
    timeout: Duration,
) -> Result<()> {
    let deadline = Instant::now() + timeout.max(MIN_WAIT);
    let mut client = ensure_window_client(agent_dir, registry_file, deadline).await?;
    let attached = gui_attached_before(&mut client, deadline)
        .await
        .map_err(|error| anyhow!("Warp Agent window could not be opened ({error:#})"))?;
    if !attached {
        launch_gui_window(gui_exe, Some(Path::new(folder)))?;
        wait_for_gui_attach(&mut client, deadline).await?;
    }
    client.new_chat(folder).await
}

/// Ensure the headless `warp-agent-cli` host is answering protocol 4 and
/// connect to it. Background actions use this; passive reads use
/// [`Client::connect`] instead and never start a host.
pub async fn connect_or_start() -> Result<Client> {
    connect_or_start_within(&config_dir(), &registry::file(), START_DEADLINE).await
}

/// Test seam for [`connect_or_start`] at explicit endpoint and registry paths.
pub async fn connect_or_start_in(dir: &Path, registry_file: &Path) -> Result<Client> {
    connect_or_start_within(dir, registry_file, START_DEADLINE).await
}

/// Test seam for [`connect_or_start`] with an explicit bounded deadline.
///
/// Concurrent callers share the kit helper's single-flight attempt. Endpoint
/// and token files are re-read after every failed handshake, so a token
/// rotation while the companion starts does not strand the retry. Missing
/// companion, spawn failure, timeout and an old/unknown door become named
/// errors; the GUI is never launched.
pub async fn connect_or_start_within(
    dir: &Path,
    registry_file: &Path,
    timeout: Duration,
) -> Result<Client> {
    let budget = timeout.max(MIN_WAIT);
    let deadline = Instant::now() + budget;
    let mut last_failure: Option<ConnectFailure> = None;
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            break;
        }
        let dir_owned = dir.to_path_buf();
        let registry_owned = registry_file.to_path_buf();
        let ensured = tokio::task::spawn_blocking(move || {
            agent::ensure_started_within(&dir_owned, &registry_owned, remaining)
        })
        .await
        .map_err(|error| anyhow!("the Warp Agent start attempt was aborted: {error}"))?;
        if let Err(error) = ensured {
            return Err(agent_error(error));
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            break;
        }
        match open_client_in(dir, registry_file, true, remaining.min(HANDSHAKE_TIMEOUT)).await {
            Ok(client) => return Ok(client),
            Err(failure) if failure.retryable() => {
                last_failure = Some(failure);
                let now = Instant::now();
                if now >= deadline {
                    break;
                }
                tokio::time::sleep((deadline - now).min(CONNECT_POLL)).await;
            }
            Err(failure) => return Err(failure.into_anyhow()),
        }
    }
    if let Some(failure) = last_failure {
        Err(failure.into_anyhow())
    } else {
        Err(anyhow!(
            "no protocol-4 Warp Agent door answered within {:.1} s",
            budget.as_secs_f64()
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::net::TcpListener;

    /// A door-speaking mock: auth, protocol-4 ping, then canned command
    /// answers keyed by command.
    async fn mock_door(answers: Vec<(&'static str, Value)>) -> (u16, tokio::task::JoinHandle<()>) {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let handle = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let (read_half, mut write_half) = stream.into_split();
            let mut reader = BufReader::new(read_half);
            let mut line = String::new();
            reader.read_line(&mut line).await.unwrap();
            write_half
                .write_all(format!("{}\n", json!({"ok": true})).as_bytes())
                .await
                .unwrap();
            loop {
                line.clear();
                if reader.read_line(&mut line).await.unwrap() == 0 {
                    return;
                }
                let request: Value = serde_json::from_str(line.trim()).unwrap();
                let cmd_name = request
                    .get("cmd")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                let id = request
                    .get("id")
                    .and_then(Value::as_u64)
                    .unwrap_or_default();
                let answer = if cmd_name == cmd::PING {
                    Some(json!({"version": door::PROTOCOL, "app": DOOR_APP}))
                } else {
                    answers
                        .iter()
                        .find(|(name, _)| *name == cmd_name)
                        .map(|(_, answer)| answer.clone())
                };
                let Some(answer) = answer else {
                    continue;
                };
                let mut frame = answer;
                frame["id"] = json!(id);
                frame["ok"] = json!(true);
                write_half
                    .write_all(format!("{frame}\n").as_bytes())
                    .await
                    .unwrap();
            }
        });
        (port, handle)
    }

    async fn connect_dir(dir: &tempfile::TempDir, port: u16) -> Client {
        std::fs::write(dir.path().join("ipc.token"), "test-token\n").unwrap();
        std::fs::write(dir.path().join("ipc.port"), format!("{port}\n")).unwrap();
        Client::connect_in(dir.path()).await.unwrap()
    }

    #[tokio::test]
    async fn client_roundtrips_commands() {
        let (port, door) = mock_door(vec![
            (
                "models",
                json!({
                    "harnesses": [
                        {"id": "opencode", "label": "opencode"},
                        {"id": "dsh", "label": "DeepSeek (dsh)"}
                    ],
                    "catalog": [
                        {"key": "a/x", "harness": "opencode", "variants": ["low", "high"]},
                        {"key": "b/y", "harness": "opencode", "variants": []}
                    ],
                    "models": ["a/x", "b/y"]
                }),
            ),
            (
                "harness",
                json!({
                    "harnesses": [
                        {
                            "id": "opencode",
                            "label": "opencode",
                            "enabled": true,
                            "available": true,
                            "state": "ready",
                            "connection": "managed",
                            "capabilities": {"commands": true, "forms": false}
                        },
                        {
                            "id": "opencode-v2",
                            "label": "opencode v2",
                            "enabled": true,
                            "available": false,
                            "state": "unavailable",
                            "connection": "attached",
                            "capabilities": {"forms": true}
                        }
                    ]
                }),
            ),
            ("subscribe", json!({"subscription": "sub-1"})),
            (
                "unsubscribe",
                json!({"subscription": "sub-1", "unsubscribed": true}),
            ),
        ])
        .await;
        let dir = tempfile::tempdir().unwrap();
        let mut client = connect_dir(&dir, port).await;
        assert!(client.request("ping", json!({})).await.is_ok());
        let catalog = client.models("opencode", false).await.unwrap();
        assert_eq!(catalog.harnesses.len(), 2);
        assert_eq!(catalog.models.len(), 2);
        assert_eq!(catalog.variants_for("opencode", "a/x"), ["low", "high"]);
        assert_eq!(client.protocol_version().await.unwrap(), 4);
        let harnesses = client.harnesses().await.unwrap();
        assert_eq!(harnesses.len(), 2);
        assert_eq!(harnesses[1].id, "opencode-v2");
        assert!(!harnesses[1].available);
        assert_eq!(harnesses[1].connection, "attached");
        client
            .subscribe("sub-1", json!({"harness": "opencode"}))
            .await
            .unwrap();
        client.unsubscribe("sub-1").await.unwrap();
        let _ = client.reader.get_mut().shutdown().await;
        let _ = door.await;
    }

    #[tokio::test]
    async fn an_old_v3_door_is_rejected_by_connect() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let door = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let (read_half, mut write_half) = stream.into_split();
            let mut reader = BufReader::new(read_half);
            let mut line = String::new();
            reader.read_line(&mut line).await.unwrap();
            write_half.write_all(b"{\"ok\": true}\n").await.unwrap();
            line.clear();
            reader.read_line(&mut line).await.unwrap();
            let request: Value = serde_json::from_str(line.trim()).unwrap();
            let id = request.get("id").cloned().unwrap_or(json!(0));
            write_half
                .write_all(format!("{}\n", json!({"id": id, "ok": true, "version": 3})).as_bytes())
                .await
                .unwrap();
        });
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("ipc.token"), "test-token\n").unwrap();
        std::fs::write(dir.path().join("ipc.port"), format!("{port}\n")).unwrap();
        let error = match Client::connect_in(dir.path()).await {
            Ok(_) => panic!("a v3 door is never used"),
            Err(error) => error,
        };
        let text = format!("{error:#}");
        assert!(text.contains("protocol 3"), "{text}");
        assert!(text.contains("restart or update Warp Agent"), "{text}");
        let _ = door.await;
    }

    #[tokio::test]
    async fn a_run_surfaces_a_blocking_harness_event_before_its_answer() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let door = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let (read_half, mut write_half) = stream.into_split();
            let mut reader = BufReader::new(read_half);
            let mut line = String::new();
            reader.read_line(&mut line).await.unwrap();
            write_half
                .write_all(format!("{}\n", json!({"ok": true})).as_bytes())
                .await
                .unwrap();
            loop {
                line.clear();
                if reader.read_line(&mut line).await.unwrap() == 0 {
                    return;
                }
                let request: Value = serde_json::from_str(line.trim()).unwrap();
                let cmd_name = request
                    .get("cmd")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                let id = request.get("id").cloned().unwrap_or(json!(0));
                match cmd_name {
                    "ping" => {
                        write_half
                            .write_all(
                                format!(
                                    "{}\n",
                                    json!({"id": id, "ok": true, "version": 4, "app": DOOR_APP})
                                )
                                .as_bytes(),
                            )
                            .await
                            .unwrap();
                    }
                    "subscribe" => {
                        let subscription = request
                            .get("subscription")
                            .cloned()
                            .unwrap_or_else(|| json!("sub"));
                        write_half
                            .write_all(
                                format!(
                                    "{}\n",
                                    json!({"id": id, "ok": true, "subscription": subscription})
                                )
                                .as_bytes(),
                            )
                            .await
                            .unwrap();
                    }
                    "run-prompt" => {
                        write_half
                            .write_all(
                                format!(
                                    "{}\n",
                                    json!({"id": id, "ok": true, "run": "run-1", "state": "queued"})
                                )
                                .as_bytes(),
                            )
                            .await
                            .unwrap();
                        let permission = json!({
                            "event": "harness-event",
                            "harness": "opencode",
                            "session": "ses_1",
                            "type": "permission-asked",
                            "data": {"id": "p1", "action": "edit", "resources": ["a.rs"]}
                        });
                        write_half
                            .write_all(format!("{permission}\n").as_bytes())
                            .await
                            .unwrap();
                        let completed = json!({
                            "event": "run-state",
                            "run": "run-1",
                            "state": "completed",
                            "result": "done"
                        });
                        write_half
                            .write_all(format!("{completed}\n").as_bytes())
                            .await
                            .unwrap();
                    }
                    "run" => {
                        let snapshot = json!({
                            "id": id,
                            "ok": true,
                            "run": "run-1",
                            "state": "completed",
                            "result": "done"
                        });
                        write_half
                            .write_all(format!("{snapshot}\n").as_bytes())
                            .await
                            .unwrap();
                    }
                    _ => {}
                }
            }
        });

        let dir = tempfile::tempdir().unwrap();
        let mut client = connect_dir(&dir, port).await;
        let (_cancel_tx, cancel_rx) = async_channel::bounded(1);
        let mut approvals = Vec::new();
        let run = PromptRun::new(GENERAL, "hello", &ModelChoice::default(), true);
        let answer = client
            .run_prompt_with_harness_events(run, |_| {}, |event| approvals.push(event), cancel_rx)
            .await
            .unwrap();
        assert_eq!(answer, "done");
        assert_eq!(approvals.len(), 1);
        assert_eq!(approvals[0]["type"], "permission-asked");
        assert_eq!(approvals[0]["session"], "ses_1");
        let _ = client.reader.get_mut().shutdown().await;
        let _ = door.await;
    }

    /// A cancelled run must settle even when the door never answers: the
    /// cancel frame is fire-and-forget, so the client owns the deadline, and
    /// it targets the durable run id rather than a connection-local number.
    #[tokio::test]
    async fn a_cancelled_run_settles_when_the_door_stays_silent() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let (target_tx, target_rx) = async_channel::bounded(1);
        let door = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let (read_half, mut write_half) = stream.into_split();
            let mut reader = BufReader::new(read_half);
            let mut line = String::new();
            reader.read_line(&mut line).await.unwrap();
            write_half
                .write_all(format!("{}\n", json!({"ok": true})).as_bytes())
                .await
                .unwrap();
            loop {
                line.clear();
                if reader.read_line(&mut line).await.unwrap() == 0 {
                    return;
                }
                let request: Value = serde_json::from_str(line.trim()).unwrap();
                let cmd_name = request
                    .get("cmd")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                let id = request.get("id").cloned().unwrap_or(json!(0));
                match cmd_name {
                    "ping" => {
                        write_half
                            .write_all(
                                format!(
                                    "{}\n",
                                    json!({"id": id, "ok": true, "version": 4, "app": DOOR_APP})
                                )
                                .as_bytes(),
                            )
                            .await
                            .unwrap();
                    }
                    "subscribe" => {
                        write_half
                            .write_all(format!("{}\n", json!({"id": id, "ok": true})).as_bytes())
                            .await
                            .unwrap();
                    }
                    "run-prompt" => {
                        write_half
                            .write_all(
                                format!(
                                    "{}\n",
                                    json!({"id": id, "ok": true, "run": "run-1", "state": "queued"})
                                )
                                .as_bytes(),
                            )
                            .await
                            .unwrap();
                    }
                    "cancel" => {
                        let target = request.get("run").cloned().unwrap_or(Value::Null);
                        let _ = target_tx.try_send(target);
                    }
                    _ => {}
                }
            }
        });

        let dir = tempfile::tempdir().unwrap();
        let mut client = connect_dir(&dir, port).await;
        let (cancel_tx, cancel_rx) = async_channel::bounded(1);
        let canceller = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(40)).await;
            let _ = cancel_tx.send(()).await;
        });
        let tuning = RunTuning {
            cap: crate::opencode::RUN_CAP,
            cancel_grace: Duration::from_millis(120),
            query_interval: Duration::from_millis(30),
            reconnect_timeout: Duration::from_millis(200),
        };
        let started = Instant::now();
        let run = PromptRun::new(GENERAL, "hello", &ModelChoice::default(), true);
        let error = client
            .run_prompt_durable_tuned(run, |_| {}, |_| {}, cancel_rx, tuning)
            .await
            .expect_err("a silent door must not hold the run open");
        assert!(
            format!("{error:#}").contains("answer the cancel"),
            "{error:#}"
        );
        assert!(started.elapsed() < Duration::from_secs(2));
        canceller.await.unwrap();
        let target = target_rx.recv().await.expect("the cancel frame arrived");
        assert_eq!(target, json!("run-1"));
        let _ = client.reader.get_mut().shutdown().await;
        let _ = door.await;
    }

    /// A completed run with no text is terminal in protocol 4: one submission,
    /// no retry run, and the existing named failure text.
    #[tokio::test]
    async fn an_empty_completed_answer_is_not_retried() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let submissions = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let seen = submissions.clone();
        let door = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let (read_half, mut write_half) = stream.into_split();
            let mut reader = BufReader::new(read_half);
            let mut line = String::new();
            reader.read_line(&mut line).await.unwrap();
            write_half
                .write_all(format!("{}\n", json!({"ok": true})).as_bytes())
                .await
                .unwrap();
            loop {
                line.clear();
                if reader.read_line(&mut line).await.unwrap() == 0 {
                    return;
                }
                let request: Value = serde_json::from_str(line.trim()).unwrap();
                let cmd_name = request
                    .get("cmd")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                let id = request.get("id").cloned().unwrap_or(json!(0));
                match cmd_name {
                    "ping" => {
                        write_half
                            .write_all(
                                format!(
                                    "{}\n",
                                    json!({"id": id, "ok": true, "version": 4, "app": DOOR_APP})
                                )
                                .as_bytes(),
                            )
                            .await
                            .unwrap();
                    }
                    "subscribe" => {
                        write_half
                            .write_all(format!("{}\n", json!({"id": id, "ok": true})).as_bytes())
                            .await
                            .unwrap();
                    }
                    "run-prompt" => {
                        seen.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                        write_half
                            .write_all(
                                format!(
                                    "{}\n",
                                    json!({"id": id, "ok": true, "run": "run-1", "state": "queued"})
                                )
                                .as_bytes(),
                            )
                            .await
                            .unwrap();
                    }
                    "run" => {
                        let snapshot = json!({
                            "id": id,
                            "ok": true,
                            "run": "run-1",
                            "state": "completed",
                            "result": "",
                        });
                        write_half
                            .write_all(format!("{snapshot}\n").as_bytes())
                            .await
                            .unwrap();
                    }
                    _ => {}
                }
            }
        });

        let dir = tempfile::tempdir().unwrap();
        let mut client = connect_dir(&dir, port).await;
        let (_cancel_tx, cancel_rx) = async_channel::bounded(1);
        let run = PromptRun::new(GENERAL, "hello", &ModelChoice::default(), true);
        let error = client
            .run_prompt(run, |_| {}, cancel_rx)
            .await
            .expect_err("an empty completed run is a named failure");
        assert!(format!("{error:#}").contains(NO_TEXT), "{error:#}");
        assert_eq!(
            submissions.load(std::sync::atomic::Ordering::SeqCst),
            1,
            "an empty terminal answer never starts a second run"
        );
        let _ = client.reader.get_mut().shutdown().await;
        let _ = door.await;
    }

    #[test]
    fn a_catalog_entry_without_a_harness_maps_to_the_requested_one() {
        let catalog =
            catalog_from_answer(&json!({"catalog": [{"key": "a/x"}, {"key": "b/y"}]}), "dsh");
        assert_eq!(catalog.models.len(), 2);
        assert!(catalog.models.iter().all(|model| model.harness == "dsh"));
        assert!(catalog.models.iter().all(|model| model.variants.is_empty()));
        assert_eq!(catalog.harnesses, default_harnesses());
    }

    #[test]
    fn model_choice_carries_the_one_harness_model_and_variant() {
        let settings: AppSettings = serde_json::from_str(
            r#"{
                "opencode": {"default_model": "zai/glm"},
                "warp_agent": {"harness": "dsh", "variant": "max"}
            }"#,
        )
        .unwrap();
        let choice = ModelChoice::from_settings(&settings);
        let mut params = json!({});
        choice.apply(&mut params);
        assert_eq!(
            params,
            json!({"harness": "dsh", "model": "zai/glm", "variant": "max"})
        );

        // an empty model drops the variant too: there is nothing to attach it
        // to, and the door keeps its own default in that case
        let empty = ModelChoice::from_settings(&AppSettings::default());
        assert_eq!(empty.harness.as_deref(), Some("opencode"));
        assert_eq!(empty.model, None);
        assert_eq!(empty.variant, None);
    }

    #[test]
    fn prompt_run_keys_are_unique_and_nonempty() {
        let first = PromptRun::new(GENERAL, "hello", &ModelChoice::default(), true);
        let second = PromptRun::new(GENERAL, "hello", &ModelChoice::default(), true);
        assert!(!first.idempotency.is_empty());
        assert!(!second.idempotency.is_empty());
        assert_ne!(
            first.idempotency, second.idempotency,
            "two logical actions must never share one idempotency key"
        );
        assert!(first.idempotency.contains(&std::process::id().to_string()));
    }
}
