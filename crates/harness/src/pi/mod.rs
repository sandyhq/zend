//! Native Pi JSONL RPC driver. See PROTOCOL.md for the legacy ACK barrier.
mod catalog;
mod fork;
mod instructions;
mod mcp;
mod normalize;
mod rpc;
mod sessions;
mod ui;

use crate::{
    CancellationToken, HIDDEN_FORK_ENV, HIDDEN_FORK_TOO_BIG, Harness, HarnessError, RunControls,
    process::{Stdio, owned::Child},
};
use async_trait::async_trait;
use futures::{StreamExt, stream::BoxStream};
use normalize::{Normalizer, string};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::sync::mpsc;
use zend_proto::{AgentEvent, HarnessId, Model, ReasoningLevel, RunRequest, SteeringMode};

/// Bound on a state query (`get_state`, `get_entries`) a turn's end waits on.
/// Pi answers them at once even mid-run; silence past this is a wedged
/// process, which fails the run instead of leaving it Working forever.
const STATE_QUERY_TIMEOUT: Duration = Duration::from_secs(15);
/// Bound on applying a mid-session model or thinking change (several
/// queries, one of which lists the available models).
const CONFIGURE_TIMEOUT: Duration = Duration::from_secs(30);
/// How long an idle Pi may hold queued input before the turn settles as it
/// stands. Pi starts queued input at once; input it leaves queued while idle
/// has no settle event coming, so the barrier is re-polled until this bound.
const IDLE_QUEUE_TIMEOUT: Duration = Duration::from_secs(15);
const IDLE_QUEUE_POLL: Duration = Duration::from_millis(250);

