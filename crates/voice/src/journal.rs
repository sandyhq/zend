//! A recording on disk, durable while it records: `<root>/<id>/journal.json`
//! plus one raw PCM file per segment (`seg-NNNN.pcm`, s16le mono at
//! [`RATE`]). The open segment's PCM file is the truth for its length: after a
//! crash every whole frame in it is recovered. `journal.json` is only ever
//! replaced whole (temporary file, fsync, rename, fsync of the folder), so a
//! torn write leaves the previous version.
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use std::{
    fs::{File, OpenOptions},
    io::{Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
};

/// Every journal stores 16 kHz mono, the model's input.
pub const RATE: u32 = 16_000;
pub const VERSION: u32 = 1;
const FILE: &str = "journal.json";
const TMP: &str = "journal.json.tmp";
const FRAME_BYTES: u64 = 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Dictation,
    Memo,
}

/// Where a segment is. `Open` is the one being recorded into; the writer owns
/// it. The rest belong to the transcription queue.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum State {
    Open,
    Pending,
    Codex,
    Done,
    Local,
    Kept,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Segment {
    pub index: u32,
    pub file: String,
    /// Whole frames. For the open segment this lags its PCM file until the
    /// segment is cut; recovery reads the file instead.
    pub frames: u64,
    pub state: State,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default)]
    pub attempts: u32,
    /// Its text reached the person (a dictation's draft): set by the owner
    /// through [`Journal::deliver`]. A dictation with a segment not delivered
    /// is offered again ([`unfinished`]) and never swept by retention.
    /// Absent in journals before it: false.
    #[serde(default, skip_serializing_if = "is_false")]
    pub delivered: bool,
}

fn is_false(b: &bool) -> bool {
    !*b
}

/// `journal.json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Record {
    pub version: u32,
    pub id: String,
    pub kind: Kind,
    /// Unix time in milliseconds.
    pub created_at: u64,
    pub rate: u32,
    /// The owner's, opaque here (e.g. the composer target).
    #[serde(default)]
    pub meta: serde_json::Value,
    /// Recording ended cleanly (stop, limit, source ended). Segments may still
    /// wait for transcription.
    pub finished: bool,
    pub segments: Vec<Segment>,
}

/// A journal [`unfinished`] found: interrupted, with segments not done, or a
/// dictation with segments not delivered.
#[derive(Debug, Clone)]
pub struct Summary {
    pub dir: PathBuf,
    /// As on disk, except that an open segment's `frames` is what its PCM
    /// file holds (what [`Journal::open`] would recover).
    pub record: Record,
}
impl Summary {
    pub fn frames(&self) -> u64 {
        self.record.segments.iter().map(|s| s.frames).sum()
    }
}

pub struct Journal {
    dir: PathBuf,
    record: Record,
    /// The open segment's file, read + append.
    open: Option<File>,
    /// Frames written to the open segment's file.
    open_frames: u64,
    unsynced: bool,
    /// A write that took effect but whose folder fsync failed (see
    /// [`Journal::take_warning`]).
    warning: Option<String>,
}

