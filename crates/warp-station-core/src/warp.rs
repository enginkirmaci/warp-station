//! The warp-agent door client. Warp Station' AI surface (wands, summary, model
//! catalog) runs in warp-agent over its token-authenticated loopback door —
//! Warp Station never spawns an opencode server itself anymore. A missing
//! warp-agent turns the AI features off; a merely closed one is launched on
//! demand and the run continues.

use anyhow::{Context as _, Result, anyhow};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::time::Duration;

use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;
use warpui_kit_platform::door::{self, ANSWER_TIMEOUT, MAX_LINE, cmd};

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

/// How long a launch-and-connect attempt keeps polling the door.
const LAUNCH_DEADLINE: Duration = Duration::from_secs(15);
/// How long a cancelled run waits for the door's final answer. The door
/// answers a cancel with the run's error frame, but a wedged or half-closed
/// connection may never deliver it; the client must not wait forever.
const CANCEL_GRACE: Duration = Duration::from_secs(30);
/// A door that answers a run without any assistant text settled it before the
/// model wrote anything: the shape of a session reported idle the moment it
/// was added, not a failed request. Such a run is worth one more attempt
/// rather than a user-facing failure.
const NO_TEXT: &str = "the model returned no text";

fn config_dir() -> PathBuf {
    // the door endpoint lives in warp-agent's own folder under the suite root
    warpui_kit_platform::paths::app_dir("agent")
}

/// The door endpoint as published by a running warp-agent.
pub fn read_endpoint() -> Option<(u16, String)> {
    door::read_endpoint_in(&config_dir())
}

/// One authenticated door connection. Line frames: requests out, responses
/// and server pushes in, matched by id.
pub struct Client {
    reader: BufReader<TcpStream>,
    next_id: u64,
}

impl Client {
    pub async fn connect() -> Result<Self> {
        Self::connect_in(&config_dir()).await
    }

    /// Test seam for [`connect`]: the endpoint files live in `dir`.
    pub async fn connect_in(dir: &Path) -> Result<Self> {
        let read = |file: &str| std::fs::read_to_string(dir.join(file));
        let port: u16 = read("ipc.port")
            .ok()
            .and_then(|text| text.trim().parse().ok())
            .ok_or_else(|| anyhow!("warp-agent is not running (no door endpoint)"))?;
        let token = read("ipc.token").ok().unwrap_or_default();
        let token = token.trim().to_string();
        if token.is_empty() {
            return Err(anyhow!("warp-agent is not running (no door token)"));
        }
        let stream = TcpStream::connect(("127.0.0.1", port))
            .await
            .context("warp-agent door connect failed")?;
        stream.set_nodelay(true).ok();
        let mut client = Self {
            reader: BufReader::new(stream),
            next_id: 1,
        };
        client.write(&json!({"auth": token})).await?;
        let welcome = client.read_frame().await?;
        if !welcome.get("ok").and_then(Value::as_bool).unwrap_or(false) {
            return Err(anyhow!("warp-agent door rejected the token"));
        }
        Ok(client)
    }

    /// True when a running warp-agent answered a ping.
    pub async fn probe() -> bool {
        match Self::connect().await {
            Ok(mut client) => client.request(cmd::PING, json!({})).await.is_ok(),
            Err(_) => false,
        }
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
        let mut limited = (&mut self.reader).take(MAX_LINE as u64 + 1);
        let mut line = String::new();
        if limited.read_line(&mut line).await? == 0 {
            return Err(anyhow!("warp-agent closed the door"));
        }
        if line.len() > MAX_LINE {
            return Err(anyhow!("oversized frame from warp-agent"));
        }
        Ok(serde_json::from_str(line.trim())?)
    }

    /// Reads the next raw frame (a push event or an answer); the status
    /// watcher rides this until the door drops.
    pub async fn next_frame(&mut self) -> Result<Value> {
        self.read_frame().await
    }

