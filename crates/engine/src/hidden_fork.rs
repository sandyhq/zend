//! A hidden fork of a chat (plans/improve-prompt, D3-D8; ADR 0009): one
//! instruction run on a native copy of a Pi chat's session, with the chat's
//! own model, settings, system prompt and tool list, so the provider's cache
//! of that chat serves it, and nothing of it is left anywhere.
//!
//! It is no chat. It runs through the harness registry, as titles do
//! ([`crate::titles`]), never through the workspace's chats: no row, doc,
//! child event, sidebar entry or session-index entry is ever made. Each run
//! owns a private scope, `<data>/hidden-forks/<uuid>/`, holding Pi's copy,
//! its cut, the kept file, its session folder and Zend's tool list; the
//! scope goes once the Pi process has shut down, on every way out.
//!
//! The run is strict ([`zend_proto::NativeFork::strict`]): a copy, cut or reopen
//! that fails is its error, and nothing is submitted. Every tool call is
//! blocked by the harness's guard; Zend's own tools are read here, in the
//! engine's process, into a file the bridge registers them from, so the
//! fork holds no Zend token or server.
//!
//! The one instruction is the caller's: Improve prompt's fixed words with
//! the draft in them, Suggest titles' own. [`HiddenForks::available`] says,
//! without running anything, what [`HiddenForks::run`] would refuse.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use futures::StreamExt;
use serde_json::{Value, json};
use zend_harness::CancellationToken;
use zend_proto::{AgentEvent, DoneStatus, HarnessId, RunRequest};

use crate::doc_host::DocHost;
use crate::registry::HarnessRegistry;
use crate::sessions::SessionsEngine;
use crate::workspace_host::WorkspaceHost;

/// How long a hidden fork may take, start to reply (D8).
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(120);
/// The longest reply a hidden fork returns, in bytes (D8).
pub const DEFAULT_MAX_BYTES: usize = 20_000;
/// How long a run that ended is given to shut its Pi down before its scope
/// goes anyway.
const SHUTDOWN_WAIT: Duration = Duration::from_secs(30);
/// How long the engine's own MCP endpoint may take to list its tools.
const TOOL_LIST_WAIT: Duration = Duration::from_secs(15);
/// Set to `1` when the engine starts, it serves the measurement probe
/// ([`zend_rpc::methods::HIDDEN_FORK_PROBE`]) to this device's owner.
pub const PROBE_ENV: &str = "ZEND_HIDDEN_FORK_PROBE";
/// The folder, in the engine's data, that holds the runs' scopes.
pub const SCOPES_DIR: &str = "hidden-forks";

/// One hidden fork: `instruction` is the fork's one user turn.
pub struct HiddenForkRequest<'a> {
    pub chat_id: &'a str,
    pub instruction: &'a str,
    /// The whole run's limit, startup included ([`DEFAULT_TIMEOUT`]).
    pub timeout: Duration,
    /// A longer reply is [`HiddenForkError::TooLong`] ([`DEFAULT_MAX_BYTES`]).
    pub max_bytes: usize,
    /// Cancelled: the run ends ([`HiddenForkError::Cancelled`]), leaving nothing.
    pub cancel: CancellationToken,
}

/// What the fork answered.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HiddenForkReply {
    pub text: String,
    /// The raw usage of the fork's first own request; `None` when its
    /// session recorded none.
    pub usage: Option<ForkUsage>,
}

/// Tokens of the fork's first own request, as the provider counted them
/// (read from the fork's session file, cache not folded into input).
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ForkUsage {
    pub input: u64,
    pub cache_read: u64,
    pub cache_write: u64,
}

/// Why a chat can't be forked hidden: `reason` a stable code, `message`
/// the words for a person.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Refusal {
    /// `unknown_chat`, `remote_unpaired`, `not_pi`, `provider_switched`,
    /// `rewound`, `no_turn`, `not_native`, `no_session`, `sandboxed`,
    /// `peer_confined`, `source_running`, `no_tool_list`.
    pub reason: &'static str,
    pub message: String,
}

