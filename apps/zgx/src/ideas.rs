//! Ideas & Intents (ui/screens/ideas): typed ideas and voice memos, kept on
//! this device in `<data>/ideas` (src/ideas/store.rs), no project, chat or
//! engine involved.
//!
//! A memo is recorded only between an explicit Record and Stop, through the
//! voice crate's long session (`zend_voice::long`): the sound goes to a
//! journal on disk as it is heard (`<ideas>/recordings/<id>`), so a crash or
//! a kill loses at most the last second, and up to 30 minutes can be recorded
//! (a warning at 25). Each segment the recording is cut into is transcribed
//! as soon as it closes (Codex with the Codex login, else the local Parakeet
//! model, else kept), and the words show on the page while it records.
//!
//! At Stop the memo's WAV is written from the journal's segments (16 kHz) and
//! the memo is saved; once every segment has its text the journal is removed
//! (the memo is the recording; retention never touches Ideas memos). A memo
//! with segments no engine could transcribe keeps its journal for Try again.
//! At the next start, a journal left by a crash becomes a memo, and its
//! transcription goes on (src/ideas/take.rs).
//!
//! Dictation in the composer is another thing (src/dictation.rs): this page
//! writes recordings, and only here.
//!
//! The window's scripts call `ideas.call { op, … }` and read the shared
//! `ideas` (`{ ready, error?, model, items, recording, playing, play_error }`),
//! and, while recording, the shared `ideas_levels`: the microphone's loudness
//! as dictation's waveform draws it (src/dictation/meter.rs, ds/voice_wave),
//! from what the recording takes, never a stream of its own.
use serde_json::{Value as Json, json};
use std::{
    cell::RefCell,
    collections::BTreeSet,
    path::{Path, PathBuf},
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::Duration,
};
use zend_voice::{
    journal::{self, Journal, Kind, RATE},
    long::{self, Session},
    queue::Engines,
    recorder::{EndReason, lock},
};
use zgx_desktop::WindowContext;
use zgx_script::{ScriptHost, Value};

use crate::plugins::{json_value, value_json};

mod source;
mod store;
mod take;
mod wav;
pub use source::MakeSource;
use source::Boxed;
pub use store::{Idea, Store, Transcript};
use take::Take;

/// Makes what transcribes a recording's segments (one set a recording).
pub type MakeEngines = Arc<dyn Fn() -> Engines + Send + Sync>;

/// A memo playing; dropping it stops it.
pub trait Playing {
    fn ended(&self) -> bool;
}
pub type Speaker = Box<dyn Fn(Vec<f32>, u32) -> Result<Box<dyn Playing>, String>>;

/// What the service is made of: the real ones in `install`, fakes in tests.
pub struct Parts {
    pub dir: Option<PathBuf>,
    pub source: MakeSource,
    pub engines: MakeEngines,
    /// Limit, warning and the transcription queue's timings.
    pub long: long::Options,
    pub speaker: Speaker,
    /// Whether the speech model is on this device.
    pub model: Box<dyn Fn() -> bool>,
    /// Asks for the microphone where the system wants that asked (macOS).
    pub authorize: Box<dyn Fn() -> Result<(), String>>,
}

struct Played(zend_voice::Playback);
impl Playing for Played {
    fn ended(&self) -> bool {
        self.0.ended()
    }
}

impl Parts {
    fn real() -> Self {
        let data = crate::engine::data_dir();
        let model_dir = data.as_ref().map(|d| d.join("models").join(crate::dictation::MODEL));
        let source = match std::env::var_os("ZEND_IDEAS_TEST_MIC") {
            Some(path) if !path.is_empty() => source::file(PathBuf::from(path)),
            _ => source::microphone(),
        };
        let for_engines = model_dir.clone().unwrap_or_default();
        Self {
            dir: data.map(|d| d.join("ideas")),
            source,
            engines: Arc::new(move || Engines::real(for_engines.clone())),
            long: long::Options::default(),
            speaker: Box::new(|samples, rate| {
                zend_voice::Playback::start(samples, rate)
                    .map(|p| Box::new(Played(p)) as Box<dyn Playing>)
                    .map_err(|e| e.to_string())
            }),
            model: Box::new(move || model_dir.as_deref().is_some_and(zend_voice::installed)),
            authorize: Box::new(crate::dictation::authorize),
        }
    }
}

