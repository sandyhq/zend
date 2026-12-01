//! A hidden fork's run (`NativeFork::hidden`, zend_proto::HiddenRun)
//! against the Pi-shaped fixture `fake-pi-rpc.py`, which records each launch
//! (argv, its ZEND_* variables, the text of each extension) and every command
//! it receives. The extensions it was started with are then run in node
//! against a stub of Pi's extension API (`pi-hidden-test.mjs`): the guard,
//! Zend's tools from the snapshot, a plugin's server listed and stopped.
#![cfg(unix)]
use futures::StreamExt;
use serde_json::{Value, json};
use std::{
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::sync::{mpsc, oneshot};
use zend_harness::{CancellationToken, Harness, PiHarness, RunControls};
use zend_proto::{AgentEvent, HiddenRun, McpServer, NativeFork, RunRequest, SandboxLevel};

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures").join(name)
}

fn harness(dir: &Path) -> PiHarness {
    PiHarness::new()
        .with_executable(fixture("fake-pi-rpc.py"))
        .with_agent_dir(dir.join("agent"))
        .with_session_store(dir.join("index"))
        .with_graces(Duration::from_millis(50), Duration::from_millis(100))
}

fn controls() -> RunControls {
    let (_, rx) = mpsc::channel(8);
    RunControls {
        realtime: None,
        execution_lease: None,
        steering: rx,
        interrupt: CancellationToken::new(),
        request_input: Box::new(|_| {
            let (tx, rx) = oneshot::channel();
            let _ = tx.send(vec![]);
            rx
        }),
        turn: Default::default(),
        sandbox: None,
    }
}

fn request(dir: &Path, prompt: &str, fork_from: Option<NativeFork>) -> RunRequest {
    RunRequest {
        prompt: prompt.into(),
        harness: None,
        model: None,
        reasoning: None,
        model_options: Default::default(),
        cwd: dir.join("work").display().to_string(),
        sandbox: SandboxLevel::WorkspaceWrite,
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
        fork_from,
    }
}

/// A world: `work` (the fixture's working folder, recording), the source
/// session (two turns, where the host's Pi keeps it) and a scope folder.
struct World {
    dir: tempfile::TempDir,
    source: PathBuf,
    scope: PathBuf,
}

impl World {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let work = dir.path().join("work");
        std::fs::create_dir_all(&work).unwrap();
        std::fs::write(work.join("log-commands"), "").unwrap();
        let source = dir.path().join("agent/sessions/--work--/source.jsonl");
        std::fs::create_dir_all(source.parent().unwrap()).unwrap();
        let mut lines = vec![json!({"type":"session","version":3,"id":"source-session","cwd":work})];
        let mut parent = Value::Null;
        for n in 1..=2 {
            for (kind, role) in [("u", "user"), ("a", "assistant")] {
                let id = format!("{kind}{n}");
                lines.push(json!({"type":"message","id":id,"parentId":parent,
                    "message":{"role":role,"content":[{"type":"text","text":format!("{role} {n}")}]}}));
                parent = Value::from(id);
            }
        }
        std::fs::write(&source, lines.iter().map(|l| format!("{l}\n")).collect::<String>()).unwrap();
        let scope = dir.path().join("scope");
        std::fs::create_dir_all(&scope).unwrap();
        World { dir, source, scope }
    }

    fn path(&self) -> &Path {
        self.dir.path()
    }

    fn hidden(&self, zend_tools: Option<&Path>) -> NativeFork {
        NativeFork {
            session_id: "source-session".into(),
            session_file: self.source.display().to_string(),
            leaf: "a2".into(),
            fallback_prompt: "HISTORY\n\nimprove".into(),
            strict: false,
            hidden: Some(HiddenRun {
                scope: self.scope.display().to_string(),
                zend_tools: zend_tools.map(|p| p.display().to_string()),
            }),
        }
    }

    async fn run(&self, request: RunRequest) -> Vec<AgentEvent> {
        let stream = harness(self.path()).run(request, controls()).await.unwrap();
        tokio::time::timeout(Duration::from_secs(20), stream.map(Result::unwrap).collect())
            .await
            .unwrap()
    }

    /// One recorded line per launch or command, and the record cleared.
    fn take(&self, log: &str) -> Vec<Value> {
        let file = self.path().join("work").join(log);
        let lines = std::fs::read_to_string(&file)
            .unwrap_or_default()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        let _ = std::fs::remove_file(&file);
        lines
    }

    /// The launch of the Pi that ran the prompt (not the short ones that
    /// made the copy): the last one.
    fn run_launch(&self) -> Value {
        self.take("launches.log").pop().expect("a launch")
    }
}

