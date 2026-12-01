//! Dictation into the composer (ui/screens/chat/dictation.luau, Settings →
//! Voice): hold to talk and let go, or tap to lock a recording of up to 30
//! minutes whose words land at the dictation point as each pause is reached.
//! Both record through `zend_voice::long`: every segment is on disk before
//! it is transcribed (Codex with the ChatGPT login, else Parakeet on this
//! device, else the audio is kept for Retry), in journals under
//! `<data>/voice/dictation/`. One left unfinished (a crash, a closed window)
//! is offered at the next start.
//! The weights stay in `<data>/models`, where the shipping app keeps them too.
use serde_json::{Value as Json, json};
use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::{Duration, Instant, UNIX_EPOCH},
};
use zend_voice::{
    journal::Kind,
    long,
    queue::{Engines, Via},
    recorder::{EndReason, Source, Status},
};
use zgx_desktop::WindowContext;
use zgx_script::{ScriptHost, Value};

use crate::plugins::{json_value, off_thread, value_json};

pub(crate) mod meter;
pub mod test_mic;
use meter::Meter;

/// The model's folder under `<data>/models` (Ideas & Intents' memos use it too).
pub(crate) const MODEL: &str = "parakeet-tdt-0.6b-v3-int8";
/// Dictation's journals, under Zend's data folder.
pub const ROOT: &str = "voice/dictation";
/// A WAV file to record from instead of the microphone (an offscreen test
/// instance has none), played in real time, over and over.
pub const TEST_MIC: &str = "ZEND_DICTATION_TEST_MIC";

#[cfg(target_os = "macos")]
unsafe extern "C" {
    fn zend_microphone_permission() -> i32;
    fn zend_request_microphone();
}
pub(crate) fn authorize() -> Result<(), String> {
    #[cfg(target_os = "macos")]
    match unsafe { zend_microphone_permission() } {
        1 => (),
        0 => {
            unsafe { zend_request_microphone() };
            return Err("Allow microphone access, then hold to dictate again.".into());
        }
        -2 => return Err("Microphone access requires a packaged Zend app.".into()),
        _ => return Err(
            "Allow Zend microphone access in System Settings → Privacy & Security → Microphone."
                .into(),
        ),
    }
    Ok(())
}

/// What dictation records with and where: the real ones ([`Parts::real`]),
/// or a test's.
pub struct Parts {
    /// The Parakeet model's folder (none: the data folder isn't known).
    pub model: Option<PathBuf>,
    /// Where its journals go (none: the data folder isn't known).
    pub root: Option<PathBuf>,
    /// Whether the model is in its folder.
    pub installed: fn(&Path) -> bool,
    /// The microphone (an [`zend_voice::InputDevice::id`], none: the default),
    /// opened off the window's thread.
    pub microphone: Box<dyn Fn(Option<&str>) -> Result<Box<dyn Source>, String> + Send + Sync>,
    /// What transcribes, for each recording.
    pub engines: Box<dyn Fn(&Path) -> Engines>,
    pub options: long::Options,
    pub authorize: fn() -> Result<(), String>,
    /// The Codex login as Settings → Voice shows it (read off the window's thread).
    pub login: Arc<dyn Fn() -> Json + Send + Sync>,
}

impl Parts {
    pub fn real() -> Self {
        let data = crate::engine::data_dir();
        let microphone: Box<dyn Fn(Option<&str>) -> Result<Box<dyn Source>, String> + Send + Sync> =
            match std::env::var_os(TEST_MIC) {
                Some(path) if !path.is_empty() => {
                    let path = PathBuf::from(path);
                    Box::new(move |_| Ok(Box::new(test_mic::WavMic::open(&path)?) as Box<dyn Source>))
                }
                _ => Box::new(|device| {
                    zend_voice::Microphone::start(device)
                        .map(|m| Box::new(m) as Box<dyn Source>)
                        .map_err(|e| e.to_string())
                }),
            };
        Self {
            model: data.as_ref().map(|d| d.join("models").join(MODEL)),
            root: data.map(|d| d.join(ROOT)),
            installed: zend_voice::installed,
            microphone,
            engines: Box::new(|model| Engines::real(model.to_owned())),
            options: long::Options::default(),
            authorize,
            login: Arc::new(|| login(zend_voice::codex::load_auth())),
        }
    }
}

/// The login as Settings shows it: `{state = "in", source, expires}` (Unix
/// seconds, none when the token doesn't say) or `{state = "out", hint}`.
/// Never the token.
pub fn login(auth: Result<zend_voice::codex::CodexAuth, zend_voice::codex::CodexError>) -> Json {
    match auth {
        Ok(auth) => json!({
            "state": "in",
            "source": match auth.source {
                zend_voice::codex::AuthSource::Codex => "codex",
                zend_voice::codex::AuthSource::Pi => "pi",
            },
            "expires": auth.expires_at.and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map(|d| d.as_secs()),
        }),
        Err(e) => json!({"state": "out", "hint": e.to_string()}),
    }
}

