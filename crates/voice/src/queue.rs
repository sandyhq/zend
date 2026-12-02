//! Transcription of a recording's segments, one thread per recording.
//!
//! Each closed segment goes Codex → Parakeet → kept: Codex `gpt-transcribe`
//! with the Codex login (a first try and up to three retries after 1 s, 4 s and
//! 10 s, each try at most 30 s; a usage limit, a refused login or a Cloudflare
//! challenge is not retried), then the local Parakeet model, and if that is
//! missing or fails too, the segment is `kept`: its audio stays in the journal
//! and [`Queue::retry`] tries it again.
//!
//! The journal is the truth. A segment's state is written before and after
//! every attempt (`pending → codex → done`, `→ local → done`, `→ kept`), so
//! after a crash a segment left in `codex` or `local` is simply transcribed
//! again. `done` carries `source`: `codex`, `local` or `silence` (a segment
//! with no sound gets no request and an empty text).
//!
//! Order: segments are transcribed one at a time, lowest index first, so each
//! segment's [`Event::Text`] or [`Event::Kept`] comes after every earlier
//! segment's. A kept segment that a retry transcribes later gets its
//! [`Event::Text`] then; its `index` tells where it belongs. The previous
//! segment's last ~200 characters go to Codex as `prompt`, for continuity.
//!
//! When Codex fails a segment for good (unreachable, failing, quota), the
//! following segments go straight to Parakeet and Codex is tried again, once,
//! every [`Options::probe_every`]; an answer brings the retries back. When the
//! login is missing or refused, [`Event::Login`] says to run `codex login`, and
//! Codex is not asked again until [`Queue::retry`].
//!
//! The real Codex client blocks and must not run inside a tokio runtime: the
//! queue runs it on its own plain thread.
use crate::{
    codex::{self, AuthPaths, CodexError},
    journal::{RATE, State},
    recorder::{SharedJournal, lock},
};
use anyhow::{Result, bail};
use std::{
    collections::BTreeSet,
    panic::{AssertUnwindSafe, catch_unwind},
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::{Duration, Instant, SystemTime},
};

