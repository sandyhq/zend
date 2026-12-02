//! A long recording with live transcription, for composer dictation and
//! Ideas memos: the microphone (or any [`Source`]) through the [`Recorder`]
//! into a [`Journal`], each closed segment into the transcription [`Queue`].
//!
//! The caller polls [`Session::poll`] from its UI thread; nothing there
//! blocks except [`Session::stop`], which returns once every segment is on
//! disk (a few fsyncs). Transcription goes on after stop; keep the session
//! until [`Event::Settled`]. Dropping it earlier stops transcribing before the
//! next attempt; the rest stays in the journal and [`recoverable`] offers it.
//!
//! Limits: [`Options::limit`] (30 min) ends the recording with
//! [`EndReason::Limit`], [`Event::Warning`] comes at [`Options::warn_at`]
//! (25 min). Both count recorded audio, not wall time.
use crate::{
    journal::{self, Journal, Kind, RATE, Summary},
    queue::{self, Engines, Queue, Via},
    recorder::{self, EndReason, Outcome, Recorder, SharedJournal, Source, lock},
};
use anyhow::{Result, bail};
use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU32, AtomicU64, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};

#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    /// Segment `index` is closed and on disk, `frames` long at 16 kHz.
    Cut { index: u32, frames: u64 },
    /// A segment's text, in recording order; a kept segment that a retry
    /// transcribed comes later, its `index` says where it belongs.
    Text { index: u32, text: String, via: Via },
    /// Not transcribed; the audio is kept and [`Session::retry`] tries again.
    Kept { index: u32, error: String },
    /// The Codex login is missing or refused (names `codex login`); Parakeet
    /// transcribes until [`Session::retry`].
    Login(String),
    /// The microphone lost this many samples in all (the writer fell behind).
    Dropped(u64),
    /// [`Options::warn_at`] reached: this much is left.
    Warning { remaining: Duration },
    /// The recording ended; every segment is on disk. `frames` at 16 kHz.
    Ended { reason: EndReason, frames: u64 },
    /// Every segment has text or is kept, and the recording has ended. Again
    /// after each [`Session::retry`].
    Settled { kept: u32 },
    /// Something went wrong that didn't stop the recording, or why it stopped
    /// (then [`Event::Ended`] with [`EndReason::Failed`] follows).
    Error(String),
}

impl From<queue::Event> for Event {
    fn from(e: queue::Event) -> Self {
        match e {
            queue::Event::Text { index, text, via } => Self::Text { index, text, via },
            queue::Event::Kept { index, error } => Self::Kept { index, error },
            queue::Event::Login(hint) => Self::Login(hint),
            queue::Event::Settled { kept } => Self::Settled { kept },
        }
    }
}

#[derive(Debug, Clone)]
pub struct Options {
    pub limit: Duration,
    pub warn_at: Duration,
    pub queue: queue::Options,
    /// Its `limit` is replaced by [`Options::limit`].
    pub recorder: recorder::Options,
}
impl Default for Options {
    fn default() -> Self {
        Self {
            limit: Duration::from_secs(30 * 60),
            warn_at: Duration::from_secs(25 * 60),
            queue: queue::Options::default(),
            recorder: recorder::Options::default(),
        }
    }
}

/// Journals a session of this process holds (recording or transcribing).
static ACTIVE: Mutex<BTreeSet<PathBuf>> = Mutex::new(BTreeSet::new());

fn key(dir: &Path) -> PathBuf {
    dir.canonicalize().unwrap_or_else(|_| dir.to_owned())
}

/// Held for as long as a session's queue thread runs.
pub(crate) struct Active(PathBuf);
impl Active {
    pub(crate) fn claim(dir: &Path) -> Result<Self> {
        let key = key(dir);
        if !ACTIVE.lock().unwrap_or_else(|e| e.into_inner()).insert(key.clone()) {
            bail!("This recording is open already")
        }
        Ok(Self(key))
    }
}
impl Drop for Active {
    fn drop(&mut self) {
        ACTIVE.lock().unwrap_or_else(|e| e.into_inner()).remove(&self.0);
    }
}

/// A session of this process holds the journal in `dir`.
pub fn is_active(dir: &Path) -> bool {
    ACTIVE.lock().unwrap_or_else(|e| e.into_inner()).contains(&key(dir))
}