/// A boxed source as the recorder takes one.
struct Boxed(Box<dyn Source>);
impl Source for Boxed {
    fn rate(&self) -> u32 {
        self.0.rate()
    }
    fn read(&mut self, out: &mut Vec<f32>) -> Status {
        self.0.read(out)
    }
    fn dropped(&self) -> u64 {
        self.0.dropped()
    }
}

/// One recording (or a recovered one, transcribing). Dropping it stops
/// capture; what it recorded stays in its journal.
trait Recording {
    fn poll(&mut self) -> Option<long::Event>;
    /// Returns once its audio is on disk; transcription goes on.
    fn stop(&mut self) -> Result<(), String>;
    /// Peak microphone RMS since the previous take.
    fn take_level(&self) -> f32;
    fn seconds(&self) -> f64;
    fn retry(&self);
    fn dir(&self) -> PathBuf;
    /// What marks its segments as in a draft ([`Journal::deliver`]), kept
    /// once the session has gone.
    ///
    /// [`Journal::deliver`]: zend_voice::journal::Journal::deliver
    fn deliverer(&self) -> Deliver;
}
/// Marks segments as delivered (`None`: every transcribed one).
type Deliver = Rc<dyn Fn(Option<&[u32]>) -> Result<(), String>>;
impl Recording for long::Session {
    fn poll(&mut self) -> Option<long::Event> {
        self.poll()
    }
    fn stop(&mut self) -> Result<(), String> {
        match long::Session::stop(self) {
            Ok(_) => Ok(()),
            // (A recovered one records nothing: no recorder to stop.)
            Err(e) if e.to_string().contains("does not record") => Ok(()),
            Err(e) => Err(e.to_string()),
        }
    }
    fn take_level(&self) -> f32 {
        self.take_level()
    }
    fn seconds(&self) -> f64 {
        self.seconds()
    }
    fn retry(&self) {
        self.retry()
    }
    fn dir(&self) -> PathBuf {
        long::Session::dir(self).to_owned()
    }
    fn deliverer(&self) -> Deliver {
        let journal = self.journal();
        let dir = long::Session::dir(self).to_owned();
        Rc::new(move |indices| {
            let mut journal = zend_voice::recorder::lock(&journal);
            // Once no session holds it, what's on disk is newer than what
            // this handle kept (a window may have recovered it since).
            if !long::is_active(&dir) {
                *journal = zend_voice::journal::Journal::open(&dir).map_err(|e| e.to_string())?;
            }
            journal.deliver(indices).map_err(|e| e.to_string())
        })
    }
}

/// One download at a time, across windows.
static DOWNLOADING: AtomicBool = AtomicBool::new(false);
enum Download {
    Progress(u64),
    Done(Result<(), String>),
}
struct DownloadJob {
    cancel: Arc<AtomicBool>,
    events: mpsc::Receiver<Download>,
}
impl Drop for DownloadJob {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Release);
    }
}


/// What became of each segment of the recording at hand.
#[derive(Default)]
struct Seen {
    cut: BTreeSet<u32>,
    text: BTreeMap<u32, (String, Via)>,
    kept: BTreeSet<u32>,
}
impl Seen {
    fn counts(&self) -> Json {
        let done = self.text.len();
        let local = self.text.values().filter(|(_, via)| *via == Via::Local).count();
        let kept = self.kept.len();
        json!({"done": done, "local": local, "kept": kept, "waiting": self.cut.len().saturating_sub(done + kept)})
    }
    /// The words of a held recording, in order.
    fn joined(&self) -> String {
        let parts: Vec<&str> = self.text.values().map(|(t, _)| t.trim()).filter(|t| !t.is_empty()).collect();
        parts.join(" ")
    }
}

fn ended(reason: EndReason) -> &'static str {
    match reason {
        EndReason::Stopped => "stopped",
        EndReason::SourceEnded => "source",
        EndReason::DeviceLost => "device",
        EndReason::Limit => "limit",
        EndReason::Failed => "failed",
    }
}

/// Opens a microphone, on a thread of its own.
type Mic = Arc<dyn Fn(Option<&str>) -> Result<Box<dyn Source>, String> + Send + Sync>;
/// What a start that was cancelled while its microphone opened answers
/// (the composer says nothing about it).
const CANCELLED: &str = "cancelled";
/// What a start does: answer at once (an unfinished recording to offer), or
/// open the microphone off the window's thread and then [`Service::opened`].
enum Start {
    Answer(Json),
    Open { ticket: u64, device: Option<String>, microphone: Mic },
}
impl std::fmt::Debug for Start {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Answer(answer) => write!(f, "Answer({answer})"),
            Self::Open { ticket, device, .. } => write!(f, "Open({ticket}, {device:?})"),
        }
    }
}