/// Where a segment's text came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Via {
    Codex,
    Local,
    /// No sound in the segment: no request, empty text.
    Silence,
}
impl Via {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Codex => "codex",
            Self::Local => "local",
            Self::Silence => "silence",
        }
    }
    /// From a segment's stored `source`.
    pub fn parse(source: Option<&str>) -> Self {
        match source {
            Some("local") => Self::Local,
            Some("silence") => Self::Silence,
            _ => Self::Codex,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    /// A segment's text, in recording order.
    Text { index: u32, text: String, via: Via },
    /// Neither Codex nor Parakeet could transcribe it; its audio is kept and
    /// [`Queue::retry`] tries again.
    Kept { index: u32, error: String },
    /// The Codex login is missing or refused: the message names `codex login`.
    /// Parakeet takes the following segments until [`Queue::retry`].
    Login(String),
    /// No more segments will come ([`Queue::finish`]) and every one has text
    /// or is kept. Comes again after a [`Queue::retry`].
    Settled { kept: u32 },
}

/// Codex, or a fake of it.
pub trait Remote: Send {
    /// 16 kHz mono PCM.
    fn transcribe(&mut self, pcm: &[i16], prompt: Option<&str>, timeout: Duration) -> Result<String, CodexError>;
}

/// The local model, or a fake of it.
pub trait Local: Send {
    /// 16 kHz mono PCM, at most 30 s. An error when the model is missing.
    fn transcribe(&mut self, pcm: &[i16]) -> Result<String>;
    /// Nothing to do for a while: let go of what is loaded.
    fn unload(&mut self) {}
}

/// What transcribes. `None` leaves that step out.
pub struct Engines {
    pub codex: Option<Box<dyn Remote>>,
    pub local: Option<Box<dyn Local>>,
}
impl Engines {
    /// Codex with the login of `$CODEX_HOME` or pi, then Parakeet from
    /// `model_dir` (loaded when first needed).
    pub fn real(model_dir: PathBuf) -> Self {
        Self {
            codex: Some(Box::new(Codex::new(codex::Client::new(), AuthPaths::from_env()))),
            local: Some(Box::new(Parakeet::new(model_dir))),
        }
    }
}

/// [`Remote`] through [`codex::Client`]; the login is read for every request,
/// so a token refreshed by Codex or pi is picked up.
pub struct Codex {
    client: codex::Client,
    auth: AuthPaths,
}
impl Codex {
    pub fn new(client: codex::Client, auth: AuthPaths) -> Self {
        Self { client, auth }
    }
}
impl Remote for Codex {
    fn transcribe(&mut self, pcm: &[i16], prompt: Option<&str>, timeout: Duration) -> Result<String, CodexError> {
        let auth = codex::load_auth_from(&self.auth, SystemTime::now())?;
        self.client.transcribe(&auth, codex::wav(pcm, RATE), prompt, timeout)
    }
}

/// [`Local`] through Parakeet v3 in `dir`; loaded on first use, unloaded when
/// the queue is idle. Not on Android: loading fails there, so segments are
/// kept.
pub struct Parakeet {
    dir: PathBuf,
    model: Option<crate::Recognizer>,
}
impl Parakeet {
    pub fn new(dir: PathBuf) -> Self {
        Self { dir, model: None }
    }
}
impl Local for Parakeet {
    fn transcribe(&mut self, pcm: &[i16]) -> Result<String> {
        if self.model.is_none() {
            if !crate::installed(&self.dir) {
                bail!("the Parakeet model is not installed")
            }
            self.model = Some(crate::Recognizer::load(&self.dir)?);
        }
        let samples = pcm.iter().map(|&s| f32::from(s) / 32768.0).collect();
        self.model.as_mut().expect("loaded").transcribe(samples, RATE)
    }
    fn unload(&mut self) {
        self.model = None;
    }
}

#[derive(Debug, Clone)]
pub struct Options {
    /// Per Codex try.
    pub timeout: Duration,
    /// Waits before each retry; a first try plus one retry per entry.
    pub backoff: Vec<Duration>,
    /// While Codex is down, how often a segment tries it once.
    pub probe_every: Duration,
    /// Idle this long, the local model is unloaded.
    pub unload_after: Duration,
    /// Characters of the previous text sent as `prompt`.
    pub prompt_chars: usize,
}
impl Default for Options {
    fn default() -> Self {
        Self {
            timeout: Duration::from_secs(30),
            backoff: vec![Duration::from_secs(1), Duration::from_secs(4), Duration::from_secs(10)],
            probe_every: Duration::from_secs(60),
            unload_after: Duration::from_secs(30),
            prompt_chars: 200,
        }
    }
}

enum Work {
    Segment(u32),
    Retry,
    Finish,
}

/// The queue's handle. Its thread ends when every handle is dropped and the
/// work it has is done, or at once after [`cancel`](Self::cancel) (an attempt
/// in flight is still recorded).
#[derive(Clone)]
pub struct Queue {
    tx: mpsc::Sender<Work>,
    cancel: Arc<AtomicBool>,
}

impl Queue {
    /// Transcribe segments of `journal` as they are [`push`](Self::push)ed.
    /// `sink` gets the events on the queue's thread.
    pub fn start(
        journal: SharedJournal,
        engines: Engines,
        options: Options,
        sink: impl FnMut(Event) + Send + 'static,
    ) -> Result<Self> {
        let (tx, rx) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let mut worker = Worker {
            journal,
            engines,
            options,
            sink: Box::new(sink),
            cancel: cancel.clone(),
            health: Health::Up,
            todo: BTreeSet::new(),
            failed: BTreeSet::new(),
            finished: false,
            settled: false,
        };
        std::thread::Builder::new()
            .name("voice-queue".into())
            .spawn(move || worker.run(rx))?;
        Ok(Self { tx, cancel })
    }

    /// Transcribe segment `index` (closed). One already done gets its stored
    /// text as its event, in order.
    pub fn push(&self, index: u32) {
        let _ = self.tx.send(Work::Segment(index));
    }

    /// Try every kept segment again, Codex first (also after a refused login).
    pub fn retry(&self) {
        let _ = self.tx.send(Work::Retry);
    }

    /// No more segments will be pushed: [`Event::Settled`] once all are through.
    pub fn finish(&self) {
        let _ = self.tx.send(Work::Finish);
    }

    /// Stop before the next attempt; what is left stays in the journal.
    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::Release);
        let _ = self.tx.send(Work::Finish);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Health {
    Up,
    /// Failed a segment for good; tried once per segment after `probe_every`.
    Down { tried: Instant },
    /// Login missing or refused: not asked until a retry.
    Off,
}

struct Worker {
    journal: SharedJournal,
    engines: Engines,
    options: Options,
    sink: Box<dyn FnMut(Event) + Send>,
    cancel: Arc<AtomicBool>,
    health: Health,
    todo: BTreeSet<u32>,
    /// Segments the journal couldn't be read or written for: not
    /// transcribed on disk whatever their state says. Counted as kept, and
    /// tried again by a retry.
    failed: BTreeSet<u32>,
    finished: bool,
    /// Settled was told for the work so far.
    settled: bool,
}

/// What [`Worker::transcribe`] made of a segment.
enum Outcome {
    Text(String, Via),
    Kept(String),
    /// Cancelled mid-way; the journal says where it is.
    Cancelled,
}

impl Worker {
    fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::Acquire)
    }

    fn take(&mut self, work: Work) {
        match work {
            Work::Segment(index) => {
                self.todo.insert(index);
                self.settled = false;
            }
            Work::Finish => self.finished = true,
            Work::Retry => {
                if self.health == Health::Off || matches!(self.health, Health::Down { .. }) {
                    self.health = Health::Up;
                }
                let kept = self.kept();
                self.todo.extend(kept);
                self.settled = false;
            }
        }
    }

    /// Segments not transcribed for good: kept in the journal, or failed to
    /// be recorded there.
    fn kept(&self) -> BTreeSet<u32> {
        let mut kept: BTreeSet<u32> = lock(&self.journal)
            .segments()
            .iter()
            .filter(|s| s.state == State::Kept)
            .map(|s| s.index)
            .collect();
        kept.extend(&self.failed);
        kept
    }

    fn run(&mut self, rx: mpsc::Receiver<Work>) {
        let mut open = true;
        loop {
            if self.cancelled() {
                return;
            }
            while let Ok(work) = rx.try_recv() {
                self.take(work);
            }
            if let Some(index) = self.todo.pop_first() {
                match self.segment(index) {
                    Ok(()) => {
                        self.failed.remove(&index);
                    }
                    Err(e) => {
                        // The journal could not be read or written: the
                        // segment stays where it was on disk for recovery,
                        // counts as kept and a retry tries it again.
                        self.failed.insert(index);
                        (self.sink)(Event::Kept { index, error: format!("{e:#}") });
                    }
                }
                continue;
            }
            if self.finished && !self.settled {
                self.settled = true;
                let kept = self.kept().len();
                (self.sink)(Event::Settled { kept: kept as u32 });
            }
            if !open {
                return;
            }
            match rx.recv_timeout(self.options.unload_after) {
                Ok(work) => self.take(work),
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    if let Some(local) = self.engines.local.as_mut() {
                        local.unload();
                    }
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    open = false;
                    self.finished = true;
                }
            }
        }
    }

    fn segment(&mut self, index: u32) -> Result<()> {
        let (pcm, prompt) = {
            let journal = lock(&self.journal);
            let Some(segment) = journal.segment(index) else {
                bail!("No segment {index}")
            };
            match segment.state {
                State::Open => bail!("Segment {index} is still recording"),
                State::Done => {
                    let event = Event::Text {
                        index,
                        text: segment.text.clone().unwrap_or_default(),
                        via: Via::parse(segment.source.as_deref()),
                    };
                    drop(journal);
                    (self.sink)(event);
                    return Ok(());
                }
                _ => {}
            }
            let prompt = journal
                .segments()
                .iter()
                .filter(|s| s.index < index && s.state == State::Done)
                .filter_map(|s| s.text.as_deref())
                .rfind(|t| !t.trim().is_empty())
                .map(|t| tail(t, self.options.prompt_chars));
            (journal.read_segment(index)?, prompt)
        };
        let event = match self.transcribe(index, &pcm, prompt.as_deref())? {
            Outcome::Text(text, via) => {
                lock(&self.journal).update(index, |s| {
                    s.state = State::Done;
                    s.text = Some(text.clone());
                    s.source = Some(via.as_str().to_owned());
                })?;
                Event::Text { index, text, via }
            }
            Outcome::Kept(error) => {
                lock(&self.journal).update(index, |s| {
                    s.state = State::Kept;
                    s.error = Some(error.clone());
                })?;
                Event::Kept { index, error }
            }
            Outcome::Cancelled => return Ok(()),
        };
        (self.sink)(event);
        Ok(())
    }

    fn transcribe(&mut self, index: u32, pcm: &[i16], prompt: Option<&str>) -> Result<Outcome> {
        if silent(pcm) {
            return Ok(Outcome::Text(String::new(), Via::Silence));
        }
        let mut codex_error: Option<String> = None;
        let mut asked = false;
        let tries = match self.health {
            Health::Up => 1 + self.options.backoff.len(),
            Health::Down { tried } if tried.elapsed() >= self.options.probe_every => 1,
            _ => 0,
        };
        if tries > 0 && self.engines.codex.is_some() {
            asked = true;
            match self.codex(index, pcm, prompt, tries)? {
                Ok(text) => return Ok(Outcome::Text(text, Via::Codex)),
                Err(None) => return Ok(Outcome::Cancelled),
                Err(Some(e)) => codex_error = Some(e),
            }
        } else if self.engines.codex.is_some() {
            codex_error = Some(match self.health {
                Health::Off => CodexError::LoggedOut.to_string(),
                _ => "Codex is down: not asked".to_owned(),
            });
        }
        if self.cancelled() {
            return Ok(Outcome::Cancelled);
        }
        let mut local_error = "Parakeet is not available".to_owned();
        if let Some(local) = self.engines.local.as_mut() {
            lock(&self.journal).update(index, |s| {
                s.state = State::Local;
                s.error = codex_error.clone();
            })?;
            match catch_unwind(AssertUnwindSafe(|| local.transcribe(pcm))) {
                Ok(Ok(text)) => return Ok(Outcome::Text(text, Via::Local)),
                Ok(Err(e)) => local_error = format!("Parakeet: {e:#}"),
                Err(_) => {
                    local.unload();
                    local_error = "Parakeet stopped unexpectedly".to_owned();
                }
            }
        }
        // Codex was skipped because it is down, and nothing else could do it:
        // one try rather than keeping the segment.
        if !asked && self.engines.codex.is_some() && self.health != Health::Off && !self.cancelled() {
            match self.codex(index, pcm, prompt, 1)? {
                Ok(text) => return Ok(Outcome::Text(text, Via::Codex)),
                Err(None) => return Ok(Outcome::Cancelled),
                Err(Some(e)) => codex_error = Some(e),
            }
        }
        Ok(Outcome::Kept(match codex_error {
            Some(codex) => format!("Codex: {codex}; {local_error}"),
            None => local_error,
        }))
    }

    /// Up to `tries` Codex requests. `Err(None)`: cancelled.
    fn codex(
        &mut self,
        index: u32,
        pcm: &[i16],
        prompt: Option<&str>,
        tries: usize,
    ) -> Result<Result<String, Option<String>>> {
        let mut last = None;
        for attempt in 0..tries {
            if attempt > 0 {
                let wait = self.options.backoff.get(attempt - 1).copied().unwrap_or_default();
                if !self.sleep(wait) {
                    return Ok(Err(None));
                }
            }
            lock(&self.journal).update(index, |s| {
                s.state = State::Codex;
                s.attempts += 1;
            })?;
            let remote = self.engines.codex.as_mut().expect("codex");
            let timeout = self.options.timeout;
            let result = catch_unwind(AssertUnwindSafe(|| remote.transcribe(pcm, prompt, timeout)))
                .unwrap_or_else(|_| Err(CodexError::Network("the Codex client stopped unexpectedly".into())));
            match result {
                Ok(text) => {
                    self.health = Health::Up;
                    return Ok(Ok(text));
                }
                Err(e @ (CodexError::LoggedOut | CodexError::Unauthorized)) => {
                    if self.health != Health::Off {
                        self.health = Health::Off;
                        (self.sink)(Event::Login(format!(
                            "Codex login expired or missing: run `codex login`, then Retry. Parakeet transcribes until then. ({e})"
                        )));
                    }
                    return Ok(Err(Some(e.to_string())));
                }
                Err(e) => {
                    let again = e.retryable();
                    last = Some(e.to_string());
                    if !again {
                        break;
                    }
                }
            }
            if self.cancelled() {
                return Ok(Err(None));
            }
        }
        self.health = Health::Down { tried: Instant::now() };
        Ok(Err(last))
    }

    /// False when cancelled meanwhile.
    fn sleep(&self, wait: Duration) -> bool {
        let until = Instant::now() + wait;
        while !self.cancelled() {
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return true;
            }
            std::thread::sleep(left.min(Duration::from_millis(50)));
        }
        false
    }
}