impl Refusal {
    fn new(reason: &'static str, message: impl Into<String>) -> Self {
        Self { reason, message: message.into() }
    }
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HiddenForkError {
    /// The chat can't be forked hidden; nothing started.
    Refused(Refusal),
    /// A hidden fork of this chat is running.
    Busy,
    Timeout,
    Cancelled,
    /// The reply was longer than `max_bytes` (its length in bytes).
    TooLong { bytes: usize },
    /// The device hosting the chat could not be reached (remote forks).
    Unreachable(String),
    /// The run failed (a copy, cut or reopen that failed among them).
    Failed(String),
}

impl HiddenForkError {
    /// A stable code: the refusal's reason, else the variant's name.
    pub fn code(&self) -> &str {
        match self {
            HiddenForkError::Refused(refusal) => refusal.reason,
            HiddenForkError::Busy => "busy",
            HiddenForkError::Timeout => "timeout",
            HiddenForkError::Cancelled => "cancelled",
            HiddenForkError::TooLong { .. } => "too_long",
            HiddenForkError::Unreachable(_) => "unreachable",
            HiddenForkError::Failed(_) => "failed",
        }
    }
}

impl std::fmt::Display for HiddenForkError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            HiddenForkError::Refused(refusal) => f.write_str(&refusal.message),
            HiddenForkError::Busy => f.write_str("A hidden fork of this chat is running"),
            HiddenForkError::Timeout => f.write_str("The hidden fork took too long"),
            HiddenForkError::Cancelled => f.write_str("The hidden fork was cancelled"),
            HiddenForkError::TooLong { bytes } => write!(f, "The reply is too long ({bytes} bytes)"),
            HiddenForkError::Unreachable(why) => write!(f, "The chat's device can't be reached: {why}"),
            HiddenForkError::Failed(why) => write!(f, "The hidden fork failed: {why}"),
        }
    }
}

impl std::error::Error for HiddenForkError {}

/// The engine's hidden forks: one running per chat at a time.
#[derive(Clone)]
pub struct HiddenForks {
    inner: Arc<Inner>,
}

struct Inner {
    sessions: SessionsEngine,
    doc_host: DocHost,
    workspace: WorkspaceHost,
    registry: Arc<HarnessRegistry>,
    plugins: crate::plugins::Plugins,
    scopes: PathBuf,
    /// The chats a hidden fork runs on, with the token that ends it.
    running: Mutex<HashMap<String, CancellationToken>>,
}

/// What a fork starts from: the source's session, where it ran, its
/// next-turn settings and where Zend's tools are read.
struct Source {
    mark: zend_doc::NativeForkMark,
    cwd: String,
    config: Option<zend_proto::ChatConfig>,
    mcp: Option<(Arc<zend_mcp::http::McpHttpServer>, zend_mcp::Origin)>,
}

impl HiddenForks {
    pub fn new(
        sessions: SessionsEngine,
        doc_host: DocHost,
        workspace: WorkspaceHost,
        registry: Arc<HarnessRegistry>,
        plugins: crate::plugins::Plugins,
        data_dir: &Path,
    ) -> Self {
        let scopes = data_dir.join(SCOPES_DIR);
        // Scopes a killed engine left: no run of this process owns them.
        if let Ok(entries) = std::fs::read_dir(&scopes) {
            for entry in entries.flatten() {
                let _ = std::fs::remove_dir_all(entry.path());
            }
        }
        Self {
            inner: Arc::new(Inner {
                sessions,
                doc_host,
                workspace,
                registry,
                plugins,
                scopes,
                running: Mutex::new(HashMap::new()),
            }),
        }
    }

    /// The folder holding the runs' scopes (empty while none runs).
    pub fn scopes_dir(&self) -> &Path {
        &self.inner.scopes
    }