/// How long a held recording may take to transcribe after it ends.
const HOLD_DEADLINE: Duration = Duration::from_secs(90);

struct Service {
    parts: Parts,
    microphone: Mic,
    /// The start whose microphone is opening (a cancel meanwhile clears it),
    /// and the last one's number.
    opening: Option<u64>,
    tickets: u64,
    session: Option<Box<dyn Recording>>,
    download: Option<DownloadJob>,
    deadline: Option<Instant>,
    state: Json,
    serial: u64,
    /// The voice bar's waveform while listening, and whether its bars
    /// changed since they were last published (`dictation_levels`).
    meter: Meter,
    levels_changed: bool,
    seen: Seen,
    /// A locked (or recovered) recording's texts as they came, each
    /// `{index, text}`, for the composer to insert (`dictation_texts`).
    texts: Vec<Json>,
    texts_changed: bool,
    /// In a draft before (a recovered recording's meta): not offered again.
    skip: BTreeSet<u32>,
    /// The journal of the recording at hand, for what the composer says it
    /// inserted after the session went.
    dir: Option<PathBuf>,
    deliver: Option<Deliver>,
}
impl Service {
    fn new(mut parts: Parts) -> Self {
        let microphone: Mic = Arc::from(std::mem::replace(
            &mut parts.microphone,
            Box::new(|_| Err("No microphone available".to_string())),
        ));
        Self {
            parts,
            microphone,
            opening: None,
            tickets: 0,
            session: None,
            download: None,
            deadline: None,
            state: json!({"phase":"idle"}),
            serial: 0,
            meter: Meter::default(),
            levels_changed: false,
            seen: Seen::default(),
            texts: Vec::new(),
            texts_changed: false,
            skip: BTreeSet::new(),
            dir: None,
            deliver: None,
        }
    }
    fn phase(&self) -> &str {
        self.state["phase"].as_str().unwrap_or("idle")
    }
    fn locked(&self) -> bool {
        self.state["locked"] == true
    }
    fn needs_poll(&self) -> bool {
        // (A recording with kept segments waits for Retry: nothing to poll.)
        (self.session.is_some() && self.phase() != "kept") || self.download.is_some()
    }
    fn clear_levels(&mut self) {
        self.meter.reset();
        self.levels_changed = true;
    }
    /// The waveform's bars, newest first, once each time they change.
    fn take_levels(&mut self) -> Option<Vec<f32>> {
        std::mem::take(&mut self.levels_changed).then(|| self.meter.newest())
    }
    /// The texts so far, once each time they change.
    fn take_texts(&mut self) -> Option<Json> {
        std::mem::take(&mut self.texts_changed).then(|| json!({"serial": self.serial, "items": self.texts}))
    }
    /// How long the poll loop waits: to the next slot while listening (the
    /// bars move once a slot), else its usual beat.
    fn poll_wait(&self) -> Duration {
        const BEAT: Duration = Duration::from_millis(40);
        self.meter
            .until_next(Instant::now())
            .map_or(BEAT, |d| (d + Duration::from_millis(1)).min(BEAT))
    }
    /// Drop the recording at hand: its journal stays, offered at the next
    /// start until its words are all in a draft, then kept for retention to
    /// sweep. With `discard` (the person's × on a held one) its journal goes.
    fn cancel(&mut self, discard: bool) {
        // (Under a second held: a slip, nothing worth offering again.)
        let slip = !self.locked() && self.session.as_ref().is_some_and(|s| s.seconds() < 1.0);
        let discard = discard || slip;
        let dir = self.session.as_ref().map(|s| s.dir()).or_else(|| self.dir.clone());
        self.session = None;
        // (A microphone still opening is closed as it comes.)
        self.opening = None;
        // (What was drawn stays until the next recording: the bar is on
        // its way out.)
        self.meter.reset();
        if let Some(job) = &self.download {
            job.cancel.store(true, Ordering::Release);
        }
        self.deadline = None;
        if discard && let Some(dir) = dir {
            forget(dir);
            self.dir = None;
        }
        self.deliver = None;
        self.state = json!({"phase":"cancelled", "serial":self.serial});
    }
    fn stop(&mut self) {
        let Some(session) = &mut self.session else { return };
        if let Err(e) = session.stop() {
            self.state["error"] = json!(e);
        }
        self.meter.freeze(Instant::now());
        if !self.locked() {
            self.deadline.get_or_insert_with(|| Instant::now() + HOLD_DEADLINE);
        }
        if self.phase() == "listening" || self.phase() == "starting" {
            self.state["phase"] = json!("finalizing");
        }
    }
    /// A held recording goes on as a locked one: the composer inserts its
    /// words as they come, and leaving the draft no longer ends it.
    fn lock(&mut self) -> Result<(), String> {
        if self.session.is_none() || !matches!(self.phase(), "starting" | "listening") {
            return Err("Nothing is being dictated".into());
        }
        self.state["locked"] = json!(true);
        self.state["hold"] = Json::Null;
        // What came before (a word or two) goes in now.
        self.texts = self.seen.text.iter().map(|(i, (t, _))| json!({"index": i, "text": t})).collect();
        self.texts_changed = true;
        Ok(())
    }
    fn retry(&mut self) {
        if let Some(session) = &self.session {
            session.retry();
            self.state["phase"] = json!("finalizing");
            self.state["kept_retry"] = json!(true);
        }
    }
    fn model(&self) -> Result<PathBuf, String> {
        self.parts.model.clone().ok_or_else(|| "Zend's data folder isn't known".to_string())
    }
    fn root(&self) -> Result<PathBuf, String> {
        self.parts.root.clone().ok_or_else(|| "Zend's data folder isn't known".to_string())
    }
    fn idle(&mut self) -> Result<(), String> {
        if self.session.is_some() && self.phase() == "kept" {
            // Its kept segments stay in its journal: the next start offers it.
            self.session = None;
        }
        if self.needs_poll() || self.opening.is_some() || DOWNLOADING.load(Ordering::Acquire) {
            return Err("Dictation is busy; try again when it finishes".into());
        }
        Ok(())
    }
    fn status(&self) -> Result<Json, String> {
        Ok(json!({
            "installed": (self.parts.installed)(&self.model()?),
            "size": zend_voice::download_size(),
            "service": "codex",
        }))
    }
    /// The oldest unfinished recording, if one has anything not yet in a draft.
    fn offer(&self, root: &Path) -> Option<Json> {
        for summary in long::recoverable(root) {
            let inserted = inserted(&summary.record);
            let left: Vec<_> = summary.record.segments.iter().filter(|s| !inserted.contains(&s.index)).collect();
            if left.is_empty() {
                // Everything is in a draft already: nothing to offer, ever
                // (retention sweeps it).
                if let Ok(mut journal) = zend_voice::journal::Journal::open(&summary.dir) {
                    if !journal.record().finished {
                        let _ = journal.finish();
                    }
                    let _ = journal.deliver(Some(&inserted.iter().copied().collect::<Vec<_>>()));
                }
                continue;
            }
            let frames: u64 = left.iter().map(|s| s.frames).sum();
            return Some(json!({
                "id": summary.record.id,
                "created_at": summary.record.created_at,
                "seconds": (summary.frames() as f64 / f64::from(zend_voice::journal::RATE)).round(),
                "left_seconds": (frames as f64 / f64::from(zend_voice::journal::RATE)).round(),
                "segments": left.len(),
                "target": summary.record.meta["target"],
                "key": summary.record.meta["key"],
            }));
        }
        None
    }
    fn begin(&mut self, session: Box<dyn Recording>, skip: BTreeSet<u32>) {
        self.dir = Some(session.dir());
        self.deliver = Some(session.deliverer());
        self.session = Some(session);
        self.serial += 1;
        self.seen = Seen::default();
        self.texts.clear();
        self.texts_changed = true;
        self.skip = skip;
        self.deadline = None;
        self.clear_levels();
    }
    /// A start, up to opening the microphone: that can take hundreds of
    /// milliseconds (cpal on PipeWire), and the window goes on meanwhile, so
    /// a press let go then is timed when it's let go (a tap locks).
    fn start(&mut self, args: &Json) -> Result<Start, String> {
        let model = self.model()?;
        let root = self.root()?;
        self.idle()?;
        // (The page says what to do about it: no words for the composer.)
        if !(self.parts.installed)(&model) {
            return Err("no_model".into());
        }
        if args["fresh"] != true
            && let Some(recording) = self.offer(&root)
        {
            return Ok(Start::Answer(json!({"phase":"recover", "recording": recording})));
        }
        (self.parts.authorize)()?;
        let device = args["device"].as_str().filter(|s| !s.is_empty()).map(str::to_owned);
        self.tickets += 1;
        self.opening = Some(self.tickets);
        // (The bar says it's starting meanwhile; × cancels it.)
        self.state = json!({"phase":"starting", "serial": self.serial + 1, "target": args["target"], "locked": false});
        Ok(Start::Open { ticket: self.tickets, device, microphone: self.microphone.clone() })
    }
    /// The microphone of start `ticket` opened (or didn't): the recording
    /// begins, unless it was cancelled meanwhile.
    fn opened(&mut self, args: &Json, ticket: u64, source: Result<Box<dyn Source>, String>) -> Result<Json, String> {
        if self.opening != Some(ticket) {
            // (Dropped: closed.)
            return Err(CANCELLED.into());
        }
        self.opening = None;
        let began = self.begin_recording(args, source);
        if began.is_err() {
            self.state = json!({"phase":"idle"});
        }
        began
    }
    fn begin_recording(&mut self, args: &Json, source: Result<Box<dyn Source>, String>) -> Result<Json, String> {
        let model = self.model()?;
        let root = self.root()?;
        let source = source?;
        let locked = args["locked"] == true;
        let meta = json!({"target": args["target"], "key": args["key"]});
        let session = long::Session::start_with(
            &root,
            Kind::Dictation,
            meta,
            Boxed(source),
            (self.parts.engines)(&model),
            self.parts.options.clone(),
        )
        .map_err(|e| e.to_string())?;
        self.begin(Box::new(session), BTreeSet::new());
        self.meter.start(Instant::now());
        self.state = json!({
            "phase": "listening", "serial": self.serial, "hold": if locked { Json::Null } else { args["hold"].clone() },
            "target": args["target"], "locked": locked, "seconds": 0, "segments": self.seen.counts(),
            "limit": self.parts.options.limit.as_secs(), "warn_at": self.parts.options.warn_at.as_secs(),
        });
        Ok(self.state.clone())
    }
    /// Transcribe an unfinished recording again; the composer inserts what
    /// wasn't in a draft yet.
    fn recover(&mut self, id: &str) -> Result<Json, String> {
        let model = self.model()?;
        let root = self.root()?;
        self.idle()?;
        let dir = journal_dir(&root, id)?;
        let record = zend_voice::journal::Journal::open(&dir).map_err(|e| e.to_string())?.record().clone();
        let meta = record.meta.clone();
        let session = long::Session::resume(&dir, (self.parts.engines)(&model), self.parts.options.queue.clone())
            .map_err(|e| e.to_string())?;
        let seconds = session.seconds().round();
        let indices: Vec<u32> = zend_voice::recorder::lock(&session.journal()).segments().iter().map(|s| s.index).collect();
        self.begin(Box::new(session), inserted(&record));
        self.seen.cut.extend(indices);
        self.state = json!({
            "phase": "finalizing", "serial": self.serial, "locked": true, "recovering": true,
            "seconds": seconds, "segments": self.seen.counts(), "target": meta["target"],
        });
        Ok(self.state.clone())
    }
    fn discard(&mut self, id: &str) -> Result<(), String> {
        let dir = journal_dir(&self.root()?, id)?;
        if long::is_active(&dir) {
            return Err("This recording is open".into());
        }
        std::fs::remove_dir_all(&dir).map_err(|e| e.to_string())
    }
    /// The draft of recording `serial` has words: segment `index`'s
    /// (`inserted`), or, as it ends (`cancel` delivered), a held one's
    /// (every segment it transcribed: its `final` text) or a locked one's
    /// first `used` texts as handed over (`dictation_texts`), never more.
    /// Never one whose text didn't come here (a segment whose journal write
    /// failed after it was transcribed is `Kept` to us, though its journal
    /// may say Done): it stays offered.
    fn inserted(&mut self, serial: u64, index: Option<u32>, used: Option<usize>) {
        if serial != self.serial {
            return;
        }
        let Some(deliver) = &self.deliver else { return };
        let got: Vec<u32> = match index {
            Some(index) => vec![index],
            // (A locked recording's texts may come after its last insert:
            // only what the composer says it used.)
            None if self.locked() => self.texts[..used.unwrap_or(0).min(self.texts.len())]
                .iter()
                .filter_map(|t| t["index"].as_u64().and_then(|i| u32::try_from(i).ok()))
                .collect(),
            None => self.seen.text.keys().copied().collect(),
        };
        if got.is_empty() {
            return;
        }
        if let Err(e) = deliver(Some(got.as_slice())) {
            // (Not delivered: offered again at the next start, never lost.)
            eprintln!("zend-zgx: dictation couldn't note an inserted segment: {e}");
        }
    }
    fn download(&mut self) -> Result<Json, String> {
        let dir = self.model()?;
        self.idle()?;
        if zend_voice::busy() {
            return Err("Dictation is busy; try again when it finishes".into());
        }
        if DOWNLOADING.swap(true, Ordering::AcqRel) {
            return Err("Another window is downloading the model".into());
        }
        let cancel = Arc::new(AtomicBool::new(false));
        let worker_cancel = cancel.clone();
        let (tell, events) = mpsc::channel();
        std::thread::spawn(move || {
            let result = zend_voice::download(&dir, &worker_cancel, |n| {
                let _ = tell.send(Download::Progress(n));
            })
            .map_err(|e| e.to_string());
            DOWNLOADING.store(false, Ordering::Release);
            let _ = tell.send(Download::Done(result));
        });
        self.download = Some(DownloadJob { cancel, events });
        self.state =
            json!({"phase":"downloading", "bytes":0, "total":zend_voice::download_size()});
        Ok(self.state.clone())
    }
    fn remove(&mut self) -> Result<(), String> {
        let dir = self.model()?;
        self.idle()?;
        if zend_voice::busy() {
            return Err("Dictation is busy; try again when it finishes".into());
        }
        zend_voice::unload();
        if dir.exists() {
            std::fs::remove_dir_all(dir).map_err(|e| e.to_string())?;
        }
        self.state = json!({"phase":"idle"});
        Ok(())
    }
    fn poll(&mut self) {
        let mut done = None;
        if let Some(job) = &self.download {
            while let Ok(event) = job.events.try_recv() {
                match event {
                    Download::Progress(n) => self.state["bytes"] = json!(n),
                    Download::Done(result) => done = Some(result),
                }
            }
        }
        if let Some(result) = done {
            let cancelled = self
                .download
                .take()
                .is_some_and(|job| job.cancel.load(Ordering::Acquire));
            match result {
                _ if cancelled => self.state["phase"] = json!("cancelled"),
                Ok(()) => self.state["phase"] = json!("ready"),
                Err(e) => {
                    self.state["phase"] = json!("download_failed");
                    self.state["error"] = json!(e);
                }
            }
        }
        if self.deadline.is_some_and(|end| Instant::now() >= end) {
            // (Its journal stays: the next start offers it.)
            self.cancel(false);
            self.state["phase"] = json!("failed");
            self.state["error"] = json!("Transcription is taking long. The recording is kept; Zend offers it at the next dictation.");
        }
        let locked = self.locked();
        let Some(session) = &mut self.session else { return };
        let mut settled = None;
        while let Some(event) = session.poll() {
            match event {
                long::Event::Cut { index, .. } => {
                    self.seen.cut.insert(index);
                }
                long::Event::Text { index, text, via } => {
                    self.seen.cut.insert(index);
                    self.seen.kept.remove(&index);
                    if locked && !self.skip.contains(&index) {
                        self.texts.push(json!({"index": index, "text": text}));
                        self.texts_changed = true;
                    }
                    self.seen.text.insert(index, (text, via));
                }
                long::Event::Kept { index, error } => {
                    self.seen.cut.insert(index);
                    self.seen.kept.insert(index);
                    self.state["kept_error"] = json!(error);
                }
                long::Event::Login(hint) => self.state["login"] = json!(hint),
                long::Event::Dropped(n) => self.state["dropped"] = json!(n),
                long::Event::Warning { remaining } => self.state["warning"] = json!(remaining.as_secs()),
                long::Event::Ended { reason, .. } => {
                    self.state["ended"] = json!(ended(reason));
                    self.meter.freeze(Instant::now());
                    if matches!(self.state["phase"].as_str(), Some("starting" | "listening")) {
                        self.state["phase"] = json!("finalizing");
                    }
                    if !locked {
                        self.deadline.get_or_insert_with(|| Instant::now() + HOLD_DEADLINE);
                    }
                }
                long::Event::Settled { kept } => settled = Some(kept),
                long::Event::Error(e) => self.state["error"] = json!(e),
            }
        }
        self.state["seconds"] = json!(session.seconds().floor());
        self.state["segments"] = self.seen.counts();
        if locked {
            // How many texts it handed over: "done" settles once that many
            // are in the draft, whichever signal the composer hears first.
            self.state["texts"] = json!(self.texts.len());
        }
        if self.state["phase"] == "listening" && self.meter.record(Instant::now(), session.take_level()) {
            self.levels_changed = true;
        }
        let Some(kept) = settled else { return };
        self.deadline = None;
        self.state["kept"] = json!(kept);
        if !self.locked() {
            self.state["phase"] = json!("final");
            self.state["text"] = json!(self.seen.joined());
            self.session = None;
            self.meter.reset();
        } else if kept > 0 {
            // Kept for Retry; a new recording lets it go (offered then).
            self.state["phase"] = json!("kept");
        } else {
            self.state["phase"] = json!("done");
            self.session = None;
            self.meter.reset();
        }
    }
}