/// A recording whose microphone is still opening (on a thread of its own).
struct Opening {
    /// Set to let it go: nothing is kept.
    cancel: Arc<AtomicBool>,
    rx: mpsc::Receiver<Result<Session, String>>,
    memo: String,
    created: i64,
    /// Stop came before it opened: stop it as soon as it has.
    stopping: bool,
}

/// What a take's poll leaves of it.
enum Fate {
    Keep,
    /// Drop the session; its journal stays for the next start.
    Forget,
    /// Done: drop the session and remove its journal.
    Remove,
}

/// A session thrown away, with the journal it wrote: nothing is kept.
fn discard(session: Session) {
    let dir = session.dir().to_owned();
    drop(session);
    forget(dir);
}

/// Remove a journal directory once no session of this process holds it (the
/// transcriber may still be finishing a request: it writes there until then).
/// Off the UI thread; a journal left by a quit meanwhile is found at the next start.
fn forget(dir: PathBuf) {
    let _ = std::thread::Builder::new().name("ideas-forget".into()).spawn(move || {
        let start = std::time::Instant::now();
        while long::is_active(&dir) && start.elapsed() < Duration::from_secs(120) {
            std::thread::sleep(Duration::from_millis(5));
        }
        let _ = std::fs::remove_dir_all(dir);
    });
}

/// A recording's sound (any rate, mono) as 16 kHz samples: each output
/// sample is the mean of the input samples it covers.
fn to_16k(samples: &[f32], rate: u32) -> Vec<i16> {
    let n = samples.len();
    let out = n as u64 * u64::from(RATE) / u64::from(rate.max(1));
    (0..out)
        .map(|i| {
            let lo = (i * u64::from(rate) / u64::from(RATE)) as usize;
            let hi = (((i + 1) * u64::from(rate) / u64::from(RATE)) as usize).clamp(lo + 1, n.max(lo + 1)).min(n);
            let part = &samples[lo.min(n)..hi];
            let mean = if part.is_empty() { 0.0 } else { part.iter().sum::<f32>() / part.len() as f32 };
            (mean.clamp(-1.0, 1.0) * f32::from(i16::MAX)).round() as i16
        })
        .collect()
}

fn end_name(reason: EndReason) -> Option<&'static str> {
    match reason {
        EndReason::Limit => Some("limit"),
        EndReason::DeviceLost => Some("device_lost"),
        EndReason::Failed => Some("failed"),
        _ => None,
    }
}

pub(crate) struct Service {
    store: Result<Store, String>,
    source: MakeSource,
    engines: MakeEngines,
    long: long::Options,
    speaker: Speaker,
    model_check: Box<dyn Fn() -> bool>,
    authorize: Box<dyn Fn() -> Result<(), String>>,
    /// The microphone is opening.
    opening: Option<Opening>,
    /// The recording that takes sound now.
    live: Option<Take>,
    /// Recordings stopped or recovered: saving, transcribing, or waiting for
    /// Try again.
    takes: Vec<Take>,
    recording: Json,
    playing: Option<(String, Box<dyn Playing>)>,
    play_error: Option<(String, String)>,
    model: bool,
    items: Vec<Idea>,
    /// The page isn't shown (`leave`): nothing starts recording until it is again.
    away: bool,
    /// The waveform while recording (dictation's), and whether its bars
    /// changed since they were last published (`ideas_levels`).
    meter: crate::dictation::meter::Meter,
    levels_changed: bool,
}