pub struct PiHarness {
    models_cache: crate::catalog::Catalog,
    workspace_commands: crate::skills::CommandDiscovery,
    session_store: Option<PathBuf>,
    agent_dir: Option<PathBuf>,
    executable: Option<PathBuf>,
    interrupt_grace: Duration,
    kill_grace: Duration,
    idle_queue_timeout: Duration,
}
impl Default for PiHarness {
    fn default() -> Self {
        Self {
            executable: None,
            session_store: None,
            agent_dir: None,
            models_cache: Default::default(),
            workspace_commands: Default::default(),
            interrupt_grace: Duration::from_secs(2),
            kill_grace: Duration::from_secs(3),
            idle_queue_timeout: IDLE_QUEUE_TIMEOUT,
        }
    }
}
impl PiHarness {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn with_executable(mut self, path: impl Into<PathBuf>) -> Self {
        self.executable = Some(path.into());
        self
    }
    pub fn with_session_store(mut self, path: impl Into<PathBuf>) -> Self {
        self.session_store = Some(path.into());
        self
    }
    /// Pi's settings/credentials directory (`PI_CODING_AGENT_DIR`) for the
    /// child and for Zend's own reads of it; defaults to the inherited one.
    pub fn with_agent_dir(mut self, path: impl Into<PathBuf>) -> Self {
        self.agent_dir = Some(path.into());
        self
    }
    pub fn with_graces(mut self, interrupt: Duration, kill: Duration) -> Self {
        self.interrupt_grace = interrupt;
        self.kill_grace = kill;
        self
    }
    /// Tune the idle-with-queued-input bound (tests shrink it; default 15s).
    #[doc(hidden)]
    pub fn with_idle_queue_timeout(mut self, timeout: Duration) -> Self {
        self.idle_queue_timeout = timeout;
        self
    }
    pub fn resolve_executable(&self) -> Result<PathBuf, HarnessError> {
        if let Some(path) = self
            .executable
            .clone()
            .or_else(|| std::env::var_os("PI_EXECUTABLE").map(PathBuf::from))
        {
            return crate::executable::validate_native_override(&path);
        }
        let home = crate::executable::home_or_current_dir();
        crate::executable::find_on_paths(
            "pi",
            vec![
                home.join(".local/bin/pi"),
                home.join(".npm-global/bin/pi"),
                PathBuf::from("/opt/homebrew/bin/pi"),
                PathBuf::from("/usr/local/bin/pi"),
            ],
        )
        .ok_or_else(|| {
            HarnessError::NotInstalled(
                "Pi CLI: install Pi or set PI_EXECUTABLE (the pi-acp adapter is not used)".into(),
            )
        })
    }
    async fn probe(&self, cwd: &Path, models: bool) -> Result<Value, HarnessError> {
        let mut process = self.spawn(
            cwd,
            &["--no-session".into()],
            None,
            &[],
            None,
            &Default::default(),
            None,
            None,
        )?;
        let (mut tx, rx) = tokio::sync::oneshot::channel();
        let grace = self.kill_grace;
        tokio::spawn(async move {
            let result = tokio::select! {
                result=tokio::time::timeout(Duration::from_secs(60),async {
                    if models {Ok(serde_json::to_value(catalog::models(&mut process).await?).unwrap())}
                    else {process.query(json!({"type":"get_commands"}),&mut vec![]).await}
                })=>result.unwrap_or_else(|_|Err(HarnessError::Protocol("Pi discovery timed out".into()))),
                _=tx.closed()=>Err(HarnessError::Protocol("Pi discovery cancelled".into())),
            };
            process.shutdown(grace).await;
            let _ = tx.send(result);
        });
        rx.await
            .map_err(|_| HarnessError::Protocol("Pi discovery task failed".into()))?
    }
    /// Make a fork's own session from its source's ([`zend_proto::NativeFork`]).
    /// The source is the session this host's Pi keeps under that id
    /// ([`sessions::Store::locate`]), whatever path the doc names. It is read
    /// once, through one handle, into a staging folder of the fork's own
    /// ([`fork::Staging`]); a short Pi copies that snapshot with `--fork`
    /// and, when the source went on past the fork's turn, cuts the copy with
    /// RPC `fork` before the next prompt, writing only there. The copy is
    /// kept only as one line of entries to the turn's leaf, its header naming
    /// the source. Returns the kept file and its session id; the source is
    /// never opened by Pi, and any failure leaves nothing behind.
    async fn native_fork(
        &self,
        request: &RunRequest,
        native: &zend_proto::NativeFork,
        store: &sessions::Store,
        sandbox: Option<&crate::sandbox::Sandbox>,
        interrupt: &CancellationToken,
    ) -> Result<(PathBuf, String), String> {
        let host = sessions::Store::new(self.session_store.clone(), self.agent_dir.clone());
        // A hidden fork forks the copy its caller took of the source (the
        // caller's snapshot, made while the source was held still), never
        // the file the source's own runs keep writing.
        let source = match &native.hidden {
            Some(_) => {
                let file = PathBuf::from(&native.session_file);
                if !file.is_absolute() || !file.is_file() {
                    return Err(format!("the hidden fork's source {} is no file", file.display()));
                }
                file
            }
            None => host
                .locate(&native.session_id)
                .map_err(|e| format!("this host keeps no session {}: {e}", native.session_id))?,
        };
        let bytes = fork::read_file(&source).map_err(|e| format!("reading the source: {e}"))?;
        let (header, _) = fork::parse(&bytes)?;
        if header["id"] != native.session_id.as_str() {
            return Err(format!("{} isn't session {}", source.display(), native.session_id));
        }
        // Where the fork is kept: a hidden run's scope, a sandboxed chat's
        // state folder, else beside its source (the same project's folder of
        // Pi's).
        let home = match (&native.hidden, store.session_dir()) {
            (Some(hidden), _) => hidden_scope(hidden)?,
            (None, Some(dir)) => dir,
            (None, None) => source.parent().ok_or("the source has no folder")?.to_path_buf(),
        };
        std::fs::create_dir_all(&home).map_err(|e| e.to_string())?;
        let staging = fork::Staging::new(&home).map_err(|e| format!("making the fork's folder: {e}"))?;
        let snapshot = staging.path().join("source.jsonl");
        let mut copy = bytes;
        if !copy.ends_with(b"\n") {
            copy.push(b'\n');
        }
        std::fs::write(&snapshot, &copy).map_err(|e| format!("copying the source: {e}"))?;
        let args = [
            "--fork".to_string(),
            snapshot.display().to_string(),
            "--session-dir".into(),
            staging.path().display().to_string(),
        ];
        let mut process = self
            .spawn(Path::new(&request.cwd), &args, None, &[], None, &request.env, sandbox, None)
            .map_err(|e| e.to_string())?;
        let made = tokio::time::timeout(Duration::from_secs(60), async {
            let mut backlog = vec![];
            if interrupt.is_cancelled() {
                return Err(HarnessError::Protocol("interrupted while making the fork".into()));
            }
            let named = |state: &Value, what: &str| {
                state["sessionFile"]
                    .as_str()
                    .map(PathBuf::from)
                    .filter(|file| staging.holds(file) && file != &snapshot)
                    .ok_or_else(|| HarnessError::Protocol(format!("Pi named no file of its own for the {what}")))
            };
            let state = process.query(json!({"type":"get_state"}), &mut backlog).await?;
            let copied = named(&state, "copy")?;
            let listed = process.query(json!({"type":"get_entries"}), &mut backlog).await?;
            let entries = listed["entries"].as_array().cloned().unwrap_or_default();
            match fork::cut(&entries, &native.leaf).map_err(HarnessError::Protocol)? {
                fork::Cut::End => Ok(copied),
                fork::Cut::Before(entry) => {
                    let forked = process
                        .query(json!({"type":"fork","entryId":entry}), &mut backlog)
                        .await?;
                    if forked["cancelled"] == true {
                        return Err(HarnessError::Protocol("an extension cancelled the fork".into()));
                    }
                    let state = process.query(json!({"type":"get_state"}), &mut backlog).await?;
                    let cut = named(&state, "fork")?;
                    if cut == copied {
                        return Err(HarnessError::Protocol("Pi kept the uncut copy".into()));
                    }
                    Ok(cut)
                }
            }
        });
        // An interrupt ends the copy's Pi here, reaped with all it started,
        // never by dropping it.
        let made = tokio::select! {
            made = made => made,
            _ = interrupt.cancelled() => Ok(Err(HarnessError::Protocol("interrupted while making the fork".into()))),
        };
        process.shutdown(self.kill_grace).await;
        let made = match made {
            Ok(Ok(file)) => file,
            Ok(Err(error)) => return Err(error.to_string()),
            Err(_) => return Err("Pi did not make the fork within 60s".into()),
        };
        // What Pi wrote, read as it is (one handle), and kept only as the fork.
        let bytes = fork::read_file(&made).map_err(|e| format!("reading the fork: {e}"))?;
        let (header, entries) = fork::parse(&bytes)?;
        fork::one_line_to(&entries, &native.leaf)?;
        let session = header["id"].as_str().filter(|id| !id.is_empty()).ok_or("the fork has no session id")?.to_owned();
        let kept = fork::with_parent(&header, &bytes, &source)?;
        let name = made.file_name().ok_or("the fork has no name")?;
        let file = home.join(name);
        if !store.admits(&file) {
            return Err(format!("the fork would be kept at {}, outside the sandbox's state folder", file.display()));
        }
        let written = staging.path().join(".kept");
        std::fs::write(&written, kept).map_err(|e| format!("writing the fork: {e}"))?;
        // Never over another file: a link is made new or not at all.
        std::fs::hard_link(&written, &file).map_err(|e| format!("keeping the fork: {e}"))?;
        Ok((file, session))
    }
    fn spawn(
        &self,
        cwd: &Path,
        args: &[String],
        mcp: Option<&zend_proto::McpServer>,
        extra_mcp: &[zend_proto::McpServer],
        // Plugins' instructions; `None` (a discovery probe) loads none.
        instructions: Option<&[zend_proto::SessionInstruction]>,
        run_env: &std::collections::BTreeMap<String, String>,
        // A sandboxed run's confinement ([`RunControls::sandbox`]): Pi
        // under bubblewrap, without Zend's or the plugins' MCP servers and
        // instructions (their files and tokens stay outside).
        sandbox: Option<&crate::sandbox::Sandbox>,
        // A hidden fork's run ([`zend_proto::HiddenRun`]): the guard first,
        // Zend's tools from the snapshot, the plugins' servers listed and
        // stopped, every tool refused.
        hidden: Option<&zend_proto::HiddenRun>,
    ) -> Result<Process, HarnessError> {
        let exe = self.resolve_executable()?;
        let launch = match sandbox {
            Some(sandbox) => {
                let agent_dir = self.agent_dir.clone();
                let logins = crate::sandbox::logins(HarnessId::Pi, &sandbox.host().home, &|key| {
                    match (key, &agent_dir) {
                        ("PI_CODING_AGENT_DIR", Some(dir)) => Some(dir.clone().into_os_string()),
                        _ => std::env::var_os(key),
                    }
                });
                Some(crate::sandbox::Launch::new(sandbox, HarnessId::Pi, &exe, cwd, &logins)?)
            }
            None => None,
        };
        let (mcp, extra_mcp, instructions) = match launch {
            Some(_) => (None, &[][..], None),
            None => (mcp, extra_mcp, instructions),
        };
        if self.executable.is_none() {
            if let Some(version) = crate::executable::binary_version(&exe) {
                if version < semver::Version::new(0, 85, 1) {
                    return Err(HarnessError::Protocol(format!(
                        "Pi {version} is unsupported; update Pi to 0.85.1 or newer"
                    )));
                }
            }
        }
        let mut cmd = crate::sandbox::command(launch.as_ref(), &exe);
        // Process group plus the same env scrubbing the ACP launch applied.
        crate::process::owned::configure(&mut cmd);
        crate::compose_child_path(&mut cmd, &exe);
        if let Some(dir) = &self.agent_dir {
            cmd.env("PI_CODING_AGENT_DIR", dir);
        }
        crate::apply_run_env(&mut cmd, run_env);
        cmd.args(["--mode", "rpc", "--no-themes"])
            .args(args)
            .current_dir(cwd)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        let mut scratch = match hidden {
            Some(run) => Some(self::mcp::configure_hidden(&mut cmd, run, extra_mcp)?),
            None => self::mcp::configure_all(&mut cmd, mcp, extra_mcp)?,
        };
        let instructions = instructions
            .map(|list| self::instructions::configure(&mut cmd, &mut scratch, list))
            .transpose()?;
        let child = crate::sandbox::spawn(launch.as_ref(), &mut cmd).map_err(|e| {
            crate::executable::spawn_error(e, Some(cwd), || crate::executable::binary_hint(&exe))
        })?;
        let mut child = Child::new(child);
        let tail = crate::StderrTail::default();
        let mut lines = crate::lossy_lines::lossy_lines(child.stderr.take().expect("piped stderr"));
        let stderr = tail.clone();
        let stderr_task = tokio::spawn(async move {
            while let Ok(Some(line)) = lines.next_line().await {
                stderr.push(&line);
            }
            stderr.close();
        });
        let transport = rpc::Transport::new(
            child.stdin.take().expect("piped stdin"),
            child.stdout.take().expect("piped stdout"),
        );
        Ok(Process {
            child,
            _scratch: scratch,
            instructions,
            transport,
            tail,
            stderr_task,
            dialogs: Default::default(),
            exit_deadline: None,
        })
    }
}
struct Process {
    child: Child,
    _scratch: Option<crate::scratch::ScratchDir>,
    /// The file the plugins' instructions are read from each turn.
    instructions: Option<PathBuf>,
    transport: rpc::Transport,
    tail: crate::StderrTail,
    stderr_task: tokio::task::JoinHandle<()>,
    dialogs: ui::Dialogs,
    exit_deadline: Option<tokio::time::Instant>,
}
impl Drop for Process {
    fn drop(&mut self) {
        self.stderr_task.abort();
    }
}
impl Process {
    async fn next(&mut self) -> Result<Value, HarnessError> {
        loop {
            tokio::select! {
                // Drain buffered output before reporting process death. A descendant
                // may retain stdout, so EOF alone cannot govern liveness.
                biased;
                _ = async {
                    match self.exit_deadline {
                        Some(deadline) => tokio::time::sleep_until(deadline).await,
                        None => std::future::pending().await,
                    }
                } => return Err(HarnessError::Protocol("Pi exited".into())),
                status = self.child.wait(), if self.exit_deadline.is_none() => {
                    status?;
                    self.exit_deadline = Some(tokio::time::Instant::now() + Duration::from_millis(100));
                }
                frame = self.transport.incoming.recv() => return frame.unwrap_or_else(|| Err(HarnessError::Protocol("Pi disconnected".into()))),
            }
        }
    }
    async fn query(
        &mut self,
        command: Value,
        backlog: &mut Vec<Value>,
    ) -> Result<Value, HarnessError> {
        let id = self.transport.client.request(command)?;
        loop {
            let frame = self.next().await?;
            if frame["type"] == "response" && frame["id"] == id {
                return response_data(frame);
            }
            if frame["type"] == "extension_ui_request" {
                self.dialogs.request(self.transport.client.clone(), &frame);
            } else {
                backlog.push(frame);
            }
        }
    }
    async fn shutdown(&mut self, grace: Duration) {
        self.dialogs.cancel(&self.transport.client);
        self.transport.close_input_for_teardown();
        self.child.shutdown(grace).await;
    }
}
/// A hidden run's scope: an absolute folder that exists.
fn hidden_scope(run: &zend_proto::HiddenRun) -> Result<PathBuf, String> {
    let scope = PathBuf::from(&run.scope);
    if !scope.is_absolute() || !scope.is_dir() {
        return Err(format!("the hidden fork's scope {} is no folder", scope.display()));
    }
    Ok(scope)
}
/// Whether `request` picks a thinking level (an effort, or thinking off).
fn thinking_selected(request: &RunRequest) -> bool {
    request.reasoning.is_some()
        || request
            .model_options
            .get("pi_thinking")
            .is_some_and(|v| v == "off")
}
fn response_data(frame: Value) -> Result<Value, HarnessError> {
    if frame["success"] == true {
        Ok(frame["data"].clone())
    } else {
        Err(HarnessError::Protocol(format!(
            "Pi {}: {}",
            string(&frame, "command"),
            frame["error"].as_str().unwrap_or("command failed")
        )))
    }
}
#[async_trait]
impl Harness for PiHarness {
    fn id(&self) -> HarnessId {
        HarnessId::Pi
    }
    fn display_name(&self) -> &str {
        "Pi"
    }
    fn supports_steering(&self) -> bool {
        true
    }
    fn steering_mode(&self) -> SteeringMode {
        SteeringMode::StepBoundary
    }
    fn reasoning_levels(&self) -> &[ReasoningLevel] {
        &[]
    }
    fn installed(&self) -> bool {
        self.resolve_executable().is_ok()
    }
    fn executable_path(&self) -> Option<PathBuf> {
        self.resolve_executable().ok()
    }
    fn deterministic_turn_end(&self) -> bool {
        true
    }
    fn runs_sandboxed(&self) -> bool {
        true
    }
    /// `set_model` and `set_thinking_level` change the live process. Clearing
    /// either back to the default cannot be expressed that way.
    /// The default, and the same plugins' instructions: different ones are
    /// adopted in place (their file rewritten before the next turn).
    fn same_runtime(&self, live: &RunRequest, next: &RunRequest) -> bool {
        live.model == next.model
            && live.reasoning == next.reasoning
            && crate::same_model_options(&live.model_options, &next.model_options)
            && live.cwd == next.cwd
            && live.access == next.access
            && live.plan == next.plan
            && live.instructions == next.instructions
    }
    fn reconfigures_in_place(&self, live: &RunRequest, next: &RunRequest) -> bool {
        let model = |r: &RunRequest| r.model.as_deref().filter(|m| *m != "default").is_some();
        live.cwd == next.cwd
            && (model(next) || !model(live))
            && (thinking_selected(next) || !thinking_selected(live))
    }
    async fn models(&self) -> Result<Vec<Model>, HarnessError> {
        Ok(self.model_catalog(false).await?.models)
    }
    fn model_context(&self) -> Result<Option<crate::ModelContext>, HarnessError> {
        let root = sessions::agent_dir(self.agent_dir.clone());
        crate::model_context::context(
            HarnessId::Pi,
            &self.resolve_executable()?,
            &[root.join("models.json"), root.join("settings.json")],
        )
        .map(Some)
    }
    async fn model_catalog(&self, force: bool) -> Result<crate::ModelCatalog, HarnessError> {
        self.models_cache
            .get_with_timeout(
                force,
                Duration::from_secs(65),
                || Ok(self.model_context()?.expect("Pi model context").key()),
                || async {
                    let value = self.probe(&std::env::current_dir()?, true).await?;
                    serde_json::from_value(value).map_err(|e| HarnessError::Protocol(e.to_string()))
                },
            )
            .await
    }
    async fn commands(&self) -> Result<Vec<zend_proto::SlashCommand>, HarnessError> {
        self.commands_for(&std::env::current_dir()?).await
    }
    async fn commands_for(
        &self,
        cwd: &Path,
    ) -> Result<Vec<zend_proto::SlashCommand>, HarnessError> {
        self.workspace_commands
            .get(cwd, async {
                Ok(catalog::commands(&self.probe(cwd, false).await?))
            })
            .await
    }
    async fn skills(
        &self,
        cwd: &Path,
    ) -> Result<Option<Vec<zend_proto::invocation::Skill>>, HarnessError> {
        let mut skills = crate::skills::discover(HarnessId::Pi, cwd).await?;
        let commands = self.commands_for(cwd).await?;
        crate::skills::attach_advertised_commands(HarnessId::Pi, &mut skills, &commands);
        Ok(Some(skills))
    }
    fn fallback_models(&self) -> Vec<Model> {
        vec![Model {
            default: false,
            id: "default".into(),
            label: "Pi default".into(),
            provider: None,
            description: Some("Model configured in Pi".into()),
            reasoning_levels: vec![],
            options: vec![],
        }]
    }
    async fn run(
        &self,
        request: RunRequest,
        controls: RunControls,
    ) -> Result<BoxStream<'static, Result<AgentEvent, HarnessError>>, HarnessError> {
        let mut request = request;
        let sandbox = controls.sandbox.clone();
        let mut store = sessions::Store::new(self.session_store.clone(), self.agent_dir.clone());
        if let Some(state) = sandbox.as_ref().and_then(|s| s.state()) {
            // A sandboxed chat's sessions live in its own state folder, the
            // only one it can write that outlives its process.
            store = store.confined(state);
        }
        if let Some(sandbox) = &sandbox {
            request.attachments = readable(Some(sandbox), &request.attachments);
        }
        // A hidden fork ([`zend_proto::HiddenRun`]): strict, in its scope,
        // in no index, with no Zend server process or token of its own.
        let hidden = request.fork_from.as_ref().and_then(|native| native.hidden.clone());
        let strict = hidden.is_some() || request.fork_from.as_ref().is_some_and(|native| native.strict);
        if let Some(run) = &hidden {
            if sandbox.is_some() {
                return Err(HarnessError::Protocol("a hidden fork can't run sandboxed".into()));
            }
            if request.resume.is_some() {
                return Err(HarnessError::Protocol("a hidden fork resumes nothing".into()));
            }
            hidden_scope(run).map_err(HarnessError::Protocol)?;
            store = store.unindexed();
            request.mcp = None;
        }
        let mut lost_context = None;
        let mut args = match &request.resume {
            Some(id) => match store.resume_args(id, Path::new(&request.cwd)) {
                Ok(args) => args,
                // Like every other harness, a session that can no longer be
                // reopened starts fresh with a visible notice. Failing instead
                // would strand the chat: the engine resumes the same id forever.
                Err(error) => {
                    lost_context = Some(format!(
                        "Pi could not restore session {id}; starting a new session without the previous context: {error}"
                    ));
                    vec![]
                }
            },
            None => vec![],
        };
        if lost_context.is_some() {
            request.resume = None;
        }
        // A fork's first turn: on a copy of its source's session, cut where
        // the fork copies through; failing that, fresh with the history.
        let mut fork_fallback = None;
        let mut fork_made = None;
        let interrupt = controls.interrupt.clone();
        if hidden.is_some() {
            // Marks the fork's Pi for the owner's own extensions (they still
            // run, ADR 0009): what they do there is theirs to skip.
            request.env.insert(HIDDEN_FORK_ENV.into(), "1".into());
        }
        if let Some(native) = request.fork_from.take()
            && request.resume.is_none()
        {
            match self.native_fork(&request, &native, &store, sandbox.as_ref(), &interrupt).await {
                Ok((file, session)) => {
                    args = vec!["--session".into(), file.display().to_string()];
                    fork_made = Some((file, session, native.fallback_prompt));
                }
                Err(reason) if strict => {
                    return Err(HarnessError::Protocol(format!("Pi native fork failed: {reason}")));
                }
                Err(reason) => {
                    tracing::warn!(source = %native.session_file, %reason, "Pi native fork failed; sending the copied history instead");
                    request.prompt = native.fallback_prompt;
                    fork_fallback = Some(reason);
                }
            }
        }
        if let Some(run) = &hidden {
            // Anything Pi would start anew stays in the scope too.
            args.extend(["--session-dir".into(), run.scope.clone()]);
        }
        if let Some(dir) = store.session_dir()
            && !args.iter().any(|a| a == "--session" || a == "--session-dir")
        {
            std::fs::create_dir_all(&dir)?;
            args.extend(["--session-dir".into(), dir.display().to_string()]);
        }
        let spawn = |args: &[String], request: &RunRequest| {
            self.spawn(
                Path::new(&request.cwd),
                args,
                request.mcp.as_ref(),
                &request.extra_mcp,
                Some(&request.instructions),
                &request.env,
                controls.sandbox.as_ref(),
                hidden.as_ref(),
            )
        };
        if hidden.is_some() && interrupt.is_cancelled() {
            return Err(HarnessError::Protocol("interrupted while starting".into()));
        }
        let mut process = spawn(&args, &request)?;
        // Frames Pi sent while the fork's session was checked, for the run.
        let mut early = vec![];
        // The fork's Pi must stand on the fork before it gets any prompt;
        // else the fork goes (only the file this run made) and the run
        // starts fresh with the history.
        if let Some((file, session, fallback)) = fork_made {
            let opened = tokio::select! {
                opened = tokio::time::timeout(
                    Duration::from_secs(120),
                    process.query(json!({"type":"get_state"}), &mut early),
                ) => opened,
                // A hidden fork interrupted while its Pi opens the copy: that
                // Pi and all it started are ended and reaped before the run
                // returns, never left to a drop.
                _ = interrupt.cancelled(), if hidden.is_some() => {
                    process.shutdown(self.kill_grace).await;
                    return Err(HarnessError::Protocol("interrupted while starting".into()));
                }
            };
            let same = |named: Option<&str>| {
                named.and_then(|f| Path::new(f).canonicalize().ok()) == file.canonicalize().ok()
            };
            let reason = match opened {
                Ok(Ok(state)) if state["sessionId"] == session.as_str() && same(state["sessionFile"].as_str()) => None,
                Ok(Ok(state)) => Some(format!("Pi opened session {} instead of the fork", state["sessionId"])),
                Ok(Err(error)) => Some(format!("Pi could not open the fork: {error}")),
                Err(_) => Some("Pi did not open the fork within 120s".into()),
            };
            if let Some(reason) = reason {
                process.shutdown(self.kill_grace).await;
                let _ = std::fs::remove_file(&file);
                if strict {
                    return Err(HarnessError::Protocol(format!("Pi native fork failed: {reason}")));
                }
                tracing::warn!(fork = %file.display(), %reason, "Pi native fork failed; sending the copied history instead");
                early.clear();
                request.prompt = fallback;
                fork_fallback = Some(reason);
                args.clear();
                if let Some(dir) = store.session_dir() {
                    args.extend(["--session-dir".into(), dir.display().to_string()]);
                }
                process = spawn(&args, &request)?;
            }
        }
        // A hidden fork's extensions finished their `session_start` before
        // Pi answered (its tools listed, its plugins' servers gone): one
        // that failed there fails the run, before any prompt.
        if hidden.is_some()
            && let Some(failed) = early.iter().find(|frame| frame["type"] == "extension_error")
        {
            process.shutdown(self.kill_grace).await;
            return Err(HarnessError::Protocol(format!(
                "a hidden fork's extension failed ({} on {}): {}",
                failed["extensionPath"].as_str().unwrap_or("?"),
                failed["event"].as_str().unwrap_or("?"),
                failed["error"].as_str().unwrap_or("?"),
            )));
        }
        let hidden_run = hidden.is_some();
        let (tx, rx) = mpsc::channel(256);
        let kill_grace = self.kill_grace;
        let interrupt_grace = self.interrupt_grace;
        let idle_queue_timeout = self.idle_queue_timeout;
        tokio::spawn(async move {
            let mut runner = Runner {
                hidden: hidden_run,
                sandbox,
                store,
                interrupted: false,
                extension_commands: HashSet::new(),
                auto_compaction: true,
                initial_pending: true,
                deliveries: VecDeque::new(),
                native_queue: Vec::new(),
                queued: VecDeque::new(),
                process,
                tx,
                request,
                norm: Normalizer::default(),
                active: true,
                epoch: 0,
                pending: HashMap::new(),
                session: String::new(),
                assistant: uuid::Uuid::new_v4().to_string(),
                lost_context,
                fork_fallback,
                early,
                unkept: false,
                session_file: None,
                recheck_state: false,
                state_deadline: None,
                idle_queue_timeout,
                idle_queue_deadline: None,
                idle_poll: None,
            };
            // The lease lives through shutdown even if the consumer drops its stream.
            let RunControls {
                realtime: _,
                execution_lease: _lease,
                request_input,
                mut steering,
                interrupt,
                turn: _,
                sandbox: _,
            } = controls;
            runner.process.dialogs.input = Some(std::sync::Arc::from(request_input));
            let consumer = runner.tx.clone();
            let result = tokio::select! {
                result=runner.run(&mut steering)=>result,
                _=interrupt.cancelled()=>{ runner.interrupt(interrupt_grace).await; Ok(()) },
                _=consumer.closed()=>Ok(()),
            };
            if let Err(error) = result {
                // The first symptom of a crash is usually the pipe's ("Pi
                // stdout closed", EPIPE), racing the exit itself: give the exit
                // and the stderr tail a moment so the message names the crash.
                let status =
                    tokio::time::timeout(Duration::from_millis(250), runner.process.child.wait())
                        .await
                        .ok()
                        .and_then(Result::ok);
                if status.is_some() {
                    runner.process.tail.wait_closed().await;
                }
                runner.norm.error = Some(if status.is_some() {
                    crate::crash_message("Pi", status, &runner.process.tail)
                } else {
                    error.to_string()
                });
            }
            runner.process.shutdown(kill_grace).await;
            // Its extension files go with the process, before the run's end
            // is told: a hidden fork's are in its scope.
            runner.process._scratch = None;
            let _ = runner.finish().await;
        });
        Ok(
            futures::stream::unfold(rx, |mut rx| async move { rx.recv().await.map(|v| (v, rx)) })
                .boxed(),
        )
    }
}
#[derive(Clone)]
enum Pending {
    Prompt(u64),
    Barrier(u64),
    Command(u64),
    EmptyEntries(u64, String),
    EmptyState(u64, String, bool),
}
struct Delivery {
    epoch: u64,
    // Queue acceptance permits sending the next steer, but is not consumption.
    queued: bool,
    // Sent while no turn ran: it starts its own turn rather than joining one.
    opens_turn: bool,
}
struct Runner {
    /// A hidden fork's run: no global setting written, the prompt never
    /// taken as a command.
    hidden: bool,
    /// A sandboxed run's confinement: attachments it may inline.
    sandbox: Option<crate::sandbox::Sandbox>,
    extension_commands: HashSet<String>,
    auto_compaction: bool,
    interrupted: bool,
    initial_pending: bool,
    deliveries: VecDeque<Delivery>,
    native_queue: Vec<String>,
    queued: VecDeque<crate::SteerMessage>,
    store: sessions::Store,
    process: Process,
    tx: mpsc::Sender<Result<AgentEvent, HarnessError>>,
    request: RunRequest,
    norm: Normalizer,
    active: bool,
    epoch: u64,
    pending: HashMap<String, Pending>,
    session: String,
    assistant: String,
    lost_context: Option<String>,
    /// Why a fork's native copy couldn't be made (`NativeForkFallback`).
    fork_fallback: Option<String>,
    /// Frames Pi sent before the run began (the fork's check), in order.
    early: Vec<Value>,
    /// This turn took a submission Pi keeps nowhere in its session (a Pi
    /// command, a prompt it refused): its end is no fork point.
    unkept: bool,
    /// The session's file, as Pi last named it.
    session_file: Option<PathBuf>,
    /// The last state barrier found Pi busy (streaming, compacting, queued
    /// input) with no settle event guaranteed to follow: re-check at the end
    /// of compaction or of an automatic retry.
    recheck_state: bool,
    /// When an outstanding state query gives up (see STATE_QUERY_TIMEOUT).
    state_deadline: Option<tokio::time::Instant>,
    idle_queue_timeout: Duration,
    /// Since the barrier first found Pi idle with input queued: past it the
    /// turn settles as it stands (see IDLE_QUEUE_TIMEOUT).
    idle_queue_deadline: Option<tokio::time::Instant>,
    /// The next re-poll of that idle state.
    idle_poll: Option<tokio::time::Instant>,
}
impl Runner {
    async fn emit(&self, event: AgentEvent) -> Result<(), HarnessError> {
        self.tx
            .send(Ok(event))
            .await
            .map_err(|_| HarnessError::Protocol("Pi event consumer closed".into()))
    }
    async fn started(&self, model: String) -> Result<(), HarnessError> {
        self.emit(AgentEvent::SessionStarted {
            harness: HarnessId::Pi,
            model,
            tools: vec![],
            cwd: self.request.cwd.clone(),
            session_id: self.session.clone(),
            assistant_message_id: self.assistant.clone(),
        })
        .await
    }
    async fn finish(&mut self) -> Result<(), HarnessError> {
        if !self.active {
            return Ok(());
        }
        self.active = false;
        self.idle_queue_deadline = None;
        self.idle_poll = None;
        self.process.dialogs.cancel(&self.process.transport.client);
        // Where this turn left the session, for a later fork of it.
        if let Some(file) = &self.session_file
            && !self.session.is_empty()
            && let Some(leaf) = fork::last_entry(file)
        {
            self.emit(AgentEvent::NativeTurn {
                session_id: self.session.clone(),
                session_file: file.display().to_string(),
                leaf: (!self.unkept).then_some(leaf),
            })
            .await?;
        }
        self.emit(AgentEvent::Done {
            status: if self.interrupted {
                zend_proto::DoneStatus::Interrupted
            } else {
                self.norm.status()
            },
            result: None,
            error: self.norm.error.clone(),
            session_id: (!self.session.is_empty()).then(|| self.session.clone()),
        })
        .await
    }
    fn control_command(&self, text: &str) -> Option<Value> {
        if self.hidden {
            return None;
        }
        let name = text
            .trim()
            .split_whitespace()
            .next()
            .unwrap_or("")
            .trim_start_matches('/');
        if self.extension_commands.contains(name) {
            None
        } else {
            catalog::builtin(text, self.auto_compaction)
        }
    }
    fn submit(&mut self, text: String, images: Value, steer: bool) -> Result<(), HarnessError> {
        self.store.mark_submitted(&self.session)?;
        let control = self.control_command(&text);
        self.unkept |= control.is_some();
        let command=control.clone().unwrap_or_else(||json!({"type":"prompt","message":text,"images":images,"streamingBehavior":if steer {"steer"}else{"followUp"}}));
        let id = self.process.transport.client.request(command)?;
        self.pending.insert(
            id,
            if control.is_some() {
                Pending::Command(self.epoch)
            } else {
                Pending::Prompt(self.epoch)
            },
        );
        Ok(())
    }
    fn prompt(&mut self, text: String, images: Value) -> Result<(), HarnessError> {
        self.epoch += 1;
        self.active = true;
        self.unkept = false;
        self.norm.reset();
        self.submit(text, images, false)
    }
    async fn bootstrap(&mut self, backlog: &mut Vec<Value>) -> Result<Value, HarnessError> {
        // Pi defaults to one-at-a-time. Zend's pending steers belong together
        // at the next model step. Pi persists this in its global settings, so
        // select it only while no mode is configured: an explicit choice (the
        // user's, or `/steering` in a chat) is never overwritten.
        // A hidden fork writes no setting of Pi's: it takes one prompt, so
        // the steering mode means nothing to it.
        if !self.hidden
            && !self
                .store
                .steering_mode_configured(Path::new(&self.request.cwd))
        {
            self.process
                .query(json!({"type":"set_steering_mode","mode":"all"}), backlog)
                .await?;
        }
        let request = self.request.clone();
        self.configure(&request, backlog).await?;
        let commands = self
            .process
            .query(json!({"type":"get_commands"}), backlog)
            .await?;
        self.extension_commands = commands["commands"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|c| c["source"] == "extension")
            .map(|c| string(c, "name").to_owned())
            .collect();
        self.emit(AgentEvent::AvailableCommands {
            commands: catalog::commands(&commands),
        })
        .await?;
        self.process
            .query(json!({"type":"get_state"}), backlog)
            .await
    }
    /// Select `request`'s model and thinking level on the live process.
    async fn configure(
        &mut self,
        request: &RunRequest,
        backlog: &mut Vec<Value>,
    ) -> Result<(), HarnessError> {
        // Read by the extension before the next agent turn.
        if let Some(file) = &self.process.instructions {
            self::instructions::write(file, &request.instructions)?;
        }
        if let Some(model) = request.model.as_deref().filter(|s| *s != "default") {
            let models = self
                .process
                .query(json!({"type":"get_available_models"}), backlog)
                .await?;
            let options = models["models"]
                .as_array()
                .ok_or_else(|| HarnessError::Protocol("Pi returned no models".into()))?;
            let found = options
                .iter()
                .find(|m| format!("{}/{}", string(m, "provider"), string(m, "id")) == model)
                .or_else(|| {
                    let mut matches = options.iter().filter(|m| string(m, "id") == model);
                    let first = matches.next()?;
                    matches.next().is_none().then_some(first)
                })
                .ok_or_else(|| {
                    HarnessError::Protocol(format!("Pi model is not available: {model}"))
                })?;
            self.process
                .query(
                    json!({"type":"set_model","provider":found["provider"],"modelId":found["id"]}),
                    backlog,
                )
                .await?;
        }
        if thinking_selected(request) {
            let supported = self
                .process
                .query(json!({"type":"get_available_thinking_levels"}), backlog)
                .await?;
            let levels = supported["levels"].as_array().cloned().unwrap_or_default();
            let desired = if request
                .model_options
                .get("pi_thinking")
                .is_some_and(|v| v == "off")
            {
                "off".to_string()
            } else {
                serde_json::to_value(request.reasoning)
                    .unwrap()
                    .as_str()
                    .unwrap_or("medium")
                    .to_owned()
            };
            let order = ["off", "minimal", "low", "medium", "high", "xhigh", "max"];
            let rank = order
                .iter()
                .position(|s| *s == desired)
                .unwrap_or(order.len() - 1);
            let effective = order[..=rank]
                .iter()
                .rev()
                .find(|s| levels.iter().any(|v| v == **s))
                .ok_or_else(|| {
                    HarnessError::Protocol("Pi returned no supported thinking level".into())
                })?;
            self.process
                .query(
                    json!({"type":"set_thinking_level","level":effective}),
                    backlog,
                )
                .await?;
        }
        Ok(())
    }
    async fn run(
        &mut self,
        steering: &mut mpsc::Receiver<crate::SteerMessage>,
    ) -> Result<(), HarnessError> {
        let mut backlog = std::mem::take(&mut self.early);
        // Same budget the ACP handshake gave Pi: extensions can start cold.
        let state = tokio::time::timeout(Duration::from_secs(120), self.bootstrap(&mut backlog))
            .await
            .map_err(|_| HarnessError::Protocol("Pi startup timed out".into()))??;
        self.session = string(&state, "sessionId").into();
        if self.session.is_empty() {
            return Err(HarnessError::Protocol(
                "Pi get_state omitted sessionId".into(),
            ));
        }
        if self
            .request
            .resume
            .as_ref()
            .is_some_and(|id| id != &self.session)
        {
            return Err(HarnessError::Protocol(
                "Pi resumed a different session".into(),
            ));
        }
        if let Some(file) = state["sessionFile"].as_str() {
            self.store.remember(&self.session, Path::new(file))?;
            self.session_file = Some(PathBuf::from(file));
        }
        self.auto_compaction = state["autoCompactionEnabled"].as_bool().unwrap_or(true);
        self.norm.window = state["model"]["contextWindow"].as_u64();
        self.started(state["model"]["id"].as_str().unwrap_or("default").into())
            .await?;
        if let Some(message) = self.lost_context.take() {
            self.emit(AgentEvent::Error { message }).await?;
        }
        if let Some(reason) = self.fork_fallback.take() {
            self.emit(AgentEvent::NativeForkFallback { reason }).await?;
        }
        for frame in backlog {
            self.frame(frame).await?;
        }
        let images =
            load_images_in(self.sandbox.as_ref().map(|s| s.root()), &self.request.attachments).await;
        self.prompt(self.request.prompt.clone(), images)?;
        let mut open = true;
        loop {
            if self.deliveries.iter().all(|delivery| delivery.queued)
                && !self.initial_pending
                && !self.pending.values().any(|p| {
                    matches!(
                        p,
                        Pending::Prompt(_)
                            | Pending::Barrier(_)
                            | Pending::Command(_)
                            | Pending::EmptyEntries(..)
                            | Pending::EmptyState(..)
                    )
                })
            {
                if !self.queued.front().is_some_and(|s| {
                    (self.active && self.control_command(&s.prompt).is_some())
                        || (!self.deliveries.is_empty()
                            && s.prompt.strip_prefix('/').is_some_and(|command| {
                                self.extension_commands
                                    .contains(command.split_whitespace().next().unwrap_or(""))
                            }))
                }) {
                    if let Some(steer) = self.queued.pop_front() {
                        // A changed model or thinking level applies on the
                        // live process before the message it was sent with.
                        if let Some(next) = &steer.config {
                            let mut backlog = vec![];
                            tokio::time::timeout(
                                CONFIGURE_TIMEOUT,
                                self.configure(next, &mut backlog),
                            )
                            .await
                            .map_err(|_| {
                                HarnessError::Protocol(format!(
                                    "Pi did not apply the model change within {}s",
                                    CONFIGURE_TIMEOUT.as_secs()
                                ))
                            })??;
                            self.request.model = next.model.clone();
                            self.request.reasoning = next.reasoning;
                            self.request.model_options = next.model_options.clone();
                            self.request.instructions = next.instructions.clone();
                            for frame in backlog {
                                self.frame(frame).await?;
                            }
                        }
                        let opens_turn = !self.active;
                        if opens_turn {
                            self.norm.reset();
                        }
                        self.epoch += 1;
                        self.active = true;
                        // Atomic Pi operation: queue at a step boundary if busy, start if idle.
                        // A separate get_state + steer pair would strand an input on the idle race.
                        let images = load_images_in(
                            self.sandbox.as_ref().map(|s| s.root()),
                            &readable(self.sandbox.as_ref(), &steer.attachments),
                        )
                        .await;
                        self.submit(steer.prompt.clone(), images, true)?;
                        self.deliveries.push_back(Delivery {
                            epoch: self.epoch,
                            queued: false,
                            opens_turn,
                        });
                    }
                }
            }
            if !self.active && !open && self.queued.is_empty() {
                return Ok(());
            }
            if !self.pending.values().any(|p| {
                matches!(
                    p,
                    Pending::Barrier(_) | Pending::EmptyEntries(..) | Pending::EmptyState(..)
                )
            }) {
                self.state_deadline = None;
            }
            let state_deadline = self.state_deadline;
            let idle_poll = self.idle_poll;
            tokio::select! {
                incoming=self.process.next()=>self.frame(incoming?).await?,
                steer=steering.recv(),if open=>match steer {Some(steer)=>self.queued.push_back(steer),None=>open=false},
                _ = tokio::time::sleep_until(state_deadline.unwrap_or_else(tokio::time::Instant::now)),
                    if state_deadline.is_some() =>
                {
                    return Err(HarnessError::Protocol(format!(
                        "Pi did not answer a state query within {}s",
                        STATE_QUERY_TIMEOUT.as_secs()
                    )));
                }
                _ = tokio::time::sleep_until(idle_poll.unwrap_or_else(tokio::time::Instant::now)),
                    if idle_poll.is_some() =>
                {
                    self.idle_poll = None;
                    if self.active {
                        self.query_state(json!({"type":"get_state"}), Pending::Barrier(self.epoch))?;
                    }
                }
            }
        }
    }
    async fn confirm_delivery(&mut self) -> Result<(), HarnessError> {
        if self.deliveries.pop_front().is_some() {
            let old = std::mem::replace(&mut self.assistant, uuid::Uuid::new_v4().to_string());
            self.emit(AgentEvent::Steered {
                assistant_message_id: Some(old),
                next_assistant_message_id: Some(self.assistant.clone()),
            })
            .await?;
        }
        Ok(())
    }
    async fn interrupt(&mut self, grace: Duration) {
        self.interrupted = true;
        self.process.dialogs.cancel(&self.process.transport.client);
        self.queued.clear();
        self.deliveries.clear();
        if !self.active {
            return;
        }
        let _ = self
            .process
            .transport
            .client
            .request(json!({"type":"clear_queue"}));
        let Ok(abort) = self
            .process
            .transport
            .client
            .request(json!({"type":"abort"}))
        else {
            return;
        };
        let _ = tokio::time::timeout(grace, async {
            while let Ok(frame) = self.process.next().await {
                if frame["id"] == abort && frame["success"] == true {
                    break;
                }
                if self.frame(frame).await.is_err() {
                    break;
                }
            }
        })
        .await;
    }
    /// Send a state query the turn's end depends on, under STATE_QUERY_TIMEOUT.
    fn query_state(&mut self, command: Value, pending: Pending) -> Result<(), HarnessError> {
        let id = self.process.transport.client.request(command)?;
        self.pending.insert(id, pending);
        self.state_deadline = Some(tokio::time::Instant::now() + STATE_QUERY_TIMEOUT);
        self.idle_poll = None;
        Ok(())
    }
    /// Pi refused a submission: a steer it would not take, a failed command.
    /// That fails the input, not the run. A turn the input joined goes on; a
    /// turn it opened settles Errored through the usual state barrier.
    async fn rejected(&mut self, epoch: u64, error: HarnessError) -> Result<(), HarnessError> {
        let message = error.to_string();
        if epoch == self.epoch {
            self.unkept = true;
        }
        let opened = match self.deliveries.iter().position(|d| d.epoch == epoch) {
            Some(0) if self.deliveries[0].opens_turn => {
                // Its own segment, as if consumed, so the error lands there.
                self.confirm_delivery().await?;
                true
            }
            Some(index) => {
                // It will never see a consumption event.
                self.deliveries.remove(index);
                false
            }
            None => std::mem::take(&mut self.initial_pending),
        };
        if opened {
            self.norm.error = Some(message.clone());
        }
        self.emit(AgentEvent::Error { message }).await?;
        if epoch == self.epoch && self.active {
            self.query_state(json!({"type":"get_state"}), Pending::Barrier(epoch))?;
        }
        Ok(())
    }
    async fn state(&mut self, data: Value, empty_proof: Option<bool>) -> Result<(), HarnessError> {
        let session = data["sessionId"]
            .as_str()
            .filter(|id| !id.is_empty())
            .ok_or_else(|| HarnessError::Protocol("Pi get_state omitted sessionId".into()))?;
        let changed = self.session != session;
        self.session = session.into();
        let file = data["sessionFile"].as_str().map(Path::new);
        if let Some(file) = file {
            self.store.remember(&self.session, file)?;
            self.session_file = Some(file.to_path_buf());
        }
        if changed {
            self.started(data["model"]["id"].as_str().unwrap_or("default").into())
                .await?;
        }
        self.auto_compaction = data["autoCompactionEnabled"]
            .as_bool()
            .unwrap_or(self.auto_compaction);
        self.norm.window = data["model"]["contextWindow"].as_u64().or(self.norm.window);
        if self.pending.values().any(|p| {
            matches!(
                p,
                Pending::Prompt(_)
                    | Pending::Command(_)
                    | Pending::EmptyEntries(..)
                    | Pending::EmptyState(..)
            )
        }) {
            return Ok(());
        }
        // Busy: the next agent_settled normally re-checks. Compaction and
        // automatic retries can end without one, so remember to re-check
        // when they end (see `frame`).
        let busy = data["isStreaming"] != false || data["isCompacting"] != false;
        let queued = data["pendingMessageCount"].as_u64().unwrap_or(0);
        if busy {
            self.idle_queue_deadline = None;
            self.recheck_state = true;
            return Ok(());
        }
        if queued > 0 {
            // Idle, yet input queued: Pi normally starts it at once, and that
            // run settles. Input it leaves queued has no event coming, so poll
            // the barrier, and past the bound settle as the turn stands.
            let now = tokio::time::Instant::now();
            let deadline = *self
                .idle_queue_deadline
                .get_or_insert(now + self.idle_queue_timeout);
            if now < deadline {
                self.recheck_state = true;
                self.idle_poll = Some(now + IDLE_QUEUE_POLL);
                return Ok(());
            }
            tracing::warn!(
                queued,
                "Pi stayed idle with input queued for {:?}; settling the turn",
                self.idle_queue_timeout
            );
        }
        self.recheck_state = false;
        if file.is_some_and(|p| {
            p.metadata()
                .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
        }) && data["messageCount"] == 0
            && !self.interrupted
        {
            if let Some(clean) = empty_proof {
                if clean {
                    self.store
                        .remember_empty(&data, Path::new(&self.request.cwd))?;
                }
            } else {
                let pending = Pending::EmptyEntries(self.epoch, self.session.clone());
                self.query_state(json!({"type":"get_entries"}), pending)?;
                return Ok(());
            }
        }
        self.initial_pending = false;
        if !self.interrupted {
            // Only an unqueued input may have been handled without a model run.
            // Never turn an accepted-but-unconsumed queued steer into a receipt.
            if self.deliveries.iter().any(|delivery| delivery.queued) {
                return Err(HarnessError::Protocol(
                    "Pi settled with unconsumed steering messages".into(),
                ));
            }
            while !self.deliveries.is_empty() {
                self.confirm_delivery().await?;
            }
        }
        self.finish().await
    }
    async fn frame(&mut self, frame: Value) -> Result<(), HarnessError> {
        // A hidden fork is one request on the source's prefix: a compaction
        // would rewrite it, a retry would make a second request. The guard
        // cancels both in Pi; either reported ends the run here too.
        if self.hidden {
            match string(&frame, "type") {
                "compaction_start" => return Err(HarnessError::Protocol(HIDDEN_FORK_TOO_BIG.into())),
                "auto_retry_start" => {
                    return Err(HarnessError::Protocol(format!(
                        "a hidden fork does not retry: {}",
                        frame["errorMessage"].as_str().unwrap_or("its request failed")
                    )));
                }
                _ => {}
            }
        }
        if frame["type"] == "queue_update" {
            let queue: Vec<String> = frame["steering"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|text| text.as_str().map(str::to_owned))
                .collect();
            // Preflight requests stay serialized through their ordered state
            // barrier. An appended queue entry therefore belongs to the one
            // submission in flight, including Pi's input/template expansions.
            if queue.len() > self.native_queue.len()
                && queue.starts_with(&self.native_queue)
                && let Some(delivery) = self.deliveries.back_mut()
                && self.pending.values().any(
                    |pending| matches!(pending, Pending::Prompt(epoch) if *epoch == delivery.epoch),
                )
            {
                delivery.queued = true;
            }
            self.native_queue = queue;
            return Ok(());
        }
        if frame["type"] == "extension_ui_request" {
            if !self.active {
                // A background notification must not reopen a completed engine turn.
                // No foreground run can own a dialog here, so cancel it explicitly.
                ui::Dialogs::default().request(self.process.transport.client.clone(), &frame);
                tracing::debug!(method = %string(&frame, "method"), "Pi UI request outside a run");
                return Ok(());
            }
            self.process
                .dialogs
                .request(self.process.transport.client.clone(), &frame);
            if frame["method"] == "notify" {
                self.emit(AgentEvent::TextDelta {
                    text: format!("\n{}\n", string(&frame, "message")),
                })
                .await?;
            }
            return Ok(());
        }
        if frame["type"] == "response" {
            let Some(pending) = self.pending.remove(string(&frame, "id")) else {
                return Ok(());
            };
            let data = match (response_data(frame), &pending) {
                (Ok(data), _) => data,
                (Err(error), Pending::Prompt(epoch) | Pending::Command(epoch)) => {
                    return self.rejected(*epoch, error).await;
                }
                (Err(error), _) => return Err(error),
            };
            if let Pending::Command(epoch) = pending {
                if epoch == self.epoch {
                    self.initial_pending = false;
                    self.confirm_delivery().await?;
                    let text = if data.is_null() {
                        "Pi command completed.".into()
                    } else {
                        serde_json::to_string_pretty(&data).unwrap()
                    };
                    self.emit(AgentEvent::TextDelta { text }).await?;
                    self.query_state(json!({"type":"get_state"}), Pending::Barrier(epoch))?;
                }
                return Ok(());
            }
            match pending {
                Pending::Prompt(epoch) if epoch == self.epoch && self.active => {
                    self.query_state(json!({"type":"get_state"}), Pending::Barrier(epoch))?;
                }
                Pending::Barrier(epoch) if epoch == self.epoch && self.active => {
                    self.state(data, None).await?;
                }
                Pending::EmptyEntries(epoch, session) if epoch == self.epoch && self.active => {
                    let clean = data["entries"].as_array().is_some_and(|entries| {
                        entries.iter().all(|entry| {
                            matches!(
                                entry["type"].as_str(),
                                Some("model_change" | "thinking_level_change")
                            )
                        })
                    });
                    self.query_state(
                        json!({"type":"get_state"}),
                        Pending::EmptyState(epoch, session, clean),
                    )?;
                }
                Pending::EmptyState(epoch, session, clean)
                    if epoch == self.epoch && self.active =>
                {
                    let proof = (data["sessionId"] == session).then_some(clean);
                    self.state(data, proof).await?;
                }
                _ => {}
            }
            return Ok(());
        }
        if frame["type"] == "agent_start" {
            self.store.mark_submitted(&self.session)?;
        }
        if frame["type"] == "agent_start" && !self.active {
            self.epoch += 1;
            self.active = true;
            self.norm.reset();
            self.assistant = uuid::Uuid::new_v4().to_string();
            self.started(
                self.request
                    .model
                    .clone()
                    .unwrap_or_else(|| "default".into()),
            )
            .await?;
        }
        if frame["type"] == "message_start" && frame["message"]["role"] == "user" {
            if self.initial_pending {
                self.initial_pending = false;
            } else {
                self.confirm_delivery().await?;
            }
        }
        for event in self.norm.map(&frame) {
            self.emit(event).await?;
        }
        if frame["type"] == "agent_settled" {
            self.query_state(json!({"type":"get_state"}), Pending::Barrier(self.epoch))?;
        } else if matches!(string(&frame, "type"), "compaction_end" | "auto_retry_end")
            && self.active
            && std::mem::take(&mut self.recheck_state)
        {
            self.query_state(json!({"type":"get_state"}), Pending::Barrier(self.epoch))?;
        }
        Ok(())
    }
}
/// The attachments the host may read for a run: all of them, or for a
/// sandboxed run only files inside its project (symlinks resolved). Zend
/// inlines images itself, outside the sandbox: a path elsewhere would hand
/// the agent a file it can't see.
fn readable(sandbox: Option<&crate::sandbox::Sandbox>, paths: &[String]) -> Vec<String> {
    match sandbox {
        None => paths.to_vec(),
        Some(sandbox) => paths
            .iter()
            .filter(|path| {
                let ok = sandbox.may_read(Path::new(path));
                if !ok {
                    tracing::warn!(%path, "attachment outside a sandboxed chat's project; dropped");
                }
                ok
            })
            .cloned()
            .collect(),
    }
}
/// Inline attachments as native image blocks, best-effort like the Claude
/// driver: the path refs already ride the prompt text, so an unreadable,
/// oversized or non-inlinable file (SVG, HEIC, TIFF, ...) must not fail the turn.
/// The blocks are ACP's image content shape, so the ACP driver shares them.
pub(crate) async fn load_images(paths: &[String]) -> Value {
    load_images_in(None, paths).await
}

