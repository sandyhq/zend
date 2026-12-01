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
        let fixture = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../harness/tests/fixtures/fake-pi-rpc.py");
        let registry = HarnessRegistry::new();
        registry.register(Arc::new(
            PiHarness::new()
                .with_executable(fixture)
                .with_session_store(dir.path().join("index"))
                .with_agent_dir(dir.path().join("agent"))
                .with_graces(Duration::from_millis(50), Duration::from_millis(100)),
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
            let controls = ["replies.json", "commands.log", "launches.log", "log-commands", "die-after-fork"];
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