impl Service {
    pub(crate) fn new(parts: Parts) -> Self {
        let store = match parts.dir {
            Some(dir) => Store::open(dir),
            None => Err("Zend's data folder isn't known".into()),
        };
        let items = store.as_ref().map(Store::list).unwrap_or_default();
        let model = (parts.model)();
        let mut me = Self {
            store,
            source: parts.source,
            engines: parts.engines,
            long: parts.long,
            speaker: parts.speaker,
            model_check: parts.model,
            authorize: parts.authorize,
            opening: None,
            live: None,
            takes: Vec::new(),
            recording: json!({"phase":"idle"}),
            playing: None,
            play_error: None,
            model,
            items,
            away: false,
            meter: Default::default(),
            levels_changed: false,
        };
        me.recover();
        me
    }

    /// Recordings a crash or a kill left: each becomes a memo (its WAV from
    /// the journal's segments), and what it still lacks is transcribed.
    fn recover(&mut self) {
        let Some(root) = self.root() else { return };
        let found = long::recoverable(&root);
        let known: BTreeSet<PathBuf> = found.iter().map(|s| s.dir.clone()).collect();
        for s in found {
            self.adopt(&s.dir, &s.record.meta, s.record.created_at as i64);
        }
        // Journals that finished and are done: a memo has them already (the
        // journal is only left over), or the app quit before the memo was made.
        let Ok(entries) = std::fs::read_dir(&root) else { return };
        for dir in entries.flatten().map(|e| e.path()).filter(|p| p.is_dir() && !known.contains(p)) {
            if long::is_active(&dir) {
                continue;
            }
            let Ok(journal) = Journal::open(&dir) else { continue };
            let record = journal.record().clone();
            drop(journal);
            let memo = record.meta["memo"].as_str().unwrap_or_default();
            // (Its memo has the audio and its final words: a quit between the
            // last word and the memo's record leaves them only here.)
            // (Its WAV must be there, not only named, and its record readable.)
            let kept = self.store.as_ref().is_ok_and(|s| {
                s.get(memo).ok().flatten().is_some_and(|i| s.has_audio(&i) && i.transcript == Some(Transcript::Done))
            });
            if record.segments.is_empty() || (record.finished && kept) {
                let _ = std::fs::remove_dir_all(&dir);
            } else if record.finished {
                self.adopt(&dir, &record.meta, record.created_at as i64);
            }
        }
        self.reload();
    }

    fn root(&self) -> Option<PathBuf> {
        self.store.as_ref().ok().map(|s| s.dir().join("recordings"))
    }

    /// Transcribe what the journal in `dir` still lacks, as a take of the
    /// memo its meta names; with no memo yet, the memo is made first.
    fn adopt(&mut self, dir: &Path, meta: &Json, created_at: i64) {
        let reserved = Store::reserve();
        let memo = meta["memo"].as_str().filter(|m| store::valid_id(m)).map(str::to_owned);
        let (memo, created) = match memo {
            Some(m) => (m, meta["created"].as_i64().unwrap_or(created_at)),
            None => reserved,
        };
        let Ok(session) = Session::resume(dir, (self.engines)(), self.long.queue.clone()) else { return };
        if meta["memo"].as_str() != Some(memo.as_str()) {
            let _ = lock(&session.journal()).set_meta(json!({"memo": memo, "created": created}));
        }
        let mut take = Take::new(session, memo, created);
        let has_memo = self
            .store
            .as_ref()
            .is_ok_and(|s| s.get(&take.memo).ok().flatten().is_some_and(|i| s.has_audio(&i)));
        if has_memo {
            take.saved = true;
        } else {
            self.begin_save(&mut take);
        }
        self.takes.push(take);
    }

    /// Write the memo (its WAV, then its record) from a finished journal, on
    /// a thread: a recording can be an hour of audio on disk.
    fn begin_save(&self, take: &mut Take) {
        let Ok(store) = self.store() else { return };
        let dir = store.dir().to_owned();
        let (memo, created, text) = (take.memo.clone(), take.created, take.text());
        let journal = take.session.journal();
        let (tx, rx) = mpsc::channel();
        let spawned = std::thread::Builder::new().name("ideas-save".into()).spawn(move || {
            let saved = Store::open(dir).and_then(|s| s.add_memo_from(&memo, created, &journal, &text));
            let _ = tx.send(saved);
        });
        if spawned.is_ok() {
            take.save = Some(rx);
        }
    }

