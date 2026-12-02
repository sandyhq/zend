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
/// The longest a caller may give a hidden fork; longer is clamped (F6).
pub const MAX_TIMEOUT: Duration = Duration::from_secs(600);
/// The longest reply a caller may ask for, in bytes; more is clamped (F6).
pub const MAX_BYTES: usize = 1 << 20;
/// Hidden forks running at once on this device; one more is busy (F5).
pub const MAX_RUNNING: usize = 3;
/// The largest source session a hidden fork copies, in bytes (F5).
pub const MAX_SOURCE_BYTES: u64 = 20 << 20;
/// After this long a run's Pi still shutting down is logged; its scope
/// goes only once it is reaped.
const SHUTDOWN_WARN: Duration = Duration::from_secs(30);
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
    /// `peer_confined`, `source_running`, `no_tool_list`, `too_big` (a
    /// session over [`MAX_SOURCE_BYTES`]), `pi_unavailable` (Pi can't run
    /// here), `invalid_instruction` (one starting with `/`, which Pi would
    /// take as a command; `run` only).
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
    /// The fork's Pi would compact: the session needs more than the model's
    /// window leaves (code `too_big`). Its reply is not returned.
    TooBig(String),
    /// The fork's agent started a tool, which the guard should have made
    /// impossible: the run ends with no text (code `tool_attempted`).
    ToolAttempted(String),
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
            HiddenForkError::TooBig(_) => "too_big",
            HiddenForkError::ToolAttempted(_) => "tool_attempted",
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
            HiddenForkError::TooBig(why) => write!(f, "The chat is too big for a hidden fork: {why}"),
            HiddenForkError::ToolAttempted(why) => write!(f, "The hidden fork failed: {why}"),
        }
    }
}

impl std::error::Error for HiddenForkError {}

/// The engine's hidden forks: one running per chat at a time, at most
/// [`MAX_RUNNING`] on the device.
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

/// What the run's task owns of the caller's request.
struct Order {
    chat_id: String,
    instruction: String,
    max_bytes: usize,
    deadline: tokio::time::Instant,
    cancel: CancellationToken,
}

/// The scopes a killed engine left in `data_dir`, listed before this
/// engine runs any fork: removed only once the leftover agents' sweep has
/// ended the Pi that may still write there
/// ([`zend_harness::process::registry::sweep_in_background_then`]). A
/// `hidden-forks` that is not a folder of its own (a link) is left alone.
pub fn leftover_scopes(data_dir: &Path) -> Vec<PathBuf> {
    let root = data_dir.join(SCOPES_DIR);
    match std::fs::symlink_metadata(&root) {
        Ok(meta) if meta.is_dir() => std::fs::read_dir(&root)
            .map(|entries| entries.flatten().map(|entry| entry.path()).collect())
            .unwrap_or_default(),
        _ => Vec::new(),
    }
}

/// Remove `scopes` ([`leftover_scopes`]); a link among them is removed
/// as a link, never followed.
pub fn remove_scopes(scopes: Vec<PathBuf>) {
    for scope in scopes {
        let removed = match std::fs::symlink_metadata(&scope) {
            Ok(meta) if meta.is_dir() => std::fs::remove_dir_all(&scope),
            Ok(_) => std::fs::remove_file(&scope),
            Err(_) => continue,
        };
        if let Err(error) = removed {
            tracing::warn!(scope = %scope.display(), %error, "hidden fork: a left scope could not be removed");
        }
    }
}

impl HiddenForks {
    /// The scopes a killed engine left are not removed here: see
    /// [`leftover_scopes`], which the engine sweeps after its agents.
    pub fn new(
        sessions: SessionsEngine,
        doc_host: DocHost,
        workspace: WorkspaceHost,
        registry: Arc<HarnessRegistry>,
        plugins: crate::plugins::Plugins,
        data_dir: &Path,
    ) -> Self {
        Self {
            inner: Arc::new(Inner {
                sessions,
                doc_host,
                workspace,
                registry,
                plugins,
                scopes: data_dir.join(SCOPES_DIR),
                running: Mutex::new(HashMap::new()),
            }),
        }
    }

    /// The folder holding the runs' scopes (empty while none runs).
    pub fn scopes_dir(&self) -> &Path {
        &self.inner.scopes
    }

    /// What [`Self::run`] would refuse `chat_id` for; runs nothing and
    /// waits for nothing. A fork running is no refusal: the chat is fine,
    /// the run is busy. [`Self::preflight`] also reads Zend's tool list.
    pub fn available(&self, chat_id: &str) -> Result<(), Refusal> {
        self.inner.checked(chat_id).map(drop)
    }