/// [`load_images`] for a run confined to `root` (a sandboxed run's
/// project): each file is opened beneath it and read from what was opened
/// ([`open_beneath`]), so one swapped for a link out of the project after
/// [`readable`] let it through is never read.
async fn load_images_in(root: Option<&Path>, paths: &[String]) -> Value {
    load_images_capped_in(root, paths, 20 * 1024 * 1024, u64::MAX).await
}

/// [`load_images`] under a cap per file and a cap on all inlined files
/// together, in bytes. A file over either rides as its path ref only.
pub(crate) async fn load_images_capped(paths: &[String], each: u64, total: u64) -> Value {
    load_images_capped_in(None, paths, each, total).await
}

async fn load_images_capped_in(root: Option<&Path>, paths: &[String], each: u64, total: u64) -> Value {
    use base64::Engine;
    let mut images = vec![];
    let mut inlined = 0u64;
    for path in paths {
        let bytes = match read_attachment(root, path, each.min(total - inlined)).await {
            Ok(Some(bytes)) => bytes,
            Ok(None) => {
                tracing::debug!(%path, "Pi attachment over inline cap; path ref only");
                continue;
            }
            Err(error) => {
                tracing::warn!(%path, %error, "Pi attachment unreadable; path ref only");
                continue;
            }
        };
        let mime = if bytes.starts_with(b"\x89PNG") {
            "image/png"
        } else if bytes.starts_with(b"\xff\xd8\xff") {
            "image/jpeg"
        } else if bytes.starts_with(b"GIF8") {
            "image/gif"
        } else if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP") {
            "image/webp"
        } else {
            tracing::debug!(%path, "Pi attachment is not an inlinable image; path ref only");
            continue;
        };
        // The file may have grown since its metadata was read.
        if bytes.len() as u64 > each || bytes.len() as u64 > total - inlined {
            tracing::debug!(%path, "Pi attachment over inline cap; path ref only");
            continue;
        }
        inlined += bytes.len() as u64;
        images.push(json!({"type":"image","data":base64::engine::general_purpose::STANDARD.encode(bytes),"mimeType":mime}));
    }
    Value::Array(images)
}

