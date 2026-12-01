//! Every chat's composer draft is kept across a restart of Zend, as the new
//! chat's is (ui/screens/chat/shared.luau, `chat_drafts`): the words typed,
//! and the words dictated into it, whose recording is marked delivered (not
//! offered again) once they are in the draft. The window is the shell's
//! fixture (ui/shell_fixture.luau) mounted headless on a storage folder; a
//! restart mounts it again on that folder, a crash on a copy of it taken
//! while the window still runs.
//!
//! (The Lua test kit can't relaunch; the host can.)

use serde_json::json;
use std::path::{Path, PathBuf};
use zgx_script::{ScriptHost, Value, testing::TestApp};

fn fixture() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("ui").join("shell_fixture.luau")
}

/// The shell on `storage`, as a launch mounts it.
fn mount(storage: &Path) -> TestApp {
    let storage = storage.to_path_buf();
    let mut app = TestApp::new(move |r| ScriptHost::new(r, fixture()).storage(storage));
    app.ui.scene.borrow_mut().resize(1400., 860.);
    app.frames(30);
    assert_eq!(app.error(), None, "{}", app.tree());
    app
}

fn open(app: &mut TestApp, title: &str) {
    app.click(&format!("#shell-sidebar >> role:button \"{title}\""));
    app.frames(20);
}