fn reply(events: &[AgentEvent]) -> String {
    events
        .iter()
        .filter_map(|e| match e {
            AgentEvent::TextDelta { text } => Some(text.as_str()),
            _ => None,
        })
        .collect()
}

fn kinds(commands: &[Value]) -> Vec<String> {
    commands.iter().map(|c| c["type"].as_str().unwrap_or_default().to_owned()).collect()
}

/// Every file under `dir`, at any depth.
fn files(dir: &Path) -> Vec<PathBuf> {
    let mut found = vec![];
    let mut dirs = vec![dir.to_path_buf()];
    while let Some(at) = dirs.pop() {
        for entry in std::fs::read_dir(&at).into_iter().flatten().flatten() {
            if entry.path().is_dir() {
                dirs.push(entry.path());
            } else {
                found.push(entry.path());
            }
        }
    }
    found.sort();
    found
}

/// The extensions a launch was started with, in order: (path, text).
fn extensions(launch: &Value) -> Vec<(String, String)> {
    let argv: Vec<&str> = launch["argv"].as_array().unwrap().iter().map(|a| a.as_str().unwrap()).collect();
    argv.windows(2)
        .filter(|w| w[0] == "--extension")
        .map(|w| (w[1].to_owned(), launch["extensions"][w[1]].as_str().unwrap_or_default().to_owned()))
        .collect()
}

/// Run `pi-hidden-test.mjs <mode>` on an extension's recorded text, with
/// the launch's ZEND_* variables; its one JSON line.
async fn node(dir: &Path, mode: &str, text: &str, launch: &Value) -> Value {
    let file = dir.join(format!("ext-{}.mjs", uuid::Uuid::new_v4()));
    std::fs::write(&file, text).unwrap();
    let mut cmd = tokio::process::Command::new("node");
    cmd.arg(fixture("pi-hidden-test.mjs")).arg(mode).arg(&file).kill_on_drop(true);
    for (key, value) in launch["env"].as_object().unwrap() {
        cmd.env(key, value.as_str().unwrap());
    }
    let output = tokio::time::timeout(Duration::from_secs(15), cmd.output())
        .await
        .expect("the extension settles")
        .unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    serde_json::from_slice(&output.stdout).unwrap_or_else(|e| panic!("{e}: {}", String::from_utf8_lossy(&output.stdout)))
}

/// Zend's tools as a snapshot names them, and the server that serves the same.
fn zend_tools() -> Value {
    let tools: Vec<Value> = ["whoami", "create_chat", "create_chats", "read_chat", "send_message", "wait_for_turn"]
        .iter()
        .map(|name| json!({"name":name,"description":"Zend delegation","inputSchema":{"type":"object","properties":{"mode":{"type":"string"}}}}))
        .collect();
    json!({"name":"zend","instructions":"Zend guidance.","tools":tools})
}

/// P5: the hidden run writes none of Pi's settings (no `set_steering_mode`,
/// which Pi persists globally), records its session in no index, keeps its
/// copy in the scope, and takes exactly one prompt; a normal run, in the same
/// place, still selects the steering mode.
#[tokio::test]
async fn hidden_run_no_steering_write() {
    let w = World::new();
    let normal = w.run(request(w.path(), "hello", None)).await;
    assert_eq!(reply(&normal), "reply:hello");
    assert!(kinds(&w.take("commands.log")).contains(&"set_steering_mode".to_string()), "a normal run selects it");
    let index = files(&w.path().join("index"));
    assert!(!index.is_empty(), "a normal run is indexed");
    let agent = files(&w.path().join("agent"));

    let events = w.run(request(w.path(), "improve", Some(w.hidden(None)))).await;
    assert_eq!(reply(&events), "reply:improve", "{events:?}");
    assert!(!events.iter().any(|e| matches!(e, AgentEvent::NativeForkFallback { .. })));
    let commands = w.take("commands.log");
    assert!(!kinds(&commands).contains(&"set_steering_mode".to_string()), "{commands:?}");
    let prompts: Vec<_> = commands.iter().filter(|c| c["type"] == "prompt").collect();
    assert_eq!(prompts.len(), 1, "{prompts:?}");
    assert_eq!(prompts[0]["message"], "improve");
    assert_eq!(files(&w.path().join("index")), index, "no index entry");
    assert_eq!(files(&w.path().join("agent")), agent, "nothing new beside the source, no settings");
    let kept = files(&w.scope);
    assert_eq!(kept.len(), 1, "the fork alone, in the scope: {kept:?}");
    let text = std::fs::read_to_string(&kept[0]).unwrap();
    assert!(text.contains("user 2") && text.contains("reply:improve"), "{text}");
}