    /// The waveform's bars, newest first, once each time they change.
    pub(crate) fn take_levels(&mut self) -> Option<Vec<f32>> {
        std::mem::take(&mut self.levels_changed).then(|| self.meter.newest())
    }

    /// No waveform: not recording any more (stopped, discarded, left, ended).
    fn clear_levels(&mut self) {
        self.meter.reset();
        self.levels_changed = true;
    }

    /// How long the loop waits: to the next slot while recording (the bars
    /// move once a slot, as dictation's do), else its usual beat.
    pub(crate) fn poll_wait(&self) -> Duration {
        const BEAT: Duration = Duration::from_millis(100);
        self.meter
            .until_next(std::time::Instant::now())
            .map_or(BEAT, |d| (d + Duration::from_millis(1)).min(Duration::from_millis(40)))
    }

    fn store(&self) -> Result<&Store, String> {
        self.store.as_ref().map_err(Clone::clone)
    }

    fn reload(&mut self) {
        self.items = self.store.as_ref().map(Store::list).unwrap_or_default();
    }

    /// Nothing opens, records or is about to.
    #[cfg(test)]
    fn recorder_idle(&self) -> bool {
        self.opening.is_none() && self.live.is_none()
    }

    fn busy(&self, id: &str) -> bool {
        self.takes.iter().any(|t| t.memo == id && t.busy())
    }

    pub(crate) fn needs_poll(&self) -> bool {
        self.opening.is_some() || self.live.is_some() || self.takes.iter().any(Take::busy) || self.playing.is_some()
    }

    /// What the page shows.
    pub(crate) fn state(&self) -> Json {
        let items: Vec<Json> = self
            .items
            .iter()
            .map(|i| {
                let busy = self.busy(&i.id);
                // (Pending with nothing working on it: the app quit while it was.)
                let transcript = match i.transcript {
                    None => Json::Null,
                    Some(_) if busy => json!("transcribing"),
                    Some(Transcript::Pending) => json!("interrupted"),
                    Some(t) => json!(t),
                };
                json!({
                    "id": i.id,
                    "created": i.created,
                    "text": i.text,
                    "memo": i.audio.is_some(),
                    "seconds": i.seconds,
                    "transcript": transcript,
                    "error": i.error,
                })
            })
            .collect();
        json!({
            "ready": self.store.is_ok(),
            "error": self.store.as_ref().err(),
            "model": self.model,
            "items": items,
            "recording": self.recording,
            "playing": self.playing.as_ref().map(|(id, _)| id),
            "play_error": self.play_error.as_ref().map(|(id, e)| json!({"id": id, "error": e})),
        })
    }

    pub(crate) fn add(&mut self, text: &str) -> Result<Json, String> {
        let idea = self.store()?.add_text(text)?;
        self.reload();
        Ok(json!({"id": idea.id}))
    }

    pub(crate) fn delete(&mut self, id: &str) -> Result<(), String> {
        if self.playing.as_ref().is_some_and(|(p, _)| p == id) {
            self.playing = None;
        }
        self.store()?.delete(id)?;
        // (Its recording goes with it: nothing keeps transcribing a deleted memo.)
        let (gone, kept): (Vec<Take>, Vec<Take>) = std::mem::take(&mut self.takes).into_iter().partition(|t| t.memo == id);
        self.takes = kept;
        gone.into_iter().for_each(|t| discard(t.session));
        self.reload();
        Ok(())
    }

