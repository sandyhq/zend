//! A child session that took its parent's project (create_chat without
//! `project`, docs/mcp.md): its row names the project and, with no cwd given,
//! the project's folder (the engine stamps it), and its
//! first queued run starts in the project's root. A child given a hand-made
//! worktree as `cwd` keeps that folder: nothing moves it back to the root.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use futures::StreamExt;
use futures::stream::BoxStream;

use zend_doc::{MessageRole, MessageStatus, SessionCommandPayload, SessionMessageEntry};
use zend_engine::{EngineCore, HarnessRegistry};
use zend_harness::{Harness, HarnessError, RunControls};
use zend_proto::{
    AgentEvent, DoneStatus, HarnessId, Model, ReasoningLevel, RunRequest, SandboxLevel,
    SteeringMode,
};

const PARENT: &str = "chat-parent";
const CHILD: &str = "chat-child";

/// Completes a one-line turn and records the cwd each run spawned with.
struct RecordingHarness {
    cwds: Arc<Mutex<Vec<String>>>,
}

#[async_trait]
impl Harness for RecordingHarness {
    fn id(&self) -> HarnessId {
        HarnessId::Mock
    }
    fn display_name(&self) -> &str {
        "Recorder"
    }
    fn supports_steering(&self) -> bool {
        false
    }
    fn steering_mode(&self) -> SteeringMode {
        SteeringMode::TurnBoundary
    }
    fn reasoning_levels(&self) -> &[ReasoningLevel] {
        &[ReasoningLevel::Medium]
    }
    async fn models(&self) -> Result<Vec<Model>, HarnessError> {
        Ok(vec![])
    }
    async fn run(
        &self,
        request: RunRequest,
        _controls: RunControls,
    ) -> Result<BoxStream<'static, Result<AgentEvent, HarnessError>>, HarnessError> {
        self.cwds.lock().unwrap().push(request.cwd.clone());
        let events: Vec<Result<AgentEvent, HarnessError>> = vec![
            Ok(AgentEvent::SessionStarted {
                harness: HarnessId::Mock,
                model: "mock-1".into(),
                tools: vec![],
                cwd: request.cwd.clone(),
                session_id: "sess-child".into(),
                assistant_message_id: "a-1".into(),
            }),
            Ok(AgentEvent::TextDelta { text: "ack".into() }),
            Ok(AgentEvent::Done {
                status: DoneStatus::Completed,
                result: None,
                error: None,
                session_id: Some("sess-child".into()),
            }),
        ];
        Ok(futures::stream::iter(events).boxed())
    }
}

