//! A long recording: a writer thread drains a [Source] every <=100 ms,
//! resamples to 16 kHz, appends to the [Journal]'s open segment, cuts where
//! the [Segmenter] says, and fsyncs every second. Memory stays bounded for any
//! length: nothing but the current 30 s segment's energies and a few buffers
//! is held. The journal is shared, so a transcription queue can mark segments
//! while the recording goes on.
use crate::{
    journal::{self, Journal},
    resample,
    segment::Segmenter,
};
use anyhow::{Result, anyhow, bail};
use std::{
    sync::{
        Arc, Mutex, MutexGuard,
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc,
    },
    thread::JoinHandle,
    time::{Duration, Instant},
};

/// Mono audio for a recorder: the microphone through the ring, or a test
/// source that delivers as fast as the test wants.
pub trait Source: Send {
    fn rate(&self) -> u32;
    /// Append what is available now (mono, -1..1) to "out". Samples read in
    /// the call that returns [Status::Ended] are still recorded.
    fn read(&mut self, out: &mut Vec<f32>) -> Status;
    /// Samples lost so far because the writer fell behind.
    fn dropped(&self) -> u64 {
        0
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Live,
    Ended(EndReason),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EndReason {
    /// [Recorder::stop].
    Stopped,
    /// The source had no more (a test source, or the stream was closed).
    SourceEnded,
    /// The microphone reported an error (unplugged).
    DeviceLost,
    /// [Options::limit] reached.
    Limit,
    /// Writing to disk failed; an [Event::Error] says why.
    Failed,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    /// Segment "index" is closed and durable, "frames" long at 16 kHz.
    Cut { index: u32, frames: u64 },
    /// RMS of the latest audio, 0..1.
    Level(f32),
    /// The source has lost this many samples in all (at its own rate).
    Dropped(u64),
    /// The last event: the journal is finished (or the error is final).
    Ended { reason: EndReason },
    Error(String),
}

#[derive(Debug, Clone)]
pub struct Options {
    /// Stop on its own after this much audio.
    pub limit: Option<Duration>,
    /// How often appended audio is fsynced.
    pub sync_every: Duration,
    /// How long the writer waits when little audio is there (<= 100 ms).
    pub drain_every: Duration,
}
impl Default for Options {
    fn default() -> Self {
        Self {
            limit: None,
            sync_every: Duration::from_secs(1),
            drain_every: Duration::from_millis(50),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Outcome {
    pub reason: EndReason,
    /// 16 kHz frames recorded.
    pub frames: u64,
    /// Samples the source lost (at its own rate).
    pub dropped: u64,
}

pub type SharedJournal = Arc<Mutex<Journal>>;

/// Lock a shared journal; a panic elsewhere doesn't make it unusable.
pub fn lock(journal: &SharedJournal) -> MutexGuard<'_, Journal> {
    journal.lock().unwrap_or_else(|e| e.into_inner())
}

/// Level events waiting at most; the rest are skipped, so an unread channel
/// stays small. Every other event is rare (a cut is at least 8 s apart).
const LEVELS_QUEUED: usize = 4;

/// The writer is gone: no more events.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Closed;

/// The recorder's events. Move it to the thread that handles them.
pub struct Events {
    rx: mpsc::Receiver<Event>,
    levels: Arc<AtomicUsize>,
}
impl Events {
    fn seen(&self, event: Event) -> Event {
        if matches!(event, Event::Level(_)) {
            self.levels.fetch_sub(1, Ordering::Relaxed);
        }
        event
    }
    pub fn recv(&self) -> Option<Event> {
        self.rx.recv().ok().map(|e| self.seen(e))
    }
    pub fn recv_timeout(&self, timeout: Duration) -> Option<Event> {
        self.rx.recv_timeout(timeout).ok().map(|e| self.seen(e))
    }
    pub fn try_recv(&self) -> Option<Event> {
        self.rx.try_recv().ok().map(|e| self.seen(e))
    }
    /// As [recv_timeout](Self::recv_timeout), but `Err` once the writer is
    /// gone and every event is read (also when it died without [Event::Ended]).
    pub fn wait(&self, timeout: Duration) -> Result<Option<Event>, Closed> {
        match self.rx.recv_timeout(timeout) {
            Ok(e) => Ok(Some(self.seen(e))),
            Err(mpsc::RecvTimeoutError::Timeout) => Ok(None),
            Err(mpsc::RecvTimeoutError::Disconnected) => Err(Closed),
        }
    }
}
impl Iterator for Events {
    type Item = Event;
    fn next(&mut self) -> Option<Event> {
        self.recv()
    }
}

struct Emit {
    tx: mpsc::Sender<Event>,
    levels: Arc<AtomicUsize>,
}
impl Emit {
    fn send(&self, event: Event) {
        let _ = self.tx.send(event);
    }
    fn level(&self, level: f32) {
        if self.levels.load(Ordering::Relaxed) < LEVELS_QUEUED {
            self.levels.fetch_add(1, Ordering::Relaxed);
            if self.tx.send(Event::Level(level)).is_err() {
                self.levels.fetch_sub(1, Ordering::Relaxed);
            }
        }
    }
}

pub struct Recorder {
    journal: SharedJournal,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<Result<Outcome>>>,
    events: Option<Events>,
}

impl Recorder {
    /// Record "source" into "journal" (created, not finished) until stopped,
    /// the source ends, or the limit.
    pub fn start(journal: Journal, source: impl Source + 'static, options: Options) -> Result<Self> {
        if !journal.is_open() {
            bail!("This recording takes no more audio")
        }
        let journal = Arc::new(Mutex::new(journal));
        let stop = Arc::new(AtomicBool::new(false));
        let (tx, rx) = mpsc::channel();
        let levels = Arc::new(AtomicUsize::new(0));
        let emit = Emit { tx, levels: levels.clone() };
        let thread = {
            let journal = journal.clone();
            let stop = stop.clone();
            std::thread::Builder::new()
                .name("voice-writer".into())
                .spawn(move || {
                    let mut source = source;
                    let mut told = 0;
                    let result = write(&journal, &mut source, &stop, &options, &emit, &mut told);
                    // However it ended (the limit, a failed write), the
                    // final count of lost samples is told before the end.
                    if source.dropped() != told {
                        emit.send(Event::Dropped(source.dropped()));
                    }
                    let reason = match &result {
                        Ok(outcome) => outcome.reason,
                        Err(e) => {
                            emit.send(Event::Error(format!("{e:#}")));
                            EndReason::Failed
                        }
                    };
                    emit.send(Event::Ended { reason });
                    result
                })?
        };
        Ok(Self {
            journal,
            stop,
            thread: Some(thread),
            events: Some(Events { rx, levels }),
        })
    }

    /// The events, once.
    pub fn events(&mut self) -> Option<Events> {
        self.events.take()
    }

    pub fn journal(&self) -> SharedJournal {
        self.journal.clone()
    }

    /// The writer has ended (stopped, source ended, limit, failure).
    pub fn is_finished(&self) -> bool {
        self.thread.as_ref().is_none_or(|t| t.is_finished())
    }

    /// Stop and wait: on return the last segment is closed and durable and
    /// the journal is finished.
    pub fn stop(mut self) -> Result<Outcome> {
        self.stop.store(true, Ordering::Release);
        self.join()
    }

    /// Wait for the recording to end on its own.
    pub fn wait(mut self) -> Result<Outcome> {
        self.join()
    }

    fn join(&mut self) -> Result<Outcome> {
        let Some(thread) = self.thread.take() else {
            bail!("Recorder already joined")
        };
        thread
            .join()
            .map_err(|_| anyhow!("Recording stopped unexpectedly. Its audio is kept."))?
    }
}

impl Drop for Recorder {
    fn drop(&mut self) {
        if self.thread.is_some() {
            self.stop.store(true, Ordering::Release);
            let _ = self.join();
        }
    }
}

fn to_pcm(samples: &[f32], out: &mut Vec<i16>) {
    out.clear();
    out.extend(
        samples
            .iter()
            .map(|s| (s * 32768.0).round().clamp(-32768.0, 32767.0) as i16),
    );
}

struct Writer<'a> {
    journal: &'a SharedJournal,
    emit: &'a Emit,
    segmenter: Segmenter,
    pcm: Vec<i16>,
    /// 16 kHz frames recorded, and where the open segment starts.
    frames: u64,
    segment_start: u64,
    limit: Option<u64>,
}

impl Writer<'_> {
    /// Record 16 kHz audio; true once the limit is reached.
    fn feed(&mut self, samples: &[f32]) -> Result<bool> {
        let room = self.limit.map_or(u64::MAX, |l| l - self.frames);
        let take = (samples.len() as u64).min(room) as usize;
        to_pcm(&samples[..take], &mut self.pcm);
        if !self.pcm.is_empty() {
            let mut journal = lock(self.journal);
            journal.append(&self.pcm)?;
            self.frames += self.pcm.len() as u64;
            for cut in self.segmenter.push(&self.pcm) {
                let at = cut - self.segment_start;
                match journal.cut_at(at) {
                    Ok(Some(index)) => {
                        self.segment_start = cut;
                        self.emit.send(Event::Cut { index, frames: at });
                        // Cut, but the folder's fsync failed: said, not fatal.
                        if let Some(warning) = journal.take_warning() {
                            self.emit.send(Event::Error(warning));
                        }
                    }
                    Ok(None) => {}
                    // Not fatal: the audio stays in the open segment, which
                    // is cut at the next chance.
                    Err(e) => self.emit.send(Event::Error(format!("Could not cut a segment: {e:#}"))),
                }
            }
        }
        Ok(self.limit.is_some_and(|l| self.frames >= l))
    }
}

/// `dropped`: the lost samples told so far.
fn write(
    journal: &SharedJournal,
    source: &mut impl Source,
    stop: &AtomicBool,
    options: &Options,
    emit: &Emit,
    dropped: &mut u64,
) -> Result<Outcome> {
    let rate = source.rate();
    let mut resampler = resample::Stream::new(rate, journal::RATE)?;
    let mut writer = Writer {
        journal,
        emit,
        segmenter: Segmenter::new(journal::RATE),
        pcm: Vec::new(),
        frames: 0,
        segment_start: 0,
        limit: options
            .limit
            .map(|l| (l.as_secs_f64() * journal::RATE as f64) as u64),
    };
    let little = (rate / 10) as usize;
    let mut input = Vec::with_capacity(rate as usize);
    let mut resampled = Vec::with_capacity(rate as usize);
    let mut last_sync = Instant::now();
    let reason = loop {
        // Seen before reading: a stop takes everything read in this round.
        let stopping = stop.load(Ordering::Acquire);
        input.clear();
        let status = source.read(&mut input);
        if !input.is_empty() {
            let energy = input.iter().map(|s| s * s).sum::<f32>() / input.len() as f32;
            emit.level(energy.sqrt());
            resampled.clear();
            resampler.push(&input, &mut resampled)?;
            if writer.feed(&resampled)? {
                break EndReason::Limit;
            }
        }
        if source.dropped() != *dropped {
            *dropped = source.dropped();
            emit.send(Event::Dropped(*dropped));
        }
        if last_sync.elapsed() >= options.sync_every {
            lock(journal).sync()?;
            last_sync = Instant::now();
        }
        if stopping {
            break EndReason::Stopped;
        }
        if let Status::Ended(reason) = status {
            break reason;
        }
        if input.len() < little {
            std::thread::sleep(options.drain_every.min(Duration::from_millis(100)));
        }
    };
    if reason != EndReason::Limit {
        resampled.clear();
        resampler.finish(&mut resampled)?;
        writer.feed(&resampled)?;
    }
    let frames = writer.frames;
    let mut journal = lock(journal);
    let last = journal.finish()?;
    if let Some(index) = last {
        emit.send(Event::Cut {
            index,
            frames: frames - writer.segment_start,
        });
    }
    Ok(Outcome {
        reason,
        frames,
        dropped: source.dropped(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        journal::{Kind, State},
        ring,
        segment::tests::{Noise, speech},
    };

    /// A test source: all of "data", in pieces of random size, as fast as
    /// the writer reads.
    struct Chunks {
        data: Vec<f32>,
        at: usize,
        rate: u32,
        noise: Noise,
    }
    impl Chunks {
        fn new(data: Vec<f32>, rate: u32) -> Self {
            Self { data, at: 0, rate, noise: Noise::new(9) }
        }
    }
    impl Source for Chunks {
        fn rate(&self) -> u32 {
            self.rate
        }
        fn read(&mut self, out: &mut Vec<f32>) -> Status {
            let n = self.noise.range(1, self.rate as usize / 5).min(self.data.len() - self.at);
            out.extend_from_slice(&self.data[self.at..self.at + n]);
            self.at += n;
            if self.at == self.data.len() {
                Status::Ended(EndReason::SourceEnded)
            } else {
                Status::Live
            }
        }
    }

    fn as_f32(pcm: &[i16]) -> Vec<f32> {
        pcm.iter().map(|&s| f32::from(s) / 32768.0).collect()
    }

    fn fast() -> Options {
        Options {
            drain_every: Duration::from_millis(1),
            ..Options::default()
        }
    }

    #[test]
    fn recorder_journal_keeps_every_sample_in_order() {
        let root = tempfile::tempdir().unwrap();
        let (pcm, _) = speech(95, (3_000, 9_000), (700, 1_600), 40.0, 3);
        let journal = Journal::create(root.path(), "r1", Kind::Dictation, serde_json::Value::Null).unwrap();
        let mut recorder = Recorder::start(journal, Chunks::new(as_f32(&pcm), 16_000), fast()).unwrap();
        let events: Vec<_> = recorder.events().unwrap().collect();
        let outcome = recorder.wait().unwrap();
        assert_eq!(outcome, Outcome { reason: EndReason::SourceEnded, frames: pcm.len() as u64, dropped: 0 });

        let cuts: Vec<_> = events.iter().filter_map(|e| match e {
            Event::Cut { index, frames } => Some((*index, *frames)),
            _ => None,
        }).collect();
        assert!(cuts.len() >= 6, "{events:?}");
        assert!(cuts.iter().enumerate().all(|(i, (index, _))| *index == i as u32), "{cuts:?}");
        assert_eq!(events.last(), Some(&Event::Ended { reason: EndReason::SourceEnded }));
        assert!(events.iter().any(|e| matches!(e, Event::Level(l) if *l > 0.0)));

        let dir = root.path().join("r1");
        let journal = Journal::open(&dir).unwrap();
        assert!(journal.record().finished);
        assert_eq!(journal.segments().len(), cuts.len());
        let mut joined = Vec::new();
        for (s, (index, frames)) in journal.segments().iter().zip(&cuts) {
            assert_eq!((s.index, s.frames, s.state), (*index, *frames, State::Pending));
            joined.extend(journal.read_segment(s.index).unwrap());
        }
        assert!(joined == pcm, "the segments put together are the recording, sample for sample");
    }

    #[test]
    fn recorder_resamples_a_ring_and_stop_is_durable() {
        let root = tempfile::tempdir().unwrap();
        let (mut producer, source) = ring::channel(48_000, 48_000);
        let journal = Journal::create(root.path(), "r2", Kind::Memo, serde_json::json!({"memo": 1})).unwrap();
        let mut recorder = Recorder::start(journal, source, Options::default()).unwrap();
        let events = recorder.events().unwrap();
        // 12 s of a 440 Hz tone in 10 ms buffers, as a callback would, as fast
        // as the ring takes them.
        let tone: Vec<f32> = (0..48_000 * 12)
            .map(|i| 0.3 * (std::f32::consts::TAU * 440.0 * i as f32 / 48_000.0).sin())
            .collect();
        for buffer in tone.chunks(480) {
            while producer.slots() < buffer.len() {
                std::thread::sleep(Duration::from_millis(1));
            }
            assert_eq!(producer.push(buffer), buffer.len());
        }
        // Let the writer catch up, then stop with the producer still alive.
        while lock(&recorder.journal()).frames() < 190_000 {
            std::thread::sleep(Duration::from_millis(5));
        }
        let journal = recorder.journal();
        let outcome = recorder.stop().unwrap();
        assert_eq!(outcome, Outcome { reason: EndReason::Stopped, frames: 192_000, dropped: 0 });
        assert!(lock(&journal).record().finished);

        let reopened = Journal::open(&root.path().join("r2")).unwrap();
        assert!(reopened.record().finished);
        assert_eq!(reopened.record().meta["memo"], 1);
        assert_eq!(reopened.segments().iter().map(|s| s.frames).sum::<u64>(), 192_000);
        let audio = reopened.read_segment(reopened.segments().last().unwrap().index).unwrap();
        let peak = audio.iter().map(|s| s.unsigned_abs()).max().unwrap();
        assert!((9_000..10_500).contains(&peak), "{peak}");
        let all: Vec<_> = events.collect();
        assert_eq!(all.last(), Some(&Event::Ended { reason: EndReason::Stopped }));
    }

    #[test]
    fn recorder_limit_lost_device_and_drops() {
        let root = tempfile::tempdir().unwrap();
        let (pcm, _) = speech(20, (3_000, 9_000), (700, 1_600), 40.0, 4);
        let journal = Journal::create(root.path(), "limit", Kind::Dictation, serde_json::Value::Null).unwrap();
        let recorder = Recorder::start(
            journal,
            Chunks::new(as_f32(&pcm), 16_000),
            Options { limit: Some(Duration::from_secs(10)), ..fast() },
        )
        .unwrap();
        assert_eq!(recorder.wait().unwrap().frames, 160_000);
        let j = Journal::open(&root.path().join("limit")).unwrap();
        assert_eq!(j.segments().iter().map(|s| s.frames).sum::<u64>(), 160_000);

        // The device goes away: what came before is kept, and drops are told.
        let (mut producer, source) = ring::channel(16_000, 1_000);
        assert_eq!(producer.push(&[0.25; 1_500]), 1_000);
        producer.failure().fail();
        let journal = Journal::create(root.path(), "lost", Kind::Dictation, serde_json::Value::Null).unwrap();
        let mut recorder = Recorder::start(journal, source, fast()).unwrap();
        let events: Vec<_> = recorder.events().unwrap().collect();
        let outcome = recorder.wait().unwrap();
        assert_eq!(outcome, Outcome { reason: EndReason::DeviceLost, frames: 1_000, dropped: 500 });
        assert!(events.contains(&Event::Dropped(500)), "{events:?}");
        assert!(events.contains(&Event::Cut { index: 0, frames: 1_000 }), "{events:?}");
        assert_eq!(events.last(), Some(&Event::Ended { reason: EndReason::DeviceLost }));
    }

    /// A second of sound at each read; after the first, `lost` samples
    /// were dropped.
    struct Lossy {
        lost: u64,
        read: bool,
    }
    impl Source for Lossy {
        fn rate(&self) -> u32 {
            16_000
        }
        fn read(&mut self, out: &mut Vec<f32>) -> Status {
            out.extend(std::iter::repeat_n(0.1, 16_000));
            self.read = true;
            Status::Live
        }
        fn dropped(&self) -> u64 {
            if self.read { self.lost } else { 0 }
        }
    }

    #[test]
    fn recorder_dropped_count_is_told_when_the_limit_ends_it() {
        let root = tempfile::tempdir().unwrap();
        let journal = Journal::create(root.path(), "lossy", Kind::Dictation, serde_json::Value::Null).unwrap();
        let options = Options { limit: Some(Duration::from_millis(500)), ..fast() };
        let mut recorder = Recorder::start(journal, Lossy { lost: 480, read: false }, options).unwrap();
        let events: Vec<_> = recorder.events().unwrap().collect();
        let outcome = recorder.wait().unwrap();
        assert_eq!(outcome, Outcome { reason: EndReason::Limit, frames: 8_000, dropped: 480 });
        let told = events.iter().rposition(|e| matches!(e, Event::Dropped(_)));
        let ended = events.iter().position(|e| matches!(e, Event::Ended { .. })).unwrap();
        assert!(told.is_some_and(|t| t < ended && events[t] == Event::Dropped(480)), "the dropped count before Ended: {events:?}");
    }

    #[test]
    fn recorder_unread_events_stay_few() {
        let root = tempfile::tempdir().unwrap();
        let (pcm, _) = speech(40, (3_000, 9_000), (700, 1_600), 40.0, 6);
        let journal = Journal::create(root.path(), "quiet", Kind::Dictation, serde_json::Value::Null).unwrap();
        let mut recorder = Recorder::start(journal, Chunks::new(as_f32(&pcm), 16_000), fast()).unwrap();
        let events = recorder.events().unwrap();
        recorder.wait().unwrap();
        let levels = events.filter(|e| matches!(e, Event::Level(_))).count();
        assert!(levels <= LEVELS_QUEUED, "{levels}");
    }

    fn resident_kb() -> u64 {
        std::fs::read_to_string("/proc/self/status")
            .ok()
            .and_then(|s| s.lines().find(|l| l.starts_with("VmRSS:"))?.split_whitespace().nth(1)?.parse().ok())
            .unwrap_or(0)
    }

    /// 30 minutes at 48 kHz through ring, writer, resampler, segmenter and
    /// journal, as fast as it goes. Heavy: run with --run-ignored.
    #[test]
    #[ignore]
    fn recorder_thirty_minute_stream_keeps_memory_flat() {
        let root = tempfile::tempdir().unwrap();
        let (pcm, _) = speech(60, (3_000, 9_000), (700, 1_600), 40.0, 8);
        let minute = as_f32(&pcm);
        let (mut producer, source) = ring::channel(48_000, 48_000 * 5);
        let journal = Journal::create(root.path(), "long", Kind::Dictation, serde_json::Value::Null).unwrap();
        let mut recorder = Recorder::start(journal, source, fast()).unwrap();
        let events = recorder.events().unwrap();
        let reader = std::thread::spawn(move || events.filter(|e| matches!(e, Event::Cut { .. })).count());
        let before = resident_kb();
        let mut peak = before;
        let mut buffer = Vec::with_capacity(480);
        for i in 0..30 * 60 * 48_000usize {
            // 16 kHz speech, each sample three times: 48 kHz.
            buffer.push(minute[(i / 3) % minute.len()]);
            if buffer.len() == 480 {
                while producer.slots() < 480 {
                    std::thread::sleep(Duration::from_micros(200));
                }
                producer.push(&buffer);
                buffer.clear();
            }
            if i % (48_000 * 60) == 0 {
                peak = peak.max(resident_kb());
            }
        }
        drop(producer);
        let outcome = recorder.wait().unwrap();
        let cuts = reader.join().unwrap();
        peak = peak.max(resident_kb());
        eprintln!("rss before {before} kB, peak {peak} kB, {cuts} segments, {outcome:?}");
        assert_eq!(outcome.frames, 30 * 60 * 16_000);
        assert_eq!(outcome.dropped, 0);
        assert!(cuts >= 60, "{cuts}");
        assert!(peak - before < 20 * 1024, "resident memory grew by {} kB", peak - before);
    }
}