/// A journal's folder under `root`, by its id (nothing that leaves it).
fn journal_dir(root: &Path, id: &str) -> Result<PathBuf, String> {
    if id.is_empty() || id.contains(['/', '\\']) || id.starts_with('.') {
        return Err("No such recording".into());
    }
    let dir = root.join(id);
    if !dir.join("journal.json").exists() {
        return Err("No such recording".into());
    }
    Ok(dir)
}

/// The segments of a recording in a draft already: delivered, or named in
/// its meta's `inserted` (how journals before `delivered` said it).
fn inserted(record: &zend_voice::journal::Record) -> BTreeSet<u32> {
    let mut inserted: BTreeSet<u32> = record.segments.iter().filter(|s| s.delivered).map(|s| s.index).collect();
    if let Some(legacy) = record.meta["inserted"].as_array() {
        inserted.extend(legacy.iter().filter_map(|i| i.as_u64()).filter_map(|i| u32::try_from(i).ok()));
    }
    inserted
}

/// Delete a journal once no session of this process holds it (its queue
/// may still write for a moment).
fn forget(dir: PathBuf) {
    std::thread::spawn(move || {
        let until = Instant::now() + Duration::from_secs(60);
        while long::is_active(&dir) && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(50));
        }
        let _ = std::fs::remove_dir_all(&dir);
    });
}