/// P5: Zend's tools come from the snapshot file: the run's Pi gets no Zend
/// server command and no token, and the bridge registers exactly the tools a
/// normal run's bridge registers from the server, each refusing to run, with
/// the server's instructions in their section.
#[tokio::test]
async fn hidden_run_zend_tools_from_snapshot() {
    let w = World::new();
    let snapshot = w.scope.join("zend-tools.json");
    std::fs::write(&snapshot, zend_tools().to_string()).unwrap();
    let mut req = request(w.path(), "improve", Some(w.hidden(Some(&snapshot))));
    req.mcp = Some(McpServer {
        name: "zend".into(),
        command: "/opt/zend/zend".into(),
        args: vec!["mcp".into()],
        env: [("ZEND_MCP_TOKEN".to_string(), "SECRET-TOKEN-123".to_string())].into(),
        http: None,
    });
    let events = w.run(req).await;
    assert_eq!(reply(&events), "reply:improve");
    let launch = w.run_launch();
    let all = launch.to_string();
    assert!(!all.contains("SECRET-TOKEN-123") && !all.contains("/opt/zend/zend"), "{all}");
    assert_eq!(launch["env"]["ZEND_PI_MCP"], json!({"snapshot": snapshot}).to_string());
    let (_, bridge) = extensions(&launch)
        .into_iter()
        .find(|(path, _)| path.ends_with("/zend-mcp.mjs"))
        .expect("Zend's bridge");
    let hidden = node(w.path(), "bridge", &bridge, &launch).await;
    assert_eq!(hidden["sections"], json!({"mcp-zend":"Zend guidance."}));
    assert!(hidden["refused"].as_str().is_some_and(|e| e.contains("hidden fork")), "{hidden}");

    // The same tools a normal run's bridge registers from Zend's server.
    let served = json!({"name":"zend","command":"node","args":[fixture("pi-mcp-test.mjs"),"server"],"env":{"ZEND_CHAT_ID":"chat"}});
    let normal = node(
        w.path(),
        "bridge",
        include_str!("../../src/pi/mcp.mjs"),
        &json!({"env":{"ZEND_PI_MCP": served.to_string()}}),
    )
    .await;
    assert_eq!(normal["executed"], true);
    assert_eq!(hidden["tools"], normal["tools"]);
    assert_eq!(hidden["tools"].as_array().unwrap().len(), 6);
}