/// The last `chars` characters of `text`, from a word start when there is one.
fn tail(text: &str, chars: usize) -> String {
    let text = text.trim();
    let count = text.chars().count();
    if count <= chars {
        return text.to_owned();
    }
    let start = text.char_indices().nth(count - chars).map_or(0, |(i, _)| i);
    let cut = &text[start..];
    match cut.find(char::is_whitespace) {
        Some(space) if space < cut.len() / 2 => cut[space..].trim_start().to_owned(),
        _ => cut.to_owned(),
    }
}

/// Shorter than 100 ms, or no 10 ms frame louder than -50 dBFS: nothing to
/// transcribe. Conservative on purpose: a quiet word is worth a request.
pub fn silent(pcm: &[i16]) -> bool {
    const FRAME: usize = RATE as usize / 100;
    const LOUD: f64 = 103.6; // -50 dBFS in i16 units
    pcm.len() < RATE as usize / 10
        || pcm.chunks(FRAME).all(|frame| {
            let energy = frame.iter().map(|&s| f64::from(s) * f64::from(s)).sum::<f64>() / frame.len() as f64;
            energy.sqrt() < LOUD
        })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::{
        journal::{Journal, Kind},
        segment::tests::Noise,
    };
    use std::sync::Mutex;

    /// A segment's audio: loud noise starting with `marker`, so a fake can
    /// tell which segment it got.
    pub(crate) fn voice(marker: i16, frames: usize) -> Vec<i16> {
        let mut noise = Noise::new(marker as u64 + 1);
        let mut pcm: Vec<i16> = (0..frames).map(|_| (noise.next() % 6000) as i16 - 3000).collect();
        pcm[0] = marker;
        pcm
    }

    fn journal_with(segments: &[Vec<i16>]) -> (tempfile::TempDir, SharedJournal) {
        let root = tempfile::tempdir().unwrap();
        let mut j = Journal::create(root.path(), "q", Kind::Dictation, serde_json::Value::Null).unwrap();
        for (i, pcm) in segments.iter().enumerate() {
            j.append(pcm).unwrap();
            if i + 1 < segments.len() {
                j.cut().unwrap();
            }
        }
        j.finish().unwrap();
        (root, Arc::new(Mutex::new(j)))
    }

    type Calls = Arc<Mutex<Vec<(i16, Option<String>)>>>;

    /// Codex as a function of the segment's marker.
    pub(crate) struct FakeRemote<F>(pub F, pub Calls);
    impl<F: FnMut(i16) -> Result<String, CodexError> + Send> Remote for FakeRemote<F> {
        fn transcribe(&mut self, pcm: &[i16], prompt: Option<&str>, _: Duration) -> Result<String, CodexError> {
            self.1.lock().unwrap().push((pcm[0], prompt.map(str::to_owned)));
            (self.0)(pcm[0])
        }
    }
    pub(crate) struct FakeLocal<F>(pub F, pub Calls);
    impl<F: FnMut(i16) -> Result<String> + Send> Local for FakeLocal<F> {
        fn transcribe(&mut self, pcm: &[i16]) -> Result<String> {
            self.1.lock().unwrap().push((pcm[0], None));
            (self.0)(pcm[0])
        }
    }

    pub(crate) fn fast() -> Options {
        Options {
            timeout: Duration::from_secs(5),
            backoff: vec![Duration::from_millis(1), Duration::from_millis(4), Duration::from_millis(10)],
            probe_every: Duration::from_secs(3600),
            unload_after: Duration::from_secs(30),
            prompt_chars: 200,
        }
    }

    #[test]
    fn queue_write_fails_counts_the_segment_and_retry_redoes_it() {
        let (_root, journal) = journal_with(&[voice(1, 16_000)]);
        let dir = lock(&journal).dir().to_owned();
        // The journal can't be replaced: journal.json is a folder now.
        std::fs::remove_file(dir.join("journal.json")).unwrap();
        std::fs::create_dir(dir.join("journal.json")).unwrap();
        let calls = Calls::default();
        let engines = Engines {
            codex: Some(Box::new(FakeRemote(|m| Ok(format!("t{m}")), calls.clone()))),
            local: None,
        };
        let run = Run::start(&journal, engines, fast());
        run.queue.push(0);
        run.queue.finish();
        let events = run.settle();
        assert!(matches!(events.first(), Some(Event::Kept { index: 0, .. })), "{events:?}");
        assert_eq!(events.last(), Some(&Event::Settled { kept: 1 }), "not transcribed on disk: {events:?}");
        // The disk is fine again: retry redoes it.
        std::fs::remove_dir(dir.join("journal.json")).unwrap();
        run.queue.retry();
        let events = run.settle();
        assert!(events.contains(&Event::Text { index: 0, text: "t1".into(), via: Via::Codex }), "{events:?}");
        assert_eq!(events.last(), Some(&Event::Settled { kept: 0 }), "{events:?}");
        let on_disk = Journal::open(&dir).unwrap();
        assert_eq!(on_disk.segments()[0].state, State::Done);
        assert_eq!(on_disk.segments()[0].text.as_deref(), Some("t1"));
    }

    struct Run {
        queue: Queue,
        events: mpsc::Receiver<Event>,
    }
    impl Run {
        fn start(journal: &SharedJournal, engines: Engines, options: Options) -> Self {
            let (tx, events) = mpsc::channel();
            let queue = Queue::start(journal.clone(), engines, options, move |e| {
                let _ = tx.send(e);
            })
            .unwrap();
            Self { queue, events }
        }
        /// Every event up to and including the next Settled.
        fn settle(&self) -> Vec<Event> {
            let mut out = Vec::new();
            loop {
                let e = self.events.recv_timeout(Duration::from_secs(20)).expect("settled in time");
                let done = matches!(e, Event::Settled { .. });
                out.push(e);
                if done {
                    return out;
                }
            }
        }
        fn all(&self, segments: u32) -> Vec<Event> {
            for i in 0..segments {
                self.queue.push(i);
            }
            self.queue.finish();
            self.settle()
        }
    }

    fn text(index: u32, text: &str, via: Via) -> Event {
        Event::Text { index, text: text.into(), via }
    }

    fn calls() -> Calls {
        Arc::new(Mutex::new(Vec::new()))
    }

    #[test]
    fn queue_codex_texts_come_in_order_with_the_previous_text_as_prompt() {
        let long = "word ".repeat(80); // 400 characters
        let mut segments: Vec<_> = (0..5).map(|i| voice(1000 + i, 16_000)).collect();
        segments[3] = vec![3; 32_000]; // silence: no request
        let (_root, journal) = journal_with(&segments);
        let seen = calls();
        let long2 = long.clone();
        let remote = FakeRemote(
            move |m| Ok(if m == 1001 { long2.clone() } else { format!("text {m}") }),
            seen.clone(),
        );
        let run = Run::start(&journal, Engines { codex: Some(Box::new(remote)), local: None }, fast());
        let events = run.all(5);
        assert_eq!(
            events,
            [
                text(0, "text 1000", Via::Codex),
                text(1, &long, Via::Codex),
                text(2, "text 1002", Via::Codex),
                text(3, "", Via::Silence),
                text(4, "text 1004", Via::Codex),
                Event::Settled { kept: 0 },
            ]
        );
        let seen = seen.lock().unwrap().clone();
        let prompts: Vec<_> = seen.iter().map(|(m, p)| (*m, p.clone())).collect();
        assert_eq!(prompts[0], (1000, None));
        assert_eq!(prompts[1], (1001, Some("text 1000".into())));
        let tail = prompts[2].1.clone().unwrap();
        assert!(tail.len() <= 200 && tail.len() >= 150 && long.trim().ends_with(&tail) && tail.starts_with("word"), "{tail:?}");
        // The silent segment is skipped, so segment 4 continues from 2.
        assert_eq!(prompts[3], (1004, Some("text 1002".into())));
        assert_eq!(prompts.len(), 4);
        let j = lock(&journal);
        for s in j.segments() {
            assert_eq!((s.state, s.attempts), (State::Done, if s.index == 3 { 0 } else { 1 }), "{s:?}");
        }
        assert_eq!(j.segments()[3].source.as_deref(), Some("silence"));
        assert_eq!(j.segments()[4].source.as_deref(), Some("codex"));
    }

    #[test]
    fn queue_codex_failing_retries_then_parakeet_marks_it_local() {
        let segments: Vec<_> = (0..3).map(|i| voice(2000 + i, 16_000)).collect();
        let (_root, journal) = journal_with(&segments);
        let (codex_calls, local_calls) = (calls(), calls());
        let remote = FakeRemote(
            |m| if m == 2002 { Ok("back".into()) } else { Err(CodexError::Server(503, "overloaded".into())) },
            codex_calls.clone(),
        );
        let local = FakeLocal(|m| Ok(format!("local {m}")), local_calls.clone());
        let options = Options { probe_every: Duration::ZERO, ..fast() };
        let run = Run::start(&journal, Engines { codex: Some(Box::new(remote)), local: Some(Box::new(local)) }, options);
        let started = Instant::now();
        let events = run.all(3);
        assert_eq!(
            events,
            [
                text(0, "local 2000", Via::Local),
                // Codex is down: one probe, no retries.
                text(1, "local 2001", Via::Local),
                text(2, "back", Via::Codex),
                Event::Settled { kept: 0 },
            ]
        );
        let markers: Vec<_> = codex_calls.lock().unwrap().iter().map(|c| c.0).collect();
        assert_eq!(markers, [2000, 2000, 2000, 2000, 2001, 2002], "a first try and three retries, then probes");
        assert!(started.elapsed() >= Duration::from_millis(15), "backoff waited");
        let j = lock(&journal);
        let s = &j.segments()[0];
        assert_eq!((s.state, s.source.as_deref(), s.attempts), (State::Done, Some("local"), 4));
        assert!(s.error.as_deref().unwrap().contains("503"), "{s:?}");
        assert_eq!(j.segments()[2].source.as_deref(), Some("codex"));
    }

    #[test]
    fn queue_quota_is_not_retried_and_down_codex_is_skipped() {
        let segments: Vec<_> = (0..3).map(|i| voice(3000 + i, 16_000)).collect();
        let (_root, journal) = journal_with(&segments);
        let (codex_calls, local_calls) = (calls(), calls());
        let remote = FakeRemote(|_| Err(CodexError::Quota), codex_calls.clone());
        let local = FakeLocal(|m| Ok(format!("local {m}")), local_calls.clone());
        let run = Run::start(&journal, Engines { codex: Some(Box::new(remote)), local: Some(Box::new(local)) }, fast());
        let events = run.all(3);
        assert_eq!(events.len(), 4);
        assert!(events[..3].iter().all(|e| matches!(e, Event::Text { via: Via::Local, .. })), "{events:?}");
        // One try for the first; the rest go straight to Parakeet (no probe due).
        assert_eq!(codex_calls.lock().unwrap().len(), 1);
        assert_eq!(local_calls.lock().unwrap().len(), 3);
    }

    #[test]
    fn queue_codex_unreachable_through_the_real_client_falls_back() {
        let auth = tempfile::tempdir().unwrap();
        std::fs::write(
            auth.path().join("auth.json"),
            r#"{"tokens":{"access_token":"test-token","account_id":"acct"}}"#,
        )
        .unwrap();
        let paths = AuthPaths { codex: auth.path().join("auth.json"), pi: auth.path().join("none.json") };
        // A port nobody listens on.
        let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let remote = Codex::new(codex::Client::with_url(format!("http://127.0.0.1:{port}/backend-api/transcribe")), paths);
        let (_root, journal) = journal_with(&[voice(4000, 16_000)]);
        let local = FakeLocal(|m| Ok(format!("local {m}")), calls());
        let run = Run::start(&journal, Engines { codex: Some(Box::new(remote)), local: Some(Box::new(local)) }, fast());
        assert_eq!(run.all(1), [text(0, "local 4000", Via::Local), Event::Settled { kept: 0 }]);
        let j = lock(&journal);
        assert_eq!(j.segments()[0].attempts, 4);
        assert!(j.segments()[0].error.as_deref().unwrap().contains("network"), "{:?}", j.segments()[0]);
    }

    #[test]
    fn queue_logged_out_hints_codex_login_and_sends_the_rest_to_parakeet() {
        for refused in [false, true] {
            let segments: Vec<_> = (0..3).map(|i| voice(5000 + i, 16_000)).collect();
            let (_root, journal) = journal_with(&segments);
            let (codex_calls, local_calls) = (calls(), calls());
            let local = FakeLocal(|m| Ok(format!("local {m}")), local_calls.clone());
            let remote: Box<dyn Remote> = if refused {
                Box::new(FakeRemote(|_| Err(CodexError::Unauthorized), codex_calls.clone()))
            } else {
                // The real client with no login at all.
                let none = tempfile::tempdir().unwrap().keep();
                Box::new(Codex::new(
                    codex::Client::with_url("http://127.0.0.1:9/never"),
                    AuthPaths { codex: none.join("a.json"), pi: none.join("b.json") },
                ))
            };
            let run = Run::start(&journal, Engines { codex: Some(remote), local: Some(Box::new(local)) }, fast());
            let events = run.all(3);
            let Event::Login(hint) = &events[0] else { panic!("{events:?}") };
            assert!(hint.contains("codex login"), "{hint}");
            assert_eq!(
                events[1..],
                [
                    text(0, "local 5000", Via::Local),
                    text(1, "local 5001", Via::Local),
                    text(2, "local 5002", Via::Local),
                    Event::Settled { kept: 0 },
                ]
            );
            if refused {
                assert_eq!(codex_calls.lock().unwrap().len(), 1, "no retry, and not asked again");
            }
            assert_eq!(lock(&journal).segments()[0].attempts, 1);
        }
    }

    #[test]
    fn queue_parakeet_missing_keeps_the_audio_and_a_retry_transcribes_it() {
        let segments: Vec<_> = (0..4).map(|i| voice(6000 + i, 16_000)).collect();
        let (_root, journal) = journal_with(&segments);
        let codex_calls = calls();
        let fail = Arc::new(AtomicBool::new(true));
        let f = fail.clone();
        let remote = FakeRemote(
            move |m| {
                if m == 6001 && f.load(Ordering::Relaxed) {
                    Err(CodexError::Network("offline".into()))
                } else {
                    Ok(format!("text {m}"))
                }
            },
            codex_calls.clone(),
        );
        let run = Run::start(&journal, Engines { codex: Some(Box::new(remote)), local: None }, fast());
        let events = run.all(4);
        assert_eq!(events.len(), 5, "{events:?}");
        assert_eq!(events[0], text(0, "text 6000", Via::Codex));
        let Event::Kept { index: 1, error } = &events[1] else { panic!("{events:?}") };
        assert!(error.contains("offline") && error.contains("Parakeet"), "{error}");
        // Codex is down but nothing else can do it: one try each, which works.
        assert_eq!(events[2..], [text(2, "text 6002", Via::Codex), text(3, "text 6003", Via::Codex), Event::Settled { kept: 1 }]);
        {
            let j = lock(&journal);
            assert_eq!(j.segments()[1].state, State::Kept);
            assert_eq!(j.read_segment(1).unwrap(), segments[1], "the audio is kept");
            let reopened = Journal::open(j.dir()).unwrap();
            assert_eq!(reopened.segments()[1].state, State::Kept);
        }

        fail.store(false, Ordering::Relaxed);
        run.queue.retry();
        assert_eq!(run.settle(), [text(1, "text 6001", Via::Codex), Event::Settled { kept: 0 }]);
        let last = codex_calls.lock().unwrap().last().cloned().unwrap();
        assert_eq!(last, (6001, Some("text 6000".into())), "the retry continues from the segment before");
        assert!(lock(&journal).segments().iter().all(|s| s.state == State::Done));
    }

    #[test]
    fn queue_parakeet_failing_or_panicking_keeps_and_text_stays_in_order() {
        let segments: Vec<_> = (0..3).map(|i| voice(7000 + i, 16_000)).collect();
        let (_root, journal) = journal_with(&segments);
        let remote = FakeRemote(|_| Err(CodexError::Timeout), calls());
        let local = FakeLocal(
            |m| match m {
                7000 => bail!("model damaged"),
                7001 => panic!("native crash"),
                _ => Ok(format!("local {m}")),
            },
            calls(),
        );
        let run = Run::start(&journal, Engines { codex: Some(Box::new(remote)), local: Some(Box::new(local)) }, fast());
        let events = run.all(3);
        assert!(matches!(&events[0], Event::Kept { index: 0, error } if error.contains("model damaged")), "{events:?}");
        assert!(matches!(&events[1], Event::Kept { index: 1, error } if error.contains("unexpectedly")), "{events:?}");
        assert_eq!(events[2..], [text(2, "local 7002", Via::Local), Event::Settled { kept: 2 }]);
    }

    #[test]
    fn queue_resumes_a_segment_left_mid_upload() {
        let segments: Vec<_> = (0..3).map(|i| voice(8000 + i, 16_000)).collect();
        let (_root, journal) = journal_with(&segments);
        {
            // A crash: segment 0 done, 1 was uploading, 2 with Parakeet.
            let mut j = lock(&journal);
            j.update(0, |s| {
                s.state = State::Done;
                s.text = Some("before".into());
                s.source = Some("local".into());
            })
            .unwrap();
            j.update(1, |s| {
                s.state = State::Codex;
                s.attempts = 1;
            })
            .unwrap();
            j.set_state(2, State::Local).unwrap();
        }
        let seen = calls();
        let remote = FakeRemote(|m| Ok(format!("text {m}")), seen.clone());
        let run = Run::start(&journal, Engines { codex: Some(Box::new(remote)), local: None }, fast());
        assert_eq!(
            run.all(3),
            [text(0, "before", Via::Local), text(1, "text 8001", Via::Codex), text(2, "text 8002", Via::Codex), Event::Settled { kept: 0 }]
        );
        assert_eq!(seen.lock().unwrap()[0], (8001, Some("before".into())));
        assert_eq!(lock(&journal).segments()[1].attempts, 2);
    }

    #[test]
    fn queue_tail_and_silence() {
        assert_eq!(tail("  short  ", 200), "short");
        assert_eq!(tail("aaaa bbbb cccc", 7), "cccc");
        assert_eq!(tail("ääääääääää", 3), "äää");
        assert!(silent(&[0; 16_000]));
        assert!(silent(&[50; 16_000]), "-56 dBFS hum");
        assert!(silent(&voice(1, 1_000)), "under 100 ms");
        let mut quiet_word = vec![0i16; 16_000];
        quiet_word[8_000..8_160].fill(200);
        assert!(!silent(&quiet_word), "one 10 ms frame at -44 dBFS counts");
    }
}