    /// What [`Self::run`] would refuse `chat_id` for; runs nothing.
    pub fn available(&self, chat_id: &str) -> Result<(), Refusal> {
        if lock(&self.inner.running).contains_key(chat_id) {
            // (A fork running is no refusal: the chat is fine, the run is busy.)
            return Ok(());
        }
        self.inner.source(chat_id).map(drop)
    }

    /// Whether a hidden fork of `chat_id` is running.
    pub fn running(&self, chat_id: &str) -> bool {
        lock(&self.inner.running).contains_key(chat_id)
    }

    /// End the hidden fork running on `chat_id`, if one is: its `run`
    /// returns [`HiddenForkError::Cancelled`].
    pub fn cancel(&self, chat_id: &str) -> bool {
        match lock(&self.inner.running).get(chat_id) {
            Some(token) => {
                token.cancel();
                true
            }
            None => false,
        }
    }

    /// Run `req.instruction` as the one turn of a hidden fork of
    /// `req.chat_id` and return its reply.
    pub async fn run(&self, req: HiddenForkRequest<'_>) -> Result<HiddenForkReply, HiddenForkError> {
        let source = self.inner.source(req.chat_id).map_err(HiddenForkError::Refused)?;
        let cancel = req.cancel.child_token();
        {
            let mut running = lock(&self.inner.running);
            if running.contains_key(req.chat_id) {
                return Err(HiddenForkError::Busy);
            }
            running.insert(req.chat_id.to_owned(), cancel.clone());
        }
        let _running = Running { inner: &self.inner, chat_id: req.chat_id };
        let deadline = tokio::time::Instant::now() + req.timeout;
        let scope = Scope::make(&self.inner.scopes).map_err(|e| HiddenForkError::Failed(format!("its scope: {e}")))?;
        let outcome = self.inner.fork(&req, source, &scope, &cancel, deadline).await;
        scope.close().await;
        outcome
    }
}

/// Takes the chat off the running forks when its run ends, however it ends.
struct Running<'a> {
    inner: &'a Inner,
    chat_id: &'a str,
}

impl Drop for Running<'_> {
    fn drop(&mut self) {
        lock(&self.inner.running).remove(self.chat_id);
    }
}

/// A run's private folder, and the lease its Pi holds until it is reaped:
/// the folder goes only once that lease is free ([`Self::close`]), or, if the
/// run is dropped first, from a task that waits for it.
struct Scope {
    path: PathBuf,
    lease: Arc<tokio::sync::RwLock<()>>,
    closed: bool,
}

impl Scope {
    fn make(root: &Path) -> std::io::Result<Self> {
        let path = root.join(uuid::Uuid::new_v4().to_string());
        std::fs::create_dir_all(&path)?;
        // Canonical: Pi names its files by it, and the harness compares.
        let path = std::fs::canonicalize(&path)?;
        Ok(Self { path, lease: Arc::new(tokio::sync::RwLock::new(())), closed: false })
    }

    /// The run's lease; the scope stays while one is held.
    async fn lease(&self) -> Arc<tokio::sync::OwnedRwLockReadGuard<()>> {
        Arc::new(self.lease.clone().read_owned().await)
    }

    /// Wait for the run's Pi to be shut down, then remove the folder.
    async fn close(mut self) {
        self.closed = true;
        wait_and_remove(self.lease.clone(), self.path.clone()).await;
    }
}

impl Drop for Scope {
    fn drop(&mut self) {
        if self.closed {
            return;
        }
        let (lease, path) = (self.lease.clone(), self.path.clone());
        match tokio::runtime::Handle::try_current() {
            Ok(runtime) => {
                runtime.spawn(wait_and_remove(lease, path));
            }
            Err(_) => {
                let _ = std::fs::remove_dir_all(&path);
            }
        }
    }
}

async fn wait_and_remove(lease: Arc<tokio::sync::RwLock<()>>, path: PathBuf) {
    if tokio::time::timeout(SHUTDOWN_WAIT, lease.write()).await.is_err() {
        tracing::warn!(scope = %path.display(), "hidden fork: Pi did not shut down in time; its scope goes anyway");
    }
    if let Err(error) = std::fs::remove_dir_all(&path)
        && error.kind() != std::io::ErrorKind::NotFound
    {
        tracing::warn!(scope = %path.display(), %error, "hidden fork: its scope could not be removed");
    }
}