/// The draft a recording belongs to, as it was when it began. Catches an edit
/// changed back before a script's effect runs, and IME composition.
struct EditorLease {
    editor: zgx::widgets::EditorHandle,
    revision: u64,
    selection: (usize, usize),
}
impl EditorLease {
    fn new(editor: zgx::widgets::EditorHandle) -> Option<Self> {
        if editor.is_read_only() {
            return None;
        }
        let revision = {
            let model = editor.editor.borrow();
            if model.preedit().is_some() {
                return None;
            }
            model.revision()
        };
        let selection = editor.selection();
        Some(Self {
            editor,
            revision,
            selection,
        })
    }
    fn valid(&self) -> bool {
        let model = self.editor.editor.borrow();
        !self.editor.is_read_only()
            && model.revision() == self.revision
            && model.preedit().is_none()
            && self.editor.selection() == self.selection
    }
}

pub struct Dictation {
    service: RefCell<Service>,
    lease: RefCell<Option<EditorLease>>,
    shared: zgx_script::Shared,
    /// The voice bar's bars, newest first (0–1), on their own so readers of
    /// `dictation` don't run again at each slot.
    levels: zgx_script::Shared,
    /// A locked recording's texts, `{serial, items = {{index, text}}}`.
    texts: zgx_script::Shared,
    ui: zgx::widgets::WeakUi,
    wake: Box<dyn Fn()>,
    /// The window's host, to save its drafts (`ui.persist`) before words
    /// count as in one. (Its action holds this weakly, and the window's
    /// tasks that keep this are cancelled as it closes: no cycle.)
    host: ScriptHost,
}
impl Dictation {
    /// Every draft on disk now: words a recording marked delivered is no
    /// longer offered for are in a draft a crash keeps (the composer sends
    /// `inserted` and `cancel` delivered once its draft holds them).
    fn save_drafts(&self) {
        self.host.save();
    }
    fn publish(&self) {
        // The texts before the state: a locked recording's last words come
        // in the poll that makes it "done" (its state counts them too).
        let texts = self.service.borrow_mut().take_texts();
        if let Some(texts) = texts {
            self.texts.set(json_value(&texts));
        }
        let now = json_value(&self.service.borrow().state);
        if self.shared.signal().with_untracked(Value::clone) != now {
            self.shared.set(now);
        }
        let levels = self.service.borrow_mut().take_levels();
        if let Some(levels) = levels {
            self.levels.set(levels_value(&levels));
        }
    }
    /// Whether it has something to poll for.
    pub fn busy(&self) -> bool {
        self.service.borrow().needs_poll()
    }
    /// One beat of the poll loop; how long until the next.
    pub fn tick(&self) -> Duration {
        let locked = self.service.borrow().locked();
        if !locked && self.lease.borrow().as_ref().is_some_and(|l| !l.valid()) {
            self.lease.borrow_mut().take();
            self.service.borrow_mut().cancel(false);
        }
        self.service.borrow_mut().poll();
        self.publish();
        self.service.borrow().poll_wait()
    }
}