/// The bytes of attachment `path`, or `None` when it holds more than
/// `room`. Confined to `root`: only a plain file, opened beneath it.
async fn read_attachment(root: Option<&Path>, path: &str, room: u64) -> std::io::Result<Option<Vec<u8>>> {
    let Some(root) = root else {
        if tokio::fs::metadata(path).await?.len() > room {
            return Ok(None);
        }
        let bytes = tokio::fs::read(path).await?;
        return Ok((bytes.len() as u64 <= room).then_some(bytes));
    };
    let (root, path) = (root.to_path_buf(), std::path::PathBuf::from(path));
    tokio::task::spawn_blocking(move || {
        use std::io::Read as _;
        use std::os::unix::fs::MetadataExt as _;
        let file = open_beneath(&root, &path)?;
        let meta = file.metadata()?;
        if !meta.is_file() {
            return Err(std::io::Error::other("not a file"));
        }
        if meta.nlink() > 1 {
            return Err(std::io::Error::other("it has other names (a hard link)"));
        }
        if meta.len() > room {
            return Ok(None);
        }
        let mut bytes = Vec::new();
        file.take(room + 1).read_to_end(&mut bytes)?;
        Ok((bytes.len() as u64 <= room).then_some(bytes))
    })
    .await
    .map_err(std::io::Error::other)?
}