impl Inner {
    /// The source of a hidden fork of `chat_id`, or why there is none (D3).
    fn source(&self, chat_id: &str) -> Result<Source, Refusal> {
        let row = match self.workspace.chat(chat_id) {
            Ok(Some(row)) => row,
            Ok(None) => return Err(Refusal::new("unknown_chat", format!("There is no chat {chat_id}"))),
            Err(error) => {
                return Err(Refusal::new("unknown_chat", format!("Chat {chat_id} can't be read: {error}")));
            }
        };
        if row.device_id != self.workspace.device_id() {
            return Err(Refusal::new(
                "remote_unpaired",
                "This chat runs on another device, which is not a paired server",
            ));
        }
        let pi = HarnessId::Pi.as_str();
        let harness = row
            .config
            .as_ref()
            .map(|config| config.harness.as_str().to_owned())
            .or_else(|| row.harness_session_harness.clone());
        if harness.as_deref() != Some(pi) {
            return Err(Refusal::new(
                "not_pi",
                format!("Only a Pi chat can be forked hidden; this one runs {}", harness.as_deref().unwrap_or("no provider yet")),
            ));
        }
        if self.sessions.chat_sandbox(chat_id).is_some() {
            return Err(Refusal::new("sandboxed", "This chat runs sandboxed, and a hidden fork can't"));
        }
        if self.sessions.turn_in_flight(chat_id) {
            return Err(Refusal::new("source_running", "The chat is working; try again once its turn has ended"));
        }
        let doc = self
            .doc_host
            .open(chat_id)
            .map_err(|e| Refusal::new("no_turn", format!("The chat's transcript can't be read: {e}")))?;
        let entries = doc
            .doc()
            .read_entries()
            .map_err(|e| Refusal::new("no_turn", format!("The chat's transcript can't be read: {e}")))?;
        let copied = entries
            .iter()
            .rposition(|entry| {
                entry.role == zend_doc::MessageRole::Assistant
                    && entry.status == Some(zend_doc::MessageStatus::Complete)
            })
            .map(|at| at + 1)
            .ok_or_else(|| Refusal::new("no_turn", "The chat has no finished turn yet"))?;
        let mark = crate::native_fork::mark(&row, doc.doc(), &entries, copied).map_err(mark_refusal)?;
        let cwd = session_cwd(Path::new(&mark.session_file)).map_err(|why| {
            Refusal::new("no_session", format!("The chat's Pi session can't be read: {why}"))
        })?;
        let folder = Path::new(&cwd);
        if crate::confined::holds(folder) || self.sessions.in_peer_copy(folder) {
            return Err(Refusal::new(
                "peer_confined",
                "The chat works in a folder whose agents run confined, and a hidden fork can't",
            ));
        }
        let waits = self.registry.resolve(HarnessId::Pi).is_ok_and(|h| h.wakes_on_background());
        let mcp = self
            .sessions
            .hidden_fork_mcp(chat_id, HarnessId::Pi, waits)
            .map_err(|why| Refusal::new("no_tool_list", format!("Zend's tool list for this chat can't be read: {why}")))?;
        Ok(Source { mark, cwd, config: row.config, mcp })
    }

