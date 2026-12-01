//! One memo's recording session, from the microphone to its last word: the
//! voice crate's [`Session`] plus what the page shows of it. A take lives in
//! the service while it records, while its audio is saved as a memo, and
//! until every segment has its text (a memo with kept segments keeps its
//! take, so Try again has a session to retry in).
use std::{collections::BTreeMap, sync::mpsc, time::Duration};
use zend_voice::{
    long::{Event, Session},
    recorder::{EndReason, lock},
};

use super::Idea;

pub struct Take {
    pub session: Session,
    /// The memo this becomes (reserved before the first sound), and when.
    pub memo: String,
    pub created: i64,
    /// Each segment's words, by its place in the recording.
    pub texts: BTreeMap<u32, String>,
    /// Segments no engine could transcribe, with why.
    pub kept: BTreeMap<u32, String>,
    /// Set when Codex asked for a login.
    pub login: Option<String>,
    /// Time left, once the recording nears its limit.
    pub warning: Option<Duration>,
    /// Samples the microphone lost because the computer fell behind.
    pub dropped: u64,
    pub ended: Option<EndReason>,
    /// Every segment has text or is kept; set by `Settled`.
    pub settled: Option<u32>,
    /// The memo and its WAV are on disk (`save` delivered them).
    pub saved: bool,
    pub save: Option<mpsc::Receiver<Result<Idea, String>>>,
    /// The recording the page started just now (it reports its state).
    pub primary: bool,
    /// The memo was written with its final words (or why not).
    pub finalized: bool,
}

impl Take {
    pub fn new(session: Session, memo: String, created: i64) -> Self {
        Self {
            session,
            memo,
            created,
            texts: BTreeMap::new(),
            kept: BTreeMap::new(),
            login: None,
            warning: None,
            dropped: 0,
            ended: None,
            settled: None,
            saved: false,
            save: None,
            primary: false,
            finalized: false,
        }
    }

    /// Take what the session has told. True when the words changed.
    pub fn drain(&mut self) -> bool {
        let mut changed = false;
        while let Some(event) = self.session.poll() {
            match event {
                Event::Text { index, text, .. } => {
                    self.kept.remove(&index);
                    self.texts.insert(index, text);
                    changed = true;
                }
                Event::Kept { index, error } => {
                    self.kept.insert(index, error);
                }
                Event::Login(hint) => self.login = Some(hint),
                Event::Warning { remaining } => self.warning = Some(remaining),
                Event::Dropped(n) => self.dropped = n,
                Event::Ended { reason, .. } => self.ended = Some(reason),
                Event::Settled { kept } => self.settled = Some(kept),
                Event::Error(e) => {
                    // (A note, not a verdict: the recording goes on.)
                    self.kept.entry(u32::MAX).or_insert(e);
                }
                Event::Cut { .. } => {}
            }
        }
        changed
    }

    /// The words so far, in the order they were said.
    pub fn text(&self) -> String {
        join(self.texts.values().map(String::as_str))
    }

    /// The words the journal holds: the truth once every segment is done.
    pub fn journal_text(&self) -> String {
        let journal = self.session.journal();
        let journal = lock(&journal);
        join(journal.segments().iter().filter_map(|s| s.text.as_deref()))
    }

    /// Still transcribing, or its memo not yet saved.
    pub fn busy(&self) -> bool {
        !(self.saved && self.settled.is_some())
    }

    /// Why a segment has no words, for the memo's record.
    pub fn why(&self) -> String {
        self.login
            .clone()
            .or_else(|| self.kept.values().next().cloned())
            .unwrap_or_else(|| "Transcription didn't finish".into())
    }
}

fn join<'a>(parts: impl Iterator<Item = &'a str>) -> String {
    parts.map(str::trim).filter(|t| !t.is_empty()).collect::<Vec<_>>().join(" ")
}
