//! Hidden forks (plans/improve-prompt P1, P2, P4): one instruction on a
//! native copy of a Pi chat's session, through `EngineCore::hidden_forks`,
//! against the Pi-shaped `fake-pi-rpc.py` (its replies scripted by
//! `replies.json`, every launch and command logged with `log-commands`).
#![cfg(unix)]
use std::{path::PathBuf, sync::Arc, time::Duration};
use serde_json::{Value, json};
use zend_doc::MessagePart;
use zend_engine::hidden_fork::{ForkUsage, HiddenForkError, HiddenForkRequest};
use zend_engine::{EngineCore, HarnessRegistry};
use zend_harness::{CancellationToken, PiHarness};
use zend_proto::{ChatConfig, HarnessId, ReasoningLevel, RunRequest, SandboxLevel};

fn request(prompt: &str, cwd: &str) -> RunRequest {
    RunRequest {
        mcp: None,
        prompt: prompt.into(),
        harness: None,
        model: None,
        reasoning: None,
        model_options: Default::default(),
        cwd: cwd.into(),
        sandbox: SandboxLevel::WorkspaceWrite,
        auto_approve: true,
        access: Default::default(),
        plan: false,
        resume: None,
        attachments: vec![],
        worktree: None,
        env: Default::default(),
        extra_mcp: Vec::new(),
        instructions: Vec::new(),
        fork_from: None,
    }
}

fn pi_config() -> ChatConfig {
    ChatConfig {
        harness: HarnessId::Pi,
        model: None,
        reasoning: None,
        model_options: Default::default(),
        sandbox: SandboxLevel::WorkspaceWrite,
        access: Default::default(),
        plan: false,
    }
}

struct World {
    core: EngineCore,
    cwd: PathBuf,
    dir: tempfile::TempDir,
}

/// What a hidden fork must leave as it was.
#[derive(Debug, PartialEq)]
struct Snapshot {
    chats: Vec<String>,
    session: Vec<u8>,
    transcript: Value,
    index: Vec<String>,
    session_folder: Vec<String>,
}