/// Recordings under `root` to offer at the next start: interrupted, or with
/// segments not done, and not held by a session of this process; oldest
/// first. One with no audio at all is left out.
pub fn recoverable(root: &Path) -> Vec<Summary> {
    journal::unfinished(root)
        .into_iter()
        .filter(|s| !s.record.segments.is_empty() && !is_active(&s.dir))
        .collect()
}

pub struct Session {
    id: String,
    dir: PathBuf,
    journal: SharedJournal,
    recorder: Option<Recorder>,
    outcome: Option<Outcome>,
    queue: Queue,
    events: mpsc::Receiver<Event>,
    level: Arc<AtomicU32>,
    frames: Arc<AtomicU64>,
}

impl Session {
    /// Record from the microphone `device` (an [`crate::InputDevice::id`];
    /// `None` or a gone device: the default) into a new journal under `root`.
    /// Opens the microphone on the calling thread.
    pub fn start(
        root: &Path,
        kind: Kind,
        meta: serde_json::Value,
        device: Option<&str>,
        engines: Engines,
        options: Options,
    ) -> Result<Self> {
        let microphone = crate::Microphone::start(device)?;
        Self::start_with(root, kind, meta, microphone, engines, options)
    }

    /// As [`start`](Self::start), from any source (a test microphone).
    pub fn start_with(
        root: &Path,
        kind: Kind,
        meta: serde_json::Value,
        source: impl Source + 'static,
        engines: Engines,
        options: Options,
    ) -> Result<Self> {
        let id = journal::new_id();
        let journal = Journal::create(root, &id, kind, meta)?;
        let dir = journal.dir().to_owned();
        let started = Active::claim(&dir).and_then(|active| {
            let recorder = Recorder::start(
                journal,
                source,
                recorder::Options { limit: Some(options.limit), ..options.recorder.clone() },
            )?;
            Ok((active, recorder))
        });
        let (active, mut recorder) = match started {
            Ok(started) => started,
            Err(e) => {
                // Nothing was recorded into it.
                let _ = std::fs::remove_dir_all(&dir);
                return Err(e);
            }
        };
        let shared = recorder.journal();
        let recorded = recorder.events().expect("a new recorder's events");
        let (tx, events) = mpsc::channel();
        let queue = start_queue(shared.clone(), engines, options.queue.clone(), tx.clone(), active)?;
        let level = Arc::new(AtomicU32::new(0));
        let frames = Arc::new(AtomicU64::new(0));
        let pump = Pump {
            events: recorded,
            queue: queue.clone(),
            journal: shared.clone(),
            tx,
            level: level.clone(),
            frames: frames.clone(),
            limit: options.limit,
            warn_at: (options.warn_at < options.limit).then_some(options.warn_at),
        };
        std::thread::Builder::new()
            .name("voice-session".into())
            .spawn(move || pump.run())?;
        Ok(Self {
            id,
            dir,
            journal: shared,
            recorder: Some(recorder),
            outcome: None,
            queue,
            events,
            level,
            frames,
        })
    }

    /// Transcribe what an unfinished recording still lacks (pending, cut off
    /// mid-upload, kept), after a crash or a dropped session. It records
    /// nothing more: its journal is finished first. Every segment gets its
    /// event in order, those done before with their stored text.
    pub fn resume(dir: &Path, engines: Engines, options: queue::Options) -> Result<Self> {
        let active = Active::claim(dir)?;
        let mut journal = Journal::open(dir)?;
        if !journal.record().finished {
            journal.finish()?;
        }
        let id = journal.id().to_owned();
        let indices: Vec<u32> = journal.segments().iter().map(|s| s.index).collect();
        let frames = Arc::new(AtomicU64::new(journal.frames()));
        let shared: SharedJournal = Arc::new(Mutex::new(journal));
        let (tx, events) = mpsc::channel();
        let queue = start_queue(shared.clone(), engines, options, tx, active)?;
        for index in indices {
            queue.push(index);
        }
        queue.finish();
        Ok(Self {
            id,
            dir: dir.to_owned(),
            journal: shared,
            recorder: None,
            outcome: None,
            queue,
            events,
            level: Arc::new(AtomicU32::new(0)),
            frames,
        })
    }

    pub fn id(&self) -> &str {
        &self.id
    }
    pub fn dir(&self) -> &Path {
        &self.dir
    }
    /// The journal, shared with the writer and the queue: lock it briefly.
    pub fn journal(&self) -> SharedJournal {
        self.journal.clone()
    }

