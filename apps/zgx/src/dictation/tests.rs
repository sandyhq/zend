use super::*;
use std::{cell::Cell, collections::VecDeque};
use long::Event;

struct Fake {
    events: Rc<RefCell<VecDeque<Event>>>,
    cancelled: Rc<Cell<bool>>,
    stopped: Rc<Cell<bool>>,
    level: Rc<Cell<f32>>,
    seconds: f64,
    /// What the journal was told is in a draft, call by call.
    delivered: Rc<RefCell<Vec<Option<Vec<u32>>>>>,
}
impl Recording for Fake {
    fn poll(&mut self) -> Option<Event> {
        self.events.borrow_mut().pop_front()
    }
    fn stop(&mut self) -> Result<(), String> {
        self.stopped.set(true);
        Ok(())
    }
    fn take_level(&self) -> f32 {
        self.level.replace(0.0)
    }
    fn seconds(&self) -> f64 {
        self.seconds
    }
    fn retry(&self) {}
    fn dir(&self) -> PathBuf {
        PathBuf::from("/nonexistent/dictation-test")
    }
    fn deliverer(&self) -> Deliver {
        let delivered = self.delivered.clone();
        Rc::new(move |indices| {
            delivered.borrow_mut().push(indices.map(<[u32]>::to_vec));
            Ok(())
        })
    }
}
impl Drop for Fake {
    fn drop(&mut self) {
        self.cancelled.set(true);
    }
}
fn parts(dir: Option<PathBuf>) -> Parts {
    Parts {
        model: dir.as_ref().map(|d| d.join(MODEL)),
        root: dir.map(|d| d.join(ROOT)),
        installed: zend_voice::installed,
        microphone: Box::new(|_| Err("no microphone in a test".into())),
        engines: Box::new(|_| Engines { codex: None, local: None }),
        options: long::Options::default(),
        authorize: || Ok(()),
        login: Arc::new(|| json!({"state":"out"})),
    }
}
struct Handles {
    events: Rc<RefCell<VecDeque<Event>>>,
    cancelled: Rc<Cell<bool>>,
    stopped: Rc<Cell<bool>>,
    level: Rc<Cell<f32>>,
    delivered: Rc<RefCell<Vec<Option<Vec<u32>>>>>,
}
fn service(locked: bool) -> (Service, Handles) {
    let h = Handles {
        events: Rc::default(),
        cancelled: Rc::default(),
        stopped: Rc::default(),
        level: Rc::default(),
        delivered: Rc::default(),
    };
    let mut s = Service::new(parts(None));
    s.begin(
        Box::new(Fake {
            events: h.events.clone(),
            cancelled: h.cancelled.clone(),
            stopped: h.stopped.clone(),
            level: h.level.clone(),
            seconds: 5.0,
            delivered: h.delivered.clone(),
        }),
        BTreeSet::new(),
    );
    s.meter.start(Instant::now());
    s.state = json!({"phase":"listening", "serial":s.serial, "locked":locked});
    (s, h)
}
fn text(index: u32, text: &str) -> Event {
    Event::Text { index, text: text.into(), via: Via::Codex }
}