    pub(crate) fn record_start(&mut self, device: Option<String>) -> Result<(), String> {
        self.store()?;
        // (A start that comes after the page was left never records unseen.)
        if self.away {
            return Err("Open Ideas & Intents to record a memo".into());
        }
        if self.opening.is_some() || self.live.is_some() {
            return Err("Already recording".into());
        }
        let failed = |me: &mut Self, error: String| {
            me.recording = json!({"phase":"failed", "kind":"microphone", "error": error});
            Err(error)
        };
        if zend_voice::busy() {
            return failed(self, "Dictation is using the microphone. Try again when it finishes.".into());
        }
        if let Err(e) = (self.authorize)() {
            return failed(self, e);
        }
        let Some(root) = self.root() else { return Err("Zend's data folder isn't known".into()) };
        // (Nothing plays over a recording.)
        self.playing = None;
        let (memo, created) = Store::reserve();
        let meta = json!({"memo": memo, "created": created});
        let cancel = Arc::new(AtomicBool::new(false));
        let (tell, rx) = mpsc::sync_channel(1);
        let (make, engines, options, c) = (self.source.clone(), self.engines.clone(), self.long.clone(), cancel.clone());
        std::thread::Builder::new()
            .name("ideas-record".into())
            .spawn(move || {
                let started = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    let gone = || "Left before it began".to_string();
                    // (Left or discarded before it began: the microphone isn't opened at all.)
                    if c.load(Ordering::Acquire) {
                        return Err(gone());
                    }
                    let source = make(device)?;
                    if c.load(Ordering::Acquire) {
                        return Err(gone());
                    }
                    let session = Session::start_with(&root, Kind::Memo, meta, Boxed(source), engines(), options)
                        .map_err(|e| format!("{e:#}"))?;
                    if c.load(Ordering::Acquire) {
                        discard(session);
                        return Err(gone());
                    }
                    Ok(session)
                }))
                .unwrap_or_else(|_| Err("The microphone stopped unexpectedly".into()));
                let _ = tell.send(started);
            })
            .map_err(|e| e.to_string())?;
        self.opening = Some(Opening { cancel, rx, memo, created, stopping: false });
        self.clear_levels();
        self.recording = json!({"phase":"starting"});
        Ok(())
    }

    /// Stop: what was heard is saved as a memo, and transcription goes on.
    pub(crate) fn record_stop(&mut self) {
        if let Some(o) = &mut self.opening {
            o.stopping = true;
            self.recording = json!({"phase":"saving"});
            self.clear_levels();
        } else if self.live.is_some() {
            self.stop_live();
        }
    }

    /// End the recording that takes sound: on return its audio is durable;
    /// its memo is written on a thread.
    fn stop_live(&mut self) {
        let Some(mut take) = self.live.take() else { return };
        self.clear_levels();
        match take.session.stop() {
            Err(e) => {
                // Its journal keeps what was recorded; the next start recovers it.
                self.recording = json!({"phase":"failed", "kind":"save", "error": format!("{e:#}")});
            }
            Ok(outcome) if outcome.frames < u64::from(RATE) / 10 => {
                discard(take.session);
                self.recording = json!({"phase":"failed", "kind":"empty", "error": "Nothing was recorded"});
            }
            Ok(outcome) => {
                self.recording = json!({"phase":"saving"});
                take.ended = Some(outcome.reason);
                take.primary = true;
                self.begin_save(&mut take);
                if take.save.is_none() {
                    self.recording = json!({"phase":"failed", "kind":"save", "error": "Couldn't start saving the recording"});
                } else {
                    self.takes.push(take);
                }
            }
        }
    }

    /// Discard: nothing heard is kept.
    pub(crate) fn record_cancel(&mut self) {
        if let Some(o) = self.opening.take() {
            o.cancel.store(true, Ordering::Release);
        }
        if let Some(take) = self.live.take() {
            discard(take.session);
        }
        self.recording = json!({"phase":"idle"});
        self.clear_levels();
    }

    /// The page shows again: Record may start.
    pub(crate) fn here(&mut self) {
        self.away = false;
    }

    /// The page was left (Settings, a chat, another page): no recording goes
    /// on unseen. One that records is stopped and saved, with what was said
    /// until now; one whose microphone is still starting is let go, nothing
    /// kept, and a start asked after this one is refused.
    pub(crate) fn leave(&mut self) {
        self.away = true;
        match self.recording["phase"].as_str() {
            Some("starting") => self.record_cancel(),
            Some("recording") => self.record_stop(),
            _ => {}
        }
    }

    /// Change a memo's record on disk.
    /// Change a memo's record; false when it couldn't be written (a memo
    /// deleted meanwhile has nothing to write: true).
    fn write_memo(&mut self, id: &str, change: impl FnOnce(&mut Idea)) -> bool {
        let Ok(store) = self.store() else { return false };
        // (A record that can't be read is not "deleted": not written.)
        let mut idea = match store.get(id) {
            Ok(Some(idea)) => idea,
            Ok(None) => return true,
            Err(_) => return false,
        };
        change(&mut idea);
        let written = store.put(&idea).is_ok();
        self.reload();
        written
    }

    /// Transcribe a memo again (after the model arrived, or a failure).
    pub(crate) fn transcribe(&mut self, id: &str) -> Result<(), String> {
        if self.busy(id) {
            return Ok(());
        }
        if let Some(take) = self.takes.iter_mut().find(|t| t.memo == id) {
            // Its segments are still in the journal: Codex first, again.
            take.settled = None;
            take.finalized = false;
            take.kept.clear();
            take.login = None;
            take.session.retry();
            return Ok(());
        }
        self.rebuild(id)
    }

    /// A memo with no journal (recorded before journals): its WAV, cut into
    /// segments of at most 28 s, becomes one, and the session transcribes it.
    fn rebuild(&mut self, id: &str) -> Result<(), String> {
        let store = self.store()?;
        let idea = store.get(id)?.ok_or("This idea is gone")?;
        let (samples, rate) = store.audio(id)?;
        let root = self.root().ok_or("Zend's data folder isn't known")?;
        std::fs::create_dir_all(&root).map_err(|e| e.to_string())?;
        let pcm = to_16k(&samples, rate);
        let meta = json!({"memo": id, "created": idea.created});
        let mut j = Journal::create(&root, &journal::new_id(), Kind::Memo, meta).map_err(|e| format!("{e:#}"))?;
        let dir = j.dir().to_owned();
        let built = (|| {
            for chunk in pcm.chunks(RATE as usize * 28) {
                j.append(chunk).map_err(|e| format!("{e:#}"))?;
                j.cut().map_err(|e| format!("{e:#}"))?;
            }
            j.finish().map_err(|e| format!("{e:#}"))
        })();
        drop(j);
        if let Err(e) = built {
            let _ = std::fs::remove_dir_all(&dir);
            return Err(e);
        }
        let session = Session::resume(&dir, (self.engines)(), self.long.queue.clone()).map_err(|e| format!("{e:#}"))?;
        let mut take = Take::new(session, id.to_owned(), idea.created);
        take.saved = true;
        self.takes.push(take);
        Ok(())
    }

    pub(crate) fn play(&mut self, id: &str) -> Result<(), String> {
        self.playing = None;
        self.play_error = None;
        let started = self.store().and_then(|s| s.audio(id)).and_then(|(samples, rate)| (self.speaker)(samples, rate));
        match started {
            Ok(p) => {
                self.playing = Some((id.to_owned(), p));
                Ok(())
            }
            Err(e) => {
                self.play_error = Some((id.to_owned(), e.clone()));
                Err(e)
            }
        }
    }

    pub(crate) fn play_stop(&mut self) {
        self.playing = None;
    }

    pub(crate) fn refresh(&mut self) {
        self.model = (self.model_check)();
        self.reload();
    }

    pub(crate) fn poll(&mut self) {
        self.poll_recording();
        self.poll_takes();
        // Playback.
        if self.playing.as_ref().is_some_and(|(_, p)| p.ended()) {
            self.playing = None;
        }
    }

    /// The microphone opening, and the recording that takes sound.
    fn poll_recording(&mut self) {
        if let Some(o) = &self.opening {
            let arrived = match o.rx.try_recv() {
                Ok(result) => Some(result),
                Err(mpsc::TryRecvError::Disconnected) => Some(Err("The microphone stopped unexpectedly".into())),
                Err(mpsc::TryRecvError::Empty) => None,
            };
            if let Some(result) = arrived {
                let o = self.opening.take().expect("checked above");
                match result {
                    Err(error) => self.recording = json!({"phase":"failed", "kind":"microphone", "error": error}),
                    Ok(session) => {
                        let mut take = Take::new(session, o.memo, o.created);
                        take.primary = true;
                        self.live = Some(take);
                        if o.stopping {
                            self.stop_live();
                        } else {
                            let now = std::time::Instant::now();
                            self.recording = json!({"phase":"recording", "seconds": 0, "limit": self.long.limit.as_secs()});
                            // (Heard while opening counts toward the first slot.)
                            self.meter.start(now);
                        }
                    }
                }
            }
        }
        let Some(take) = &mut self.live else { return };
        take.drain();
        if self.recording["phase"] == "recording" {
            let rms = take.session.take_level();
            if self.meter.record(std::time::Instant::now(), rms) {
                self.levels_changed = true;
            }
            self.recording["seconds"] = json!(take.session.seconds() as u64);
            self.recording["text"] = json!(take.text());
            self.recording["warning"] = json!(take.warning.map(|d| d.as_secs()));
            self.recording["login"] = json!(take.login);
            if take.dropped > 0 {
                self.recording["dropped"] = json!(take.dropped);
            }
        }
        // Ended by itself (the limit, a microphone that went): saved as if stopped.
        if take.ended.is_some() {
            self.stop_live();
        }
    }

    /// Saving, transcribing, and what finished.
    fn poll_takes(&mut self) {
        for mut take in std::mem::take(&mut self.takes) {
            match self.poll_take(&mut take) {
                Fate::Keep => self.takes.push(take),
                Fate::Forget => drop(take),
                Fate::Remove => {
                    let dir = take.session.dir().to_owned();
                    drop(take);
                    forget(dir);
                }
            }
        }
    }

    fn poll_take(&mut self, take: &mut Take) -> Fate {
        let mut changed = take.drain();
        if let Some(rx) = &take.save {
            let saved = match rx.try_recv() {
                Ok(saved) => Some(saved),
                Err(mpsc::TryRecvError::Disconnected) => Some(Err("Saving the recording stopped unexpectedly".into())),
                Err(mpsc::TryRecvError::Empty) => None,
            };
            match saved {
                None => {}
                Some(Err(error)) => {
                    // The journal keeps it; the next start makes the memo.
                    if take.primary {
                        self.recording = json!({"phase":"failed", "kind":"save", "error": error});
                    }
                    return Fate::Forget;
                }
                Some(Ok(_)) => {
                    take.save = None;
                    take.saved = true;
                    changed = true;
                    if take.primary {
                        take.primary = false;
                        self.recording = json!({"phase":"saved", "id": take.memo, "ended": take.ended.and_then(end_name)});
                        if take.dropped > 0 {
                            self.recording["dropped"] = json!(take.dropped);
                        }
                    }
                }
            }
        }
        if !take.saved {
            return Fate::Keep;
        }
        let Some(kept) = take.settled.filter(|_| !take.finalized) else {
            if changed && !take.finalized {
                // The words so far, as they come.
                let text = take.text();
                self.write_memo(&take.memo, |i| i.text = text);
            }
            return Fate::Keep;
        };
        // Every segment has its words or is kept: the memo's final record.
        self.model = (self.model_check)();
        let (text, model, why) = (take.journal_text(), self.model, take.why());
        let written = self.write_memo(&take.memo, |idea| {
            idea.text = text;
            if kept == 0 {
                idea.transcript = Some(Transcript::Done);
                idea.error = None;
            } else if !model {
                idea.transcript = Some(Transcript::NoModel);
                idea.error = None;
            } else {
                idea.transcript = Some(Transcript::Failed);
                idea.error = Some(why);
            }
        });
        take.finalized = true;
        // (Not written: its words are only in the journal, which stays for
        // the next start to write them.)
        if !written {
            Fate::Forget
        } else if kept == 0 {
            Fate::Remove
        } else {
            Fate::Keep
        }
    }
}