/// `path` opened for reading if, as it is opened, it lies beneath `root`
/// (canonical): resolved by the kernel relative to the root's own fd with
/// `openat2(RESOLVE_BENEATH)`, so a link or a folder swapped in meanwhile
/// can't lead out of it. Without `openat2` (Linux before 5.6), opened
/// without following a last link and judged by where the open file is.
#[cfg(target_os = "linux")]
fn open_beneath(root: &Path, path: &Path) -> std::io::Result<std::fs::File> {
    use std::os::fd::{AsRawFd as _, FromRawFd as _};
    use std::os::unix::ffi::OsStrExt as _;
    use std::os::unix::fs::OpenOptionsExt as _;
    let outside = || std::io::Error::other("outside the sandboxed project");
    let relative = match path.strip_prefix(root) {
        Ok(relative) => relative.to_path_buf(),
        Err(_) => {
            let folder = std::fs::canonicalize(path.parent().ok_or_else(outside)?)?;
            folder.join(path.file_name().ok_or_else(outside)?).strip_prefix(root).map_err(|_| outside())?.to_path_buf()
        }
    };
    if relative.as_os_str().is_empty() {
        return Err(outside());
    }
    let dir = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_PATH | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(root)?;
    let name = std::ffi::CString::new(relative.as_os_str().as_bytes()).map_err(std::io::Error::other)?;
    let flags = libc::O_RDONLY | libc::O_NONBLOCK | libc::O_NOCTTY | libc::O_CLOEXEC;
    // SAFETY: zeroed is a valid open_how (no flags, no resolve rules).
    let mut how: libc::open_how = unsafe { std::mem::zeroed() };
    how.flags = flags as u64;
    how.resolve = libc::RESOLVE_BENEATH | libc::RESOLVE_NO_MAGICLINKS;
    // SAFETY: a live dir fd, a NUL-ended path and an open_how of the size given.
    let fd = unsafe {
        libc::syscall(
            libc::SYS_openat2,
            dir.as_raw_fd(),
            name.as_ptr(),
            &how as *const libc::open_how,
            std::mem::size_of::<libc::open_how>(),
        )
    };
    if fd >= 0 {
        // SAFETY: the kernel just handed over this fd.
        return Ok(unsafe { std::fs::File::from_raw_fd(fd as i32) });
    }
    let error = std::io::Error::last_os_error();
    if error.raw_os_error() != Some(libc::ENOSYS) {
        return Err(error);
    }
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(flags | libc::O_NOFOLLOW)
        .open(root.join(&relative))?;
    let at = std::fs::read_link(format!("/proc/self/fd/{}", file.as_raw_fd()))?;
    if !at.starts_with(root) {
        return Err(outside());
    }
    Ok(file)
}