/// The bars as Luau reads them, to the thousandth (finer is never drawn).
pub(crate) fn levels_value(levels: &[f32]) -> Value {
    let rounded: Vec<f64> = levels
        .iter()
        .map(|a| (f64::from(*a) * 1000.0).round() / 1000.0)
        .collect();
    json_value(&json!(rounded))
}

/// `dictation.call { op, … }` and `dictation.guard`, for the window's scripts;
/// what's happening in the shared `dictation`.
pub fn install(cx: &mut WindowContext, host: &ScriptHost) {
    // Complete dictation audio older than 7 days goes (zend_voice::retention:
    // never a kept segment, an unfinished recording or a memo). Once per
    // process, for its whole life: at start and every 6 hours.
    static RETENTION: std::sync::Once = std::sync::Once::new();
    RETENTION.call_once(|| {
        if let Some(data) = crate::engine::data_dir() {
            std::mem::forget(zend_voice::retention::start(&data.join(ROOT)));
        }
    });
    let (wake, mut work) = zgx::task::latest::<()>();
    let me = attach(host, cx.ui.downgrade(), Parts::real(), move || {
        let _ = wake.send(());
    });
    // The window's tasks keep it, so closing the window ends a recording
    // (its journal stays, offered at the next start).
    // No timer while nothing is recording or downloading.
    cx.tasks.spawn(async move {
        while work.recv().await.is_some() {
            while me.busy() {
                let wait = me.tick();
                zgx::timer::sleep(wait).await;
            }
        }
    });
}