    /// [`Self::available`], and Zend's tool list for the chat read as the
    /// run reads it (no scope made, nothing started): what `run` refuses
    /// before its Pi starts, this refuses for the same reason.
    pub async fn preflight(&self, chat_id: &str) -> Result<(), Refusal> {
        let source = self.inner.checked(chat_id)?;
        if let Some((endpoint, origin)) = &source.mcp {
            read_zend_tools(endpoint, origin.clone()).await.map_err(no_tool_list)?;
        }
        Ok(())
    }

    /// Whether a hidden fork of `chat_id` is running (until its Pi is
    /// reaped and its scope gone).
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
    /// `req.chat_id` and return its reply. The run is a task of its own:
    /// dropping this future cancels it, and the task still ends its Pi,
    /// waits until it is reaped and removes the scope before the chat's
    /// slot frees.
    pub async fn run(&self, req: HiddenForkRequest<'_>) -> Result<HiddenForkReply, HiddenForkError> {
        if req.instruction.trim_start().starts_with('/') {
            return Err(HiddenForkError::Refused(Refusal::new(
                "invalid_instruction",
                "A hidden fork's instruction can't start with \"/\": Pi would take it as a command",
            )));
        }
        let source = self.inner.checked(req.chat_id).map_err(HiddenForkError::Refused)?;
        let cancel = req.cancel.child_token();
        let slot = Slot::take(&self.inner, req.chat_id, cancel.clone())?;
        // Alone with the source while its session file is copied: no run
        // of it starts meanwhile, and none is on its way.
        let hold = self.inner.sessions.try_hold_idle(req.chat_id).ok_or_else(|| {
            HiddenForkError::Refused(Refusal::new(
                "source_running",
                "The chat is working; try again once its turn has ended",
            ))
        })?;
        let scope = Scope::make(&self.inner.scopes).map_err(|e| HiddenForkError::Failed(format!("its scope: {e}")))?;
        let snapshot = scope.path.join("source.jsonl");
        let copied = std::fs::copy(&source.mark.session_file, &snapshot);
        drop(hold);
        if let Err(error) = copied {
            scope.close().await;
            return Err(HiddenForkError::Failed(format!("copying the chat's session: {error}")));
        }
        let order = Order {
            chat_id: req.chat_id.to_owned(),
            instruction: req.instruction.to_owned(),
            max_bytes: req.max_bytes.min(MAX_BYTES),
            deadline: tokio::time::Instant::now() + req.timeout.min(MAX_TIMEOUT),
            cancel: cancel.clone(),
        };
        let inner = self.inner.clone();
        let (done, reply) = tokio::sync::oneshot::channel();
        tokio::spawn(async move {
            let outcome = inner.fork(&order, source, snapshot, &scope).await;
            scope.close().await;
            drop(slot);
            let _ = done.send(outcome);
        });
        // The caller gone: the run is cancelled, never left half-done.
        let on_drop = cancel.drop_guard();
        let outcome = reply.await.unwrap_or_else(|_| Err(HiddenForkError::Failed("its task ended".into())));
        on_drop.disarm();
        outcome
    }
}

/// A chat's place among the running forks, freed as it drops: by the
/// run's task, once its Pi is reaped and its scope gone.
struct Slot {
    inner: Arc<Inner>,
    chat_id: String,
}

impl Slot {
    fn take(inner: &Arc<Inner>, chat_id: &str, cancel: CancellationToken) -> Result<Self, HiddenForkError> {
        let mut running = lock(&inner.running);
        if running.contains_key(chat_id) || running.len() >= MAX_RUNNING {
            return Err(HiddenForkError::Busy);
        }
        running.insert(chat_id.to_owned(), cancel);
        Ok(Self { inner: inner.clone(), chat_id: chat_id.to_owned() })
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        lock(&self.inner.running).remove(&self.chat_id);
    }
}

/// A run's private folder (0700), and the lease its Pi holds until it is
/// reaped: the folder goes only once that lease is free ([`Self::close`]).
struct Scope {
    path: PathBuf,
    lease: Arc<tokio::sync::RwLock<()>>,
}