    /// The next event, without waiting.
    pub fn poll(&mut self) -> Option<Event> {
        self.events.try_recv().ok()
    }
    pub fn recv_timeout(&self, timeout: Duration) -> Option<Event> {
        self.events.recv_timeout(timeout).ok()
    }

    /// Peak level (RMS, 0..1) since the previous call.
    pub fn take_level(&self) -> f32 {
        f32::from_bits(self.level.swap(0, Ordering::Relaxed))
    }

    /// Seconds recorded, as of at most 200 ms ago.
    pub fn seconds(&self) -> f64 {
        self.frames.load(Ordering::Relaxed) as f64 / f64::from(RATE)
    }

    /// Still taking audio.
    pub fn is_recording(&self) -> bool {
        self.recorder.as_ref().is_some_and(|r| !r.is_finished())
    }

    /// End the recording: on return every segment is on disk and the journal
    /// is finished. Also after it ended by itself (limit, lost microphone).
    pub fn stop(&mut self) -> Result<Outcome> {
        if let Some(outcome) = self.outcome {
            return Ok(outcome);
        }
        let Some(recorder) = self.recorder.take() else {
            bail!("This session does not record")
        };
        let outcome = recorder.stop()?;
        self.outcome = Some(outcome);
        Ok(outcome)
    }

    /// Try every kept segment again, Codex first.
    pub fn retry(&self) {
        self.queue.retry();
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        // Stops and joins the writer: the audio is on disk.
        drop(self.recorder.take());
        self.queue.cancel();
    }
}

fn start_queue(
    journal: SharedJournal,
    engines: Engines,
    options: queue::Options,
    tx: mpsc::Sender<Event>,
    active: Active,
) -> Result<Queue> {
    Queue::start(journal, engines, options, move |e| {
        // The claim lives as long as the queue's thread: it may still write.
        let _ = &active;
        let _ = tx.send(e.into());
    })
}

/// Between the writer and the queue: hands cut segments over, keeps level
/// and length for the UI, warns before the limit.
struct Pump {
    events: recorder::Events,
    queue: Queue,
    journal: SharedJournal,
    tx: mpsc::Sender<Event>,
    level: Arc<AtomicU32>,
    frames: Arc<AtomicU64>,
    limit: Duration,
    warn_at: Option<Duration>,
}

impl Pump {
    fn run(self) {
        let mut warned = false;
        let mut measured: Option<Instant> = None;
        loop {
            let event = self.events.wait(Duration::from_millis(100));
            let last = matches!(event, Err(_) | Ok(Some(recorder::Event::Ended { .. })));
            let mut frames = self.frames.load(Ordering::Relaxed);
            if last || measured.is_none_or(|t| t.elapsed() >= Duration::from_millis(200)) {
                frames = lock(&self.journal).frames();
                self.frames.store(frames, Ordering::Relaxed);
                measured = Some(Instant::now());
                let recorded = Duration::from_secs_f64(frames as f64 / f64::from(RATE));
                if let Some(at) = self.warn_at
                    && !warned
                    && recorded >= at
                {
                    warned = true;
                    let _ = self.tx.send(Event::Warning { remaining: self.limit.saturating_sub(recorded) });
                }
            }
            match event {
                Ok(None) => {}
                Ok(Some(recorder::Event::Cut { index, frames })) => {
                    self.queue.push(index);
                    let _ = self.tx.send(Event::Cut { index, frames });
                }
                Ok(Some(recorder::Event::Level(level))) => {
                    // Non-negative floats order as their bits.
                    self.level.fetch_max(level.max(0.0).to_bits(), Ordering::Relaxed);
                }
                Ok(Some(recorder::Event::Dropped(n))) => {
                    let _ = self.tx.send(Event::Dropped(n));
                }
                Ok(Some(recorder::Event::Error(e))) => {
                    let _ = self.tx.send(Event::Error(e));
                }
                Ok(Some(recorder::Event::Ended { reason })) => {
                    self.queue.finish();
                    let _ = self.tx.send(Event::Ended { reason, frames });
                    return;
                }
                Err(recorder::Closed) => {
                    self.queue.finish();
                    let _ = self.tx.send(Event::Error("Recording stopped unexpectedly. Its audio is kept.".into()));
                    let _ = self.tx.send(Event::Ended { reason: EndReason::Failed, frames });
                    return;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests;