/// P5: a plugin's native server is started, its tools listed, and stopped
/// before any prompt; its tools stay in the list and refuse to run.
#[tokio::test]
async fn hidden_run_plugin_servers_listed_then_stopped() {
    let w = World::new();
    let server_log = w.path().join("server.log");
    let mut req = request(w.path(), "improve", Some(w.hidden(None)));
    req.extra_mcp = vec![McpServer {
        name: "plugin-focus".into(),
        command: "node".into(),
        args: vec![fixture("pi-hidden-test.mjs").display().to_string(), "server".into(), server_log.display().to_string()],
        env: Default::default(),
        http: None,
    }];
    let events = w.run(req).await;
    assert_eq!(reply(&events), "reply:improve");
    let launch = w.run_launch();
    let config: Value = serde_json::from_str(launch["env"]["ZEND_PI_MCP"].as_str().unwrap()).unwrap();
    assert_eq!(config["hidden"], true, "{config}");
    assert_eq!(config["name"], "plugin-focus");
    let (_, bridge) = extensions(&launch)
        .into_iter()
        .find(|(path, _)| path.ends_with("/zend-mcp.mjs"))
        .expect("the plugin's bridge");
    let out = node(w.path(), "bridge", &bridge, &launch).await;
    assert_eq!(out["tools"][0]["name"], "plugin-focus_focus", "{out}");
    assert_eq!(out["sections"], json!({"mcp-plugin-focus":"Plugin guidance."}));
    assert!(out["refused"].as_str().is_some_and(|e| e.contains("hidden fork")), "{out}");
    // Started once, stopped, never called.
    let log = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let log = std::fs::read_to_string(&server_log).unwrap_or_default();
            if log.contains("exit") {
                return log;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the plugin's server stops");
    let lines: Vec<&str> = log.lines().map(|l| l.split(' ').next().unwrap()).collect();
    assert_eq!(lines, ["start", "exit"], "{log}");
}

/// P5: the run's Pi loads the guard before every other extension Zend adds;
/// the guard refuses each tool call with `terminate`, and aborts a turn that
/// would follow a refused batch. A normal run has no guard.
#[tokio::test]
async fn hidden_run_guard_loaded() {
    let w = World::new();
    let snapshot = w.scope.join("zend-tools.json");
    std::fs::write(&snapshot, zend_tools().to_string()).unwrap();
    w.run(request(w.path(), "hello", None)).await;
    let normal = w.run_launch();
    assert!(!extensions(&normal).iter().any(|(path, _)| path.contains("guard")), "{normal}");

    let mut req = request(w.path(), "improve", Some(w.hidden(Some(&snapshot))));
    req.instructions = vec![zend_proto::SessionInstruction { plugin: "notes".into(), name: "Notes".into(), text: "Be brief.".into() }];
    w.run(req).await;
    let launch = w.run_launch();
    let loaded = extensions(&launch);
    assert!(loaded.len() >= 3, "guard, bridge, instructions: {loaded:?}");
    assert!(loaded[0].0.ends_with("/zend-guard.mjs"), "{loaded:?}");
    assert_eq!(loaded[0].1, include_str!("../../src/pi/guard.mjs"));
    let out = node(w.path(), "guard", &loaded[0].1, &launch).await;
    assert_eq!(out["toolCall"]["block"], true, "{out}");
    assert_eq!(out["toolCall"]["terminate"], true, "{out}");
    assert_eq!(out["sentinel"]["block"], true, "{out}");
    assert_eq!(out["abortsBefore"], 0, "{out}");
    assert_eq!(out["abortsAfter"], 1, "{out}");
    assert_eq!(out["tools"], 0, "the guard adds no tool: the prefix stays");
}

// Review fixes (step 4 triage: HF5, HF8, HF1 at startup).

/// Whether `pid` still runs (a zombie, waiting on its parent, does not).
fn alive(pid: i32) -> bool {
    match std::fs::read_to_string(format!("/proc/{pid}/stat")) {
        Ok(stat) => !stat.rsplit(')').next().unwrap_or("").trim_start().starts_with('Z'),
        // SAFETY: signal 0 only checks that the process exists.
        Err(_) => unsafe { libc::kill(pid, 0) == 0 },
    }
}

fn plugin_server(mode: &str, log: &Path) -> McpServer {
    McpServer {
        name: "plugin-focus".into(),
        command: "node".into(),
        args: vec![fixture("pi-hidden-test.mjs").display().to_string(), mode.into(), log.display().to_string()],
        env: Default::default(),
        http: None,
    }
}

/// HF5: a plugin's server that ignores SIGTERM and the end of its input is
/// still gone once the bridge's discovery has returned: killed and reaped
/// before any prompt.
#[tokio::test]
async fn hidden_fork_bridge_reaps_a_stubborn_server() {
    let w = World::new();
    let server_log = w.path().join("server.log");
    let mut req = request(w.path(), "improve", Some(w.hidden(None)));
    req.extra_mcp = vec![plugin_server("stubborn", &server_log)];
    w.run(req).await;
    let launch = w.run_launch();
    let (_, bridge) = extensions(&launch)
        .into_iter()
        .find(|(path, _)| path.ends_with("/zend-mcp.mjs"))
        .expect("the plugin's bridge");
    let out = node(w.path(), "bridge", &bridge, &launch).await;
    assert_eq!(out["tools"][0]["name"], "plugin-focus_focus", "{out}");
    let log = std::fs::read_to_string(&server_log).unwrap();
    let pid: i32 = log.lines().next().and_then(|l| l.strip_prefix("start ")).unwrap().parse().unwrap();
    assert!(!alive(pid), "the plugin's server outlived discovery: {log}");
}

/// HF5: a plugin's server whose tools/list fails fails the bridge's
/// discovery (its session_start throws), and a hidden run whose Pi reports
/// a failed extension before the prompt gets no prompt: it fails.
#[tokio::test]
async fn hidden_fork_failed_discovery_sends_no_prompt() {
    let w = World::new();
    let server_log = w.path().join("server.log");
    let mut req = request(w.path(), "improve", Some(w.hidden(None)));
    req.extra_mcp = vec![plugin_server("failing", &server_log)];
    w.run(req).await;
    let launch = w.run_launch();
    let (_, bridge) = extensions(&launch)
        .into_iter()
        .find(|(path, _)| path.ends_with("/zend-mcp.mjs"))
        .expect("the plugin's bridge");
    let out = node(w.path(), "bridge", &bridge, &launch).await;
    assert!(out["startFailed"].as_str().is_some_and(|e| e.contains("no tools today")), "{out}");
    w.take("commands.log");

    std::fs::write(w.path().join("work/extension-error"), "").unwrap();
    let started = harness(w.path()).run(request(w.path(), "improve", Some(w.hidden(None))), controls()).await;
    let failed = match started {
        Err(error) => error.to_string(),
        Ok(stream) => {
            let events: Vec<_> = tokio::time::timeout(Duration::from_secs(20), stream.collect::<Vec<_>>()).await.unwrap();
            assert!(!events.iter().any(|e| matches!(e, Ok(AgentEvent::TextDelta { .. }))), "{events:?}");
            format!("{events:?}")
        }
    };
    assert!(failed.contains("extension"), "{failed}");
    let commands = w.take("commands.log");
    assert!(!kinds(&commands).contains(&"prompt".to_string()), "{commands:?}");
}

/// HF8: the guard cancels every compaction and aborts any turn after the
/// fork's first (an auto-retry's), in the fork's own process.
#[tokio::test]
async fn hidden_fork_guard_stops_compaction_and_retry() {
    let w = World::new();
    w.run(request(w.path(), "improve", Some(w.hidden(None)))).await;
    let launch = w.run_launch();
    let loaded = extensions(&launch);
    let out = node(w.path(), "limits", &loaded[0].1, &launch).await;
    assert_eq!(out["compact"]["cancel"], true, "{out}");
    assert_eq!(out["abortsFirst"], 0, "{out}");
    assert_eq!(out["abortsRetry"], 1, "{out}");
}

/// HF1: an interrupt while the fork's Pi is still opening its copy ends
/// that Pi and everything it started (here a process in a session of its
/// own), and the run returns no stream.
#[tokio::test]
async fn hidden_fork_interrupt_during_startup_reaps_the_tree() {
    let w = World::new();
    std::fs::write(w.path().join("work/slow-open"), "30").unwrap();
    let interrupt = CancellationToken::new();
    let mut c = controls();
    c.interrupt = interrupt.clone();
    let harness = harness(w.path());
    let run = harness.run(request(w.path(), "improve", Some(w.hidden(None))), c);
    let orphans = w.path().join("work/orphans.log");
    let watch = async {
        loop {
            if let Some(pid) = std::fs::read_to_string(&orphans).ok().and_then(|t| t.lines().next().and_then(|l| l.parse::<i32>().ok())) {
                tokio::time::sleep(Duration::from_millis(100)).await;
                interrupt.cancel();
                return pid;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    let (started, orphan) = tokio::time::timeout(Duration::from_secs(20), futures::future::join(run, watch))
        .await
        .expect("an interrupted startup returns");
    assert!(started.is_err(), "an interrupted startup opens no stream");
    let pi = w.take("launches.log").last().unwrap()["pid"].as_i64().unwrap() as i32;
    assert!(!alive(pi), "the fork's Pi is reaped");
    assert!(!alive(orphan), "what the fork's Pi started is gone");
}

/// HF8 (lead): the fork's copy gains only its one turn: the source's
/// entries as they were, then the instruction's user message and what
/// answered it; no compaction, context edit or other entry.
#[tokio::test]
async fn hidden_fork_copy_gains_only_the_turn() {
    let w = World::new();
    let events = w.run(request(w.path(), "improve", Some(w.hidden(None)))).await;
    assert_eq!(reply(&events), "reply:improve");
    let kept: Vec<PathBuf> = std::fs::read_dir(&w.scope)
        .unwrap()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_file() && p.extension().is_some_and(|x| x == "jsonl"))
        .collect();
    assert_eq!(kept.len(), 1, "{kept:?}");
    let lines = |file: &Path| -> Vec<Value> {
        std::fs::read_to_string(file).unwrap().lines().map(|l| serde_json::from_str(l).unwrap()).collect()
    };
    let source = lines(&w.source);
    let fork = lines(&kept[0]);
    assert_ne!(fork[0]["id"], source[0]["id"], "the fork is a session of its own");
    assert_eq!(fork[1..source.len()], source[1..], "the source's entries, as they were");
    let added = &fork[source.len()..];
    assert!(added.iter().all(|e| e["type"] == "message"), "only messages: {added:?}");
    let users: Vec<&Value> = added.iter().filter(|e| e["message"]["role"] == "user").collect();
    assert_eq!(users.len(), 1, "{added:?}");
    assert_eq!(added[0]["message"]["role"], "user");
    assert_eq!(users[0]["message"]["content"][0]["text"], "improve");
    assert_eq!(added.last().unwrap()["message"]["role"], "assistant");
}