impl Scope {
    fn make(root: &Path) -> std::io::Result<Self> {
        match std::fs::symlink_metadata(root) {
            // A link is never followed: a scope is made in no folder but ours.
            Ok(meta) if meta.is_dir() => private(root)?,
            Ok(_) => {
                return Err(std::io::Error::other(format!("{} is no folder of its own", root.display())));
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => private_dir(root)?,
            Err(error) => return Err(error),
        }
        let path = root.join(uuid::Uuid::new_v4().to_string());
        private_dir(&path)?;
        // Canonical: Pi names its files by it, and the harness compares.
        let path = std::fs::canonicalize(&path)?;
        Ok(Self { path, lease: Arc::new(tokio::sync::RwLock::new(())) })
    }

    /// The run's lease; the scope stays while one is held.
    async fn lease(&self) -> Arc<tokio::sync::OwnedRwLockReadGuard<()>> {
        Arc::new(self.lease.clone().read_owned().await)
    }

    /// Wait until the run's Pi has shut down and been reaped.
    async fn reaped(&self) {
        let mut waiting = std::pin::pin!(self.lease.write());
        if tokio::time::timeout(SHUTDOWN_WARN, &mut waiting).await.is_err() {
            tracing::warn!(scope = %self.path.display(), "hidden fork: its Pi is still shutting down");
            waiting.await;
        }
    }

    /// [`Self::reaped`], then remove the folder.
    async fn close(self) {
        self.reaped().await;
        if let Err(error) = std::fs::remove_dir_all(&self.path)
            && error.kind() != std::io::ErrorKind::NotFound
        {
            tracing::warn!(scope = %self.path.display(), %error, "hidden fork: its scope could not be removed");
        }
    }
}

/// Make `path`, the owner's alone (0700) from the start.
fn private_dir(path: &Path) -> std::io::Result<()> {
    let mut builder = std::fs::DirBuilder::new();
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(path)
}

/// Make the folder `path` the owner's alone (0700), as an older engine
/// may have made it otherwise.
fn private(path: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if std::fs::metadata(path)?.permissions().mode() & 0o777 != 0o700 {
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700))?;
        }
    }
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

/// The run's cancel or deadline, whichever comes first.
async fn ended(order: &Order) -> HiddenForkError {
    tokio::select! {
        biased;
        _ = order.cancel.cancelled() => HiddenForkError::Cancelled,
        _ = tokio::time::sleep_until(order.deadline) => HiddenForkError::Timeout,
    }
}

/// A harness error as the run's: a compaction it would need is `too_big`.
fn run_failed(why: String) -> HiddenForkError {
    if why.contains(zend_harness::HIDDEN_FORK_TOO_BIG) {
        HiddenForkError::TooBig(why)
    } else {
        HiddenForkError::Failed(why)
    }
}

fn no_tool_list(why: String) -> Refusal {
    Refusal::new("no_tool_list", format!("Zend's tool list for this chat can't be read: {why}"))
}