    async fn fork(
        &self,
        req: &HiddenForkRequest<'_>,
        source: Source,
        scope: &Scope,
        cancel: &CancellationToken,
        deadline: tokio::time::Instant,
    ) -> Result<HiddenForkReply, HiddenForkError> {
        // Zend's tools, as a run of this chat gets them, into the scope.
        let zend_tools = match &source.mcp {
            Some((endpoint, origin)) => {
                let read = tokio::select! {
                    biased;
                    _ = cancel.cancelled() => return Err(HiddenForkError::Cancelled),
                    _ = tokio::time::sleep_until(deadline) => return Err(HiddenForkError::Timeout),
                    read = read_zend_tools(endpoint, origin.clone()) => read,
                };
                let snapshot = read.map_err(|why| {
                    HiddenForkError::Refused(Refusal::new(
                        "no_tool_list",
                        format!("Zend's tool list for this chat can't be read: {why}"),
                    ))
                })?;
                let file = scope.path.join("zend-tools.json");
                std::fs::write(&file, serde_json::to_vec(&snapshot).unwrap_or_default())
                    .map_err(|e| HiddenForkError::Failed(format!("Zend's tool list: {e}")))?;
                Some(file.display().to_string())
            }
            None => None,
        };
        let config = source.config.as_ref();
        let mut request = RunRequest {
            prompt: zend_proto::invocation::harness_prompt(req.instruction, HarnessId::Pi),
            harness: Some(HarnessId::Pi),
            model: config.and_then(|c| c.model.clone()),
            reasoning: config.and_then(|c| c.reasoning),
            model_options: config.map(|c| c.model_options.clone()).unwrap_or_default(),
            cwd: source.cwd.clone(),
            sandbox: config.map(|c| c.sandbox).unwrap_or(zend_proto::SandboxLevel::WorkspaceWrite),
            auto_approve: false,
            access: config.map(|c| c.access).unwrap_or_default(),
            plan: config.is_some_and(|c| c.plan),
            resume: None,
            attachments: Vec::new(),
            worktree: None,
            mcp: None,
            extra_mcp: self.plugins.native_mcp_servers(),
            env: Default::default(),
            instructions: self.plugins.agents().instructions_for(HarnessId::Pi, req.chat_id).await,
            fork_from: Some(zend_proto::NativeFork {
                session_id: source.mark.session_id.clone(),
                session_file: source.mark.session_file.clone(),
                leaf: source.mark.leaf.clone(),
                fallback_prompt: String::new(),
                strict: true,
                hidden: Some(zend_proto::HiddenRun { scope: scope.path.display().to_string(), zend_tools }),
            }),
        };
        // The host's spawn env (a Cloud device's credentials, a plugin's
        // account pin), as for a run of the chat.
        self.registry
            .prepare_run(HarnessId::Pi, Some(req.chat_id), &mut request)
            .await
            .map_err(|e| HiddenForkError::Failed(format!("preparing Pi: {e}")))?;
        let harness = self
            .registry
            .resolve(HarnessId::Pi)
            .map_err(|e| HiddenForkError::Failed(format!("Pi: {e}")))?;
        // Held for the run: an update of Pi waits for it.
        let _update_lease = self.registry.execution_lease(HarnessId::Pi).await;
        let (steer_tx, steering) = tokio::sync::mpsc::channel(1);
        let interrupt = CancellationToken::new();
        let _interrupt_on_drop = interrupt.clone().drop_guard();
        let controls = zend_harness::RunControls {
            realtime: None,
            execution_lease: Some(scope.lease().await),
            request_input: Box::new(|_| {
                let (tx, rx) = tokio::sync::oneshot::channel();
                let _ = tx.send(Vec::new());
                rx
            }),
            steering,
            interrupt: interrupt.clone(),
            turn: Default::default(),
            sandbox: None,
        };
        let started = tokio::select! {
            biased;
            _ = cancel.cancelled() => return Err(HiddenForkError::Cancelled),
            _ = tokio::time::sleep_until(deadline) => return Err(HiddenForkError::Timeout),
            started = harness.run(request, controls) => started,
        };
        let mut stream = started.map_err(|e| HiddenForkError::Failed(e.to_string()))?;
        let mut text = String::new();
        let mut session_file = None;
        let mut failure = None;
        let ended = loop {
            let event = tokio::select! {
                biased;
                _ = cancel.cancelled() => break Err(HiddenForkError::Cancelled),
                _ = tokio::time::sleep_until(deadline) => break Err(HiddenForkError::Timeout),
                event = stream.next() => event,
            };
            match event {
                None => break Err(HiddenForkError::Failed("Pi's run ended without a reply".into())),
                Some(Err(error)) => break Err(HiddenForkError::Failed(error.to_string())),
                Some(Ok(AgentEvent::TextDelta { text: delta })) => {
                    text.push_str(&delta);
                    if text.len() > req.max_bytes.saturating_mul(2).max(req.max_bytes + 4096) {
                        // Far past the limit: no reason to let it write on.
                        break Err(HiddenForkError::TooLong { bytes: text.len() });
                    }
                }
                Some(Ok(AgentEvent::NativeTurn { session_file: file, .. })) => session_file = Some(file),
                Some(Ok(AgentEvent::Error { message })) => failure = Some(message),
                Some(Ok(AgentEvent::Done { status, error, .. })) => {
                    break match status {
                        DoneStatus::Completed => Ok(()),
                        other => Err(HiddenForkError::Failed(
                            error.or(failure.take()).unwrap_or_else(|| format!("Pi's run ended {other:?}")),
                        )),
                    };
                }
                Some(Ok(_)) => {}
            }
        };
        // End the run: the interrupt, then no more steering; the stream
        // dropped, its Pi shuts down and frees the scope's lease.
        interrupt.cancel();
        drop(steer_tx);
        drop(stream);
        ended?;
        // Usage is read once that Pi is gone, from the fork's own file in the scope.
        let _ = tokio::time::timeout(SHUTDOWN_WAIT, scope.lease.write()).await;
        let usage = session_file
            .as_deref()
            .map(Path::new)
            .filter(|file| file.starts_with(&scope.path))
            .and_then(first_own_usage);
        let text = text.trim().to_owned();
        if text.len() > req.max_bytes {
            return Err(HiddenForkError::TooLong { bytes: text.len() });
        }
        Ok(HiddenForkReply { text, usage })
    }
}