#[test]
fn dictation_levels_follow_the_microphone_at_slot_rate_while_listening() {
    let (mut s, h) = service(false);
    let _ = s.take_levels();
    s.poll();
    // The first slot, at once.
    assert_eq!(s.take_levels(), Some(vec![0.0]));
    // Within the slot nothing is published again, and the loop waits
    // for the next slot rather than its usual beat.
    h.level.set(0.1);
    s.poll();
    assert_eq!(s.take_levels(), None);
    let wait = s.poll_wait();
    assert!(wait <= Duration::from_millis(61) && wait > Duration::ZERO, "{wait:?}");
    std::thread::sleep(meter::STEP);
    s.poll();
    let bars = s.take_levels().unwrap();
    assert_eq!(bars.len(), 2);
    assert_eq!(bars[0], meter::normalize(0.1));
    // Stopped, it holds them: no more slots.
    s.stop();
    assert!(h.stopped.get());
    let _ = s.take_levels();
    h.level.set(0.5);
    std::thread::sleep(meter::STEP);
    s.poll();
    assert_eq!(s.take_levels(), None);
    assert_eq!(s.poll_wait(), Duration::from_millis(40));
}
#[test]
fn dictation_hold_delivers_only_what_it_got() {
    // Words, and none ("no speech"): either way the draft's ack covers only
    // the segments whose text reached it.
    for words in ["hola", "  "] {
        let (mut s, h) = service(false);
        s.stop();
        h.events.borrow_mut().extend([
            text(0, words),
            // Segment 1's words are in its journal (Done), but the folder's
            // fsync failed: the queue said Kept, and no text came here.
            Event::Kept { index: 1, error: "Input/output error".into() },
            Event::Ended { reason: EndReason::Stopped, frames: 2 },
            Event::Settled { kept: 1 },
        ]);
        s.poll();
        assert_eq!(s.state["phase"], "final", "{words:?}");
        assert_eq!(s.state["text"], words.trim());
        // What the host's `cancel { delivered = true }` does once the
        // draft has them.
        let serial = s.serial;
        s.inserted(serial, None, None);
        assert_eq!(*h.delivered.borrow(), [Some(vec![0])], "{words:?}: segment 1's words never reached the draft");
    }
}
#[test]
fn dictation_cancel_stops_capture_and_publishes_no_stale_text() {
    let (mut s, h) = service(false);
    s.cancel(false);
    assert!(h.cancelled.get());
    h.events.borrow_mut().push_back(text(0, "private"));
    s.poll();
    assert!(s.state["text"].is_null());
    assert_eq!(s.state["phase"], "cancelled");
}
#[test]
fn dictation_hold_waits_for_every_segment_and_joins_them_in_order() {
    let (mut s, h) = service(false);
    s.stop();
    assert!(!h.cancelled.get());
    assert_eq!(s.state["phase"], "finalizing");
    h.events.borrow_mut().extend([
        Event::Cut { index: 0, frames: 1 },
        Event::Cut { index: 1, frames: 1 },
        text(0, " hola "),
        Event::Ended { reason: EndReason::Stopped, frames: 2 },
    ]);
    s.poll();
    assert_eq!(s.state["segments"], json!({"done":1, "local":0, "kept":0, "waiting":1}));
    assert!(s.state["text"].is_null());
    h.events.borrow_mut().extend([text(1, "mundo"), Event::Settled { kept: 0 }]);
    s.poll();
    assert_eq!(s.state["phase"], "final");
    assert_eq!(s.state["text"], "hola mundo");
    assert!(s.session.is_none());
    // A held recording past its deadline gives up; its journal stays.
    let (mut s, h) = service(false);
    s.deadline = Some(Instant::now());
    h.events.borrow_mut().push_back(text(0, "too late"));
    s.poll();
    assert!(h.cancelled.get());
    assert_eq!(s.state["phase"], "failed");
    assert!(s.state["text"].is_null());
}
#[test]
fn dictation_locked_publishes_each_text_kept_waits_for_retry() {
    let (mut s, h) = service(true);
    let _ = s.take_texts();
    h.events.borrow_mut().extend([
        Event::Cut { index: 0, frames: 1 },
        text(0, "one"),
        Event::Cut { index: 1, frames: 1 },
        Event::Kept { index: 1, error: "offline".into() },
        Event::Warning { remaining: Duration::from_secs(300) },
        Event::Login("run `codex login`".into()),
    ]);
    s.poll();
    assert_eq!(s.take_texts().unwrap()["items"], json!([{"index":0, "text":"one"}]));
    assert_eq!(s.state["warning"], 300);
    assert!(s.state["login"].as_str().unwrap().contains("codex login"));
    assert_eq!(s.state["segments"]["kept"], 1);
    h.events.borrow_mut().extend([
        Event::Ended { reason: EndReason::Limit, frames: 2 },
        Event::Settled { kept: 1 },
    ]);
    s.poll();
    assert_eq!(s.state["ended"], "limit");
    assert_eq!(s.state["phase"], "kept");
    assert!(s.session.is_some() && !s.needs_poll());
    s.retry();
    assert!(s.needs_poll());
    h.events.borrow_mut().extend([text(1, "two"), Event::Settled { kept: 0 }]);
    s.poll();
    assert_eq!(s.take_texts().unwrap()["items"][1], json!({"index":1, "text":"two"}));
    assert_eq!(s.state["phase"], "done");
    assert!(s.session.is_none());
}
#[test]
fn dictation_locked_last_words_with_done_are_counted_and_only_used_ones_delivered() {
    let (mut s, h) = service(true);
    let _ = s.take_texts();
    h.events.borrow_mut().extend([text(0, "one")]);
    s.poll();
    assert_eq!(s.state["texts"], 1);
    s.stop();
    // The last segment's words come with the settling, in one poll.
    h.events.borrow_mut().extend([
        text(1, "two"),
        Event::Ended { reason: EndReason::Stopped, frames: 2 },
        Event::Settled { kept: 0 },
    ]);
    s.poll();
    assert_eq!(s.state["phase"], "done");
    assert_eq!(s.state["texts"], 2, "done says how many texts the composer must use");
    assert_eq!(s.take_texts().unwrap()["items"].as_array().unwrap().len(), 2);
    let serial = s.serial;
    // A composer that ended before the last words: only what it used.
    s.inserted(serial, None, Some(1));
    assert_eq!(*h.delivered.borrow(), [Some(vec![0])]);
    // Without a count, a locked recording's end marks nothing more.
    s.inserted(serial, None, None);
    assert_eq!(h.delivered.borrow().len(), 1);
    s.inserted(serial, None, Some(9));
    assert_eq!(h.delivered.borrow()[1], Some(vec![0, 1]));
}
#[test]
fn dictation_lock_hands_over_what_was_heard_while_held() {
    let (mut s, h) = service(false);
    h.events.borrow_mut().push_back(text(0, "early"));
    s.poll();
    assert_eq!(s.take_texts().unwrap()["items"], json!([]));
    s.lock().unwrap();
    assert_eq!(s.state["locked"], true);
    assert_eq!(s.take_texts().unwrap()["items"], json!([{"index":0, "text":"early"}]));
}
#[test]
fn dictation_without_a_data_folder_says_so_and_never_panics() {
    let mut s = Service::new(parts(None));
    assert!(s.status().is_err());
    assert!(s.start(&json!({})).is_err());
    assert!(s.download().is_err());
    assert!(s.remove().is_err());
    assert!(s.recover("x").is_err());
}
#[test]
fn dictation_without_the_model_asks_for_it_before_touching_the_microphone() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = Service::new(parts(Some(dir.path().to_owned())));
    assert_eq!(s.status().unwrap()["installed"], false);
    assert_eq!(s.start(&json!({})).unwrap_err(), "no_model");
    assert!(s.session.is_none());
}
#[test]
fn dictation_a_start_cancelled_while_its_slow_microphone_opens_records_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let mut p = parts(Some(dir.path().to_owned()));
    p.installed = |_| true;
    let mut s = Service::new(p);
    let Start::Open { ticket, .. } = s.start(&json!({"target":"main"})).unwrap() else { panic!("it opens the microphone") };
    assert_eq!(s.state["phase"], "starting");
    // Another start meanwhile: busy.
    assert!(s.start(&json!({})).is_err());
    // × while it opens: the microphone is closed as it comes.
    s.cancel(false);
    let mic = test_mic::WavMic::new(vec![0.0; 16000], 16000);
    assert_eq!(s.opened(&json!({}), ticket, Ok(Box::new(mic))).unwrap_err(), CANCELLED);
    assert!(s.session.is_none());
    assert_eq!(s.state["phase"], "cancelled");
    // A microphone that doesn't open: said, and nothing is left starting.
    let Start::Open { ticket, .. } = s.start(&json!({})).unwrap() else { panic!("it opens the microphone") };
    assert_eq!(s.opened(&json!({}), ticket, Err("No microphone available".into())).unwrap_err(), "No microphone available");
    assert_eq!(s.state["phase"], "idle");
    assert!(s.start(&json!({})).is_ok());
}
#[test]
fn dictation_journal_ids_cannot_leave_the_root() {
    let dir = tempfile::tempdir().unwrap();
    for id in ["", "..", "../x", "a/b", ".hidden", "missing"] {
        assert!(journal_dir(dir.path(), id).is_err(), "{id}");
    }
}
#[test]
fn dictation_login_never_shows_the_token() {
    let auth = zend_voice::codex::CodexAuth {
        access_token: "secret-token".into(),
        account_id: "acc".into(),
        expires_at: Some(UNIX_EPOCH + Duration::from_secs(1_800_000_000)),
        source: zend_voice::codex::AuthSource::Codex,
    };
    let shown = login(Ok(auth));
    assert_eq!(shown, json!({"state":"in", "source":"codex", "expires":1_800_000_000u64}));
    assert!(!shown.to_string().contains("secret"));
    let out = login(Err(zend_voice::codex::CodexError::LoggedOut));
    assert_eq!(out["state"], "out");
    assert!(out["hint"].as_str().unwrap().contains("codex login"));
}
#[test]
fn dictation_lease_rejects_ime_and_edits_changed_back() {
    let mut app = zgx_script::testing::TestApp::new(|r| {
        zgx_script::ScriptHost::new(
            r,
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("ui/dictation_fixture.luau"),
        )
    });
    app.ui.scene.borrow_mut().resize(960., 700.);
    app.frames(30);
    assert_eq!(app.error(), None);
    app.click("role:textbox \"Message\"");
    let editor = app.ui.focused_editor().unwrap();
    let lease = EditorLease::new(editor.clone()).unwrap();
    editor.set_composition("正在", None, &[]);
    assert!(!lease.valid());
    assert!(EditorLease::new(editor.clone()).is_none());
    editor.set_composition("", None, &[]);
    let lease = EditorLease::new(editor.clone()).unwrap();
    editor.paste("x");
    editor.set_selection(0, 1);
    editor.paste("");
    assert_eq!(editor.editor.borrow().text().as_ref(), "");
    assert!(!lease.valid(), "revision protects against edit-and-revert");
}
#[test]
fn dictation_inserted_reads_delivered_and_the_meta_of_journals_before_it() {
    use zend_voice::journal::{Journal, State};
    let root = tempfile::tempdir().unwrap();
    let mut j = Journal::create(root.path(), "a", Kind::Dictation, json!({"inserted": [2, 0]})).unwrap();
    for _ in 0..4 {
        j.append(&[1, 2, 3]).unwrap();
        j.cut().unwrap();
    }
    j.finish().unwrap();
    for i in 0..4 {
        j.set_state(i, State::Done).unwrap();
    }
    j.deliver(Some(&[1])).unwrap();
    assert_eq!(inserted(j.record()), BTreeSet::from([0, 1, 2]));
}