impl World {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let cwd = dir.path().join("work");
        std::fs::create_dir_all(&cwd).unwrap();
        Self::in_folder(dir, cwd)
    }

    fn in_folder(dir: tempfile::TempDir, cwd: PathBuf) -> Self {
        Self::in_folder_with(dir, cwd, Duration::from_millis(100))
    }

    fn in_folder_with(dir: tempfile::TempDir, cwd: PathBuf, kill_grace: Duration) -> Self {
        let fixture = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../harness/tests/fixtures/fake-pi-rpc.py");
        let registry = HarnessRegistry::new();
        registry.register(Arc::new(
            PiHarness::new()
                .with_executable(fixture)
                .with_session_store(dir.path().join("index"))
                .with_agent_dir(dir.path().join("agent"))
                .with_graces(Duration::from_millis(50), kill_grace),
        ));
        let core = EngineCore::assemble(dir.path(), Arc::new(registry), HarnessId::Pi, None).unwrap();
        std::fs::write(cwd.join("log-commands"), "").unwrap();
        World { core, cwd, dir }
    }

    fn chat(&self, chat: &str) {
        self.core
            .workspace
            .create_chat(chat, None, Some(&self.core.device_id), Some(pi_config()), None)
            .unwrap();
    }

    fn replies(&self, replies: Value) {
        std::fs::write(self.cwd.join("replies.json"), replies.to_string()).unwrap();
    }

    /// Send `prompt` as user entry `id` and wait for its reply and the turn's end.
    async fn turn(&self, chat: &str, id: &str, prompt: &str) {
        self.start_turn(chat, id, prompt).await;
        let handle = self.core.doc_host.open(chat).unwrap();
        tokio::time::timeout(Duration::from_secs(15), async {
            loop {
                let entries = handle.doc().read_entries().unwrap();
                let after = entries.iter().position(|e| e.id == id).map_or(entries.len(), |at| at + 1);
                let replied = entries[after..].iter().any(|e| {
                    e.parts.iter().any(|p| matches!(p, MessagePart::Text { text, .. } if text.contains("reply:")))
                });
                if replied && !self.core.sessions.turn_in_flight(chat) {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("{chat}: no reply to {id}"));
    }

    async fn start_turn(&self, chat: &str, id: &str, prompt: &str) {
        self.core
            .sessions
            .dispatch(chat, HarnessId::Pi, request(prompt, &self.cwd.display().to_string()), Some(id.into()))
            .await
            .unwrap();
    }

    /// "src": two finished turns, PINEAPPLE and BANANA.
    async fn source(&self) {
        self.chat("src");
        self.turn("src", "u1", "say PINEAPPLE").await;
        self.turn("src", "u2", "say BANANA").await;
    }

    fn session_file(&self, chat: &str) -> PathBuf {
        let marks = self.core.doc_host.open(chat).unwrap().doc().native_turns();
        PathBuf::from(&marks.last().unwrap_or_else(|| panic!("{chat}: no native turn")).session_file)
    }

    async fn fork(&self, chat: &str, instruction: &str) -> Result<zend_engine::hidden_fork::HiddenForkReply, HiddenForkError> {
        self.fork_with(chat, instruction, Duration::from_secs(20), 20_000, CancellationToken::new()).await
    }

    async fn fork_with(
        &self,
        chat: &str,
        instruction: &str,
        timeout: Duration,
        max_bytes: usize,
        cancel: CancellationToken,
    ) -> Result<zend_engine::hidden_fork::HiddenForkReply, HiddenForkError> {
        self.core
            .hidden_forks
            .run(HiddenForkRequest { chat_id: chat, instruction, timeout, max_bytes, cancel })
            .await
    }

    fn lines(&self, log: &str) -> Vec<Value> {
        std::fs::read_to_string(self.cwd.join(log))
            .unwrap_or_default()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect()
    }

    /// The Pi launches of hidden forks: those whose sessions live in a scope.
    fn hidden_launches(&self) -> Vec<Value> {
        let in_scope = |a: &Value| a.as_str().is_some_and(|a| a.contains(zend_engine::hidden_fork::SCOPES_DIR));
        self.lines("launches.log").into_iter().filter(|l| l["argv"].as_array().unwrap().iter().any(in_scope)).collect()
    }

    fn snapshot(&self, chat: &str) -> Snapshot {
        let file = self.session_file(chat);
        let listing = |dir: &std::path::Path| {
            // The fake Pi's session folder is its working folder: the
            // test's own control files and logs there don't count.
            let controls = [
                "replies.json", "commands.log", "launches.log", "log-commands", "die-after-fork", "slow-open",
                "orphans.log", "slow-exit", "compact", "retry", "tool-call",
            ];
            let mut names: Vec<String> = std::fs::read_dir(dir)
                .map(|d| d.flatten().map(|e| e.file_name().into_string().unwrap()).collect())
                .unwrap_or_default();
            names.retain(|n| !controls.contains(&n.as_str()));
            names.sort();
            names
        };
        let mut chats: Vec<String> = self.core.workspace.read_chats().unwrap().into_iter().map(|c| c.id).collect();
        chats.sort();
        Snapshot {
            chats,
            session: std::fs::read(&file).unwrap(),
            transcript: serde_json::to_value(self.core.doc_host.open(chat).unwrap().doc().read_entries().unwrap()).unwrap(),
            index: listing(&self.dir.path().join("index")),
            session_folder: listing(file.parent().unwrap()),
        }
    }

    /// Nothing of a hidden fork is left: its scope, its Pi, any row, doc,
    /// index entry or file beside the source (P2).
    fn assert_left_nothing(&self, before: &Snapshot) {
        let scopes = self.core.hidden_forks.scopes_dir();
        let left: Vec<_> = std::fs::read_dir(scopes).map(|d| d.flatten().map(|e| e.path()).collect()).unwrap_or_default();
        assert_eq!(left, Vec::<PathBuf>::new(), "the scope goes");
        let launches = self.hidden_launches();
        assert!(!launches.is_empty(), "a hidden fork's Pi was launched");
        for launch in launches {
            let pid = launch["pid"].as_u64().unwrap().to_string();
            let alive = std::process::Command::new("kill").args(["-0", &pid]).status().unwrap().success();
            assert!(!alive, "the hidden fork's Pi {pid} is gone");
        }
        let after = self.snapshot("src");
        assert_eq!(after.chats, before.chats, "no new chat row");
        assert!(after.session == before.session, "the source's session file is byte-identical");
        assert_eq!(after.transcript, before.transcript, "its transcript unchanged");
        assert_eq!(after.index, before.index, "no session-index entry");
        assert_eq!(after.session_folder, before.session_folder, "no staging or kept file beside the source");
        assert!(!self.core.sessions.turn_in_flight("src"));
    }

    fn prompts_since(&self, from: usize) -> Vec<Value> {
        self.lines("commands.log")[from..].iter().filter(|c| c["type"] == "prompt").cloned().collect()
    }
}

// ---- P1 ----

#[tokio::test]
async fn hidden_fork_reply_sees_prior_turns() {
    let w = World::new();
    w.core.sessions.serve_mcp_endpoint(w.core.rpc_service()).await.unwrap();
    w.source().await;
    w.replies(json!([{"match": "IMPROVE", "text": "seen: {history} ids: {ids} tools: {zend_tools}"}]));
    let reply = w.fork("src", "IMPROVE this").await.unwrap();
    assert!(reply.text.starts_with("seen: say PINEAPPLE | say BANANA ids: "), "{}", reply.text);
    // The copied entries keep the source's ids.
    let source_ids: Vec<String> = std::fs::read_to_string(w.session_file("src"))
        .unwrap()
        .lines()
        .skip(1)
        .map(|l| serde_json::from_str::<Value>(l).unwrap()["id"].as_str().unwrap().to_owned())
        .collect();
    let ids = reply.text.split(" ids: ").nth(1).unwrap().split(" tools: ").next().unwrap();
    assert_eq!(ids, source_ids.join(","), "{}", reply.text);
    // Zend's tools, read in this process, reached the fork as a snapshot.
    let tools = reply.text.split(" tools: ").nth(1).unwrap();
    assert!(tools.split(',').any(|t| t == "whoami"), "{tools}");
    let launch = w.hidden_launches().pop().unwrap();
    let mcp: Value = serde_json::from_str(launch["env"]["ZEND_PI_MCP"].as_str().unwrap()).unwrap();
    assert!(mcp["snapshot"].as_str().unwrap().contains("hidden-forks"), "{mcp}");
    assert!(launch["env"].get("ZEND_MCP_TOKEN").is_none(), "{launch}");
    w.core.shutdown().await;
}

#[tokio::test]
async fn hidden_fork_reply_one_submission() {
    let w = World::new();
    w.source().await;
    let from = w.lines("commands.log").len();
    w.replies(json!([{"match": "IMPROVE", "text": "better"}]));
    let reply = w.fork("src", "IMPROVE: one").await.unwrap();
    assert_eq!(reply.text, "better");
    let prompts = w.prompts_since(from);
    assert_eq!(prompts.len(), 1, "{prompts:?}");
    assert_eq!(prompts[0]["message"], "IMPROVE: one");
    w.core.shutdown().await;
}

#[tokio::test]
async fn hidden_fork_reply_model_effort_options() {
    let w = World::new();
    w.source().await;
    w.replies(json!([{"match": "IMPROVE", "text": "ok"}]));
    let config = ChatConfig { model: Some("mock/deep".into()), reasoning: Some(ReasoningLevel::High), ..pi_config() };
    w.core.workspace.set_chat_config("src", &config).unwrap();
    let from = w.lines("commands.log").len();
    w.fork("src", "IMPROVE").await.unwrap();
    let sent = w.lines("commands.log")[from..].to_vec();
    assert!(sent.iter().any(|c| c["type"] == "set_model" && c["provider"] == "mock" && c["modelId"] == "deep"), "{sent:?}");
    assert!(sent.iter().any(|c| c["type"] == "set_thinking_level" && c["level"] == "high"), "{sent:?}");
    // The chat's model options too: Pi's thinking off overrides the effort.
    let mut options = serde_json::Map::new();
    options.insert("pi_thinking".into(), json!("off"));
    w.core.workspace.set_chat_config("src", &ChatConfig { model_options: options, ..config }).unwrap();
    let from = w.lines("commands.log").len();
    w.fork("src", "IMPROVE").await.unwrap();
    let sent = w.lines("commands.log")[from..].to_vec();
    assert!(sent.iter().any(|c| c["type"] == "set_thinking_level" && c["level"] == "off"), "{sent:?}");
    assert!(!sent.iter().any(|c| c["type"] == "set_steering_mode"), "{sent:?}");
    w.core.shutdown().await;
}

#[tokio::test]
async fn hidden_fork_reply_raw_usage() {
    let w = World::new();
    w.source().await;
    w.replies(json!([{"match": "IMPROVE", "text": "ok", "usage": {"input": 12, "output": 5, "cacheRead": 3400, "cacheWrite": 56, "totalTokens": 3473}}]));
    let reply = w.fork("src", "IMPROVE").await.unwrap();
    assert_eq!(reply.usage, Some(ForkUsage { input: 12, cache_read: 3400, cache_write: 56 }));
    w.core.shutdown().await;
}

#[tokio::test]
async fn hidden_fork_reply_too_long() {
    let w = World::new();
    w.source().await;
    let long = "é".repeat(60); // 120 bytes, 60 characters
    w.replies(json!([{"match": "IMPROVE", "text": long}]));
    let error = w.fork_with("src", "IMPROVE", Duration::from_secs(20), 100, CancellationToken::new()).await.unwrap_err();
    assert_eq!(error, HiddenForkError::TooLong { bytes: 120 });
    let reply = w.fork_with("src", "IMPROVE", Duration::from_secs(20), 120, CancellationToken::new()).await.unwrap();
    assert_eq!(reply.text, long);
    w.core.shutdown().await;
}

#[tokio::test]
async fn hidden_fork_twice_in_a_row() {
    let w = World::new();
    w.source().await;
    w.replies(json!([{"match": "IMPROVE", "text": "again: {message}"}]));
    assert_eq!(w.fork("src", "IMPROVE one").await.unwrap().text, "again: IMPROVE one");
    assert_eq!(w.fork("src", "IMPROVE two").await.unwrap().text, "again: IMPROVE two");
    w.core.shutdown().await;
}

#[tokio::test]
async fn hidden_fork_busy_while_running() {
    let w = Arc::new(World::new());
    w.source().await;
    w.replies(json!([{"match": "IMPROVE", "text": "slow", "delayMs": 1500}]));
    let first = {
        let w = w.clone();
        tokio::spawn(async move { w.fork("src", "IMPROVE").await })
    };
    tokio::time::timeout(Duration::from_secs(10), async {
        while !w.core.hidden_forks.running("src") {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(w.fork("src", "IMPROVE").await.unwrap_err(), HiddenForkError::Busy);
    assert_eq!(first.await.unwrap().unwrap().text, "slow");
    w.core.shutdown().await;
}

// ---- P2 ----

#[tokio::test]
async fn hidden_fork_leaves_nothing_after_success() {
    let w = World::new();
    w.source().await;
    let before = w.snapshot("src");
    w.replies(json!([{"match": "IMPROVE", "text": "done"}]));
    w.fork("src", "IMPROVE").await.unwrap();
    w.assert_left_nothing(&before);
    w.core.shutdown().await;
}

#[tokio::test]
async fn hidden_fork_leaves_nothing_after_copy_failure() {
    let w = World::new();
    w.source().await;
    let before = w.snapshot("src");
    let from = w.lines("commands.log").len();
    std::fs::write(w.cwd.join("die-after-fork"), "").unwrap();
    let error = w.fork("src", "IMPROVE").await.unwrap_err();
    std::fs::remove_file(w.cwd.join("die-after-fork")).unwrap();
    assert!(matches!(&error, HiddenForkError::Failed(why) if why.contains("native fork failed")), "{error:?}");
    assert_eq!(w.prompts_since(from), Vec::<Value>::new());
    w.assert_left_nothing(&before);
    w.core.shutdown().await;
}

#[tokio::test]
async fn hidden_fork_leaves_nothing_after_timeout() {
    let w = World::new();
    w.source().await;
    let before = w.snapshot("src");
    w.replies(json!([{"match": "IMPROVE", "text": "late", "delayMs": 4000}]));
    let error = w.fork_with("src", "IMPROVE", Duration::from_millis(1500), 20_000, CancellationToken::new()).await.unwrap_err();
    assert_eq!(error, HiddenForkError::Timeout);
    w.assert_left_nothing(&before);
    w.core.shutdown().await;
}

#[tokio::test]
async fn hidden_fork_leaves_nothing_after_cancel() {
    let w = Arc::new(World::new());
    w.source().await;
    let before = w.snapshot("src");
    w.replies(json!([{"match": "IMPROVE", "text": "late", "delayMs": 4000}]));
    let cancel = CancellationToken::new();
    let run = {
        let (w, cancel) = (w.clone(), cancel.clone());
        tokio::spawn(async move { w.fork_with("src", "IMPROVE", Duration::from_secs(20), 20_000, cancel).await })
    };
    // Cancelled once its prompt reached Pi.
    tokio::time::timeout(Duration::from_secs(10), async {
        while !w.lines("commands.log").iter().any(|c| c["type"] == "prompt" && c["message"] == "IMPROVE") {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    cancel.cancel();
    let error = tokio::time::timeout(Duration::from_secs(10), run).await.unwrap().unwrap().unwrap_err();
    assert_eq!(error, HiddenForkError::Cancelled);
    w.assert_left_nothing(&before);
    // `HiddenForks::cancel` by chat ends one the same way.
    let run = {
        let w = w.clone();
        tokio::spawn(async move { w.fork("src", "IMPROVE").await })
    };
    tokio::time::timeout(Duration::from_secs(10), async {
        while !w.core.hidden_forks.running("src") {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    assert!(w.core.hidden_forks.cancel("src"));
    assert_eq!(run.await.unwrap().unwrap_err(), HiddenForkError::Cancelled);
    w.assert_left_nothing(&before);
    w.core.shutdown().await;
}

#[tokio::test]
async fn hidden_fork_source_unchanged() {
    let w = World::new();
    w.source().await;
    let before = w.snapshot("src");
    w.replies(json!([{"match": "IMPROVE", "text": "done"}]));
    w.fork("src", "IMPROVE").await.unwrap();
    assert_eq!(std::fs::read(w.session_file("src")).unwrap(), before.session, "the source's session file is byte-identical");
    assert_eq!(w.snapshot("src").transcript, before.transcript, "its transcript unchanged");
    // And it runs on, on its own session, without the fork's turn.
    w.replies(json!([{"match": "WHAT", "text": "reply:now: {history}"}]));
    w.turn("src", "u3", "WHAT reply:").await;
    let entries = w.core.doc_host.open("src").unwrap().doc().read_entries().unwrap();
    let last = serde_json::to_string(&entries.last().unwrap().parts).unwrap();
    assert!(last.contains("now: say PINEAPPLE | say BANANA") && !last.contains("IMPROVE"), "{last}");
    w.core.shutdown().await;
}

// ---- P4 ----

/// `available` and `run` refuse `chat` for `reason`, the same, and nothing starts.
async fn refused(w: &World, chat: &str, reason: &str) {
    let launches = w.lines("launches.log").len();
    let available = w.core.hidden_forks.available(chat).expect_err("available refuses");
    assert_eq!(available.reason, reason, "{available:?}");
    let run = w.fork(chat, "IMPROVE").await.expect_err("run refuses");
    assert_eq!(run, HiddenForkError::Refused(available.clone()));
    assert!(!available.message.is_empty());
    assert_eq!(w.lines("launches.log").len(), launches, "no Pi started");
    let scopes: Vec<_> = std::fs::read_dir(w.core.hidden_forks.scopes_dir()).map(|d| d.flatten().map(|e| e.path()).collect()).unwrap_or_default();
    assert_eq!(scopes, Vec::<PathBuf>::new(), "no scope made");
}

#[tokio::test]
async fn hidden_fork_refused_not_pi() {
    let w = World::new();
    let config = ChatConfig { harness: HarnessId::ClaudeCode, ..pi_config() };
    w.core.workspace.create_chat("claude", None, Some(&w.core.device_id), Some(config.clone()), None).unwrap();
    refused(&w, "claude", "not_pi").await;
    // A Pi chat switched to another provider for its next turn too.
    w.source().await;
    w.core.workspace.set_chat_config("src", &config).unwrap();
    refused(&w, "src", "not_pi").await;
    w.core.shutdown().await;
}

#[tokio::test]
async fn hidden_fork_refused_provider_switched() {
    let w = World::new();
    w.source().await;
    w.core.doc_host.open("src").unwrap().doc().mark_provider_switched().unwrap();
    refused(&w, "src", "provider_switched").await;
    w.core.shutdown().await;
}

#[tokio::test]
async fn hidden_fork_refused_rewound() {
    let w = World::new();
    w.source().await;
    w.core.sessions.rewind("src", "u2").await.unwrap();
    refused(&w, "src", "rewound").await;
    w.core.shutdown().await;
}

#[tokio::test]
async fn hidden_fork_refused_no_turn() {
    let w = World::new();
    w.chat("fresh");
    refused(&w, "fresh", "no_turn").await;
    w.core.shutdown().await;
}

#[tokio::test]
async fn hidden_fork_refused_unknown_chat() {
    let w = World::new();
    refused(&w, "no-such-chat", "unknown_chat").await;
    w.core.shutdown().await;
}

#[tokio::test]
async fn hidden_fork_refused_remote_unpaired() {
    let w = World::new();
    w.core.workspace.create_chat("elsewhere", None, Some("another-device"), Some(pi_config()), None).unwrap();
    refused(&w, "elsewhere", "remote_unpaired").await;
    w.core.shutdown().await;
}

#[tokio::test]
async fn hidden_fork_refused_sandboxed() {
    let w = World::new();
    w.source().await;
    // Marked sandboxed whether or not this host can confine that folder.
    let _ = w.core.sessions.sandbox_chat("src", &w.cwd).await;
    assert!(w.core.sessions.chat_sandbox("src").is_some());
    refused(&w, "src", "sandboxed").await;
    w.core.shutdown().await;
}

#[tokio::test]
async fn hidden_fork_refused_peer_confined() {
    // The source ran in a paired server's working copy.
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().join(zend_engine::peer_copies::COPIES_DIR).join("src");
    std::fs::create_dir_all(&cwd).unwrap();
    let w = World::in_folder(dir, cwd);
    w.source().await;
    refused(&w, "src", "peer_confined").await;
    w.core.shutdown().await;
}

#[tokio::test]
async fn hidden_fork_refused_source_running() {
    let w = World::new();
    w.source().await;
    w.replies(json!([{"match": "SLOW", "text": "reply:slow", "delayMs": 3000}]));
    w.start_turn("src", "u3", "SLOW").await;
    tokio::time::timeout(Duration::from_secs(10), async {
        while !w.lines("commands.log").iter().any(|c| c["type"] == "prompt" && c["message"] == "SLOW") {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    assert!(w.core.sessions.turn_in_flight("src"));
    refused(&w, "src", "source_running").await;
    w.core.shutdown().await;
}

#[tokio::test]
async fn hidden_fork_refused_no_tool_list() {
    let w = World::new();
    w.source().await;
    // A run would get Zend's stdio server (an IPC port, no endpoint): its
    // list can't be read in this process.
    w.core.sessions.set_ipc_port(1);
    refused(&w, "src", "no_tool_list").await;
    w.core.shutdown().await;
}

#[tokio::test]
async fn hidden_fork_available_same_as_run() {
    let w = World::new();
    w.chat("fresh");
    w.core.workspace.create_chat("elsewhere", None, Some("another-device"), Some(pi_config()), None).unwrap();
    for (chat, reason) in [("fresh", "no_turn"), ("elsewhere", "remote_unpaired"), ("nope", "unknown_chat")] {
        refused(&w, chat, reason).await;
    }
    // Where it runs, available says so.
    w.source().await;
    assert_eq!(w.core.hidden_forks.available("src"), Ok(()));
    w.replies(json!([{"match": "IMPROVE", "text": "fine"}]));
    assert_eq!(w.fork("src", "IMPROVE").await.unwrap().text, "fine");
    w.core.shutdown().await;
}

#[tokio::test]
async fn hidden_fork_available_starts_nothing() {
    let w = World::new();
    w.source().await;
    let launches = w.lines("launches.log").len();
    let commands = w.lines("commands.log").len();
    for _ in 0..3 {
        assert_eq!(w.core.hidden_forks.available("src"), Ok(()));
    }
    assert_eq!(w.lines("launches.log").len(), launches, "no Pi started");
    assert_eq!(w.lines("commands.log").len(), commands, "nothing sent");
    assert!(!w.core.hidden_forks.scopes_dir().exists() || std::fs::read_dir(w.core.hidden_forks.scopes_dir()).unwrap().next().is_none());
    w.core.shutdown().await;
}

// ---- P2, docs and child events ----

/// Every doc id the engine has persisted anything for: its snapshots, deltas,
/// outbox, inbox and sync jobs, read from the database file.
fn persisted_doc_ids(w: &World) -> Vec<String> {
    let conn = rusqlite::Connection::open_with_flags(
        w.core.doc_host.store().path(),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .unwrap();
    let mut ids = std::collections::BTreeSet::new();
    for table in ["snapshots", "snapshot_deltas", "row_deltas", "chat_outbox", "chat_outbox_initialized", "chat_inbox", "chat_sync_jobs"] {
        let Ok(mut stmt) = conn.prepare(&format!("SELECT DISTINCT doc_id FROM {table}")) else { continue };
        let rows = stmt.query_map([], |row| row.get::<_, String>(0)).unwrap();
        ids.extend(rows.flatten());
    }
    ids.into_iter().collect()
}

/// A hidden fork is no chat: no doc id appears in the store (it is saved
/// whole first, so a late save can't hide one), the chat list is as it was,
/// and the source's parent is told nothing (no run in it, no new entry),
/// while the fork runs and after the child-event window has closed.
#[tokio::test]
async fn hidden_fork_leaves_no_doc_and_no_child_event() {
    let w = World::new();
    let device = w.core.device_id.clone();
    w.core.workspace.create_chat("parent", None, Some(&device), Some(pi_config()), None).unwrap();
    w.core
        .workspace
        .create_chat_hosted(
            "src",
            None,
            Some(&device),
            None,
            Some(pi_config()),
            None,
            Some("parent".into()),
            Some(zend_proto::ChildKind::Subagent),
        )
        .unwrap();
    // Titled, so the auto-titler never starts a run of its own.
    w.core.workspace.rename_chat("parent", "Parent").unwrap();
    w.core.workspace.rename_chat("src", "Source").unwrap();
    w.turn("src", "u1", "say PINEAPPLE").await;
    w.turn("src", "u2", "say BANANA").await;
    let window = || tokio::time::sleep(zend_engine::child_events::WINDOW + Duration::from_millis(2500));
    // The events the two turns caused have been delivered by now.
    window().await;
    w.core.doc_host.flush_all();

    let parent_entries = |w: &World| w.core.doc_host.open("parent").unwrap().doc().read_entries().unwrap();
    let told = |entries: &[zend_doc::SessionMessageEntry]| {
        entries
            .iter()
            .filter(|e| {
                e.parts.iter().any(|p| {
                    matches!(p, MessagePart::Text { text, .. } if text.trim_start().starts_with(zend_engine::child_events::EVENT_PREFIX))
                })
            })
            .count()
    };
    let docs_before = persisted_doc_ids(&w);
    let chats_before: Vec<String> = {
        let mut c: Vec<String> = w.core.workspace.read_chats().unwrap().into_iter().map(|c| c.id).collect();
        c.sort();
        c
    };
    let parent_before = parent_entries(&w);
    assert_eq!(docs_before.iter().filter(|d| d.as_str() == "src" || d.as_str() == "parent").count(), 2, "{docs_before:?}");

    // What the session list shows while the fork runs: every chat that has a row.
    let mut rows = w.core.sessions.watch_sessions();
    let seen = Arc::new(std::sync::Mutex::new(std::collections::BTreeSet::new()));
    let watcher = {
        let seen = seen.clone();
        tokio::spawn(async move {
            loop {
                for s in rows.borrow_and_update().iter() {
                    seen.lock().unwrap().insert((s.chat_id.clone(), s.status == zend_proto::SessionStatus::Working));
                }
                if rows.changed().await.is_err() {
                    break;
                }
            }
        })
    };

    w.replies(json!([{"match": "IMPROVE", "text": "better"}]));
    assert_eq!(w.fork("src", "IMPROVE this").await.unwrap().text, "better");
    window().await;
    w.core.doc_host.flush_all();

    assert_eq!(persisted_doc_ids(&w), docs_before, "no new doc id persisted");
    let mut chats_after: Vec<String> = w.core.workspace.read_chats().unwrap().into_iter().map(|c| c.id).collect();
    chats_after.sort();
    assert_eq!(chats_after, chats_before, "no new chat row");
    let parent_after = parent_entries(&w);
    assert_eq!(parent_after.len(), parent_before.len(), "nothing was added to the parent's transcript");
    assert_eq!(told(&parent_after), told(&parent_before), "the parent was told nothing");
    assert!(!w.core.sessions.turn_in_flight("parent"), "no run started in the parent");
    watcher.abort();
    let seen = seen.lock().unwrap().clone();
    w.core.shutdown().await;
    let working: Vec<_> = seen.iter().filter(|(_, working)| *working).collect();
    assert!(working.is_empty(), "no chat showed as working during the fork: {working:?}");
    let ids: Vec<_> = seen.iter().map(|(id, _)| id.as_str()).collect();
    assert!(ids.iter().all(|id| *id == "src" || *id == "parent"), "no session row of its own: {ids:?}");
}

// ---- Review fixes (step 4 triage) ----

/// Whether `pid` still runs (a zombie, waiting on its parent, does not).
fn alive(pid: i32) -> bool {
    match std::fs::read_to_string(format!("/proc/{pid}/stat")) {
        Ok(stat) => !stat.rsplit(')').next().unwrap_or("").trim_start().starts_with('Z'),
        // SAFETY: signal 0 only checks that the process exists.
        Err(_) => unsafe { libc::kill(pid, 0) == 0 },
    }
}

async fn eventually(what: &str, within: Duration, mut done: impl FnMut() -> bool) {
    let end = std::time::Instant::now() + within;
    while !done() {
        assert!(std::time::Instant::now() < end, "{what}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

fn scopes_left(w: &World) -> Vec<PathBuf> {
    std::fs::read_dir(w.core.hidden_forks.scopes_dir()).map(|d| d.flatten().map(|e| e.path()).collect()).unwrap_or_default()
}

/// A fork of `chat` running in a task of its own (the caller may drop it).
fn spawn_fork(
    w: &World,
    chat: &'static str,
    instruction: &'static str,
    cancel: CancellationToken,
) -> tokio::task::JoinHandle<Result<zend_engine::hidden_fork::HiddenForkReply, HiddenForkError>> {
    let forks = w.core.hidden_forks.clone();
    tokio::spawn(async move {
        forks
            .run(HiddenForkRequest { chat_id: chat, instruction, timeout: Duration::from_secs(60), max_bytes: 20_000, cancel })
            .await
    })
}

fn hidden_pids(w: &World) -> Vec<i32> {
    w.hidden_launches().iter().map(|l| l["pid"].as_i64().unwrap() as i32).collect()
}

/// HF1: a cancel while the fork's Pi opens its copy ends that Pi and what
/// it started (a process in a session of its own), then the scope.
#[tokio::test]
async fn hidden_fork_cancel_during_startup_reaps_its_tree() {
    let w = World::new();
    w.source().await;
    std::fs::write(w.cwd.join("slow-open"), "30").unwrap();
    let cancel = CancellationToken::new();
    let run = spawn_fork(&w, "src", "IMPROVE", cancel.clone());
    let orphans = w.cwd.join("orphans.log");
    let mut orphan = None;
    eventually("the fork's Pi starts opening its copy", Duration::from_secs(15), || {
        orphan = std::fs::read_to_string(&orphans).ok().and_then(|t| t.lines().next().and_then(|l| l.parse::<i32>().ok()));
        orphan.is_some()
    })
    .await;
    let orphan = orphan.unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;
    cancel.cancel();
    let ended = tokio::time::timeout(Duration::from_secs(10), run).await.expect("a cancelled run ends").unwrap();
    assert_eq!(ended, Err(HiddenForkError::Cancelled));
    eventually("the fork's Pi is reaped", Duration::from_secs(5), || hidden_pids(&w).into_iter().all(|p| !alive(p))).await;
    eventually("what the fork's Pi started is gone", Duration::from_secs(5), || !alive(orphan)).await;
    eventually("its scope goes", Duration::from_secs(5), || scopes_left(&w).is_empty()).await;
    eventually("its slot is free", Duration::from_secs(5), || !w.core.hidden_forks.running("src")).await;
    w.core.shutdown().await;
}

/// HF1: a caller dropped after the reply, while the fork's Pi shuts down,
/// leaves the run's slot held until that Pi is reaped, then the scope goes.
#[tokio::test]
async fn hidden_fork_dropped_caller_keeps_the_slot_until_reaped() {
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().join("work");
    std::fs::create_dir_all(&cwd).unwrap();
    let w = World::in_folder_with(dir, cwd, Duration::from_secs(5));
    w.source().await;
    w.replies(json!([{"match": "IMPROVE", "text": "fine"}]));
    std::fs::write(w.cwd.join("slow-exit"), "1.5").unwrap();
    let prompted = |w: &World| w.lines("commands.log").iter().any(|c| c["type"] == "prompt" && c["message"] == "IMPROVE");
    let run = spawn_fork(&w, "src", "IMPROVE", CancellationToken::new());
    eventually("the fork gets its prompt", Duration::from_secs(15), || prompted(&w)).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    run.abort();
    let _ = run.await;
    assert!(w.core.hidden_forks.running("src"), "the slot is held until the fork's Pi is reaped");
    assert_eq!(w.fork("src", "IMPROVE").await, Err(HiddenForkError::Busy));
    eventually("the slot frees once its Pi is reaped", Duration::from_secs(15), || !w.core.hidden_forks.running("src")).await;
    assert!(hidden_pids(&w).into_iter().all(|p| !alive(p)), "the fork's Pi is reaped first");
    assert_eq!(scopes_left(&w), Vec::<PathBuf>::new(), "the scope goes with it");
    std::fs::remove_file(w.cwd.join("slow-exit")).unwrap();
    w.core.shutdown().await;
}

/// S1: a scope a killed engine left is swept at the next start.
#[tokio::test]
async fn hidden_fork_restart_sweeps_left_scopes() {
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().join("work");
    std::fs::create_dir_all(&cwd).unwrap();
    let left = dir.path().join(zend_engine::hidden_fork::SCOPES_DIR).join("left-by-a-killed-engine");
    std::fs::create_dir_all(&left).unwrap();
    std::fs::write(left.join("fork.jsonl"), "{}\n").unwrap();
    let w = World::in_folder(dir, cwd);
    eventually("the left scope is swept", Duration::from_secs(10), || !left.exists()).await;
    w.source().await;
    w.replies(json!([{"match": "IMPROVE", "text": "fine"}]));
    assert_eq!(w.fork("src", "IMPROVE").await.unwrap().text, "fine");
    w.core.shutdown().await;
}

/// HF6: the scopes' folder and each scope are the owner's alone (0700)
/// under the usual umask 022.
#[tokio::test]
async fn hidden_fork_scopes_are_private() {
    use std::os::unix::fs::PermissionsExt;
    // SAFETY: sets this test process's file-mode mask.
    unsafe { libc::umask(0o022) };
    let w = World::new();
    w.source().await;
    w.replies(json!([{"match": "IMPROVE", "text": "fine", "delayMs": 1500}]));
    let run = spawn_fork(&w, "src", "IMPROVE", CancellationToken::new());
    eventually("the run makes its scope", Duration::from_secs(10), || !scopes_left(&w).is_empty()).await;
    let mode = |p: &std::path::Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(w.core.hidden_forks.scopes_dir()), 0o700, "the scopes' folder");
    for scope in scopes_left(&w) {
        assert_eq!(mode(&scope), 0o700, "{}", scope.display());
    }
    assert_eq!(run.await.unwrap().unwrap().text, "fine");
    w.core.shutdown().await;
}

/// HF6, F7: a hidden-forks that is a link is neither followed by the
/// startup sweep nor used for a scope.
#[tokio::test]
async fn hidden_fork_symlinked_scopes_dir_is_not_followed() {
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().join("work");
    std::fs::create_dir_all(&cwd).unwrap();
    let outside = dir.path().join("outside");
    std::fs::create_dir_all(outside.join("kept")).unwrap();
    std::fs::write(outside.join("keep.txt"), "mine").unwrap();
    std::os::unix::fs::symlink(&outside, dir.path().join(zend_engine::hidden_fork::SCOPES_DIR)).unwrap();
    let w = World::in_folder(dir, cwd);
    tokio::time::sleep(Duration::from_millis(500)).await;
    let listing = || {
        let mut names: Vec<String> =
            std::fs::read_dir(&outside).unwrap().flatten().map(|e| e.file_name().into_string().unwrap()).collect();
        names.sort();
        names
    };
    assert_eq!(listing(), ["keep.txt", "kept"], "the sweep followed the link");
    w.source().await;
    w.replies(json!([{"match": "IMPROVE", "text": "fine"}]));
    let run = w.fork("src", "IMPROVE").await;
    assert_eq!(run.as_ref().map_err(HiddenForkError::code), Err("failed"), "{run:?}");
    assert_eq!(listing(), ["keep.txt", "kept"], "a scope was made through the link");
    w.core.shutdown().await;
}

/// HF2: the run's deadline and its cancel cover the preparation: a run
/// waiting for the device's run environment (its logins, up to 60 s) ends
/// on time, starting nothing.
#[tokio::test]
async fn hidden_fork_deadline_covers_preparation() {
    let w = World::new();
    w.source().await;
    w.core.registry.expect_run_environment();
    let launches = w.hidden_launches().len();
    let started = std::time::Instant::now();
    let ended = tokio::time::timeout(
        Duration::from_secs(10),
        w.fork_with("src", "IMPROVE", Duration::from_millis(500), 20_000, CancellationToken::new()),
    )
    .await
    .expect("the deadline ends a run waiting for its environment");
    assert_eq!(ended, Err(HiddenForkError::Timeout));
    assert!(started.elapsed() < Duration::from_secs(5), "{:?}", started.elapsed());
    let cancel = CancellationToken::new();
    let run = spawn_fork(&w, "src", "IMPROVE", cancel.clone());
    tokio::time::sleep(Duration::from_millis(200)).await;
    cancel.cancel();
    let ended = tokio::time::timeout(Duration::from_secs(5), run).await.expect("a cancel ends a waiting run").unwrap();
    assert_eq!(ended, Err(HiddenForkError::Cancelled));
    assert_eq!(w.hidden_launches().len(), launches, "no Pi started");
    eventually("no scope left", Duration::from_secs(5), || scopes_left(&w).is_empty()).await;
    w.core.shutdown().await;
}

/// HF3: a send to the source that is on its way (its run not started yet)
/// makes the fork refuse, as a running turn does.
#[tokio::test]
async fn hidden_fork_refused_while_a_source_send_starts() {
    let w = World::new();
    w.source().await;
    let hold = w.core.sessions.hold_checkout(&w.cwd).unwrap();
    let sessions = w.core.sessions.clone();
    let cwd = w.cwd.display().to_string();
    let send = tokio::spawn(async move {
        sessions.dispatch("src", HarnessId::Pi, request("say CHERRY", &cwd), Some("u3".into())).await
    });
    tokio::time::sleep(Duration::from_millis(300)).await;
    let launches = w.hidden_launches().len();
    let refused = w.fork("src", "IMPROVE").await.expect_err("the fork waits for no send");
    assert_eq!(refused.code(), "source_running", "{refused:?}");
    assert_eq!(w.hidden_launches().len(), launches, "no fork started");
    drop(hold);
    send.await.unwrap().unwrap();
    w.core.shutdown().await;
}

/// HF4, S3: an instruction Pi would take as a command is refused before
/// anything starts.
#[tokio::test]
async fn hidden_fork_refuses_a_command_instruction() {
    let w = World::new();
    w.source().await;
    let before = w.snapshot("src");
    let launches = w.lines("launches.log").len();
    for instruction in ["/compact", "  /skill:zen go", "\n/model mock/deep"] {
        let refused = w.fork("src", instruction).await.expect_err(instruction);
        assert_eq!(refused.code(), "invalid_instruction", "{instruction:?}: {refused:?}");
    }
    assert_eq!(w.lines("launches.log").len(), launches, "no Pi started");
    assert_eq!(scopes_left(&w), Vec::<PathBuf>::new());
    assert_eq!(w.snapshot("src"), before);
    w.core.shutdown().await;
}

/// HF4, S3: the instruction reaches Pi as it is: no chat mention or other
/// Zend markup rendered.
#[tokio::test]
async fn hidden_fork_instruction_is_literal() {
    let w = World::new();
    w.source().await;
    w.replies(json!([{"match": "IMPROVE", "text": "fine"}]));
    let from = w.lines("commands.log").len();
    let instruction = "IMPROVE this draft: compare [Hello](zend-chat:a1) with it";
    assert_eq!(w.fork("src", instruction).await.unwrap().text, "fine");
    let prompts = w.prompts_since(from);
    assert_eq!(prompts.len(), 1, "{prompts:?}");
    assert_eq!(prompts[0]["message"], instruction);
}

/// HF8, S2: a fork whose Pi would compact is refused (too_big), its reply
/// not returned.
#[tokio::test]
async fn hidden_fork_needing_compaction_is_too_big() {
    let w = World::new();
    w.source().await;
    w.replies(json!([{"match": "IMPROVE", "text": "fine"}]));
    std::fs::write(w.cwd.join("compact"), "").unwrap();
    let failed = w.fork("src", "IMPROVE").await.expect_err("a compacting fork fails");
    assert_eq!(failed.code(), "too_big", "{failed:?}");
    eventually("its scope goes", Duration::from_secs(5), || scopes_left(&w).is_empty()).await;
    w.core.shutdown().await;
}

/// HF8, S2: a fork does not retry: Pi's auto-retry fails the run.
#[tokio::test]
async fn hidden_fork_does_not_retry() {
    let w = World::new();
    w.source().await;
    w.replies(json!([{"match": "IMPROVE", "text": "fine"}]));
    std::fs::write(w.cwd.join("retry"), "").unwrap();
    let failed = w.fork("src", "IMPROVE").await.expect_err("a retrying fork fails");
    assert_eq!(failed.code(), "failed", "{failed:?}");
    assert!(failed.to_string().contains("retry"), "{failed}");
    w.core.shutdown().await;
}

/// F2, F3: the engine's own barrier: a tool the fork's Pi starts fails the
/// run (tool_attempted), with no text, and its Pi is ended.
#[tokio::test]
async fn hidden_fork_tool_call_fails_the_run() {
    let w = World::new();
    w.source().await;
    w.replies(json!([{"match": "IMPROVE", "text": "leaked"}]));
    std::fs::write(w.cwd.join("tool-call"), "").unwrap();
    let failed = w.fork("src", "IMPROVE").await.expect_err("a tool call fails the run");
    assert_eq!(failed.code(), "tool_attempted", "{failed:?}");
    assert!(!failed.to_string().contains("leaked"), "{failed}");
    eventually("the fork's Pi is ended", Duration::from_secs(5), || hidden_pids(&w).into_iter().all(|p| !alive(p))).await;
    eventually("its scope goes", Duration::from_secs(5), || scopes_left(&w).is_empty()).await;
    w.core.shutdown().await;
}

/// F1: the fork's Pi carries ZEND_HIDDEN_FORK=1, for the owner's own
/// extensions to see.
#[tokio::test]
async fn hidden_fork_marks_its_pi() {
    let w = World::new();
    w.source().await;
    w.replies(json!([{"match": "IMPROVE", "text": "fine"}]));
    w.fork("src", "IMPROVE").await.unwrap();
    let launches = w.hidden_launches();
    assert!(!launches.is_empty());
    for launch in launches {
        assert_eq!(launch["env"]["ZEND_HIDDEN_FORK"], "1", "{launch}");
    }
    for launch in w.lines("launches.log") {
        if !w.hidden_launches().contains(&launch) {
            assert!(launch["env"].get("ZEND_HIDDEN_FORK").is_none(), "a normal run is unmarked: {launch}");
        }
    }
    w.core.shutdown().await;
}

/// F5: at most three hidden forks run at once on a device; a fourth is busy.
#[tokio::test]
async fn hidden_fork_global_cap() {
    let w = World::new();
    let chats: [&'static str; 4] = ["c1", "c2", "c3", "c4"];
    for chat in chats {
        w.chat(chat);
        w.turn(chat, &format!("{chat}-u1"), "say PINEAPPLE").await;
    }
    w.replies(json!([{"match": "SLOW", "text": "slow", "delayMs": 2500}, {"match": "IMPROVE", "text": "fine"}]));
    let runs: Vec<_> = chats[..3].iter().map(|chat| spawn_fork(&w, chat, "SLOW", CancellationToken::new())).collect();
    eventually("three forks run", Duration::from_secs(10), || chats[..3].iter().all(|c| w.core.hidden_forks.running(c))).await;
    assert_eq!(w.fork("c4", "IMPROVE").await, Err(HiddenForkError::Busy));
    for run in runs {
        assert_eq!(run.await.unwrap().unwrap().text, "slow");
    }
    assert_eq!(w.fork("c4", "IMPROVE").await.unwrap().text, "fine");
    w.core.shutdown().await;
}

/// F5: a source session over 20 MB is refused (too_big), starting nothing.
#[tokio::test]
async fn hidden_fork_refused_too_big() {
    let w = World::new();
    w.source().await;
    let file = w.session_file("src");
    let mut text = std::fs::read_to_string(&file).unwrap();
    let pad = json!({"type": "custom", "customType": "pad", "data": "x".repeat(21 << 20)});
    text.insert_str(text.find('\n').unwrap() + 1, &format!("{pad}\n"));
    std::fs::write(&file, text).unwrap();
    let launches = w.lines("launches.log").len();
    let refused = w.fork("src", "IMPROVE").await.expect_err("too big");
    assert_eq!(refused.code(), "too_big", "{refused:?}");
    assert_eq!(w.lines("launches.log").len(), launches, "no Pi started");
    w.core.shutdown().await;
}

/// F6: limits past the caps are clamped (600 s, 1 MiB), never overflow.
#[tokio::test]
async fn hidden_fork_limits_are_clamped() {
    let w = World::new();
    w.source().await;
    w.replies(json!([{"match": "IMPROVE", "text": "fine"}]));
    let reply = w.fork_with("src", "IMPROVE", Duration::MAX, usize::MAX, CancellationToken::new()).await;
    assert_eq!(reply.unwrap().text, "fine");
    w.core.shutdown().await;
}

/// HF7: preflight refuses what run refuses, for the same reason, starting
/// nothing; available agrees.
#[tokio::test]
async fn hidden_fork_preflight_same_as_run() {
    let w = World::new();
    w.chat("fresh");
    w.core.workspace.create_chat("elsewhere", None, Some("another-device"), Some(pi_config()), None).unwrap();
    for (chat, reason) in [("fresh", "no_turn"), ("elsewhere", "remote_unpaired"), ("nope", "unknown_chat")] {
        let checked = w.core.hidden_forks.preflight(chat).await.expect_err("preflight refuses");
        assert_eq!(checked.reason, reason, "{checked:?}");
        refused(&w, chat, reason).await;
    }
    w.source().await;
    w.core.sessions.set_ipc_port(1);
    let checked = w.core.hidden_forks.preflight("src").await.expect_err("no tool list");
    assert_eq!(checked.reason, "no_tool_list");
    refused(&w, "src", "no_tool_list").await;
    w.core.sessions.set_ipc_port(0);
    assert_eq!(w.core.hidden_forks.preflight("src").await, Ok(()));
    w.core.shutdown().await;
}


// ---- Improve prompt's plugin ops (P8) ----

/// Plugins by name: "improver" holds `prompts.improve`, "reader" also
/// `messages.read`, "reads" only `messages.read`, "nobody" nothing.
struct Plugins;

impl zend_engine::plugins::agents::Sink for Plugins {
    fn grants(&self, plugin: &str) -> Option<zend_engine::plugins::agents::Grant> {
        let allowed: &[&str] = match plugin {
            "improver" => &["prompts.improve"],
            "reader" => &["prompts.improve", "messages.read"],
            "reads" => &["messages.read"],
            _ => &[],
        };
        Some(zend_engine::plugins::agents::Grant { name: plugin.into(), allowed: allowed.iter().map(|s| s.to_string()).collect() })
    }
    fn to_window(&self, _: &str, _: &str, _: &str, _: Value) {}
    fn to_service(&self, _: &str, _: &str, _: &str, _: Value) -> futures::future::BoxFuture<'static, Result<(), String>> {
        Box::pin(async { Ok(()) })
    }
}

fn agents(w: &World) -> zend_engine::plugins::agents::Agents {
    let agents = w.core.plugins.agents().clone();
    agents.set_sink(Arc::new(Plugins));
    agents
}

fn improve(chat: &str, draft: &str) -> Value {
    json!({ "op": "improve_prompt", "chat": chat, "draft": draft })
}

#[tokio::test]
async fn improve_prompt_op_replies() {
    let w = World::new();
    w.source().await;
    let agents = agents(&w);
    w.replies(json!([{"match": "tighten", "text": "rewrote: {message}"}]));
    let from = w.lines("commands.log").len();
    let available = agents.call_shown("improver", json!({ "op": "improve_prompt_available", "chat": "src" }), Some("src")).await;
    assert!(available.is_ok(), "{available:?}");
    assert!(w.hidden_launches().is_empty(), "available starts nothing");
    let text = agents.call_shown("improver", improve("src", "tighten this prompt"), Some("src")).await.unwrap();
    let text = text.as_str().expect("the reply's text").to_owned();
    // The draft sits in a fixed instruction, and the reply is the primitive's text.
    assert!(text.starts_with("rewrote: "), "{text}");
    assert!(text.contains("tighten this prompt"), "{text}");
    assert!(text.len() > "rewrote: tighten this prompt".len() + 40, "a fixed instruction around the draft: {text}");
    let prompts = w.prompts_since(from);
    assert_eq!(prompts.len(), 1, "{prompts:?}");
    assert!(prompts[0]["message"].as_str().unwrap().contains("tighten this prompt"));
    // A draft of exactly 20,000 bytes still runs.
    w.replies(json!([{"match": "aaaa", "text": "ok"}]));
    let draft = "a".repeat(20_000);
    assert_eq!(agents.call_shown("improver", improve("src", &draft), Some("src")).await.unwrap(), json!("ok"));
    w.core.shutdown().await;
}

#[tokio::test]
async fn improve_prompt_op_draft_too_long() {
    let w = World::new();
    w.source().await;
    let agents = agents(&w);
    let from = w.lines("commands.log").len();
    // Bytes, not characters: 10,001 of two bytes are 20,002.
    for draft in ["a".repeat(20_001), "é".repeat(10_001)] {
        let refused = agents.call_shown("improver", improve("src", &draft), Some("src")).await.unwrap_err();
        assert_eq!(refused.reason, "too_long", "{refused:?}");
    }
    assert!(w.hidden_launches().is_empty(), "nothing ran");
    assert!(w.prompts_since(from).is_empty(), "no prompt reached Pi");
    assert!(!w.core.hidden_forks.running("src"));
    let empty = agents.call_shown("improver", improve("src", "  "), Some("src")).await.unwrap_err();
    assert_eq!(empty.reason, "bad_call", "{empty:?}");
    w.core.shutdown().await;
}

#[tokio::test]
async fn improve_prompt_op_cancel() {
    let w = Arc::new(World::new());
    w.source().await;
    let agents = agents(&w);
    w.replies(json!([{"match": "slowly", "text": "late", "delayMs": 4000}]));
    let run = {
        let agents = agents.clone();
        tokio::spawn(async move { agents.call_shown("improver", improve("src", "do it slowly"), Some("src")).await })
    };
    tokio::time::timeout(Duration::from_secs(10), async {
        while !w.lines("commands.log").iter().any(|c| c["type"] == "prompt" && c["message"].as_str().is_some_and(|m| m.contains("slowly"))) {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    let cancelled = agents.call_shown("improver", json!({ "op": "improve_prompt_cancel", "chat": "src" }), Some("src")).await.unwrap();
    assert_eq!(cancelled["cancelled"], true, "{cancelled}");
    let refused = tokio::time::timeout(Duration::from_secs(10), run).await.unwrap().unwrap().unwrap_err();
    assert_eq!(refused.reason, "cancelled", "{refused:?}");
    // Nothing running: nothing to cancel, and no error.
    let again = agents.call_shown("improver", json!({ "op": "improve_prompt_cancel", "chat": "src" }), Some("src")).await.unwrap();
    assert_eq!(again["cancelled"], false, "{again}");
    w.core.shutdown().await;
}

#[tokio::test]
async fn improve_prompt_op_refuses_device() {
    let w = World::new();
    w.source().await;
    let agents = agents(&w);
    let from = w.lines("commands.log").len();
    for device in [json!("another-device"), json!(w.core.device_id)] {
        for op in ["improve_prompt", "improve_prompt_available", "improve_prompt_cancel"] {
            let mut args = improve("src", "make it better");
            args["op"] = json!(op);
            args["device"] = device.clone();
            let refused = agents.call_shown("improver", args, Some("src")).await.unwrap_err();
            assert_eq!(refused.reason, "bad_call", "{op} {device}: {refused:?}");
            assert!(refused.message.contains("device"), "{refused:?}");
        }
    }
    assert!(w.hidden_launches().is_empty());
    assert!(w.prompts_since(from).is_empty());
    // A chat on another device is refused with the primitive's own reason.
    w.core.workspace.create_chat("elsewhere", None, Some("another-device"), Some(pi_config()), None).unwrap();
    let refused = agents.call_shown("improver", improve("elsewhere", "make it better"), Some("elsewhere")).await.unwrap_err();
    assert_eq!(refused.reason, "remote_unpaired", "{refused:?}");
    w.core.shutdown().await;
}

#[tokio::test]
async fn improve_prompt_op_needs_permission() {
    let w = World::new();
    w.source().await;
    let agents = agents(&w);
    let from = w.lines("commands.log").len();
    for plugin in ["nobody", "reads"] {
        for op in ["improve_prompt", "improve_prompt_available", "improve_prompt_cancel"] {
            let mut args = improve("src", "make it better");
            args["op"] = json!(op);
            let refused = agents.call_shown(plugin, args, Some("src")).await.unwrap_err();
            assert_eq!(refused.reason, "not_allowed", "{plugin} {op}: {refused:?}");
            assert!(refused.message.contains("prompts.improve"), "{refused:?}");
        }
    }
    assert!(w.hidden_launches().is_empty());
    assert!(w.prompts_since(from).is_empty());
    w.core.shutdown().await;
}

#[tokio::test]
async fn improve_prompt_op_only_shown_chat() {
    let w = World::new();
    w.source().await;
    let agents = agents(&w);
    w.replies(json!([{"match": "polish", "text": "polished"}]));
    let from = w.lines("commands.log").len();
    let available = json!({ "op": "improve_prompt_available", "chat": "src" });
    // Not the chat the window shows, and no `messages.read`: refused, nothing runs.
    for shown in [None, Some("other")] {
        let refused = agents.call_shown("improver", improve("src", "polish this"), shown).await.unwrap_err();
        assert_eq!(refused.reason, "not_shown", "{shown:?}: {refused:?}");
        let refused = agents.call_shown("improver", available.clone(), shown).await.unwrap_err();
        assert_eq!(refused.reason, "not_shown", "{shown:?}: {refused:?}");
    }
    assert!(w.hidden_launches().is_empty());
    assert!(w.prompts_since(from).is_empty());
    // The shown chat runs.
    assert_eq!(agents.call_shown("improver", improve("src", "polish this"), Some("src")).await.unwrap(), json!("polished"));
    // A plugin that may also read messages needs no shown chat.
    assert_eq!(agents.call_shown("reader", improve("src", "polish this"), None).await.unwrap(), json!("polished"));
    assert_eq!(agents.call("reader", improve("src", "polish this")).await.unwrap(), json!("polished"));
    w.core.shutdown().await;
}

/// Waits until the fake Pi got a prompt containing `word`.
async fn prompted(w: &World, word: &str) {
    tokio::time::timeout(Duration::from_secs(10), async {
        while !w.lines("commands.log").iter().any(|c| c["type"] == "prompt" && c["message"].as_str().is_some_and(|m| m.contains(word))) {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
}

/// IP3: a plugin's cancel ends only a rewrite that same plugin started:
/// not another plugin's, not one the engine runs for anyone else.
#[tokio::test]
async fn improve_prompt_op_cancel_only_own_run() {
    let w = Arc::new(World::new());
    w.source().await;
    let agents = agents(&w);
    let cancel = json!({ "op": "improve_prompt_cancel", "chat": "src" });
    // The improver's run: the reader (which may read any chat) can't end it.
    w.replies(json!([{"match": "slowly", "text": "late", "delayMs": 1500}]));
    let run = {
        let agents = agents.clone();
        tokio::spawn(async move { agents.call_shown("improver", improve("src", "do it slowly"), Some("src")).await })
    };
    prompted(&w, "slowly").await;
    let other = agents.call_shown("reader", cancel.clone(), Some("src")).await.unwrap();
    assert_eq!(other["cancelled"], false, "another plugin's run: {other}");
    let text = tokio::time::timeout(Duration::from_secs(15), run).await.unwrap().unwrap();
    assert_eq!(text.unwrap(), json!("late"), "the run went on");
    // A run that isn't a plugin's (the primitive called directly): no
    // plugin's cancel ends it.
    w.replies(json!([{"match": "DIRECT", "text": "direct", "delayMs": 1500}]));
    let direct = {
        let w = w.clone();
        tokio::spawn(async move { w.fork("src", "DIRECT").await })
    };
    prompted(&w, "DIRECT").await;
    for plugin in ["improver", "reader"] {
        let answer = agents.call_shown(plugin, cancel.clone(), Some("src")).await.unwrap();
        assert_eq!(answer["cancelled"], false, "{plugin}: {answer}");
    }
    let reply = tokio::time::timeout(Duration::from_secs(15), direct).await.unwrap().unwrap();
    assert_eq!(reply.unwrap().text, "direct");
    w.core.shutdown().await;
}

/// IP3: cancelling passes the same shown check as a run.
#[tokio::test]
async fn improve_prompt_op_cancel_only_shown_chat() {
    let w = Arc::new(World::new());
    w.source().await;
    let agents = agents(&w);
    w.replies(json!([{"match": "slowly", "text": "late", "delayMs": 1500}]));
    let run = {
        let agents = agents.clone();
        tokio::spawn(async move { agents.call_shown("improver", improve("src", "do it slowly"), Some("src")).await })
    };
    prompted(&w, "slowly").await;
    let cancel = json!({ "op": "improve_prompt_cancel", "chat": "src" });
    for shown in [None, Some("other")] {
        let refused = agents.call_shown("improver", cancel.clone(), shown).await.unwrap_err();
        assert_eq!(refused.reason, "not_shown", "{shown:?}: {refused:?}");
    }
    let text = tokio::time::timeout(Duration::from_secs(15), run).await.unwrap().unwrap();
    assert_eq!(text.unwrap(), json!("late"), "the refused cancels ended nothing");
    w.core.shutdown().await;
}

/// IP5: `improve_prompt_available` reads Zend's tool list as the run does:
/// a chat whose list can't be read is refused by both, `no_tool_list`.
#[tokio::test]
async fn improve_prompt_op_available_reads_tool_list() {
    let w = World::new();
    w.source().await;
    // An endpoint whose listener is gone (its runtime ended): the chat checks
    // out, but its tool list can't be read.
    {
        let (sessions, service) = (w.core.sessions.clone(), w.core.rpc_service());
        std::thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
            runtime.block_on(sessions.serve_mcp_endpoint(service)).unwrap();
        })
        .join()
        .unwrap();
    }
    assert_eq!(w.core.hidden_forks.available("src"), Ok(()), "the checks that read nothing pass");
    let agents = agents(&w);
    let from = w.lines("commands.log").len();
    let available = agents.call_shown("improver", json!({ "op": "improve_prompt_available", "chat": "src" }), Some("src")).await;
    assert_eq!(available.as_ref().map_err(|r| r.reason), Err("no_tool_list"), "{available:?}");
    let run = agents.call_shown("improver", improve("src", "make it better"), Some("src")).await.unwrap_err();
    assert_eq!(run.reason, "no_tool_list", "{run:?}");
    assert!(w.hidden_launches().is_empty(), "nothing started");
    assert!(w.prompts_since(from).is_empty());
    w.core.shutdown().await;
}