/// Dictation on `host` with `parts`; `wake` is called when it has
/// something to poll for (then call [`Dictation::tick`] while it's busy).
pub fn attach(host: &ScriptHost, ui: zgx::widgets::WeakUi, parts: Parts, wake: impl Fn() + 'static) -> Rc<Dictation> {
    let login = parts.login.clone();
    let me = Rc::new(Dictation {
        shared: host.shared("dictation", json_value(&json!({"phase":"idle"}))),
        levels: host.shared("dictation_levels", json_value(&json!([]))),
        texts: host.shared("dictation_texts", json_value(&json!({"serial":0, "items":[]}))),
        service: RefCell::new(Service::new(parts)),
        lease: RefCell::default(),
        ui,
        wake: Box::new(wake),
        host: host.clone(),
    });
    let weak = Rc::downgrade(&me);
    host.async_action("dictation.call", move |asked: Value| {
        let weak = weak.clone();
        let login = login.clone();
        async move {
            let me = weak.upgrade().ok_or("The window closed")?;
            let args = value_json(&asked);
            let id = args["id"].as_str().unwrap_or_default().to_owned();
            let result = match args["op"].as_str() {
                Some("inputs") => {
                    let inputs = off_thread(zend_voice::input_devices)
                        .await
                        .ok_or("Could not list microphones")?;
                    let list: Vec<_> = inputs
                        .into_iter()
                        .map(|d| json!({"id":d.id, "name":d.name}))
                        .collect();
                    return Ok(json_value(&json!(list)));
                }
                Some("status") => {
                    let mut status = me.service.borrow().status()?;
                    status["login"] = off_thread(move || login()).await.unwrap_or(Json::Null);
                    return Ok(json_value(&status));
                }
                Some("start") => {
                    let start = me.service.borrow_mut().start(&args)?;
                    match start {
                        Start::Answer(answer) => answer,
                        Start::Open { ticket, device, microphone } => {
                            me.publish();
                            let source = off_thread(move || microphone(device.as_deref()))
                                .await
                                .unwrap_or_else(|| Err("The microphone didn't open".to_string()));
                            let began = me.service.borrow_mut().opened(&args, ticket, source);
                            if began.is_err() {
                                me.publish();
                            }
                            began?
                        }
                    }
                }
                Some("lock") => {
                    me.lease.borrow_mut().take();
                    me.service.borrow_mut().lock()?;
                    Json::Null
                }
                Some("recover") => me.service.borrow_mut().recover(&id)?,
                Some("discard") => {
                    me.service.borrow_mut().discard(&id)?;
                    Json::Null
                }
                Some("retry") => {
                    me.service.borrow_mut().retry();
                    Json::Null
                }
                Some("inserted") => {
                    let serial = args["serial"].as_u64().unwrap_or_default();
                    let index = args["index"].as_u64().unwrap_or(u64::MAX);
                    if let Ok(index) = u32::try_from(index) {
                        me.save_drafts();
                        me.service.borrow_mut().inserted(serial, Some(index), None);
                    }
                    Json::Null
                }
                Some("download") => me.service.borrow_mut().download()?,
                Some("remove") => {
                    me.service.borrow_mut().remove()?;
                    Json::Null
                }
                Some("stop") => {
                    me.service.borrow_mut().stop();
                    Json::Null
                }
                // (A cancel sent for a recording that has gone since: no
                // newer one ends.)
                Some("cancel") if args["serial"].as_u64().is_some_and(|s| s != me.service.borrow().serial) => Json::Null,
                Some("cancel") => {
                    me.lease.borrow_mut().take();
                    // Only a held recording the person throws away goes
                    // (discard). Every other journal stays: offered at the
                    // next start until its words are in a draft (delivered:
                    // they are, or it had none), then swept by retention a
                    // week later.
                    let discard = args["discard"] == true && {
                        let service = me.service.borrow();
                        !service.locked() && service.session.is_some()
                    };
                    if args["delivered"] == true {
                        me.save_drafts();
                        let serial = me.service.borrow().serial;
                        let used = args["used"].as_u64().and_then(|n| usize::try_from(n).ok());
                        me.service.borrow_mut().inserted(serial, None, used);
                    }
                    me.service.borrow_mut().cancel(discard);
                    Json::Null
                }
                _ => return Err("Unknown dictation operation".to_string()),
            };
            (me.wake)();
            me.publish();
            Ok(json_value(&result))
        }
    });
    let weak = Rc::downgrade(&me);
    host.action("dictation.guard", move |asked: Value| {
        let Some(me) = weak.upgrade() else { return };
        // (A locked recording isn't the focused draft's to end.)
        if me.service.borrow().locked() {
            return;
        }
        let lease = me
            .ui
            .upgrade()
            .and_then(|ui| ui.focused_editor())
            .and_then(EditorLease::new);
        if lease.is_none() {
            me.service.borrow_mut().cancel(false);
        } else if let Some(target) = value_json(&asked)["target"].as_str() {
            if me.service.borrow().session.is_some() {
                me.service.borrow_mut().state["target"] = json!(target);
            }
        }
        *me.lease.borrow_mut() = lease;
        me.publish();
    });
    me
}

#[cfg(test)]
mod tests;