/// A [`crate::native_fork::mark`] refusal as a [`Refusal`].
fn mark_refusal(words: &'static str) -> Refusal {
    let reason = match words {
        "the source's session isn't Pi's" => "not_pi",
        "the source changed provider" => "provider_switched",
        "the source was rewound or moved" => "rewound",
        "the source has no session" | "the fork copies no turn of the source's own" | "the copied turn left no mark" => {
            "no_turn"
        }
        _ => "not_native",
    };
    let message = match reason {
        "not_pi" => "This chat's session isn't Pi's".to_owned(),
        "provider_switched" => "This chat changed provider, so its Pi session doesn't hold it all".to_owned(),
        "rewound" => "This chat was rewound or moved, so its Pi session doesn't match it".to_owned(),
        "no_turn" => "The chat has no finished Pi turn to fork".to_owned(),
        _ => format!("The chat's Pi session doesn't match its transcript: {words}"),
    };
    Refusal::new(reason, message)
}

/// The folder a Pi session ran in: its header's `cwd`.
fn session_cwd(file: &Path) -> Result<String, String> {
    use std::io::BufRead;
    let opened = std::fs::File::open(file).map_err(|e| format!("{}: {e}", file.display()))?;
    let mut header = String::new();
    std::io::BufReader::new(opened)
        .read_line(&mut header)
        .map_err(|e| format!("{}: {e}", file.display()))?;
    let header: Value = serde_json::from_str(&header).map_err(|e| format!("{}: {e}", file.display()))?;
    header["cwd"]
        .as_str()
        .filter(|cwd| !cwd.is_empty())
        .map(str::to_owned)
        .ok_or_else(|| format!("{} names no folder", file.display()))
}