impl Inner {
    /// [`Self::source`], with Pi resolvable here (D3, HF7).
    fn checked(&self, chat_id: &str) -> Result<Source, Refusal> {
        let source = self.source(chat_id)?;
        self.registry
            .resolve(HarnessId::Pi)
            .map_err(|e| Refusal::new("pi_unavailable", format!("Pi can't run on this device: {e}")))?;
        Ok(source)
    }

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
                "This chat runs on another device; improving works on local chats only",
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
        // Read where it is, starting nothing (no replica, no fetch).
        let doc = self
            .doc_host
            .open_local(chat_id)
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
        let size = std::fs::metadata(&mark.session_file).map(|meta| meta.len()).unwrap_or(0);
        if size > MAX_SOURCE_BYTES {
            return Err(Refusal::new(
                "too_big",
                format!("The chat's Pi session is too big to fork hidden ({} MB, at most {} MB)", size >> 20, MAX_SOURCE_BYTES >> 20),
            ));
        }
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
            .map_err(|why| no_tool_list(why.to_owned()))?;
        Ok(Source { mark, cwd, config: row.config, mcp })
    }

    /// The run, in its own task: everything it starts is ended and reaped
    /// before it returns, however it ends.
    async fn fork(
        &self,
        order: &Order,
        source: Source,
        snapshot: PathBuf,
        scope: &Scope,
    ) -> Result<HiddenForkReply, HiddenForkError> {
        // Zend's tools, as a run of this chat gets them, into the scope.
        let zend_tools = match &source.mcp {
            Some((endpoint, origin)) => {
                let read = tokio::select! {
                    biased;
                    error = ended(order) => return Err(error),
                    read = read_zend_tools(endpoint, origin.clone()) => read,
                };
                let listed = read.map_err(|why| HiddenForkError::Refused(no_tool_list(why)))?;
                let file = scope.path.join("zend-tools.json");
                std::fs::write(&file, serde_json::to_vec(&listed).unwrap_or_default())
                    .map_err(|e| HiddenForkError::Failed(format!("Zend's tool list: {e}")))?;
                Some(file.display().to_string())
            }
            None => None,
        };
        let instructions = tokio::select! {
            biased;
            error = ended(order) => return Err(error),
            instructions = self.plugins.agents().instructions_for(HarnessId::Pi, &order.chat_id) => instructions,
        };
        let config = source.config.as_ref();
        let mut request = RunRequest {
            // Literal: no Zend markup rendered, nothing taken as a command.
            prompt: order.instruction.clone(),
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
            instructions,
            fork_from: Some(zend_proto::NativeFork {
                session_id: source.mark.session_id.clone(),
                // The copy taken while the source was held still.
                session_file: snapshot.display().to_string(),
                leaf: source.mark.leaf.clone(),
                fallback_prompt: String::new(),
                strict: true,
                hidden: Some(zend_proto::HiddenRun { scope: scope.path.display().to_string(), zend_tools }),
            }),
        };
        // The host's spawn env (a Cloud device's credentials, a plugin's
        // account pin), as for a run of the chat.
        tokio::select! {
            biased;
            error = ended(order) => return Err(error),
            prepared = self.registry.prepare_run(HarnessId::Pi, Some(&order.chat_id), &mut request) => {
                prepared.map_err(|e| HiddenForkError::Failed(format!("preparing Pi: {e}")))?
            }
        };
        let harness = self
            .registry
            .resolve(HarnessId::Pi)
            .map_err(|e| HiddenForkError::Failed(format!("Pi: {e}")))?;
        // Held until the run's Pi is reaped: an update of Pi waits for it.
        let update_lease = tokio::select! {
            biased;
            error = ended(order) => return Err(error),
            lease = self.registry.execution_lease(HarnessId::Pi) => lease,
        };
        let (steer_tx, steering) = tokio::sync::mpsc::channel(1);
        let interrupt = CancellationToken::new();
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
        let outcome = self.drive(order, harness.run(request, controls), &interrupt).await;
        drop(steer_tx);
        // Its Pi reaped (the scope's lease free) before an update may run.
        scope.reaped().await;
        drop(update_lease);
        // Usage is read once that Pi is gone, from the fork's own file in the scope.
        let (text, session_file) = outcome?;
        let usage = session_file
            .as_deref()
            .map(Path::new)
            .filter(|file| file.starts_with(&scope.path))
            .and_then(first_own_usage);
        let text = text.trim().to_owned();
        if text.len() > order.max_bytes {
            return Err(HiddenForkError::TooLong { bytes: text.len() });
        }
        Ok(HiddenForkReply { text, usage })
    }

    /// Start the run and read it to its end: its text and the fork's
    /// session file. A cancel or the deadline interrupts it; the start is
    /// awaited even then (it ends what it started), never dropped.
    async fn drive(
        &self,
        order: &Order,
        start: impl std::future::Future<
            Output = Result<
                futures::stream::BoxStream<'static, Result<AgentEvent, zend_harness::HarnessError>>,
                zend_harness::HarnessError,
            >,
        >,
        interrupt: &CancellationToken,
    ) -> Result<(String, Option<String>), HiddenForkError> {
        let mut start = std::pin::pin!(start);
        let started = tokio::select! {
            biased;
            error = ended(order) => {
                interrupt.cancel();
                // Ended by the harness on the interrupt: what it started is reaped.
                drop(start.await);
                return Err(error);
            }
            started = &mut start => started,
        };
        let mut stream = started.map_err(|e| run_failed(e.to_string()))?;
        let mut text = String::new();
        let mut session_file = None;
        let mut failure = None;
        let ended_as = loop {
            let event = tokio::select! {
                biased;
                error = ended(order) => break Err(error),
                event = stream.next() => event,
            };
            match event {
                None => break Err(HiddenForkError::Failed("Pi's run ended without a reply".into())),
                Some(Err(error)) => break Err(run_failed(error.to_string())),
                // The engine's own barrier: the guard refuses every tool, so
                // one started is a guard that failed. No text of it is returned.
                Some(Ok(AgentEvent::ToolCall { .. })) => {
                    break Err(HiddenForkError::ToolAttempted(
                        "The hidden fork's agent tried to run a tool, which a hidden fork never does".into(),
                    ));
                }
                Some(Ok(AgentEvent::TextDelta { text: delta })) => {
                    text.push_str(&delta);
                    if text.len() > order.max_bytes.saturating_mul(2).max(order.max_bytes.saturating_add(4096)) {
                        // Far past the limit: no reason to let it write on.
                        break Err(HiddenForkError::TooLong { bytes: text.len() });
                    }
                }
                Some(Ok(AgentEvent::NativeTurn { session_file: file, .. })) => session_file = Some(file),
                Some(Ok(AgentEvent::Error { message })) => failure = Some(message),
                Some(Ok(AgentEvent::Done { status, error, .. })) => {
                    break match status {
                        DoneStatus::Completed => Ok(()),
                        other => Err(run_failed(
                            error.or(failure.take()).unwrap_or_else(|| format!("Pi's run ended {other:?}")),
                        )),
                    };
                }
                Some(Ok(_)) => {}
            }
        };
        // End the run: the interrupt; the stream dropped, its Pi shuts down
        // in the harness's task and frees the scope's lease once reaped.
        interrupt.cancel();
        drop(stream);
        ended_as.map(|()| (text, session_file))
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