fn git(cwd: &Path, args: &[&str]) {
    let out = Command::new("git")
        .args(args)
        .current_dir(cwd)
        .output()
        .expect("git runs");
    assert!(
        out.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

fn complete_assistant_count(core: &EngineCore, chat: &str) -> usize {
    let entries: Vec<SessionMessageEntry> = core
        .doc_host
        .open(chat)
        .ok()
        .and_then(|h| h.doc().read_entries().ok())
        .unwrap_or_default();
    entries
        .iter()
        .filter(|e| e.role == MessageRole::Assistant && e.status == Some(MessageStatus::Complete))
        .count()
}

async fn wait_for<F>(mut predicate: F, what: &str)
where
    F: FnMut() -> bool,
{
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    while !predicate() {
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for {what}"
        );
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
}

/// The run `create_chat` queues as a child's first prompt: the folder is the
/// row's cwd, else the project's path.
fn first_run(cwd: &str) -> SessionCommandPayload {
    SessionCommandPayload::Run {
        request: RunRequest {
            mcp: None,
            prompt: "go".into(),
            harness: None,
            model: None,
            reasoning: None,
            model_options: Default::default(),
            cwd: cwd.into(),
            sandbox: SandboxLevel::WorkspaceWrite,
            auto_approve: true,
            access: Default::default(),
            plan: false,
            attachments: Vec::new(),
            resume: None,
            worktree: None,
            env: Default::default(),
            extra_mcp: Vec::new(),
            instructions: Vec::new(),
            fork_from: None,
        },
        message_id: "msg-child-1".into(),
    }
}

struct World {
    _tmp: tempfile::TempDir,
    root: PathBuf,
    core: EngineCore,
    client: zend_rpc::RpcClient,
    cwds: Arc<Mutex<Vec<String>>>,
}

/// An engine with a git project holding a parent chat.
fn world() -> World {
    let tmp = tempfile::tempdir().unwrap();
    // Canonical: macOS tempdirs live behind the /var → /private/var symlink.
    let base = tmp.path().canonicalize().unwrap();
    let root = base.join("repo");
    std::fs::create_dir_all(&root).unwrap();
    git(&root, &["init", "-b", "main"]);
    git(&root, &["config", "user.email", "t@example.com"]);
    git(&root, &["config", "user.name", "Test"]);
    std::fs::write(root.join("README.md"), "hello\n").unwrap();
    git(&root, &["add", "."]);
    git(&root, &["commit", "-m", "init"]);

    let cwds: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let registry = HarnessRegistry::new();
    registry.register(Arc::new(RecordingHarness { cwds: cwds.clone() }));
    let core = EngineCore::assemble(&base.join("data"), Arc::new(registry), HarnessId::Mock, None)
        .expect("engine core assembles");
    core.workspace
        .create_space(
            "space-child",
            &core.device_id,
            &root.to_string_lossy(),
            Some("Repo".into()),
            true,
        )
        .expect("create project");
    core.workspace
        .create_chat(PARENT, Some("space-child"), Some(&core.device_id), None, None)
        .expect("parent chat");
    let client = zend_rpc::memory_client(core.rpc_service());
    World { _tmp: tmp, root, core, client, cwds }
}

/// Makes the child as `create_chat` writes it: the project and the parent,
/// a cwd only when one was asked for.
async fn create_child(world: &World, cwd: Option<&Path>) {
    let mut row = serde_json::json!({
        "op": "createChat",
        "chatId": CHILD,
        "spaceId": "space-child",
        "deviceId": world.core.device_id,
        "parentChatId": PARENT,
        "childKind": "session",
    });
    if let Some(cwd) = cwd {
        row["cwd"] = serde_json::json!(cwd);
    }
    world
        .client
        .call(zend_rpc::methods::MUTATE, row)
        .await
        .expect("createChat");
    // Pre-titled, so the auto-titler's harness request stays out of the flow.
    world.core.workspace.rename_chat(CHILD, "Child").expect("rename");
}

#[tokio::test(flavor = "multi_thread")]
async fn child_first_run_in_project_root() {
    let world = world();
    create_child(&world, None).await;
    let chat = world.core.workspace.chat(CHILD).unwrap().expect("child row");
    assert_eq!(chat.space_id.as_deref(), Some("space-child"));
    assert_eq!(chat.parent_chat_id.as_deref(), Some(PARENT));
    // The engine stamps the project's folder on a row made with none.
    let root = world.root.to_string_lossy().into_owned();
    assert_eq!(chat.cwd.as_deref(), Some(root.as_str()));

    world
        .core
        .doc_host
        .queue_command(CHILD, first_run(&root))
        .expect("queue run command");
    wait_for(|| complete_assistant_count(&world.core, CHILD) == 1, "first turn").await;
    assert_eq!(world.cwds.lock().unwrap().as_slice(), [root.clone()]);
    // Not scratch, not home.
    assert!(!zend_proto::projectless::is_scratch_cwd(&root));
}

#[tokio::test(flavor = "multi_thread")]
async fn child_first_run_in_handmade_worktree() {
    let world = world();
    let tree = world.root.parent().unwrap().join("hand-made-tree");
    git(&world.root, &["worktree", "add", "-b", "hand-made", &tree.to_string_lossy()]);
    create_child(&world, Some(&tree)).await;
    let tree_path = tree.to_string_lossy().into_owned();
    let chat = world.core.workspace.chat(CHILD).unwrap().expect("child row");
    assert_eq!(chat.space_id.as_deref(), Some("space-child"));
    assert_eq!(chat.cwd.as_deref(), Some(tree_path.as_str()));

    world
        .core
        .doc_host
        .queue_command(CHILD, first_run(&tree_path))
        .expect("queue run command");
    wait_for(|| complete_assistant_count(&world.core, CHILD) == 1, "first turn").await;
    // The run starts in the hand-made worktree, not the project's root, and
    // the row keeps it.
    assert_eq!(world.cwds.lock().unwrap().as_slice(), [tree_path.clone()]);
    let chat = world.core.workspace.chat(CHILD).unwrap().expect("child row");
    assert_eq!(chat.cwd.as_deref(), Some(tree_path.as_str()));
}