/// The raw usage of the first assistant message after the fork's own user
/// turn (the last user message in its file), as Pi wrote it (D6).
fn first_own_usage(file: &Path) -> Option<ForkUsage> {
    let text = std::fs::read_to_string(file).ok()?;
    let messages: Vec<Value> = text
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter(|entry| entry["type"] == "message")
        .map(|entry| entry["message"].clone())
        .collect();
    let own = messages.iter().rposition(|m| m["role"] == "user")?;
    let usage = messages[own + 1..].iter().find(|m| m["role"] == "assistant")?.get("usage")?;
    let count = |key: &str| usage.get(key).and_then(Value::as_u64);
    Some(ForkUsage {
        input: count("input")?,
        cache_read: count("cacheRead").unwrap_or(0),
        cache_write: count("cacheWrite").unwrap_or(0),
    })
}

/// Zend's MCP instructions and tool list for `origin`, as the engine's own
/// endpoint serves them to a run of that chat: `{name, instructions, tools}`,
/// the bridge's snapshot. Read through a grant of its own, dropped (and so
/// revoked) once read: no token leaves this process.
async fn read_zend_tools(endpoint: &zend_mcp::http::McpHttpServer, origin: zend_mcp::Origin) -> Result<Value, String> {
    let grant = endpoint.grant(origin).map_err(|e| format!("no grant: {e}"))?;
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(TOOL_LIST_WAIT)
        .build()
        .map_err(|e| e.to_string())?;
    let url = endpoint.url();
    let call = |id: u64, method: &'static str, params: Value| {
        let request = client
            .post(&url)
            .bearer_auth(grant.token())
            .header("accept", "application/json, text/event-stream")
            .json(&json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}));
        async move {
            let reply: Value = request
                .send()
                .await
                .and_then(reqwest::Response::error_for_status)
                .map_err(|e| format!("{method}: {e}"))?
                .json()
                .await
                .map_err(|e| format!("{method}: {e}"))?;
            match reply.get("result") {
                Some(result) => Ok(result.clone()),
                None => Err(format!("{method}: {}", reply["error"]["message"].as_str().unwrap_or("no result"))),
            }
        }
    };
    let init = call(
        1,
        "initialize",
        json!({"protocolVersion": "2024-11-05", "capabilities": {}, "clientInfo": {"name": "zend-hidden-fork", "version": "1"}}),
    )
    .await?;
    let listed = call(2, "tools/list", json!({})).await?;
    let tools = listed.get("tools").filter(|t| t.is_array()).cloned().ok_or("tools/list: no tools")?;
    drop(grant);
    Ok(json!({
        "name": "zend",
        "instructions": init.get("instructions").and_then(Value::as_str).unwrap_or_default(),
        "tools": tools,
    }))
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mark_refusals_have_their_reasons() {
        assert_eq!(mark_refusal("the source's session isn't Pi's").reason, "not_pi");
        assert_eq!(mark_refusal("the source changed provider").reason, "provider_switched");
        assert_eq!(mark_refusal("the source was rewound or moved").reason, "rewound");
        assert_eq!(mark_refusal("the source has no session").reason, "no_turn");
        assert_eq!(mark_refusal("the fork cuts inside a turn").reason, "not_native");
    }

    #[test]
    fn usage_is_the_first_reply_after_the_last_user_turn() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("s.jsonl");
        let lines = [
            json!({"type": "session", "cwd": "/w"}),
            json!({"type": "message", "message": {"role": "user"}}),
            json!({"type": "message", "message": {"role": "assistant", "usage": {"input": 9, "cacheRead": 9, "cacheWrite": 9}}}),
            json!({"type": "message", "message": {"role": "user"}}),
            json!({"type": "message", "message": {"role": "toolResult"}}),
            json!({"type": "message", "message": {"role": "assistant", "usage": {"input": 3, "cacheRead": 1000, "cacheWrite": 7}}}),
            json!({"type": "message", "message": {"role": "assistant", "usage": {"input": 1, "cacheRead": 1, "cacheWrite": 1}}}),
        ];
        std::fs::write(&file, lines.iter().map(|l| format!("{l}\n")).collect::<String>()).unwrap();
        assert_eq!(first_own_usage(&file), Some(ForkUsage { input: 3, cache_read: 1000, cache_write: 7 }));
        assert_eq!(session_cwd(&file).unwrap(), "/w");
    }
}