    /// Sends one command and waits for its answer, ignoring pushes.
    pub async fn request(&mut self, cmd: &str, params: Value) -> Result<Value> {
        let id = self.next_id;
        self.next_id += 1;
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

    /// Asks for a new chat inside `folder`: the door opens that folder as a
    /// workspace and creates the chat there, so a worktree chat needs one call.
    pub async fn new_chat(&mut self, folder: &str) -> Result<()> {
        self.request(cmd::NEW_CHAT, json!({ "workspace": folder }))
            .await
            .map(|_| ())
    }

    /// The harness's model catalog with the variants each model offers. The
    /// door starts that harness when it has no catalog yet, so this can take
    /// as long as a server boot.
    pub async fn models(&mut self, harness: &str, refresh: bool) -> Result<ModelCatalog> {
        let version = self.protocol_version().await?;
        if version < 3 {
            return Err(anyhow!(
                "warp-agent door protocol {version} is too old; update warp-agent to use the harness namespace"
            ));
        }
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

    /// The protocol version this door speaks; a station build refuses a v2
    /// door rather than sending a `harness` frame it cannot understand.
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

    /// Opens a subscription without waiting for the door's ack. A run uses
    /// this before its prompt: an old or silent door must not delay the run,
    /// and the ack frame (if it arrives) is ignored by the run's answer loop.
    async fn send_subscribe(&mut self, subscription: &str, filter: Value) -> Result<()> {
        let id = self.next_id;
        self.next_id += 1;
        let mut params = json!({"subscription": subscription});
        if let Some(filter) = filter.as_object() {
            for (key, value) in filter {
                params[key] = value.clone();
            }
        }
        let frame = door::request_frame(id, cmd::SUBSCRIBE, params);
        self.write(&frame).await
    }

    /// Runs one prompt in a fresh warp-agent chat and returns the final
    /// assistant text. `background` keeps the run out of warp-agent's own
    /// UI — no tile, no focus, no sidebar row — which every Warp Station
    /// consumer wants: the result is parsed here, not read off a chat there.
    /// `on_log` receives the run's progress lines; a signal on `cancel`
    /// aborts the run server-side and settles as an error.
    pub async fn run_prompt(
        &mut self,
        workspace: &str,
        prompt: &str,
        choice: &ModelChoice,
        background: bool,
        on_log: impl FnMut(String),
        cancel: async_channel::Receiver<()>,
    ) -> Result<String> {
        self.run_prompt_with_grace(
            workspace,
            prompt,
            choice,
            background,
            on_log,
            |_| {},
            cancel,
            CANCEL_GRACE,
        )
        .await
    }

    /// [`Client::run_prompt`] that also surfaces harness events (permissions,
    /// forms) raised while the run is in flight. The subscription is opened on
    /// this same connection before the prompt, so a prompt that blocks on an
    /// approval can still deliver the card to Station.
    #[expect(
        clippy::too_many_arguments,
        reason = "the run fields plus the two callbacks; grouping them would only rename them"
    )]
    pub async fn run_prompt_with_harness_events(
        &mut self,
        workspace: &str,
        prompt: &str,
        choice: &ModelChoice,
        background: bool,
        on_log: impl FnMut(String),
        on_harness: impl FnMut(Value),
        cancel: async_channel::Receiver<()>,
    ) -> Result<String> {
        self.run_prompt_with_grace(
            workspace,
            prompt,
            choice,
            background,
            on_log,
            on_harness,
            cancel,
            CANCEL_GRACE,
        )
        .await
    }

