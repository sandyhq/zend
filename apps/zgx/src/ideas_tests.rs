//! Ideas & Intents (src/ideas.rs) with a fake microphone, transcriber and
//! speaker: a memo's audio is on disk before it is transcribed, a failed or
//! impossible transcription keeps it, it plays after a restart, a memo killed
//! mid-recording is recovered with its audio, its words grow while it
//! records, and the page (ui/screens/ideas) is reached from the sidebar of
//! the real shell.
use super::*;
use std::{
    cell::RefCell,
    rc::Rc,
    sync::{
        Mutex,
        atomic::AtomicUsize,
        mpsc,
    },
    time::{Duration, Instant},
};
use zend_voice::{
    codex::CodexError,
    queue::{self, Remote},
    recorder::{self, Source as VoiceSource, Status},
};
use zgx_script::testing::TestApp;

/// A recording: mono samples and their rate.
type Samples = (Vec<f32>, u32);

/// Sound that arrives all at once, then silence that never ends.
struct Scripted {
    samples: Vec<f32>,
    rate: u32,
    given: bool,
}
impl VoiceSource for Scripted {
    fn rate(&self) -> u32 {
        self.rate
    }
    fn read(&mut self, out: &mut Vec<f32>) -> Status {
        if !std::mem::replace(&mut self.given, true) {
            out.extend_from_slice(&self.samples);
        }
        Status::Live
    }
}

/// A microphone that hears `samples` (or fails with `error`).
fn mic(heard: Result<Samples, String>) -> MakeSource {
    let heard = Mutex::new(Some(heard));
    Arc::new(move |_device| {
        let (samples, rate) = heard.lock().unwrap().take().unwrap_or_else(|| Ok((vec![0.2; 16_000], 16_000)))?;
        Ok(Box::new(Scripted { samples, rate, given: false }) as Box<dyn VoiceSource>)
    })
}

/// A source whose samples (at 16 kHz) come from `sample(i)`, one a 62.5 µs
/// of wall time, as far as `allowed` lets it; `heard` counts what it gave.
struct Timed<F: FnMut(usize) -> f32 + Send> {
    sample: F,
    started: Instant,
    given: usize,
    allowed: Option<Arc<AtomicUsize>>,
    heard: Arc<AtomicUsize>,
}
impl<F: FnMut(usize) -> f32 + Send> VoiceSource for Timed<F> {
    fn rate(&self) -> u32 {
        16_000
    }
    fn read(&mut self, out: &mut Vec<f32>) -> Status {
        let mut total = (self.started.elapsed().as_secs_f64() * 16_000.0) as usize;
        if let Some(allowed) = &self.allowed {
            total = allowed.load(Ordering::Acquire);
        }
        out.extend((self.given..total).map(|i| (self.sample)(i)));
        self.given = total.max(self.given);
        self.heard.store(self.given, Ordering::Release);
        Status::Live
    }
}

/// A transcriber that answers each segment only when the test says what.
struct Gate(Arc<Mutex<mpsc::Receiver<Result<String, CodexError>>>>);
impl Remote for Gate {
    fn transcribe(&mut self, _pcm: &[i16], _prompt: Option<&str>, _timeout: Duration) -> Result<String, CodexError> {
        let answer = self.0.lock().unwrap().recv();
        answer.unwrap_or(Err(CodexError::Quota))
    }
}

/// Answers every segment at once, "part1", "part2"…
struct Auto(usize);
impl Remote for Auto {
    fn transcribe(&mut self, _pcm: &[i16], _prompt: Option<&str>, _timeout: Duration) -> Result<String, CodexError> {
        self.0 += 1;
        Ok(format!("part{}", self.0))
    }
}

struct Never;
impl Playing for Never {
    fn ended(&self) -> bool {
        false
    }
}

struct Fake {
    answer: mpsc::Sender<Result<String, CodexError>>,
    played: Rc<RefCell<Vec<(usize, u32)>>>,
}

/// Quick retries, as the voice crate's tests have them.
fn queue_options() -> queue::Options {
    queue::Options {
        timeout: Duration::from_secs(5),
        backoff: vec![Duration::from_millis(1), Duration::from_millis(4), Duration::from_millis(10)],
        probe_every: Duration::from_secs(3600),
        unload_after: Duration::from_secs(30),
        prompt_chars: 200,
    }
}

fn parts(dir: &std::path::Path, heard: Result<Samples, String>, model: bool) -> (Parts, Fake) {
    let (answer, inbox) = mpsc::channel();
    let inbox = Arc::new(Mutex::new(inbox));
    let played = Rc::new(RefCell::new(Vec::new()));
    let p = played.clone();
    let parts = Parts {
        dir: Some(dir.to_path_buf()),
        source: mic(heard),
        engines: Arc::new(move || Engines { codex: Some(Box::new(Gate(inbox.clone()))), local: None }),
        long: long::Options { queue: queue_options(), ..long::Options::default() },
        speaker: Box::new(move |samples, rate| {
            p.borrow_mut().push((samples.len(), rate));
            Ok(Box::new(Never) as Box<dyn Playing>)
        }),
        model: Box::new(move || model),
        authorize: Box::new(|| Ok(())),
    };
    (parts, Fake { answer, played })
}

/// The recording has sound in its journal (so a Stop now keeps some).
fn heard_something(service: &Service) -> bool {
    service.live.as_ref().is_some_and(|t| lock(&t.session.journal()).frames() > 0)
}