/// The draft, as the message box holds it.
fn draft(app: &mut TestApp) -> String {
    app.frames(3);
    let tree = app.tree();
    tree.lines()
        .find_map(|l| l.split_once(r#"textbox "Message" =""#).map(|(_, rest)| rest.to_owned()))
        .and_then(|rest| rest.rsplit_once('"').map(|(text, _)| text.to_owned()))
        .unwrap_or_default()
}

fn typed(app: &mut TestApp, text: &str) {
    app.click("role:textbox \"Message\"");
    app.frames(2);
    app.type_text("role:textbox \"Message\"", text);
    app.frames(5);
}

#[test]
fn a_chats_typed_draft_survives_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    {
        let mut app = mount(dir.path());
        open(&mut app, "Fix the build");
        typed(&mut app, "half a thought");
        open(&mut app, "Tidy the tests");
        typed(&mut app, "sent at once");
        app.keys("Enter");
        app.frames(10);
        open(&mut app, "Write the docs");
        typed(&mut app, "the chat shown at quit");
        // (Dropped: the host saves as it goes, as the window's does on close.)
    }
    let mut app = mount(dir.path());
    open(&mut app, "Write the docs");
    assert_eq!(draft(&mut app), "the chat shown at quit", "the draft of the chat shown at the restart");
    open(&mut app, "Fix the build");
    assert_eq!(draft(&mut app), "half a thought", "the draft of a chat put away before the restart");
    open(&mut app, "Tidy the tests");
    assert_eq!(draft(&mut app), "", "a sent message leaves no draft");
    assert_eq!(app.error(), None);
}

// ── Dictated words, with the real dictation service and a test microphone ──

struct Words(u32);
impl zend_voice::queue::Remote for Words {
    fn transcribe(&mut self, _pcm: &[i16], _prompt: Option<&str>, _timeout: std::time::Duration) -> Result<String, zend_voice::codex::CodexError> {
        self.0 += 1;
        Ok(format!("w{}", self.0 - 1))
    }
}

/// The shell on `storage` with dictation on and the real service, recording
/// speech-60s.wav as fast as it's read into journals under `journals`.
fn mount_dictating(storage: &Path, journals: &Path) -> (TestApp, std::rc::Rc<zend_zgx::dictation::Dictation>) {
    let wav = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../crates/voice/tests/fixtures/speech-60s.wav");
    let (samples, rate) = zend_zgx::dictation::test_mic::decode(&std::fs::read(wav).unwrap()).unwrap();
    let storage = storage.to_path_buf();
    let mut app = TestApp::new(move |r| ScriptHost::new(r, fixture()).storage(storage));
    let parts = zend_zgx::dictation::Parts {
        model: Some(journals.join("model")),
        root: Some(journals.to_path_buf()),
        installed: |_| true,
        microphone: Box::new(move |_| {
            let mic = zend_zgx::dictation::test_mic::WavMic::new(samples.clone(), rate).fast(None);
            Ok(Box::new(mic) as Box<dyn zend_voice::recorder::Source>)
        }),
        engines: Box::new(|_| zend_voice::queue::Engines { codex: Some(Box::new(Words(0))), local: None }),
        options: zend_voice::long::Options::default(),
        authorize: || Ok(()),
        login: std::sync::Arc::new(|| json!({"state":"out"})),
    };
    let me = zend_zgx::dictation::attach(&app.host, app.ui.downgrade(), parts, || {});
    app.ui.scene.borrow_mut().resize(1400., 860.);
    app.frames(30);
    app.host.set_state("settings_dictation", Value::Bool(true)).unwrap();
    app.frames(10);
    assert_eq!(app.error(), None, "{}", app.tree());
    (app, me)
}

/// The dictation service's state, as the window has it.
fn dictation(app: &TestApp) -> serde_json::Value {
    let v = app.host.shared("dictation", Value::Nil).with_untracked(Clone::clone);
    serde_json::from_str(&v.to_json()).unwrap_or_default()
}

fn tap(app: &mut TestApp) {
    let b = app.bounds("#dictation-microphone");
    let (x, y) = (b.x + b.width / 2., b.y + b.height / 2.);
    app.ui.dispatch(zgx::input::InputEvent::PointerDown { x, y, button: zgx::input::PointerButton::Primary });
    app.ui.dispatch(zgx::input::InputEvent::PointerUp { x, y, button: zgx::input::PointerButton::Primary });
    app.frames(2);
}

/// Poll the service and draw until `done` holds, for up to `secs` seconds.
fn drive(app: &mut TestApp, me: &zend_zgx::dictation::Dictation, secs: u64, mut done: impl FnMut(&mut TestApp) -> bool) -> bool {
    let until = std::time::Instant::now() + std::time::Duration::from_secs(secs);
    while std::time::Instant::now() < until {
        me.tick();
        app.frames(1);
        if done(app) {
            return true;
        }
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    false
}

/// No journal left to offer at the next start: its words count as in a draft.
fn delivered(journals: &Path) -> bool {
    let open = std::fs::read_dir(journals).map_or(0, |d| d.filter_map(|e| e.ok()).filter(|e| zend_voice::long::is_active(&e.path())).count());
    open == 0 && zend_voice::long::recoverable(journals).is_empty()
}

fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for e in std::fs::read_dir(from).into_iter().flatten().flatten() {
        let (src, dst) = (e.path(), to.join(e.file_name()));
        if src.is_dir() {
            copy_dir(&src, &dst);
        } else {
            std::fs::copy(&src, &dst).unwrap();
        }
    }
}

#[test]
fn a_dictated_draft_survives_a_restart_and_a_crash_right_after_insertion() {
    let dir = tempfile::tempdir().unwrap();
    let (storage, journals, crashed) = (dir.path().join("state"), dir.path().join("journals"), dir.path().join("crashed"));
    let words = {
        let (mut app, me) = mount_dictating(&storage, &journals);
        open(&mut app, "Fix the build");
        typed(&mut app, "typed ");
        tap(&mut app);
        assert!(
            drive(&mut app, &me, 60, |a| dictation(a)["seconds"].as_f64().unwrap_or(0.) >= 10.0),
            "it records: {}",
            dictation(&app)
        );
        tap(&mut app); // stops it
        // The moment its recording counts as delivered (never offered
        // again), the window crashes: what's on disk then is all a start has.
        assert!(drive(&mut app, &me, 60, |_| delivered(&journals)), "delivered: {}", dictation(&app));
        copy_dir(&storage, &crashed);
        let words = draft(&mut app);
        assert!(words.starts_with("Voice Recording: typed w0"), "dictated into the draft: {words:?}");
        words
    };
    // Quit and started again.
    let mut app = mount(&storage);
    open(&mut app, "Fix the build");
    assert_eq!(draft(&mut app), words, "after a restart");
    // Crashed as it was marked delivered, and started again.
    let mut app = mount(&crashed);
    open(&mut app, "Fix the build");
    assert_eq!(draft(&mut app), words, "after a crash right after the words went in");
}