    /// [`Client::run_prompt`] with the cancel grace exposed so probes can
    /// exercise a silent door without waiting the production 30 s.
    ///
    /// A door can answer a run before its turn starts — the session it was
    /// opened in reads idle the moment it is added — and that answer carries
    /// no text. It is a settled run, not a failed request, so the prompt is
    /// tried once more on the same connection before the caller sees the
    /// error: without the retry the user gets "Could not generate" for a run
    /// the model never had a chance to answer.
    #[expect(
        clippy::too_many_arguments,
        reason = "one door request's fields plus the probe's grace; a struct would only rename them"
    )]
    async fn run_prompt_with_grace(
        &mut self,
        workspace: &str,
        prompt: &str,
        choice: &ModelChoice,
        background: bool,
        mut on_log: impl FnMut(String),
        mut on_harness: impl FnMut(Value),
        cancel: async_channel::Receiver<()>,
        grace: Duration,
    ) -> Result<String> {
        let first = self
            .run_prompt_once(
                workspace,
                prompt,
                choice,
                background,
                &mut on_log,
                &mut on_harness,
                cancel.clone(),
                grace,
            )
            .await;
        if first
            .as_ref()
            .err()
            .is_some_and(|err| err.to_string() == NO_TEXT)
        {
            return self
                .run_prompt_once(
                    workspace,
                    prompt,
                    choice,
                    background,
                    &mut on_log,
                    &mut on_harness,
                    cancel,
                    grace,
                )
                .await;
        }
        first
    }

    /// One prompt on the wire: [`Client::run_prompt_with_grace`] without the
    /// empty-answer retry, so the retry can reuse the callbacks.
    #[expect(
        clippy::too_many_arguments,
        reason = "one door request's fields plus the probe's grace; a struct would only rename them"
    )]
    async fn run_prompt_once(
        &mut self,
        workspace: &str,
        prompt: &str,
        choice: &ModelChoice,
        background: bool,
        on_log: &mut impl FnMut(String),
        on_harness: &mut impl FnMut(Value),
        cancel: async_channel::Receiver<()>,
        grace: Duration,
    ) -> Result<String> {
        let id = self.next_id;
        self.next_id += 1;
        let mut params =
            json!({"workspace": workspace, "prompt": prompt, "background": background});
        choice.apply(&mut params);
        let subscription = format!("run-{id}");
        let filter = choice
            .harness
            .as_ref()
            .map(|harness| json!({"harness": harness}))
            .unwrap_or_else(|| json!({}));
        // a failed subscribe leaves the run usable: the final answer still
        // arrives, only the blocking card would be missing
        let _ = self.send_subscribe(&subscription, filter).await;
        let frame = door::request_frame(id, cmd::RUN_PROMPT, params);
        self.write(&frame).await?;

        let deadline = tokio::time::sleep(crate::opencode::RUN_CAP);
        tokio::pin!(deadline);
        // Only armed once a cancel is sent: the cancel request is
        // fire-and-forget, and a wedged door may never answer the run, so the
        // client must stop waiting on its own instead of hanging forever.
        let mut cancel_deadline = Box::pin(tokio::time::sleep(Duration::from_secs(3600)));
        let mut cancelled = false;
        let mut cancel_open = true;
        loop {
            let answer = tokio::select! {
                biased;
                _ = &mut deadline, if !cancelled => {
                    let _ = self.request(cmd::CANCEL, json!({"run": id})).await;
                    return Err(anyhow!("the wand run exceeded its time cap"));
                }
                _ = cancel_deadline.as_mut(), if cancelled => {
                    return Err(anyhow!(
                        "the wand run did not answer the cancel within {}s",
                        grace.as_secs_f32()
                    ));
                }
                stopped = cancel.recv(), if !cancelled && cancel_open => {
                    match stopped {
                        Ok(()) => {
                            cancelled = true;
                            cancel_deadline
                                .as_mut()
                                .reset(tokio::time::Instant::now() + grace);
                            let cancel_frame =
                                door::request_frame(self.next_id, cmd::CANCEL, json!({"run": id}));
                            self.next_id += 1;
                            self.write(&cancel_frame).await?;
                        }
                        // the control channel closed: nothing can cancel the
                        // run any more, and polling a closed channel would spin
                        Err(_) => cancel_open = false,
                    }
                    continue;
                }
                frame = self.read_frame() => frame?,
            };
            if answer.get("event").and_then(Value::as_str) == Some("run-log")
                && answer.get("run").and_then(Value::as_u64) == Some(id)
                && let Some(line) = answer.get("line").and_then(Value::as_str)
            {
                on_log(line.to_string());
                continue;
            }
            if answer.get("event").and_then(Value::as_str) == Some("harness-event") {
                on_harness(answer);
                continue;
            }
            if answer.get("id").and_then(Value::as_u64) != Some(id) {
                continue;
            }
            if answer.get("ok").and_then(Value::as_bool).unwrap_or(false) {
                let text = answer
                    .get("text")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                let text = text.trim().to_string();
                if text.is_empty() {
                    return Err(anyhow!("{NO_TEXT}"));
                }
                return Ok(text);
            }
            let error = answer
                .get("error")
                .and_then(Value::as_str)
                .unwrap_or("unknown error");
            return Err(anyhow!("{error}"));
        }
    }
}