/// No sandbox runs off Linux; checked as [`readable`] does.
#[cfg(not(target_os = "linux"))]
fn open_beneath(root: &Path, path: &Path) -> std::io::Result<std::fs::File> {
    let canonical = std::fs::canonicalize(path)?;
    if !canonical.starts_with(root) {
        return Err(std::io::Error::other("outside the sandboxed project"));
    }
    std::fs::File::open(canonical)
}

#[cfg(test)]
mod tests {
    use super::{load_images, load_images_capped};

    /// K6: a sandboxed fork's session is made in its own state folder (the
    /// store admits it), from a copy that doesn't outlive the fork.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_sandboxed_forks_session_is_made_in_its_own_state_folder() {
        let dir = tempfile::tempdir().unwrap();
        let (work, state) = (dir.path().join("work"), dir.path().join("state"));
        std::fs::create_dir_all(&work).unwrap();
        // The source lives outside the fork's state folder, where the host's Pi
        // keeps its sessions.
        let source = dir.path().join("agent/sessions/--work--/source.jsonl");
        std::fs::create_dir_all(source.parent().unwrap()).unwrap();
        std::fs::write(
            &source,
            concat!(
                "{\"type\":\"session\",\"version\":3,\"id\":\"src\",\"cwd\":\"/\"}\n",
                "{\"type\":\"message\",\"id\":\"u1\",\"parentId\":null,\"message\":{\"role\":\"user\",\"content\":[]}}\n",
                "{\"type\":\"message\",\"id\":\"a1\",\"parentId\":\"u1\",\"message\":{\"role\":\"assistant\",\"content\":[]}}\n",
                "{\"type\":\"message\",\"id\":\"u2\",\"parentId\":\"a1\",\"message\":{\"role\":\"user\",\"content\":[]}}\n",
            ),
        )
        .unwrap();
        let before = std::fs::read(&source).unwrap();
        let pi = super::PiHarness::new()
            .with_executable(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/fake-pi-rpc.py"))
            .with_agent_dir(dir.path().join("agent"));
        let store = super::sessions::Store::new(Some(dir.path().join("index")), None).confined(&state);
        let request = zend_proto::RunRequest {
            prompt: "hi".into(),
            harness: None,
            model: None,
            reasoning: None,
            model_options: Default::default(),
            cwd: work.display().to_string(),
            sandbox: zend_proto::SandboxLevel::WorkspaceWrite,
            auto_approve: true,
            access: Default::default(),
            plan: false,
            resume: None,
            attachments: vec![],
            worktree: None,
            mcp: None,
            env: Default::default(),
            extra_mcp: Vec::new(),
            instructions: Vec::new(),
            fork_from: None,
        };
        let native = zend_proto::NativeFork {
            session_id: "src".into(),
            session_file: source.display().to_string(),
            leaf: "a1".into(),
            fallback_prompt: String::new(),
            ..Default::default()
        };
        let (file, _) = pi.native_fork(&request, &native, &store, None, &crate::CancellationToken::new()).await.unwrap();
        assert!(file.starts_with(state.join("sessions")), "{}", file.display());
        assert!(store.admits(&file));
        let text = std::fs::read_to_string(&file).unwrap();
        let named = source.canonicalize().unwrap();
        assert!(text.contains(&format!("\"parentSession\":\"{}\"", named.display())), "{text}");
        assert!(text.contains("\"a1\"") && !text.contains("\"u2\""), "{text}");
        // Only the fork is left in the state folder; the source untouched.
        let left: Vec<_> = std::fs::read_dir(state.join("sessions")).unwrap().map(|e| e.unwrap().path()).collect();
        assert_eq!(left, [file]);
        assert_eq!(std::fs::read(&source).unwrap(), before);
    }