pub(crate) struct Ideas {
    shared: zgx_script::Shared,
    /// The waveform's bars (`ideas_levels`), on their own so readers of
    /// `ideas` don't run again at each slot.
    levels: zgx_script::Shared,
    pub(crate) service: RefCell<Service>,
    published: RefCell<Json>,
}
impl Ideas {
    pub(crate) fn publish(&self) {
        let now = self.service.borrow().state();
        if *self.published.borrow() != now {
            self.shared.set(json_value(&now));
            *self.published.borrow_mut() = now;
        }
        let levels = self.service.borrow_mut().take_levels();
        if let Some(levels) = levels {
            self.levels.set(crate::dictation::levels_value(&levels));
        }
    }
    /// One beat of the loop: what finished, then what shows.
    pub(crate) fn tick(&self) {
        self.service.borrow_mut().poll();
        self.publish();
    }
}

/// `ideas.call` on `host`, answered by `service`; `wake` is told after each
/// call that may have started something to watch.
pub(crate) fn attach(host: &ScriptHost, service: Service, wake: impl Fn() + 'static) -> Rc<Ideas> {
    let me = Rc::new(Ideas {
        shared: host.shared("ideas", Value::Nil),
        levels: host.shared("ideas_levels", json_value(&json!([]))),
        service: RefCell::new(service),
        published: RefCell::new(Json::Null),
    });
    me.publish();
    let weak = Rc::downgrade(&me);
    let wake = Rc::new(wake);
    host.async_action("ideas.call", move |asked: Value| {
        let weak = weak.clone();
        let wake = wake.clone();
        async move {
            let me = weak.upgrade().ok_or("The window closed")?;
            let args = value_json(&asked);
            let id = args["id"].as_str().unwrap_or_default().to_owned();
            let result = {
                let mut s = me.service.borrow_mut();
                match args["op"].as_str() {
                    Some("list") => {
                        s.refresh();
                        Ok(Json::Null)
                    }
                    Some("add") => s.add(args["text"].as_str().unwrap_or_default()),
                    Some("delete") => s.delete(&id).map(|_| Json::Null),
                    Some("record_start") => {
                        let device = args["device"].as_str().filter(|d| !d.is_empty() && *d != "system").map(str::to_owned);
                        s.record_start(device).map(|_| Json::Null)
                    }
                    Some("record_stop") => {
                        s.record_stop();
                        Ok(Json::Null)
                    }
                    Some("record_cancel") => {
                        s.record_cancel();
                        Ok(Json::Null)
                    }
                    Some("here") => {
                        s.here();
                        Ok(Json::Null)
                    }
                    Some("leave") => {
                        s.leave();
                        Ok(Json::Null)
                    }
                    Some("transcribe") => s.transcribe(&id).map(|_| Json::Null),
                    Some("play") => s.play(&id).map(|_| Json::Null),
                    Some("play_stop") => {
                        s.play_stop();
                        Ok(Json::Null)
                    }
                    _ => Err("Unknown ideas operation".to_string()),
                }
            };
            me.publish();
            wake();
            result.map(|v| json_value(&v))
        }
    });
    me
}

/// Ideas & Intents for the window's scripts: `ideas.call` and the shared
/// `ideas`. A recording, a transcription or a memo playing keeps a beat
/// going while it lasts; nothing runs otherwise.
pub fn install(cx: &mut WindowContext, host: &ScriptHost) {
    let (wake, mut work) = zgx::task::latest::<()>();
    let me = attach(host, Service::new(Parts::real()), move || {
        wake.send(());
    });
    cx.tasks.spawn(async move {
        while work.recv().await.is_some() {
            while me.service.borrow().needs_poll() {
                me.tick();
                let wait = me.service.borrow().poll_wait();
                zgx::timer::sleep(wait).await;
            }
            me.tick();
        }
    });
}

#[cfg(test)]
#[path = "ideas_tests.rs"]
mod tests;