/// Parses one `models` answer. A newer door sends `harnesses` + `catalog`;
/// an older one only sends the flat `models` key list, which still maps to
/// the requested harness with no variants instead of emptying the pickers.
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
    if models.is_empty() {
        models = answer
            .get("models")
            .and_then(Value::as_array)
            .map(|list| {
                list.iter()
                    .filter_map(Value::as_str)
                    .map(|key| CatalogModel {
                        key: key.to_string(),
                        harness: harness.to_string(),
                        variants: Vec::new(),
                        context_limit: 0,
                    })
                    .collect()
            })
            .unwrap_or_default();
    }
    for model in &mut models {
        model.key = model.key.trim().to_string();
        if model.harness.trim().is_empty() {
            model.harness = harness.to_string();
        }
    }
    models.retain(|model| !model.key.is_empty() && !model.key.starts_with('('));
    ModelCatalog { harnesses, models }
}

/// Connects to the door, launching warp-agent when it is merely closed. The
/// launch opens the binary with `folder` so the workspace is right there.
/// Err means: not installed, or it never came up.
pub async fn connect_or_launch(exe: &Path, folder: Option<&Path>) -> Result<Client> {
    if let Ok(client) = Client::connect().await {
        return Ok(client);
    }
    let mut command = std::process::Command::new(exe);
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
        .with_context(|| format!("'{}' failed to start", exe.display()))?;

    let deadline = std::time::Instant::now() + LAUNCH_DEADLINE;
    loop {
        if std::time::Instant::now() >= deadline {
            return Err(anyhow!("warp-agent did not open its door within 15 s"));
        }
        if let Ok(client) = Client::connect().await {
            return Ok(client);
        }
        tokio::time::sleep(Duration::from_millis(300)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::net::TcpListener;

    /// A door-speaking mock: auth, then canned command answers.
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
                let mut line = String::new();
                if reader.read_line(&mut line).await.unwrap() == 0 {
                    return;
                }
                let request: Value = serde_json::from_str(line.trim()).unwrap();
                let cmd = request
                    .get("cmd")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                let id = request
                    .get("id")
                    .and_then(Value::as_u64)
                    .unwrap_or_default();
                let Some((_, answer)) = answers.iter().find(|(name, _)| *name == cmd) else {
                    continue;
                };
                let mut frame = answer.clone();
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

    #[tokio::test]
    async fn client_roundtrips_commands() {
        let (port, door) = mock_door(vec![
            ("ping", json!({"version": 3})),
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
        std::fs::write(dir.path().join("ipc.token"), "test-token\n").unwrap();
        std::fs::write(dir.path().join("ipc.port"), format!("{port}\n")).unwrap();
        let mut client = Client::connect_in(dir.path()).await.unwrap();
        assert!(client.request("ping", json!({})).await.is_ok());
        let catalog = client.models("opencode", false).await.unwrap();
        assert_eq!(catalog.harnesses.len(), 2);
        assert_eq!(catalog.models.len(), 2);
        assert_eq!(catalog.variants_for("opencode", "a/x"), ["low", "high"]);
        assert_eq!(client.protocol_version().await.unwrap(), 3);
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
            // subscribe ack
            let mut line = String::new();
            reader.read_line(&mut line).await.unwrap();
            let request: Value = serde_json::from_str(line.trim()).unwrap();
            write_half
                .write_all(
                    format!(
                        "{}\n",
                        json!({"id": request["id"], "ok": true, "subscription": "run-2"})
                    )
                    .as_bytes(),
                )
                .await
                .unwrap();
            // run-prompt: push one permission frame, then the final answer
            let mut line = String::new();
            reader.read_line(&mut line).await.unwrap();
            let request: Value = serde_json::from_str(line.trim()).unwrap();
            let id = request.get("id").and_then(Value::as_u64).unwrap_or(3);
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
            write_half
                .write_all(
                    format!("{}\n", json!({"id": id, "ok": true, "text": "done"})).as_bytes(),
                )
                .await
                .unwrap();
        });

        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("ipc.token"), "test-token\n").unwrap();
        std::fs::write(dir.path().join("ipc.port"), format!("{port}\n")).unwrap();
        let mut client = Client::connect_in(dir.path()).await.unwrap();
        let (_cancel_tx, cancel_rx) = async_channel::bounded(1);
        let mut approvals = Vec::new();
        let answer = client
            .run_prompt_with_harness_events(
                "general",
                "hello",
                &ModelChoice::default(),
                true,
                |_| {},
                |event| approvals.push(event),
                cancel_rx,
            )
            .await
            .unwrap();
        assert_eq!(answer, "done");
        assert_eq!(approvals.len(), 1);
        assert_eq!(approvals[0]["type"], "permission-asked");
        assert_eq!(approvals[0]["session"], "ses_1");
        let _ = client.reader.get_mut().shutdown().await;
        let _ = door.await;
    }

    /// A run the door settles before the model writes anything is retried
    /// once: the empty answer is the add-time-idle race, not a failed
    /// request, and the retry usually lands the real text.
    #[tokio::test]
    async fn an_empty_answer_is_retried_once() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let runs = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let seen = runs.clone();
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
                let mut line = String::new();
                if reader.read_line(&mut line).await.unwrap() == 0 {
                    return;
                }
                let request: Value = serde_json::from_str(line.trim()).unwrap();
                if request.get("cmd").and_then(Value::as_str) != Some(cmd::RUN_PROMPT) {
                    continue;
                }
                // the first run is settled with no text at all: a session
                // that read idle the moment it was added
                let nth = seen.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
                let text = if nth == 1 { "" } else { "hello" };
                let answer = json!({"id": request["id"], "ok": true, "text": text});
                write_half
                    .write_all(format!("{answer}\n").as_bytes())
                    .await
                    .unwrap();
            }
        });

        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("ipc.token"), "test-token\n").unwrap();
        std::fs::write(dir.path().join("ipc.port"), format!("{port}\n")).unwrap();
        let mut client = Client::connect_in(dir.path()).await.unwrap();
        let (_cancel_tx, cancel_rx) = async_channel::bounded(1);
        let answer = client
            .run_prompt_with_harness_events(
                "general",
                "hello",
                &ModelChoice::default(),
                true,
                |_| {},
                |_| {},
                cancel_rx,
            )
            .await
            .expect("the retry answers with the model's text");
        assert_eq!(answer, "hello");
        assert_eq!(
            runs.load(std::sync::atomic::Ordering::SeqCst),
            2,
            "one empty answer is retried once"
        );
        let _ = client.reader.get_mut().shutdown().await;
        let _ = door.await;
    }

    /// A cancelled run must settle even when the door never answers: the
    /// cancel frame is fire-and-forget, so the client owns the deadline.
    #[tokio::test]
    async fn a_cancelled_run_settles_when_the_door_stays_silent() {
        let (port, door) = mock_door(vec![]).await;
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("ipc.token"), "test-token\n").unwrap();
        std::fs::write(dir.path().join("ipc.port"), format!("{port}\n")).unwrap();
        let mut client = Client::connect_in(dir.path()).await.unwrap();
        let (cancel_tx, cancel_rx) = async_channel::bounded(1);
        let canceller = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(40)).await;
            let _ = cancel_tx.send(()).await;
        });

        let started = std::time::Instant::now();
        let error = client
            .run_prompt_with_grace(
                "general",
                "hello",
                &ModelChoice::default(),
                true,
                |_| {},
                |_| {},
                cancel_rx,
                Duration::from_millis(120),
            )
            .await
            .expect_err("a silent door must not hold the run open");
        assert!(
            format!("{error:#}").contains("answer the cancel"),
            "{error:#}"
        );
        assert!(started.elapsed() < Duration::from_secs(2));
        canceller.await.unwrap();
        let _ = client.reader.get_mut().shutdown().await;
        let _ = door.await;
    }

    #[test]
    fn legacy_models_answer_maps_to_the_requested_harness() {
        let catalog = catalog_from_answer(&json!({"models": ["a/x", "b/y"]}), "dsh");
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
}