/// An id that sorts by creation time.
pub fn new_id() -> String {
    static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    format!("{:013}-{}-{n}", now_ms(), std::process::id())
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

fn segment_file(index: u32) -> String {
    format!("seg-{index:04}.pcm")
}

// A test seam: the next this many folder fsyncs on this thread fail (EIO).
#[cfg(test)]
thread_local! {
    pub(crate) static FAIL_DIR_SYNC: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

fn sync_dir(dir: &Path) -> Result<()> {
    #[cfg(test)]
    if FAIL_DIR_SYNC.with(|n| n.get() > 0 && { n.set(n.get() - 1); true }) {
        return Err(std::io::Error::other("Input/output error (injected)").into());
    }
    #[cfg(unix)]
    File::open(dir)?.sync_all()?;
    #[cfg(not(unix))]
    let _ = dir;
    Ok(())
}

fn open_pcm(path: &Path, create: bool) -> Result<File> {
    OpenOptions::new()
        .read(true)
        .append(true)
        .create(create)
        .open(path)
        .with_context(|| format!("Could not open {}", path.display()))
}

fn whole_frames(path: &Path) -> u64 {
    std::fs::metadata(path).map_or(0, |m| m.len() / FRAME_BYTES)
}

fn read_record(dir: &Path) -> Result<Record> {
    let bytes = std::fs::read(dir.join(FILE))
        .with_context(|| format!("No journal in {}", dir.display()))?;
    let record: Record = serde_json::from_slice(&bytes)
        .with_context(|| format!("Damaged journal in {}", dir.display()))?;
    ensure!(record.version <= VERSION, "Journal from a newer Zend");
    ensure!(record.rate == RATE, "Unsupported journal rate {}", record.rate);
    Ok(record)
}

fn read_frames(path: &Path, frames: u64) -> Result<Vec<i16>> {
    let mut bytes = Vec::with_capacity((frames * FRAME_BYTES) as usize);
    File::open(path)
        .with_context(|| format!("Could not open {}", path.display()))?
        .take(frames * FRAME_BYTES)
        .read_to_end(&mut bytes)?;
    Ok(bytes
        .chunks_exact(FRAME_BYTES as usize)
        .map(|b| i16::from_le_bytes([b[0], b[1]]))
        .collect())
}

impl Journal {
    /// A new recording in `<root>/<id>`, its first segment open.
    pub fn create(root: &Path, id: &str, kind: Kind, meta: serde_json::Value) -> Result<Self> {
        ensure!(
            !id.is_empty()
                && id
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
                && !id.starts_with('.'),
            "Bad journal id {id:?}"
        );
        std::fs::create_dir_all(root)?;
        let dir = root.join(id);
        std::fs::create_dir(&dir)
            .with_context(|| format!("Could not create {}", dir.display()))?;
        let file = segment_file(0);
        let open = open_pcm(&dir.join(&file), true)?;
        let mut journal = Self {
            record: Record {
                version: VERSION,
                id: id.to_owned(),
                kind,
                created_at: now_ms(),
                rate: RATE,
                meta,
                finished: false,
                segments: vec![Segment {
                    index: 0,
                    file,
                    frames: 0,
                    state: State::Open,
                    text: None,
                    source: None,
                    error: None,
                    attempts: 0,
                    delivered: false,
                }],
            },
            dir,
            open: Some(open),
            open_frames: 0,
            unsynced: false,
            warning: None,
        };
        journal.write()?;
        sync_dir(root)?;
        Ok(journal)
    }

    /// Reopen a journal, e.g. after a crash. An open segment becomes pending
    /// with every whole frame its file holds (an empty one is dropped); the
    /// journal takes no more audio.
    pub fn open(dir: &Path) -> Result<Self> {
        let mut record = read_record(dir)?;
        let _ = std::fs::remove_file(dir.join(TMP));
        let before = record.clone();
        record.segments.retain_mut(|s| {
            let on_disk = whole_frames(&dir.join(&s.file));
            if s.state == State::Open {
                s.frames = on_disk;
                s.state = State::Pending;
                if on_disk == 0 {
                    let _ = std::fs::remove_file(dir.join(&s.file));
                    return false;
                }
            } else {
                // A closed segment was fsynced before it was recorded as
                // closed; never read past what its file holds.
                s.frames = s.frames.min(on_disk);
            }
            true
        });
        let mut journal = Self {
            dir: dir.to_owned(),
            record,
            open: None,
            open_frames: 0,
            unsynced: false,
            warning: None,
        };
        if journal.record != before {
            journal.write()?;
        }
        Ok(journal)
    }

    pub fn id(&self) -> &str {
        &self.record.id
    }
    pub fn dir(&self) -> &Path {
        &self.dir
    }
    pub fn record(&self) -> &Record {
        &self.record
    }
    pub fn segments(&self) -> &[Segment] {
        &self.record.segments
    }
    pub fn segment(&self, index: u32) -> Option<&Segment> {
        self.record.segments.iter().find(|s| s.index == index)
    }
    /// Takes audio: created here and not finished.
    pub fn is_open(&self) -> bool {
        self.open.is_some()
    }
    /// Frames in the open segment so far.
    pub fn open_frames(&self) -> u64 {
        self.open_frames
    }
    /// Frames in the whole recording so far.
    pub fn frames(&self) -> u64 {
        self.record
            .segments
            .iter()
            .filter(|s| s.state != State::Open)
            .map(|s| s.frames)
            .sum::<u64>()
            + self.open_frames
    }

    /// Append to the open segment. Durable after the next [`sync`](Self::sync).
    pub fn append(&mut self, samples: &[i16]) -> Result<()> {
        if samples.is_empty() {
            return Ok(());
        }
        let Some(file) = self.open.as_mut() else {
            bail!("This recording takes no more audio")
        };
        let mut bytes = Vec::with_capacity(samples.len() * 2);
        for s in samples {
            bytes.extend_from_slice(&s.to_le_bytes());
        }
        file.write_all(&bytes)?;
        self.open_frames += samples.len() as u64;
        self.unsynced = true;
        Ok(())
    }

    /// Make what was appended durable.
    pub fn sync(&mut self) -> Result<()> {
        if let Some(file) = self.open.as_mut()
            && self.unsynced
        {
            file.sync_data()?;
            self.unsynced = false;
        }
        Ok(())
    }

    /// Close the open segment after all its frames and open the next one.
    /// Returns the closed segment's index, `None` when it was empty.
    pub fn cut(&mut self) -> Result<Option<u32>> {
        self.cut_at(self.open_frames)
    }

    /// Close the open segment after its first `at` frames; the rest starts
    /// the next segment. Crash-safe at every step: the next segment's file is
    /// durable before the journal names it, and a closed segment is read only
    /// up to its recorded frames.
    pub fn cut_at(&mut self, at: u64) -> Result<Option<u32>> {
        let Some(mut file) = self.open.take() else {
            bail!("This recording takes no more audio")
        };
        match self.split(&mut file, at) {
            Ok(Some((closed, next))) => {
                self.open = Some(next);
                Ok(Some(closed))
            }
            Ok(None) => {
                self.open = Some(file);
                Ok(None)
            }
            Err(e) => {
                // Keep recording into the same segment.
                self.open = Some(file);
                Err(e)
            }
        }
    }

    fn split(&mut self, file: &mut File, at: u64) -> Result<Option<(u32, File)>> {
        let len = self.open_frames;
        let at = at.min(len);
        if at == 0 {
            return Ok(None);
        }
        let mut tail = Vec::with_capacity(((len - at) * FRAME_BYTES) as usize);
        file.seek(SeekFrom::Start(at * FRAME_BYTES))?;
        (&*file).take((len - at) * FRAME_BYTES).read_to_end(&mut tail)?;
        ensure!(tail.len() as u64 == (len - at) * FRAME_BYTES, "Segment file is short");
        file.sync_data()?;

        let last = self.record.segments.last().expect("an open segment").index;
        let next = segment_file(last + 1);
        let mut new = open_pcm(&self.dir.join(&next), true)?;
        new.set_len(0)?; // a leftover from a crash mid-cut
        new.write_all(&tail)?;
        new.sync_data()?;

        let mut record = self.record.clone();
        let closed = record.segments.last_mut().expect("an open segment");
        closed.frames = at;
        closed.state = State::Pending;
        record.segments.push(Segment {
            index: last + 1,
            file: next,
            frames: 0,
            state: State::Open,
            text: None,
            source: None,
            error: None,
            attempts: 0,
            delivered: false,
        });
        let durable = match write_record(&self.dir, &record) {
            Ok(()) => true,
            // The new journal is in place (it names the next segment), only
            // the folder's fsync failed: go on as cut, or the audio recorded
            // from here would go where the journal on disk no longer reads.
            Err(e) if e.renamed => {
                self.warning = Some(format!("Recording goes on, but the disk may not keep the last cut: {:#}", e.error));
                false
            }
            Err(e) => return Err(e.error),
        };
        self.record = record;
        // Tidy only: reads stop at `frames` anyway. Not when the new journal
        // may not survive a power loss: the old one, back, reads this file
        // whole, and its tail would be gone.
        if durable && file.set_len(at * FRAME_BYTES).is_ok() {
            let _ = file.sync_data();
        }
        self.open_frames = len - at;
        self.unsynced = false;
        Ok(Some((last, new)))
    }

    /// End the recording: the open segment becomes pending (an empty one is
    /// dropped), and the journal is finished. Returns the closed segment's
    /// index, if any. Also valid on a reopened journal.
    pub fn finish(&mut self) -> Result<Option<u32>> {
        let mut record = self.record.clone();
        let mut closed = None;
        if let Some(file) = self.open.take() {
            file.sync_data()?;
            let last = record.segments.last_mut().expect("an open segment");
            if self.open_frames == 0 {
                let path = self.dir.join(&last.file);
                record.segments.pop();
                let _ = std::fs::remove_file(path);
            } else {
                last.frames = self.open_frames;
                last.state = State::Pending;
                closed = Some(last.index);
            }
        }
        record.finished = true;
        self.open_frames = 0;
        self.unsynced = false;
        self.commit(record)?;
        Ok(closed)
    }

    /// Change a closed segment's state.
    pub fn set_state(&mut self, index: u32, state: State) -> Result<()> {
        self.update(index, |s| s.state = state)
    }

    /// Change a closed segment's `state`, `text`, `source`, `error` and
    /// `attempts`; its index, file and frames stay. Durable on return.
    pub fn update(&mut self, index: u32, change: impl FnOnce(&mut Segment)) -> Result<()> {
        let mut record = self.record.clone();
        let Some(segment) = record.segments.iter_mut().find(|s| s.index == index) else {
            bail!("No segment {index}")
        };
        ensure!(segment.state != State::Open, "Segment {index} is still recording");
        let mut changed = segment.clone();
        change(&mut changed);
        ensure!(changed.state != State::Open, "A closed segment can't reopen");
        segment.state = changed.state;
        segment.text = changed.text;
        segment.source = changed.source;
        segment.error = changed.error;
        segment.attempts = changed.attempts;
        self.commit(record)
    }

    /// Mark transcribed segments as delivered (their text reached the
    /// person); `None`: every transcribed segment. One not done (open,
    /// waiting, kept) is left as it is: its text can't have reached anyone.
    /// Durable on return.
    pub fn deliver(&mut self, indices: Option<&[u32]>) -> Result<()> {
        let mut record = self.record.clone();
        let mut changed = false;
        for s in &mut record.segments {
            if !s.delivered && s.state == State::Done && indices.is_none_or(|i| i.contains(&s.index)) {
                s.delivered = true;
                changed = true;
            }
        }
        if !changed {
            return Ok(());
        }
        self.commit(record)
    }

    /// Every segment's text reached the person.
    pub fn delivered(&self) -> bool {
        self.record.segments.iter().all(|s| s.delivered)
    }

    /// Why the last write that took effect may not survive a power loss
    /// (its folder fsync failed), once.
    pub fn take_warning(&mut self) -> Option<String> {
        self.warning.take()
    }

    /// Write `record` and hold it. When the new journal is in place but the
    /// folder's fsync failed, it is held too (memory matches what a crash
    /// would find) and the error returned.
    fn commit(&mut self, record: Record) -> Result<()> {
        match write_record(&self.dir, &record) {
            Ok(()) => {
                self.record = record;
                Ok(())
            }
            Err(e) => {
                if e.renamed {
                    self.record = record;
                }
                Err(e.error)
            }
        }
    }

    /// Replace the owner's opaque data. Durable on return.
    pub fn set_meta(&mut self, meta: serde_json::Value) -> Result<()> {
        let mut record = self.record.clone();
        record.meta = meta;
        self.commit(record)
    }

    /// A segment's audio, 16 kHz mono. The open segment reads what is
    /// written so far.
    pub fn read_segment(&self, index: u32) -> Result<Vec<i16>> {
        let Some(segment) = self.segment(index) else {
            bail!("No segment {index}")
        };
        let frames = if segment.state == State::Open {
            self.open_frames
        } else {
            segment.frames
        };
        read_frames(&self.dir.join(&segment.file), frames)
    }

    fn write(&mut self) -> Result<()> {
        write_record(&self.dir, &self.record).map_err(|e| e.error)
    }
}

/// A failed write of journal.json; `renamed`: the new version is in place
/// anyway (only the folder's fsync failed).
struct WriteError {
    renamed: bool,
    error: anyhow::Error,
}

fn write_record(dir: &Path, record: &Record) -> Result<(), WriteError> {
    let before = |error: anyhow::Error| WriteError { renamed: false, error };
    let tmp = dir.join(TMP);
    let bytes = serde_json::to_vec_pretty(record).map_err(|e| before(e.into()))?;
    let mut file = File::create(&tmp).map_err(|e| before(e.into()))?;
    file.write_all(&bytes).map_err(|e| before(e.into()))?;
    file.sync_all().map_err(|e| before(e.into()))?;
    drop(file);
    std::fs::rename(&tmp, dir.join(FILE)).map_err(|e| before(e.into()))?;
    sync_dir(dir).map_err(|error| WriteError { renamed: true, error })
}

/// Journals under `root` that were interrupted, still have a segment that
/// isn't done, or (a dictation) whose text didn't all reach the draft
/// ([`Segment::delivered`]), oldest first. Reads only: nothing is changed on disk. A
/// recording running in this process is listed too; skip it by id.
pub fn unfinished(root: &Path) -> Vec<Summary> {
    let Ok(entries) = std::fs::read_dir(root) else {
        return Vec::new();
    };
    let mut found: Vec<Summary> = entries
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .filter_map(|e| {
            let dir = e.path();
            let mut record = read_record(&dir).ok()?;
            for s in &mut record.segments {
                let on_disk = whole_frames(&dir.join(&s.file));
                s.frames = if s.state == State::Open {
                    on_disk
                } else {
                    s.frames.min(on_disk)
                };
            }
            record
                .segments
                .retain(|s| s.state != State::Open || s.frames > 0);
            let open = !record.finished
                || record.segments.iter().any(|s| s.state != State::Done)
                || (record.kind == Kind::Dictation && record.segments.iter().any(|s| !s.delivered));
            open.then_some(Summary { dir, record })
        })
        .collect();
    found.sort_by(|a, b| {
        (a.record.created_at, &a.record.id).cmp(&(b.record.created_at, &b.record.id))
    });
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ramp(n: usize, from: i16) -> Vec<i16> {
        (0..n).map(|i| from.wrapping_add(i as i16)).collect()
    }

    #[test]
    fn journal_truncated_pcm_mid_frame_recovers_every_whole_frame() {
        let root = tempfile::tempdir().unwrap();
        let audio = ramp(10_001, -5000);
        let dir = {
            let mut j = Journal::create(root.path(), "a", Kind::Dictation, serde_json::json!({"to": "c1"})).unwrap();
            j.append(&audio[..4000]).unwrap();
            j.sync().unwrap();
            j.append(&audio[4000..]).unwrap();
            j.sync().unwrap();
            j.dir().to_owned()
            // Dropped without finish: the process died.
        };
        // A torn write: half of one more frame reached the disk.
        let mut f = OpenOptions::new().append(true).open(dir.join("seg-0000.pcm")).unwrap();
        f.write_all(&[0x7f]).unwrap();
        drop(f);

        let j = Journal::open(&dir).unwrap();
        assert!(!j.record().finished);
        assert!(!j.is_open());
        assert_eq!(j.segments().len(), 1);
        assert_eq!(j.segments()[0].state, State::Pending);
        assert_eq!(j.segments()[0].frames, 10_001);
        assert_eq!(j.read_segment(0).unwrap(), audio);
        assert_eq!(j.record().meta["to"], "c1");
        // Recovery is written back and stable.
        let again = Journal::open(&dir).unwrap();
        assert_eq!(again.record(), j.record());
    }

    #[test]
    fn journal_cut_at_moves_the_tail_and_survives_a_crash() {
        let root = tempfile::tempdir().unwrap();
        let audio = ramp(1_000, 0);
        let mut j = Journal::create(root.path(), "b", Kind::Memo, serde_json::Value::Null).unwrap();
        j.append(&audio).unwrap();
        assert_eq!(j.cut_at(600).unwrap(), Some(0));
        assert_eq!(j.open_frames(), 400);
        j.append(&audio[..50]).unwrap();
        j.sync().unwrap();
        assert_eq!(j.read_segment(0).unwrap(), audio[..600]);
        let mut second = audio[600..].to_vec();
        second.extend_from_slice(&audio[..50]);
        assert_eq!(j.read_segment(1).unwrap(), second);
        assert_eq!(j.frames(), 1_050);
        // Cutting an empty segment is a no-op.
        assert_eq!(j.cut_at(0).unwrap(), None);
        let dir = j.dir().to_owned();
        drop(j);

        // A crash before the closed file was trimmed: extra bytes after its
        // recorded frames are never read.
        let mut f = OpenOptions::new().append(true).open(dir.join("seg-0000.pcm")).unwrap();
        f.write_all(&[1, 2, 3, 4]).unwrap();
        drop(f);
        let j = Journal::open(&dir).unwrap();
        assert_eq!(j.read_segment(0).unwrap(), audio[..600]);
        assert_eq!(j.read_segment(1).unwrap(), second);
        assert_eq!(
            j.segments().iter().map(|s| (s.index, s.frames, s.state)).collect::<Vec<_>>(),
            [(0, 600, State::Pending), (1, 450, State::Pending)]
        );
    }

    #[test]
    fn journal_torn_json_write_keeps_the_previous_one() {
        let root = tempfile::tempdir().unwrap();
        let mut j = Journal::create(root.path(), "c", Kind::Dictation, serde_json::Value::Null).unwrap();
        j.append(&ramp(320, 1)).unwrap();
        j.cut().unwrap();
        let dir = j.dir().to_owned();
        let before = std::fs::read(dir.join(FILE)).unwrap();
        // The process died while writing the next version: only the temporary
        // file is torn, journal.json is untouched.
        let next = serde_json::to_vec_pretty(j.record()).unwrap();
        std::fs::write(dir.join(TMP), &next[..next.len() / 2]).unwrap();
        drop(j);
        assert_eq!(std::fs::read(dir.join(FILE)).unwrap(), before);

        let mut j = Journal::open(&dir).unwrap();
        assert!(!dir.join(TMP).exists());
        assert_eq!(j.segments()[0].frames, 320);
        assert_eq!(j.segments()[0].state, State::Pending);
        // And writing goes on.
        j.set_state(0, State::Codex).unwrap();
        assert_eq!(Journal::open(&dir).unwrap().segments()[0].state, State::Codex);
        // A journal.json that is itself damaged is an error, not an empty
        // recording.
        std::fs::write(dir.join(FILE), b"{\"version\": 1, \"id\"").unwrap();
        assert!(Journal::open(&dir).is_err());
    }

    #[test]
    fn journal_set_state_survives_reopen() {
        let root = tempfile::tempdir().unwrap();
        let mut j = Journal::create(root.path(), "d", Kind::Dictation, serde_json::Value::Null).unwrap();
        j.append(&ramp(16_000, 0)).unwrap();
        j.cut().unwrap();
        j.append(&ramp(8_000, 0)).unwrap();
        assert!(j.set_state(1, State::Done).is_err(), "the open segment is the writer's");
        assert!(j.set_state(0, State::Open).is_err());
        j.update(0, |s| {
            s.state = State::Done;
            s.text = Some("hallo welt".into());
            s.source = Some("codex".into());
            s.attempts = 2;
            s.frames = 1; // ignored
        })
        .unwrap();
        assert_eq!(j.finish().unwrap(), Some(1));
        j.update(1, |s| {
            s.state = State::Kept;
            s.error = Some("offline".into());
        })
        .unwrap();
        let dir = j.dir().to_owned();
        drop(j);

        let j = Journal::open(&dir).unwrap();
        assert!(j.record().finished);
        let s = &j.segments()[0];
        assert_eq!((s.state, s.text.as_deref(), s.source.as_deref(), s.attempts, s.frames), (State::Done, Some("hallo welt"), Some("codex"), 2, 16_000));
        let s = &j.segments()[1];
        assert_eq!((s.state, s.error.as_deref(), s.frames), (State::Kept, Some("offline"), 8_000));
        let json: serde_json::Value = serde_json::from_slice(&std::fs::read(dir.join(FILE)).unwrap()).unwrap();
        assert_eq!(json["kind"], "dictation");
        assert_eq!(json["rate"], 16_000);
        assert_eq!(json["segments"][0]["state"], "done");
        assert_eq!(json["segments"][1]["file"], "seg-0001.pcm");
    }

    #[test]
    fn journal_unfinished_lists_interrupted_and_untranscribed() {
        let root = tempfile::tempdir().unwrap();
        // Interrupted mid-recording.
        let mut a = Journal::create(root.path(), "1-crashed", Kind::Dictation, serde_json::Value::Null).unwrap();
        a.append(&ramp(500, 0)).unwrap();
        a.sync().unwrap();
        drop(a);
        // Finished, one segment waiting.
        let mut b = Journal::create(root.path(), "2-waiting", Kind::Memo, serde_json::Value::Null).unwrap();
        b.append(&ramp(500, 0)).unwrap();
        b.cut().unwrap();
        b.append(&ramp(500, 0)).unwrap();
        b.finish().unwrap();
        b.set_state(0, State::Done).unwrap();
        // Finished and done.
        let mut c = Journal::create(root.path(), "3-done", Kind::Dictation, serde_json::Value::Null).unwrap();
        c.append(&ramp(500, 0)).unwrap();
        c.finish().unwrap();
        c.set_state(0, State::Done).unwrap();
        c.deliver(None).unwrap();
        // Created, nothing recorded, process died: nothing to offer.
        drop(Journal::create(root.path(), "4-empty", Kind::Dictation, serde_json::Value::Null).unwrap());
        // A dictation finished and done whose words never reached the draft.
        let mut e = Journal::create(root.path(), "5-undelivered", Kind::Dictation, serde_json::Value::Null).unwrap();
        e.append(&ramp(500, 0)).unwrap();
        e.finish().unwrap();
        e.set_state(0, State::Done).unwrap();
        // Not a journal.
        std::fs::create_dir(root.path().join("stray")).unwrap();

        let found = unfinished(root.path());
        let ids: Vec<_> = found.iter().map(|s| s.record.id.as_str()).collect();
        assert_eq!(ids, ["1-crashed", "2-waiting", "4-empty", "5-undelivered"]);
        assert_eq!(found[0].frames(), 500, "an open segment counts what its file holds");
        assert!(!found[0].record.finished);
        assert_eq!(found[1].frames(), 1_000);
        assert!(found[2].record.segments.is_empty());
        // Listing changes nothing.
        assert_eq!(read_record(&root.path().join("1-crashed")).unwrap().segments[0].state, State::Open);
        assert!(unfinished(&root.path().join("missing")).is_empty());
    }

    #[test]
    fn journal_dir_sync_fails_after_a_cut_and_every_frame_is_recovered() {
        let root = tempfile::tempdir().unwrap();
        let chunks: Vec<Vec<i16>> = (0..6).map(|k| ramp(1_000 + k * 10, (k as i16) * 2_000)).collect();
        let mut j = Journal::create(root.path(), "f", Kind::Dictation, serde_json::Value::Null).unwrap();
        for (k, chunk) in chunks.iter().enumerate() {
            j.append(chunk).unwrap();
            match k {
                0 | 1 => assert!(j.cut().unwrap().is_some()),
                // The rename went through, the folder's fsync fails (EIO).
                2 => {
                    FAIL_DIR_SYNC.with(|n| n.set(1));
                    let _ = j.cut();
                    FAIL_DIR_SYNC.with(|n| n.set(0));
                }
                // Recording goes on.
                _ => {}
            }
        }
        j.sync().unwrap();
        let dir = j.dir().to_owned();
        drop(j); // the process died

        let recovered = Journal::open(&dir).unwrap();
        let mut audio = Vec::new();
        for s in recovered.segments() {
            audio.extend(recovered.read_segment(s.index).unwrap());
        }
        let all = chunks.concat();
        assert_eq!(audio.len(), all.len(), "frames recovered of {}: {:?}", all.len(), recovered.segments());
        assert_eq!(audio, all);
    }

    #[test]
    fn journal_rollback_after_an_unsynced_cut_keeps_the_tail() {
        let root = tempfile::tempdir().unwrap();
        let head = ramp(1_000, 0);
        let tail = ramp(800, 3_000);
        let mut j = Journal::create(root.path(), "r", Kind::Dictation, serde_json::Value::Null).unwrap();
        j.append(&head).unwrap();
        j.append(&tail).unwrap();
        j.sync().unwrap();
        let dir = j.dir().to_owned();
        let before = std::fs::read(dir.join(FILE)).unwrap();
        // The new journal is renamed into place, but the folder's fsync
        // fails: the rename may not survive a power loss.
        FAIL_DIR_SYNC.with(|n| n.set(1));
        assert_eq!(j.cut_at(1_000).unwrap(), Some(0));
        FAIL_DIR_SYNC.with(|n| n.set(0));
        drop(j);
        // Power loss: the old journal.json comes back (it names one open
        // segment, seg-0000), the new one is lost.
        std::fs::write(dir.join(FILE), &before).unwrap();

        let recovered = Journal::open(&dir).unwrap();
        let mut audio = Vec::new();
        for s in recovered.segments() {
            audio.extend(recovered.read_segment(s.index).unwrap());
        }
        let all = [head, tail].concat();
        assert_eq!(audio.len(), all.len(), "frames after the rollback: {:?}", recovered.segments());
        assert_eq!(audio, all);
    }

    #[test]
    fn journal_dir_sync_fails_memory_holds_what_the_disk_says_and_warns() {
        let root = tempfile::tempdir().unwrap();
        let mut j = Journal::create(root.path(), "w", Kind::Dictation, serde_json::Value::Null).unwrap();
        j.append(&ramp(100, 0)).unwrap();
        FAIL_DIR_SYNC.with(|n| n.set(1));
        assert_eq!(j.cut().unwrap(), Some(0), "the cut took effect");
        assert_eq!(j.record(), &read_record(j.dir()).unwrap());
        assert!(j.take_warning().is_some_and(|w| w.contains("Input/output error")));
        assert!(j.take_warning().is_none(), "once");
        // Any other write: the new journal is held, the error returned.
        FAIL_DIR_SYNC.with(|n| n.set(1));
        assert!(j.set_state(0, State::Done).is_err());
        assert_eq!(j.segment(0).unwrap().state, State::Done);
        assert_eq!(j.record(), &read_record(j.dir()).unwrap());
        // A write that never took effect leaves memory as it was.
        std::fs::create_dir(j.dir().join(TMP)).unwrap();
        assert!(j.deliver(None).is_err());
        assert!(!j.delivered());
        std::fs::remove_dir(j.dir().join(TMP)).unwrap();
        j.deliver(None).unwrap();
        let on_disk = read_record(j.dir()).unwrap();
        assert_eq!(on_disk.segments.iter().map(|s| (s.state, s.delivered)).collect::<Vec<_>>(), [(State::Done, true), (State::Open, false)]);
    }

    #[test]
    fn journal_rejects_bad_ids_and_audio_after_finish() {
        let root = tempfile::tempdir().unwrap();
        for id in ["", "../x", "a/b", ".hidden"] {
            assert!(Journal::create(root.path(), id, Kind::Memo, serde_json::Value::Null).is_err(), "{id}");
        }
        let mut j = Journal::create(root.path(), &new_id(), Kind::Memo, serde_json::Value::Null).unwrap();
        assert_eq!(j.finish().unwrap(), None);
        assert!(j.segments().is_empty());
        assert!(j.append(&[1]).is_err());
        assert!(new_id() < { std::thread::sleep(std::time::Duration::from_millis(2)); new_id() });
    }
}