    /// Review finding 1: a sandboxed fork copies only a session the host's
    /// store has, and touches no file but its own, whatever its Pi names.
    #[tokio::test]
    async fn a_sandboxed_fork_reads_and_writes_nothing_outside_its_store() {
        let dir = tempfile::tempdir().unwrap();
        let (work, state) = (dir.path().join("work"), dir.path().join("state"));
        std::fs::create_dir_all(&work).unwrap();
        let session =
            concat!(
                "{\"type\":\"session\",\"version\":3,\"id\":\"src\",\"cwd\":\"/\"}\n",
                "{\"type\":\"message\",\"id\":\"u1\",\"parentId\":null,\"message\":{\"role\":\"user\",\"content\":[]}}\n",
                "{\"type\":\"message\",\"id\":\"a1\",\"parentId\":\"u1\",\"message\":{\"role\":\"assistant\",\"content\":[]}}\n",
                "{\"type\":\"message\",\"id\":\"u2\",\"parentId\":\"a1\",\"message\":{\"role\":\"user\",\"content\":[]}}\n",
            );
        let pi = super::PiHarness::new()
            .with_executable(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/fake-pi-rpc.py"))
            .with_agent_dir(dir.path().join("agent"))
            .with_session_store(dir.path().join("index"));
        let store = super::sessions::Store::new(Some(dir.path().join("index")), None).confined(&state);
        let request = zend_proto::RunRequest {
            prompt: "hi".into(),
            harness: None,
            model: None,
            reasoning: None,
            model_options: Default::default(),
            cwd: work.display().to_string(),
            sandbox: zend_proto::SandboxLevel::WorkspaceWrite,
            auto_approve: true,
            access: Default::default(),
            plan: false,
            resume: None,
            attachments: vec![],
            worktree: None,
            mcp: None,
            env: Default::default(),
            extra_mcp: Vec::new(),
            instructions: Vec::new(),
            fork_from: None,
        };
        let leftovers = || -> Vec<String> {
            let mut found = vec![];
            let mut dirs = vec![state.clone()];
            while let Some(at) = dirs.pop() {
                for entry in std::fs::read_dir(&at).into_iter().flatten().flatten() {
                    let path = entry.path();
                    if path.is_dir() {
                        dirs.push(path);
                    } else if std::fs::read_to_string(&path).is_ok_and(|t| t.contains("\"a1\"")) {
                        found.push(path.display().to_string());
                    }
                }
            }
            found
        };

        // A session file the host's store doesn't have: never copied in.
        let planted = dir.path().join("planted.jsonl");
        std::fs::write(&planted, session).unwrap();
        let native = zend_proto::NativeFork {
            session_id: "src".into(),
            session_file: planted.display().to_string(),
            leaf: "a1".into(),
            fallback_prompt: String::new(),
            ..Default::default()
        };
        assert!(pi.native_fork(&request, &native, &store, None, &crate::CancellationToken::new()).await.is_err());
        assert_eq!(leftovers(), Vec::<String>::new());

        // The host's own session, but its Pi names a file outside its
        // folder as the copy: that file is neither used nor removed.
        let source = dir.path().join("agent/sessions/--work--/source.jsonl");
        std::fs::create_dir_all(source.parent().unwrap()).unwrap();
        std::fs::write(&source, session).unwrap();
        let victim = dir.path().join("victim.jsonl");
        std::fs::write(&victim, session).unwrap();
        std::fs::write(work.join("report-file"), victim.display().to_string()).unwrap();
        let native = zend_proto::NativeFork { session_file: source.display().to_string(), ..native };
        assert!(pi.native_fork(&request, &native, &store, None, &crate::CancellationToken::new()).await.is_err());
        assert_eq!(std::fs::read_to_string(&victim).unwrap(), session, "the named file kept");
        assert_eq!(std::fs::read_to_string(&source).unwrap(), session);
        assert_eq!(leftovers(), Vec::<String>::new());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_sandboxed_run_inlines_only_attachments_inside_its_project() {
        use std::path::{Path, PathBuf};
        let home = tempfile::tempdir().unwrap();
        let project = home.path().join("p");
        std::fs::create_dir_all(project.join("img")).unwrap();
        std::fs::create_dir_all(home.path().join(".ssh")).unwrap();
        let inside = project.join("img/a.png");
        let secret = home.path().join(".ssh/id.png");
        let elsewhere = home.path().join("b.png");
        for file in [&inside, &secret, &elsewhere] {
            std::fs::write(file, b"x").unwrap();
        }
        // A link in the project to a file outside it: judged by its target.
        let link = project.join("img/link.png");
        std::os::unix::fs::symlink(&secret, &link).unwrap();
        let host = crate::sandbox::Host {
            home: home.path().into(),
            bwrap: Some(PathBuf::from("/bin/sh")),
            pasta: Some(PathBuf::from("/bin/sh")),
            hidden: vec![],
        };
        let sandbox = crate::sandbox::Sandbox::project(&project, host).unwrap();
        let paths: Vec<String> = [&inside, &secret, &elsewhere, &link]
            .iter()
            .map(|p| p.display().to_string())
            .collect();
        assert_eq!(super::readable(Some(&sandbox), &paths), [inside.display().to_string()]);
        assert_eq!(super::readable(None, &paths), paths);
        assert!(!sandbox.may_read(Path::new("/etc/passwd")));
    }

    #[tokio::test]
    async fn unsupported_or_missing_attachments_do_not_fail_the_turn() {
        let dir = tempfile::tempdir().unwrap();
        let png = dir.path().join("a.png");
        std::fs::write(&png, b"\x89PNG\r\n\x1a\nrest").unwrap();
        let svg = dir.path().join("b.svg");
        std::fs::write(&svg, b"<svg xmlns=\"http://www.w3.org/2000/svg\"/>").unwrap();
        let missing = dir.path().join("gone.jpg");
        let images = load_images(&[
            svg.display().to_string(),
            missing.display().to_string(),
            png.display().to_string(),
        ])
        .await;
        let images = images.as_array().unwrap();
        assert_eq!(images.len(), 1);
        assert_eq!(images[0]["mimeType"], "image/png");
    }

    #[tokio::test]
    async fn files_over_either_cap_ride_as_path_refs_only() {
        use base64::Engine;
        let dir = tempfile::tempdir().unwrap();
        let png = |name: &str, len: usize| {
            let mut bytes = b"\x89PNG\r\n\x1a\n".to_vec();
            bytes.resize(len, b'.');
            let path = dir.path().join(name);
            std::fs::write(&path, bytes).unwrap();
            path.display().to_string()
        };
        // 10 bytes each, 15 together: `big` is over its own cap, `third`
        // over what is left of the total, `small` still fits.
        let paths = [
            png("first", 8),
            png("big", 12),
            png("third", 8),
            png("small", 4),
        ];
        let images = load_images_capped(&paths, 10, 15).await;
        let lengths: Vec<_> = images
            .as_array()
            .unwrap()
            .iter()
            .map(|image| {
                base64::engine::general_purpose::STANDARD
                    .decode(image["data"].as_str().unwrap())
                    .unwrap()
                    .len()
            })
            .collect();
        assert_eq!(lengths, [8, 4]);
    }

    /// A sandboxed run inlines an attachment from what it opened beneath
    /// the project: one swapped back and forth with a link to a file
    /// outside (RENAME_EXCHANGE) while it's read is never read from there;
    /// a link out, a hard link and a fifo aren't read at all.
    #[cfg(target_os = "linux")]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_sandboxed_run_reads_attachments_only_from_beneath_its_project() {
        use std::sync::atomic::{AtomicBool, Ordering};
        let home = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(home.path()).unwrap().join("p");
        std::fs::create_dir_all(&root).unwrap();
        let outside = root.parent().unwrap().join("secret.png");
        std::fs::write(&outside, b"\x89PNG\r\n\x1a\nOUTSIDE").unwrap();
        let inside = root.join("a.png");
        std::fs::write(&inside, b"\x89PNG\r\n\x1a\ninside").unwrap();
        let decoded = |images: &serde_json::Value| -> Vec<Vec<u8>> {
            use base64::Engine;
            images.as_array().unwrap().iter().map(|i| base64::engine::general_purpose::STANDARD.decode(i["data"].as_str().unwrap()).unwrap()).collect()
        };
        let one = |path: &std::path::Path| vec![path.display().to_string()];
        assert_eq!(decoded(&super::load_images_in(Some(&root), &one(&inside)).await), [b"\x89PNG\r\n\x1a\ninside".to_vec()]);
        // Not read beneath the project: a link out, a hard link, a fifo.
        let link = root.join("link.png");
        std::os::unix::fs::symlink(&outside, &link).unwrap();
        let hard = root.join("hard.png");
        std::fs::hard_link(&inside, &hard).unwrap();
        let fifo = root.join("fifo.png");
        let c = std::ffi::CString::new(fifo.as_os_str().as_encoded_bytes()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o600) }, 0);
        for path in [&link, &hard, &fifo] {
            assert_eq!(decoded(&super::load_images_in(Some(&root), &one(path)).await).len(), 0, "{}", path.display());
        }
        // Control: unconfined, the link is read (it's the owner's own run).
        assert_eq!(decoded(&super::load_images_in(None, &one(&link)).await), [b"\x89PNG\r\n\x1a\nOUTSIDE".to_vec()]);
        std::fs::remove_file(&hard).unwrap();
        // The swap: a.png and link.png trade places as fast as they can.
        let stop = std::sync::Arc::new(AtomicBool::new(false));
        let swapper = {
            let (stop, a, b) = (stop.clone(), inside.clone(), link.clone());
            std::thread::spawn(move || {
                let a = std::ffi::CString::new(a.as_os_str().as_encoded_bytes()).unwrap();
                let b = std::ffi::CString::new(b.as_os_str().as_encoded_bytes()).unwrap();
                while !stop.load(Ordering::Relaxed) {
                    unsafe { libc::renameat2(libc::AT_FDCWD, a.as_ptr(), libc::AT_FDCWD, b.as_ptr(), libc::RENAME_EXCHANGE) };
                }
            })
        };
        let sandbox = crate::sandbox::Sandbox::project(&root, crate::sandbox::Host {
            home: home.path().into(),
            bwrap: Some(std::path::PathBuf::from("/bin/sh")),
            pasta: Some(std::path::PathBuf::from("/bin/sh")),
            hidden: vec![],
        })
        .unwrap();
        let (mut outside_reads, mut inside_reads, mut naive_outside) = (0, 0, 0);
        for _ in 0..2000 {
            let paths = super::readable(Some(&sandbox), &one(&inside));
            for bytes in decoded(&super::load_images_in(Some(&root), &paths).await) {
                if bytes.ends_with(b"OUTSIDE") { outside_reads += 1 } else { inside_reads += 1 }
            }
            // As before: checked, then read by path.
            if !paths.is_empty() && std::fs::read(&inside).is_ok_and(|b| b.ends_with(b"OUTSIDE")) {
                naive_outside += 1;
            }
        }
        stop.store(true, Ordering::Relaxed);
        swapper.join().unwrap();
        println!("swap: {inside_reads} inside reads, {outside_reads} outside; checked-then-read by path: {naive_outside} outside");
        assert_eq!(outside_reads, 0);
        assert!(inside_reads > 0, "the swap left nothing to read");
    }
}