fn until(service: &mut Service, what: &str, mut done: impl FnMut(&Service) -> bool) {
    let start = Instant::now();
    while !done(service) {
        assert!(start.elapsed() < Duration::from_secs(5), "timed out waiting for {what}: {}", service.state());
        service.poll();
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn phase(service: &Service) -> String {
    service.state()["recording"]["phase"].as_str().unwrap_or_default().to_owned()
}

fn record(service: &mut Service) -> String {
    service.record_start(None).unwrap();
    until(service, "recording", |s| phase(s) == "recording");
    until(service, "some sound", heard_something);
    service.record_stop();
    until(service, "saved", |s| phase(s) == "saved");
    service.state()["recording"]["id"].as_str().unwrap().to_owned()
}

#[test]
fn a_memo_is_saved_before_it_is_transcribed_and_a_failure_keeps_it() {
    let tmp = tempfile::tempdir().unwrap();
    let (p, fake) = parts(tmp.path(), Ok((vec![0.3; 24_000], 16_000)), true);
    let mut service = Service::new(p);
    let id = record(&mut service);
    // Transcribing (the fake holds it there): already on disk, whole.
    let state = service.state();
    assert_eq!(state["items"][0]["transcript"], "transcribing", "{state}");
    assert_eq!(state["items"][0]["seconds"], 1.5);
    assert!(tmp.path().join(format!("{id}.wav")).is_file());
    let record: Idea = serde_json::from_slice(&std::fs::read(tmp.path().join(format!("{id}.json"))).unwrap()).unwrap();
    assert_eq!(record.transcript, Some(Transcript::Pending));
    let (samples, rate) = Store::open(tmp.path().to_path_buf()).unwrap().audio(&id).unwrap();
    assert_eq!((samples.len(), rate), (24_000, 16_000));

    fake.answer.send(Err(CodexError::Server(400, "the model crashed".into()))).unwrap();
    until(&mut service, "the failure", |s| !s.needs_poll());
    let state = service.state();
    assert_eq!(state["items"][0]["transcript"], "failed", "{state}");
    assert!(state["items"][0]["error"].as_str().unwrap().contains("the model crashed"), "{state}");
    assert!(tmp.path().join(format!("{id}.wav")).is_file(), "a failed transcription keeps the audio");

    // Retried, it gets its words.
    service.transcribe(&id).unwrap();
    fake.answer.send(Ok("  call the plumber ".into())).unwrap();
    until(&mut service, "the transcript", |s| !s.needs_poll());
    let state = service.state();
    assert_eq!(state["items"][0]["transcript"], "done");
    assert_eq!(state["items"][0]["text"], "call the plumber");
    // Every segment has its words: the journal has done its work.
    journals_gone(tmp.path());
    assert!(tmp.path().join(format!("{id}.wav")).is_file());
}

#[test]
fn after_a_restart_the_memo_is_listed_and_plays_as_recorded() {
    let tmp = tempfile::tempdir().unwrap();
    let (p, fake) = parts(tmp.path(), Ok((vec![0.1; 44_100], 44_100)), true);
    let mut service = Service::new(p);
    let id = record(&mut service);
    service.add("typed after").unwrap();
    // The app quits while it transcribes.
    drop(service);
    drop(fake);
    released(tmp.path());

    let (p, fake) = parts(tmp.path(), Ok((Vec::new(), 16_000)), true);
    let mut again = Service::new(p);
    let state = again.state();
    assert_eq!(state["items"].as_array().unwrap().len(), 2);
    assert_eq!(state["items"][0]["text"], "typed after", "newest first");
    assert_eq!(state["items"][1]["id"], id.as_str());
    // The start picks its recording up: it is transcribed, not left "interrupted".
    assert_eq!(state["items"][1]["transcript"], "transcribing", "{state}");
    // The memo's WAV is the journal's: 16 kHz, a second of what was said at 44.1 kHz.
    again.play(&id).unwrap();
    let played = fake.played.borrow().clone();
    assert_eq!(played.len(), 1);
    assert_eq!(played[0].1, 16_000);
    assert!(played[0].0.abs_diff(16_000) < 200, "{played:?}");
    assert_eq!(again.state()["playing"], id.as_str());
    again.play_stop();
    assert!(again.state()["playing"].is_null());
}

#[test]
fn no_model_keeps_the_audio_and_says_so() {
    let tmp = tempfile::tempdir().unwrap();
    let (p, fake) = parts(tmp.path(), Ok((vec![0.1; 16_000], 16_000)), false);
    let mut service = Service::new(p);
    let id = record(&mut service);
    fake.answer.send(Err(CodexError::LoggedOut)).unwrap();
    until(&mut service, "no model", |s| !s.needs_poll());
    let state = service.state();
    assert_eq!(state["model"], false);
    assert_eq!(state["items"][0]["transcript"], "no_model");
    assert!(tmp.path().join(format!("{id}.wav")).is_file());
}

#[test]
fn a_microphone_that_cant_be_used_saves_nothing_and_says_why() {
    let tmp = tempfile::tempdir().unwrap();
    let (p, _fake) = parts(tmp.path(), Err("No microphone available".into()), true);
    let mut service = Service::new(p);
    service.record_start(None).unwrap();
    until(&mut service, "the failure", |s| phase(s) == "failed");
    let state = service.state();
    assert_eq!(state["recording"]["kind"], "microphone");
    assert_eq!(state["recording"]["error"], "No microphone available");
    assert!(state["items"].as_array().unwrap().is_empty());

    // Refused by the system (macOS's permission): said before anything opens.
    let (mut p, _fake) = parts(tmp.path(), Ok((vec![0.1; 16_000], 16_000)), true);
    p.authorize = Box::new(|| Err("Zend may not use the microphone".into()));
    let mut service = Service::new(p);
    assert!(service.record_start(None).is_err());
    assert_eq!(service.state()["recording"]["kind"], "microphone");
    assert!(!service.needs_poll());
}

#[test]
fn discarding_a_recording_keeps_nothing() {
    let tmp = tempfile::tempdir().unwrap();
    let (p, fake) = parts(tmp.path(), Ok((vec![0.1; 16_000], 16_000)), true);
    let mut service = Service::new(p);
    service.record_start(None).unwrap();
    until(&mut service, "recording", |s| phase(s) == "recording");
    service.record_cancel();
    // (The fake transcriber is in the middle of a request: let it end.)
    drop(fake);
    std::thread::sleep(Duration::from_millis(30));
    service.poll();
    assert_eq!(phase(&service), "idle");
    assert_eq!(files(tmp.path()), 0);
    journals_gone(tmp.path());
}

/// The shell's fixture with Ideas & Intents answered by `service`.
fn mount(service: Service) -> (TestApp, Rc<Ideas>) {
    let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("ui/shell_fixture.luau");
    let slot = Rc::new(RefCell::new(None));
    let s = slot.clone();
    let app = TestApp::new(move |runtime| {
        let host = ScriptHost::new(runtime, path);
        *s.borrow_mut() = Some(attach(&host, service, || {}));
        host
    });
    app.ui.scene.borrow_mut().resize(1200., 800.);
    app.frames(30);
    let ideas = slot.borrow_mut().take().unwrap();
    (app, ideas)
}

fn wait(app: &mut TestApp, ideas: &Ideas, what: &str, mut done: impl FnMut(&mut TestApp) -> bool) {
    let start = Instant::now();
    loop {
        ideas.tick();
        app.frames(2);
        if done(app) {
            return;
        }
        assert!(start.elapsed() < Duration::from_secs(10), "timed out waiting for {what}; error {:?}; texts {:?}", app.error(), app.texts());
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn the_page_from_the_sidebar_keeps_typed_ideas_and_memos() {
    let tmp = tempfile::tempdir().unwrap();
    let (p, fake) = parts(tmp.path(), Ok((vec![0.2; 32_000], 16_000)), true);
    let (mut app, ideas) = mount(Service::new(p));
    assert_eq!(app.error(), None);
    assert!(app.find("#sidebar-ideas").is_some(), "the sidebar has its row");
    app.click("#sidebar-ideas");
    wait(&mut app, &ideas, "the page", |a| a.find("#ideas-page").is_some());
    assert!(app.texts().iter().any(|t| t.contains("Ideas & Intents")));
    assert!(app.find("#ideas-empty").is_some());

    app.fill("#ideas-page >> role:textbox", "a sidebar for loose thoughts");
    app.click("#ideas-save");
    wait(&mut app, &ideas, "the typed idea", |a| a.texts().iter().any(|t| t == "a sidebar for loose thoughts"));
    assert_eq!(app.find(".idea-typed").is_some(), true);

    app.click("#ideas-record");
    wait(&mut app, &ideas, "recording", |a| a.find("#ideas-stop").is_some() && a.text("#ideas-recording-status").starts_with("Recording"));
    app.click("#ideas-stop");
    wait(&mut app, &ideas, "the memo", |a| a.find(".idea-memo").is_some());
    wait(&mut app, &ideas, "transcribing", |a| a.texts().iter().any(|t| t.starts_with("Transcribing")));
    fake.answer.send(Err(CodexError::Server(400, "decoder failed".into()))).unwrap();
    wait(&mut app, &ideas, "the failure", |a| a.texts().iter().any(|t| t.contains("decoder failed") && t.contains("recording is kept")));
    assert!(app.find(".idea-transcribe").is_some(), "it offers to try again");
    app.click(".idea-play");
    wait(&mut app, &ideas, "playing", |_| !fake.played.borrow().is_empty());
    assert_eq!(*fake.played.borrow(), [(32_000, 16_000)]);
    // Newest first: the memo above the typed idea.
    let memo = app.bounds(".idea-memo");
    let typed = app.bounds(".idea-typed");
    assert!(memo.y < typed.y, "{memo:?} {typed:?}");
    assert_eq!(app.error(), None);
}

/// A microphone that hears 160 samples (10 ms at 16 kHz) a beat for as long
/// as it's on, counting them in `heard`; it opens only once `open` lets
/// it, and not at all when it was stopped by then, as the real one does.
fn streaming(heard: Arc<AtomicUsize>, open: Option<mpsc::Receiver<()>>) -> MakeSource {
    let open = Mutex::new(open);
    Arc::new(move |_device| {
        if let Some(gate) = open.lock().unwrap().take() {
            let _ = gate.recv();
        }
        let source = Timed { sample: |_| 0.2, started: Instant::now(), given: 0, allowed: None, heard: heard.clone() };
        Ok(Box::new(source) as Box<dyn VoiceSource>)
    })
}

fn memo_len(service: &Service, id: &str) -> usize {
    service.store().unwrap().audio(id).unwrap().0.len()
}

/// What the store folder holds besides the recordings' journals.
fn files(dir: &std::path::Path) -> usize {
    std::fs::read_dir(dir).unwrap().flatten().filter(|e| !e.path().is_dir()).count()
}

/// Journals the recordings folder holds.
fn journals(dir: &std::path::Path) -> usize {
    std::fs::read_dir(dir.join("recordings")).map_or(0, |d| d.flatten().filter(|e| e.path().is_dir()).count())
}

/// Waits until the recordings folder holds no journal: the last word is in, the
/// memo has the audio, and the journal's removal (off the UI thread) is done.
fn journals_gone(dir: &std::path::Path) {
    let start = Instant::now();
    while journals(dir) > 0 {
        assert!(start.elapsed() < Duration::from_secs(5), "a journal is left: {:?}", std::fs::read_dir(dir.join("recordings")).map(|d| d.flatten().map(|e| e.path()).collect::<Vec<_>>()));
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// Waits until no session of this process holds a journal under `dir`: the
/// state a process that starts fresh (after a quit or a kill) is in.
fn released(dir: &std::path::Path) {
    let start = Instant::now();
    loop {
        let held = std::fs::read_dir(dir.join("recordings")).map_or(false, |d| d.flatten().any(|e| long::is_active(&e.path())));
        if !held {
            return;
        }
        assert!(start.elapsed() < Duration::from_secs(5), "a session still holds its journal");
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn leaving_the_page_stops_and_saves_a_recording_and_none_starts_until_it_shows() {
    let tmp = tempfile::tempdir().unwrap();
    let heard = Arc::new(AtomicUsize::new(0));
    let (mut p, _fake) = parts(tmp.path(), Ok((Vec::new(), 16_000)), true);
    p.source = streaming(heard.clone(), None);
    let mut service = Service::new(p);
    service.record_start(None).unwrap();
    until(&mut service, "recording", |s| phase(s) == "recording");
    until(&mut service, "some audio", |_| heard.load(Ordering::Acquire) >= 3_200);
    service.leave();
    until(&mut service, "saved", |s| phase(s) == "saved");
    let id = service.state()["recording"]["id"].as_str().unwrap().to_owned();
    let at_stop = heard.load(Ordering::Acquire);
    // The microphone is off: nothing it would hear later is taken.
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(heard.load(Ordering::Acquire), at_stop, "the microphone stopped");
    assert_eq!(memo_len(&service, &id), at_stop, "what was said until it left, no more");
    // Away, Record is refused; shown again, it records.
    let refused = service.record_start(None).unwrap_err();
    assert!(refused.contains("Open Ideas"), "{refused}");
    assert_eq!(phase(&service), "saved", "a refused start changes nothing");
    service.here();
    service.record_start(None).unwrap();
    until(&mut service, "recording again", |s| phase(s) == "recording");
    service.record_cancel();
}

#[test]
fn leaving_while_the_microphone_starts_lets_it_go_and_keeps_nothing() {
    let tmp = tempfile::tempdir().unwrap();
    let heard = Arc::new(AtomicUsize::new(0));
    let (open, gate) = mpsc::channel();
    let (mut p, _fake) = parts(tmp.path(), Ok((Vec::new(), 16_000)), true);
    p.source = streaming(heard.clone(), Some(gate));
    let mut service = Service::new(p);
    service.record_start(None).unwrap();
    service.poll();
    assert_eq!(phase(&service), "starting");
    service.leave();
    assert_eq!(phase(&service), "idle");
    // The microphone would have been ready only now: it doesn't go on.
    open.send(()).unwrap();
    std::thread::sleep(Duration::from_millis(100));
    service.poll();
    assert_eq!(heard.load(Ordering::Acquire), 0, "it never listened");
    assert_eq!(phase(&service), "idle");
    assert_eq!(files(tmp.path()), 0, "nothing kept");
    assert!(service.record_start(None).is_err(), "nor does a start asked after it");
}

/// The page's recording, as the host has it.
fn host_phase(ideas: &Ideas) -> String {
    phase(&ideas.service.borrow())
}

#[test]
fn a_save_that_fails_keeps_the_draft_and_what_was_typed_since() {
    let tmp = tempfile::tempdir().unwrap();
    let (p, _fake) = parts(tmp.path(), Ok((vec![0.2; 16_000], 16_000)), true);
    let (mut app, ideas) = mount(Service::new(p));
    app.click("#sidebar-ideas");
    wait(&mut app, &ideas, "the page", |a| a.find("#ideas-page").is_some());
    let box_ = "#ideas-page >> role:textbox";
    // The folder can't be written: the idea can't be kept.
    let mut ro = std::fs::metadata(tmp.path()).unwrap().permissions();
    ro.set_readonly(true);
    std::fs::set_permissions(tmp.path(), ro.clone()).unwrap();
    app.fill(box_, "call the plumber");
    app.click("#ideas-save");
    wait(&mut app, &ideas, "the failure", |a| a.texts().iter().any(|t| t == "Couldn't do that"));
    assert_eq!(app.text(box_), "call the plumber", "the draft stays");
    app.type_text(box_, " about the sink");
    app.click("#ideas-save");
    app.frames(10);
    assert_eq!(app.text(box_), "call the plumber about the sink", "and what was typed since");
    assert!(app.find("#ideas-empty").is_some(), "nothing was saved");
    // Writable again: saved, and only then is the box cleared.
    ro.set_readonly(false);
    std::fs::set_permissions(tmp.path(), ro).unwrap();
    app.click("#ideas-save");
    wait(&mut app, &ideas, "the idea", |a| a.texts().iter().any(|t| t == "call the plumber about the sink") && a.find(".idea-typed").is_some());
    assert_ne!(app.text(box_), "call the plumber about the sink", "the box is cleared once it's kept");
    assert_eq!(app.error(), None);
}

#[test]
fn going_to_settings_a_chat_or_back_stops_and_saves_the_recording() {
    let tmp = tempfile::tempdir().unwrap();
    let heard = Arc::new(AtomicUsize::new(0));
    let (mut p, _fake) = parts(tmp.path(), Ok((Vec::new(), 16_000)), true);
    p.source = streaming(heard.clone(), None);
    let (mut app, ideas) = mount(Service::new(p));
    let memos = |ideas: &Ideas| ideas.service.borrow().state()["items"].as_array().unwrap().len();
    let record = |app: &mut TestApp, what: &str| {
        app.click("#ideas-record");
        wait(app, &ideas, what, |a| a.find("#ideas-stop").is_some() && a.text("#ideas-recording-status").starts_with("Recording"));
        let before = heard.load(Ordering::Acquire);
        wait(app, &ideas, "some audio", |_| heard.load(Ordering::Acquire) >= before + 1_600);
    };
    let left = |app: &mut TestApp, ideas: &Ideas, n: usize, what: &str| {
        wait(app, ideas, what, |_| host_phase(ideas) == "saved" && memos(ideas) == n);
        let at_stop = heard.load(Ordering::Acquire);
        std::thread::sleep(Duration::from_millis(60));
        ideas.tick();
        assert_eq!(heard.load(Ordering::Acquire), at_stop, "{what}: the microphone is off");
    };

    // Settings, and back from it.
    app.click("#sidebar-ideas");
    wait(&mut app, &ideas, "the page", |a| a.find("#ideas-page").is_some());
    record(&mut app, "recording");
    app.click("role:checkbox \"Settings\"");
    left(&mut app, &ideas, 1, "into Settings");
    app.click("role:checkbox \"Settings\"");
    wait(&mut app, &ideas, "the page again", |a| a.shown("#ideas-page"));

    // Another destination: a chat.
    record(&mut app, "recording again");
    let chat = "\"Write the docs\"";
    assert!(app.find(chat).is_some(), "{:?}", app.texts());
    app.click(chat);
    left(&mut app, &ideas, 2, "into a chat");
    assert!(ideas.service.borrow_mut().record_start(None).is_err(), "no start while it isn't shown");

    // Back to the page (the title bar's Back): it records again.
    app.click("#titlebar >> role:button \"Back\"");
    wait(&mut app, &ideas, "back", |a| a.shown("#ideas-page"));
    record(&mut app, "recording after back");
    app.click("#ideas-stop");
    left(&mut app, &ideas, 3, "stopped by hand");
    assert_eq!(app.error(), None);
}

/// A microphone that hears silence until `loud` is set, then a 440 Hz sine
/// of amplitude `TONE`, 160 samples (10 ms) a beat, and meters each beat
/// as the real capture does (its RMS into `level`).
const TONE: f32 = 0.1;
fn signal(loud: Arc<AtomicBool>) -> MakeSource {
    Arc::new(move |_device| {
        let loud = loud.clone();
        let sample = move |i: usize| {
            if loud.load(Ordering::Acquire) { TONE * (std::f32::consts::TAU * 440.0 * i as f32 / 16_000.0).sin() } else { 0.0 }
        };
        let source = Timed { sample, started: Instant::now(), given: 0, allowed: None, heard: Arc::new(AtomicUsize::new(0)) };
        Ok(Box::new(source) as Box<dyn VoiceSource>)
    })
}

/// Polls for `ms` as the window's loop does, and the bars published last.
fn poll_for(service: &mut Service, ms: u64, bars: &mut Vec<f32>) {
    let start = Instant::now();
    while start.elapsed() < Duration::from_millis(ms) {
        service.poll();
        if let Some(b) = service.take_levels() {
            *bars = b;
        }
        std::thread::sleep(service.poll_wait());
    }
}

#[test]
fn the_waveform_follows_what_the_memo_hears_and_goes_when_it_ends() {
    use crate::dictation::meter::{BARS, normalize};
    let tmp = tempfile::tempdir().unwrap();
    let loud = Arc::new(AtomicBool::new(false));
    let (mut p, _fake) = parts(tmp.path(), Ok((Vec::new(), 16_000)), true);
    p.source = signal(loud.clone());
    let mut service = Service::new(p);
    let tone = normalize(TONE / std::f32::consts::SQRT_2);
    for end in ["stop", "discard", "leave"] {
        service.here();
        service.record_start(None).unwrap();
        let mut bars = vec![1.0];
        until(&mut service, "recording", |s| phase(s) == "recording");
        // Silence: bars at a slot each, every one quiet.
        poll_for(&mut service, 400, &mut bars);
        assert!(bars.len() >= 4 && bars.len() <= BARS, "{end}: {bars:?}");
        assert!(bars.iter().all(|b| *b == 0.0), "{end}: silence is quiet: {bars:?}");
        // The signal: the newest bars are its loudness, the older ones still quiet.
        loud.store(true, Ordering::Release);
        poll_for(&mut service, 300, &mut bars);
        // (A chunk the writer drained a moment after the tone began holds less
        // than a period of it: take the loudest of the newest bars.)
        let loudest = bars.iter().take(8).cloned().fold(0.0, f32::max);
        assert!((loudest - tone).abs() < 0.02, "{end}: {loudest} against {tone}: {bars:?}");
        assert!(bars[0] > 0.0, "{end}: the newest bar hears it: {bars:?}");
        assert_eq!(*bars.last().unwrap(), 0.0, "{end}: the silence scrolled on");
        loud.store(false, Ordering::Release);
        match end {
            "stop" => service.record_stop(),
            "discard" => service.record_cancel(),
            _ => service.leave(),
        }
        assert_eq!(service.take_levels(), Some(vec![]), "{end}: the waveform is gone");
        bars.clear();
        poll_for(&mut service, 100, &mut bars);
        assert!(bars.is_empty(), "{end}: nothing comes back after: {bars:?}");
        until(&mut service, "ended", |s| s.recorder_idle());
        assert!(service.take_levels().unwrap_or_default().is_empty(), "{end}: nothing after the end");
    }
}

/// Bar `i`'s height in the page's waveform (1: the newest), in points.
fn bar_h(app: &mut TestApp, i: usize) -> f32 {
    app.bounds(&format!("#ideas-voice >> #voice-bar-{i}")).height as f32
}

#[test]
fn the_page_shows_dictation_s_waveform_while_it_records_and_not_after() {
    let tmp = tempfile::tempdir().unwrap();
    let loud = Arc::new(AtomicBool::new(false));
    let (mut p, _fake) = parts(tmp.path(), Ok((Vec::new(), 16_000)), true);
    p.source = signal(loud.clone());
    let (mut app, ideas) = mount(Service::new(p));
    app.click("#sidebar-ideas");
    wait(&mut app, &ideas, "the page", |a| a.find("#ideas-page").is_some());
    assert!(app.find("#ideas-voice").is_none(), "no waveform before Record");
    for (end, target) in [("stop", "#ideas-stop"), ("discard", "#ideas-discard"), ("leave", "role:checkbox \"Settings\"")] {
        wait(&mut app, &ideas, "Record again", |a| a.shown("#ideas-record"));
        app.click("#ideas-record");
        wait(&mut app, &ideas, "recording", |a| a.text("#ideas-recording-status").starts_with("Recording") && a.shown("#voice-wave"));
        let start = Instant::now();
        wait(&mut app, &ideas, "silent slots", |_| start.elapsed() > Duration::from_millis(300));
        assert_eq!(bar_h(&mut app, 1), 3.0, "{end}: silence draws the baseline's dot");
        loud.store(true, Ordering::Release);
        let start = Instant::now();
        wait(&mut app, &ideas, "loud slots", |a| start.elapsed() > Duration::from_millis(250) && bar_h(a, 1) > 3.0);
        // 0.08 + 0.92 × the tone's level, of 16 points.
        let expect = (0.08 + 0.92 * crate::dictation::meter::normalize(TONE / std::f32::consts::SQRT_2)) * 16.0;
        let h = bar_h(&mut app, 1);
        assert!((h - expect).abs() < 0.6, "{end}: {h} against {expect}");
        loud.store(false, Ordering::Release);
        app.click(target);
        wait(&mut app, &ideas, "gone", |a| a.find("#ideas-voice").is_none() && ideas.service.borrow().recorder_idle());
        if end == "leave" {
            app.click("role:checkbox \"Settings\"");
            wait(&mut app, &ideas, "the page again", |a| a.shown("#ideas-page"));
        }
        assert!(app.find("#ideas-voice").is_none(), "{end}: no waveform after");
    }
    assert_eq!(app.error(), None);
}

/// Speech-like sound at 16 kHz: noise for ten seconds, then one second of
/// silence, over and over (the segmenter cuts at such a pause).
fn speech(i: usize) -> f32 {
    if (i / 16_000) % 11 == 10 {
        return 0.0;
    }
    let h = (i as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 40;
    (h % 2001) as f32 / 10_000.0 - 0.1
}

#[test]
fn a_memo_killed_mid_recording_is_recovered_with_its_audio_and_transcribed() {
    let tmp = tempfile::tempdir().unwrap();
    let heard = Arc::new(AtomicUsize::new(0));
    let (mut p, fake) = parts(tmp.path(), Ok((Vec::new(), 16_000)), true);
    p.source = {
        let heard = heard.clone();
        Arc::new(move |_device| {
            let source = Timed { sample: speech, started: Instant::now(), given: 0, allowed: Some(Arc::new(AtomicUsize::new(48_000))), heard: heard.clone() };
            Ok(Box::new(source) as Box<dyn VoiceSource>)
        })
    };
    let mut service = Service::new(p);
    service.record_start(None).unwrap();
    until(&mut service, "recording", |s| phase(s) == "recording");
    until(&mut service, "three seconds heard", |s| heard_something(s) && heard.load(Ordering::Acquire) == 48_000);
    // Killed: no Stop, no save. (What the journal holds is all there is.)
    assert_eq!(files(tmp.path()), 0, "no memo yet");
    drop(service);
    // (The fake transcriber is in the middle of the last segment: let it end.)
    drop(fake);
    released(tmp.path());
    assert_eq!(journals(tmp.path()), 1);

    // A fresh start finds it: the memo is there with all its audio, and its
    // transcription goes on.
    let (p, fake) = parts(tmp.path(), Err("no microphone".into()), true);
    let mut again = Service::new(p);
    until(&mut again, "the memo", |s| s.state()["items"].as_array().is_some_and(|i| i.len() == 1));
    let state = again.state();
    let items = state["items"].as_array().unwrap();
    assert_eq!(items[0]["memo"], true);
    assert_eq!(items[0]["seconds"], 3.0, "{state}");
    assert_eq!(items[0]["transcript"], "transcribing", "{state}");
    let id = items[0]["id"].as_str().unwrap().to_owned();
    assert_eq!(memo_len(&again, &id), 48_000);
    fake.answer.send(Ok("what was said before the crash".into())).unwrap();
    until(&mut again, "the transcript", |s| !s.needs_poll());
    let state = again.state();
    assert_eq!(state["items"][0]["transcript"], "done", "{state}");
    assert_eq!(state["items"][0]["text"], "what was said before the crash");
    journals_gone(tmp.path());
    // Starting again finds nothing left to recover: one memo, still.
    drop(again);
    let (p, _fake) = parts(tmp.path(), Err("no microphone".into()), true);
    assert_eq!(Service::new(p).state()["items"].as_array().unwrap().len(), 1);
}

#[test]
fn a_memo_whose_last_words_never_reached_its_record_gets_them_from_its_journal() {
    let tmp = tempfile::tempdir().unwrap();
    let store = Store::open(tmp.path().to_path_buf()).unwrap();
    let (memo, created) = Store::reserve();
    let meta = json!({"memo": memo, "created": created});
    let mut j = Journal::create(&tmp.path().join("recordings"), &journal::new_id(), Kind::Memo, meta).unwrap();
    j.append(&vec![1_000i16; 16_000]).unwrap();
    j.finish().unwrap();
    let shared: recorder::SharedJournal = Arc::new(Mutex::new(j));
    store.add_memo_from(&memo, created, &shared, "").unwrap();
    // Transcribed, then quit before the memo's final record was written.
    lock(&shared)
        .update(0, |s| {
            s.state = zend_voice::journal::State::Done;
            s.text = Some("the last words".into());
        })
        .unwrap();
    drop(shared);
    assert_ne!(store.get(&memo).unwrap().unwrap().transcript, Some(Transcript::Done));

    let (p, _fake) = parts(tmp.path(), Err("no microphone".into()), true);
    let mut service = Service::new(p);
    until(&mut service, "the words", |s| !s.needs_poll() && s.state()["items"][0]["text"] == "the last words");
    assert_eq!(service.state()["items"][0]["transcript"], "done", "{}", service.state());
    journals_gone(tmp.path());
}

#[test]
fn the_transcript_grows_while_the_memo_records() {
    let tmp = tempfile::tempdir().unwrap();
    let allowed = Arc::new(AtomicUsize::new(0));
    let (mut p, _fake) = parts(tmp.path(), Ok((Vec::new(), 16_000)), true);
    p.source = {
        let allowed = allowed.clone();
        Arc::new(move |_device| {
            let source = Timed { sample: speech, started: Instant::now(), given: 0, allowed: Some(allowed.clone()), heard: Arc::new(AtomicUsize::new(0)) };
            Ok(Box::new(source) as Box<dyn VoiceSource>)
        })
    };
    p.engines = Arc::new(|| Engines { codex: Some(Box::new(Auto(0))), local: None });
    p.long.recorder = recorder::Options { drain_every: Duration::from_millis(1), ..recorder::Options::default() };
    let mut service = Service::new(p);
    service.record_start(None).unwrap();
    until(&mut service, "recording", |s| phase(s) == "recording");
    let live = |s: &Service| s.state()["recording"]["text"].as_str().unwrap_or_default().to_owned();
    assert_eq!(live(&service), "");
    // Twenty seconds said: the first segments have closed and were transcribed
    // while the recording goes on.
    allowed.store(16_000 * 20, Ordering::Release);
    until(&mut service, "words while recording", |s| live(s).starts_with("part1"));
    assert_eq!(phase(&service), "recording", "still recording");
    let before = live(&service);
    allowed.store(16_000 * 40, Ordering::Release);
    until(&mut service, "more words while recording", |s| live(s).len() > before.len());
    assert_eq!(phase(&service), "recording");

    // Stop: the memo has the words so far at once, and the rest follow.
    service.record_stop();
    until(&mut service, "saved", |s| phase(s) == "saved");
    let id = service.state()["recording"]["id"].as_str().unwrap().to_owned();
    assert_eq!(memo_len(&service, &id), 16_000 * 40);
    until(&mut service, "the transcript", |s| !s.needs_poll());
    let state = service.state();
    assert_eq!(state["items"][0]["transcript"], "done", "{state}");
    let text = state["items"][0]["text"].as_str().unwrap();
    assert!(text.starts_with(&before), "{text:?} after {before:?}");
    let words: Vec<&str> = text.split(' ').collect();
    assert!(words.len() >= 3, "{text:?}");
    assert!(words.iter().enumerate().all(|(i, w)| *w == format!("part{}", i + 1)), "in order: {text:?}");
    journals_gone(tmp.path());
}

#[test]
fn the_page_shows_the_words_while_recording_and_the_limit_warning() {
    let tmp = tempfile::tempdir().unwrap();
    let allowed = Arc::new(AtomicUsize::new(0));
    let (mut p, _fake) = parts(tmp.path(), Ok((Vec::new(), 16_000)), true);
    p.source = {
        let allowed = allowed.clone();
        Arc::new(move |_device| {
            let source = Timed { sample: speech, started: Instant::now(), given: 0, allowed: Some(allowed.clone()), heard: Arc::new(AtomicUsize::new(0)) };
            Ok(Box::new(source) as Box<dyn VoiceSource>)
        })
    };
    p.engines = Arc::new(|| Engines { codex: Some(Box::new(Auto(0))), local: None });
    p.long.recorder = recorder::Options { drain_every: Duration::from_millis(1), ..recorder::Options::default() };
    p.long.limit = Duration::from_secs(40);
    p.long.warn_at = Duration::from_secs(25);
    let (mut app, ideas) = mount(Service::new(p));
    app.click("#sidebar-ideas");
    wait(&mut app, &ideas, "the page", |a| a.find("#ideas-page").is_some());
    app.click("#ideas-record");
    wait(&mut app, &ideas, "recording", |a| a.text("#ideas-recording-status").starts_with("Recording"));
    assert!(app.find("#ideas-live").is_none(), "nothing said yet");
    assert!(app.text("#ideas-recording-status").ends_with("of 30:00"), "{}", app.text("#ideas-recording-status"));
    allowed.store(16_000 * 30, Ordering::Release);
    wait(&mut app, &ideas, "the words", |a| a.shown("#ideas-live") && a.text("#ideas-live").contains("part1"));
    wait(&mut app, &ideas, "the warning", |a| a.shown("#ideas-limit-warning"));
    assert_eq!(app.error(), None);
}

/// Sound that arrives at once, as [Scripted]; once read, `lost` samples
/// were dropped (the computer fell behind the microphone).
struct Lossy {
    inner: Scripted,
    lost: u64,
}
impl VoiceSource for Lossy {
    fn rate(&self) -> u32 {
        self.inner.rate
    }
    fn read(&mut self, out: &mut Vec<f32>) -> Status {
        self.inner.read(out)
    }
    fn dropped(&self) -> u64 {
        if self.inner.given { self.lost } else { 0 }
    }
}

#[test]
fn ideas_dropped_audio_is_told_on_the_page() {
    let tmp = tempfile::tempdir().unwrap();
    let (mut p, _fake) = parts(tmp.path(), Ok((Vec::new(), 16_000)), true);
    p.source = Arc::new(|_device| {
        let inner = Scripted { samples: vec![0.2; 16_000], rate: 16_000, given: false };
        Ok(Box::new(Lossy { inner, lost: 4_800 }) as Box<dyn VoiceSource>)
    });
    let mut service = Service::new(p);
    record(&mut service);
    let state = service.state();
    assert_eq!(state["recording"]["dropped"], 4_800, "{state}");
    let (mut app, ideas) = mount(service);
    app.click("#sidebar-ideas");
    wait(&mut app, &ideas, "the page", |a| a.find("#ideas-page").is_some());
    wait(&mut app, &ideas, "the notice", |a| a.texts().iter().any(|t| t.contains("Part of the recording was lost")));
    assert_eq!(app.error(), None);
}

#[test]
fn ideas_an_unreadable_memo_record_keeps_its_journal() {
    let tmp = tempfile::tempdir().unwrap();
    let (p, fake) = parts(tmp.path(), Ok((vec![0.3; 24_000], 16_000)), true);
    let mut service = Service::new(p);
    let id = record(&mut service);
    assert_eq!(service.state()["items"][0]["transcript"], "transcribing");
    // The memo's record can't be read any more (a damaged file).
    std::fs::write(tmp.path().join(format!("{id}.json")), b"{ not json").unwrap();
    fake.answer.send(Ok("call the plumber".into())).unwrap();
    until(&mut service, "the take settles", |s| !s.needs_poll());
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(journals(tmp.path()), 1, "the journal keeps the words the memo couldn't take");

    // Started again: the memo is made again from its journal, words and all.
    drop(service);
    drop(fake);
    released(tmp.path());
    let (p, _fake) = parts(tmp.path(), Ok((Vec::new(), 16_000)), true);
    let mut again = Service::new(p);
    until(&mut again, "the memo again", |s| !s.needs_poll());
    let state = again.state();
    assert_eq!(state["items"][0]["id"], id.as_str(), "{state}");
    assert_eq!(state["items"][0]["text"], "call the plumber", "{state}");
    assert_eq!(state["items"][0]["transcript"], "done", "{state}");
    assert_eq!(again.store().unwrap().audio(&id).unwrap().0.len(), 24_000);
    journals_gone(tmp.path());
}

#[test]
fn ideas_a_leftover_journal_whose_wav_is_unreadable_is_kept_and_saved_again() {
    let tmp = tempfile::tempdir().unwrap();
    let (p, fake) = parts(tmp.path(), Ok((vec![0.3; 24_000], 16_000)), true);
    let mut service = Service::new(p);
    let id = record(&mut service);
    // The app quits while it transcribes: its journal is left, finished.
    drop(service);
    drop(fake);
    released(tmp.path());
    let dir = std::fs::read_dir(tmp.path().join("recordings")).unwrap().flatten().map(|e| e.path()).find(|p| p.is_dir()).unwrap();
    {
        // Its words got into the journal and the memo's record says done,
        // but the WAV's rename never reached the disk.
        let mut j = Journal::open(&dir).unwrap();
        let indices: Vec<u32> = j.segments().iter().map(|s| s.index).collect();
        for index in indices {
            j.update(index, |s| {
                s.state = journal::State::Done;
                s.text = Some("hello there".into());
                s.source = Some("codex".into());
            })
            .unwrap();
        }
    }
    let record = tmp.path().join(format!("{id}.json"));
    let mut idea: Idea = serde_json::from_slice(&std::fs::read(&record).unwrap()).unwrap();
    idea.text = "hello there".into();
    idea.transcript = Some(Transcript::Done);
    std::fs::write(&record, serde_json::to_vec(&idea).unwrap()).unwrap();
    let wav = tmp.path().join(format!("{id}.wav"));
    std::fs::remove_file(&wav).unwrap();

    let (p, _fake) = parts(tmp.path(), Ok((Vec::new(), 16_000)), true);
    let mut again = Service::new(p);
    until(&mut again, "the start", |s| !s.needs_poll());
    std::thread::sleep(Duration::from_millis(100));
    assert!(wav.is_file() || journals(tmp.path()) == 1, "the audio is neither in the memo nor in a journal");
    assert!(wav.is_file(), "the memo's WAV is written again from the journal");
    assert_eq!(again.store().unwrap().audio(&id).unwrap().0.len(), 24_000);
    assert_eq!(again.state()["items"][0]["text"], "hello there");
    journals_gone(tmp.path());
}
