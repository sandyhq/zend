//! Retention of dictation audio. A dictation's journal keeps its raw audio
//! until every segment is transcribed; after that the audio is only dead
//! weight, so [`sweep`] deletes a finished, fully transcribed dictation a week
//! after it ended ([`KEEP`]). It deletes user data, so every rule leans toward
//! keeping: anything it cannot positively recognise is left alone.
//!
//! A journal dir is deleted only when all of these hold (each has a [`Keep`]
//! reason when it does not):
//! - it is a real directory directly under the root (a symlink is never
//!   followed: [`Keep::NotADirectory`]);
//! - its journal.json reads, and its id is the dir's name
//!   ([`Keep::Unreadable`], [`Keep::IdMismatch`]);
//! - it is a [`Kind::Dictation`] ([`Keep::Memo`]: memos are the owner's
//!   and are never deleted here);
//! - no session of this process holds it ([`long::is_active`]: [`Keep::Active`]);
//! - it is finished ([`Keep::Unfinished`]: an interrupted recording is what
//!   [`long::recoverable`] offers back);
//! - no segment is [`State::Kept`] ([`Keep::KeptSegment`]: audio Zend could not
//!   transcribe and promised to keep) and every segment is [`State::Done`]
//!   ([`Keep::NotDone`]: open, pending, codex and local still wait for text);
//! - every segment's text reached the draft
//!   ([`Segment::delivered`](crate::journal::Segment::delivered),
//!   [`Keep::Undelivered`]: a crash before the words were inserted leaves
//!   them to be offered again, so they wait for that or for a discard);
//! - the newest of the journal's creation time and the modification time of
//!   every file in it is older than the keep time ([`Keep::TooNew`]; a clock
//!   that went backwards also keeps it);
//! - it holds nothing but journal.json, its temporary file and
//!   seg-NNNN.pcm files, all regular files ([`Keep::Foreign`]): only those
//!   are deleted, never recursively, and journal.json goes last so an
//!   interrupted sweep leaves a dir that still reads.
use crate::{
    journal::{Kind, Record, State, VERSION},
    long,
};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::mpsc::{self, RecvTimeoutError},
    thread::{self, JoinHandle},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

/// How long a finished, fully transcribed dictation's audio stays.
pub const KEEP: Duration = Duration::from_secs(7 * 24 * 60 * 60);
/// How often [`start`]'s thread sweeps.
pub const INTERVAL: Duration = Duration::from_secs(6 * 60 * 60);

const JOURNAL: &str = "journal.json";
const TMP: &str = "journal.json.tmp";

/// Why a dir was left alone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Keep {
    NotADirectory,
    Unreadable,
    IdMismatch,
    Memo,
    Active,
    Unfinished,
    KeptSegment,
    NotDone,
    /// Transcribed, but its words never reached the draft.
    Undelivered,
    TooNew,
    Foreign,
    /// Reading or deleting failed part-way; what is left is left.
    Failed,
}

#[derive(Debug, Default)]
pub struct Report {
    pub deleted: Vec<PathBuf>,
    pub kept: Vec<(PathBuf, Keep)>,
}

/// Delete what is due under [`root`] as of [`now`], keeping anything younger than
/// [`keep`]. Never fails: a problem keeps the dir and says why.
pub fn sweep(root: &Path, now: SystemTime, keep: Duration) -> Report {
    sweep_while(root, now, keep, &|| false)
}

fn sweep_while(root: &Path, now: SystemTime, keep: Duration, stopped: &dyn Fn() -> bool) -> Report {
    let mut report = Report::default();
    let Ok(entries) = fs::read_dir(root) else {
        return report; // no root yet: nothing recorded
    };
    let mut dirs: Vec<PathBuf> = entries.filter_map(|e| Some(e.ok()?.path())).collect();
    dirs.sort();
    for dir in dirs {
        if stopped() {
            break;
        }
        match judge(&dir, now, keep) {
            Ok(()) => match remove(&dir) {
                Ok(()) => report.deleted.push(dir),
                Err(why) => report.kept.push((dir, why)),
            },
            Err(why) => report.kept.push((dir, why)),
        }
    }
    report
}

fn modified(path: &Path) -> Option<SystemTime> {
    fs::symlink_metadata(path).ok()?.modified().ok()
}

fn known_name(name: &str) -> bool {
    name == JOURNAL
        || name == TMP
        || name
            .strip_prefix("seg-")
            .and_then(|n| n.strip_suffix(".pcm"))
            .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}

/// The files in [`dir`], or why the dir is not ours to delete.
fn contents(dir: &Path) -> Result<Vec<PathBuf>, Keep> {
    let mut files = Vec::new();
    for entry in fs::read_dir(dir).map_err(|_| Keep::Failed)? {
        let entry = entry.map_err(|_| Keep::Failed)?;
        let regular = entry.file_type().is_ok_and(|t| t.is_file());
        let known = entry.file_name().to_str().is_some_and(known_name);
        if !regular || !known {
            return Err(Keep::Foreign);
        }
        files.push(entry.path());
    }
    Ok(files)
}

fn judge(dir: &Path, now: SystemTime, keep: Duration) -> Result<(), Keep> {
    // symlink_metadata: a link to a dir is not a dir here.
    if !fs::symlink_metadata(dir).is_ok_and(|m| m.file_type().is_dir()) {
        return Err(Keep::NotADirectory);
    }
    let record = read(dir)?;
    if dir.file_name().and_then(|n| n.to_str()) != Some(record.id.as_str()) {
        return Err(Keep::IdMismatch);
    }
    if record.kind != Kind::Dictation {
        return Err(Keep::Memo);
    }
    if long::is_active(dir) {
        return Err(Keep::Active);
    }
    if !record.finished {
        return Err(Keep::Unfinished);
    }
    if record.segments.iter().any(|s| s.state == State::Kept) {
        return Err(Keep::KeptSegment);
    }
    if record.segments.iter().any(|s| s.state != State::Done) {
        return Err(Keep::NotDone);
    }
    if record.segments.iter().any(|s| !s.delivered) {
        return Err(Keep::Undelivered);
    }
    let files = contents(dir)?;
    let created = UNIX_EPOCH + Duration::from_millis(record.created_at);
    let newest = files.iter().filter_map(|f| modified(f)).fold(created, SystemTime::max);
    // Err: the newest time is in the future of [`now`]. Keep.
    match now.duration_since(newest) {
        Ok(age) if age > keep => Ok(()),
        _ => Err(Keep::TooNew),
    }
}

/// Read journal.json without touching it ([`crate::journal::Journal::open`]
/// repairs and rewrites).
fn read(dir: &Path) -> Result<Record, Keep> {
    let path = dir.join(JOURNAL);
    let readable = fs::symlink_metadata(&path)
        .is_ok_and(|m| m.file_type().is_file())
        .then(|| fs::read(&path).ok())
        .flatten()
        .and_then(|bytes| serde_json::from_slice::<Record>(&bytes).ok())
        .filter(|r| r.version <= VERSION);
    readable.ok_or_else(|| {
        eprintln!("voice retention: leaving {} alone: journal.json can't be read", dir.display());
        Keep::Unreadable
    })
}

fn remove(dir: &Path) -> Result<(), Keep> {
    // Once more, right before deleting: a session may have claimed it, and
    // the dir must still hold only what judge saw.
    if long::is_active(dir) {
        return Err(Keep::Active);
    }
    let mut files = contents(dir)?;
    files.sort_by_key(|f| f.file_name().is_some_and(|n| n == JOURNAL)); // journal.json last
    for file in files {
        fs::remove_file(&file).map_err(|_| Keep::Failed)?;
    }
    fs::remove_dir(dir).map_err(|_| Keep::Failed) // not recursive: fails if anything appeared
}

/// The background sweeper; it stops when dropped.
pub struct Handle {
    stop: Option<mpsc::Sender<()>>,
    thread: Option<JoinHandle<()>>,
}

/// Sweep [`root`]'s dictations now and every [`INTERVAL`] with [`KEEP`].
pub fn start(root: &Path) -> Handle {
    start_with(root, KEEP, INTERVAL, SystemTime::now)
}

fn start_with(
    root: &Path,
    keep: Duration,
    interval: Duration,
    clock: impl Fn() -> SystemTime + Send + 'static,
) -> Handle {
    let (stop, rx) = mpsc::channel::<()>();
    let root = root.to_owned();
    let thread = thread::Builder::new()
        .name("voice-retention".into())
        .spawn(move || {
            let stopped = || matches!(rx.try_recv(), Err(mpsc::TryRecvError::Disconnected) | Ok(()));
            loop {
                sweep_while(&root, clock(), keep, &stopped);
                // Dropping the handle drops the sender: wake up and leave.
                if !matches!(rx.recv_timeout(interval), Err(RecvTimeoutError::Timeout)) {
                    break;
                }
            }
        })
        .ok();
    Handle { stop: Some(stop), thread }
}

impl Drop for Handle {
    fn drop(&mut self) {
        self.stop.take();
        // Not joined: a sweep may be mid-way and the caller may be the UI
        // thread. The thread checks the stop signal between dirs.
        self.thread.take();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::journal::Journal;
    use std::time::Instant;

    const DAY: u64 = 24 * 60 * 60;

    fn days(n: u64) -> Duration {
        Duration::from_secs(n * DAY)
    }

    /// A recording whose closed segments are all in [`state`].
    fn journal(root: &Path, id: &str, kind: Kind, finished: bool, state: State) -> PathBuf {
        let mut j = Journal::create(root, id, kind, serde_json::Value::Null).unwrap();
        j.append(&[1, 2, 3, 4]).unwrap();
        j.sync().unwrap();
        if finished {
            j.finish().unwrap();
        } else {
            j.cut().unwrap();
        }
        for s in j.segments().to_vec() {
            if s.state != State::Open {
                j.set_state(s.index, state).unwrap();
            }
        }
        // A complete dictation's words are in the draft.
        if finished && state == State::Done {
            j.deliver(None).unwrap();
        }
        j.dir().to_owned()
    }

    /// The fake clock: [`age`] after the journals were written.
    fn after(age: Duration) -> SystemTime {
        SystemTime::now() + age
    }

    #[test]
    fn retention_deletes_a_complete_dictation_older_than_keep() {
        let root = tempfile::tempdir().unwrap();
        let dir = journal(root.path(), "a", Kind::Dictation, true, State::Done);
        let report = sweep(root.path(), after(days(8)), KEEP);
        assert_eq!(report.deleted, vec![dir.clone()]);
        assert!(!dir.exists());
        assert!(root.path().exists());
    }

    #[test]
    fn retention_keeps_a_complete_dictation_younger_than_keep() {
        let root = tempfile::tempdir().unwrap();
        let dir = journal(root.path(), "a", Kind::Dictation, true, State::Done);
        let report = sweep(root.path(), after(days(6)), KEEP);
        assert!(report.deleted.is_empty());
        assert_eq!(report.kept, vec![(dir.clone(), Keep::TooNew)]);
        assert!(dir.join(JOURNAL).exists() && dir.join("seg-0000.pcm").exists());
    }

    #[test]
    fn retention_goes_by_the_newest_time_in_the_dir() {
        // Created long ago (the journal says so) but written to 1 day before
        // [`now`]: the newest time counts.
        let root = tempfile::tempdir().unwrap();
        let dir = journal(root.path(), "a", Kind::Dictation, true, State::Done);
        let mut record: Record = serde_json::from_slice(&fs::read(dir.join(JOURNAL)).unwrap()).unwrap();
        record.created_at = 1_000;
        fs::write(dir.join(JOURNAL), serde_json::to_vec(&record).unwrap()).unwrap();
        let now = SystemTime::now() + days(8);
        let written = fs::File::options().write(true).open(dir.join(JOURNAL)).unwrap();
        written.set_modified(now - days(1)).unwrap();
        // The pcm file was written just now: also younger than now - 7 days.
        let pcm = fs::File::options().write(true).open(dir.join("seg-0000.pcm")).unwrap();
        pcm.set_modified(now - days(1)).unwrap();
        let report = sweep(root.path(), now, KEEP);
        assert_eq!(report.kept, vec![(dir, Keep::TooNew)]);
    }

    #[test]
    fn retention_keeps_a_clock_that_went_backwards() {
        let root = tempfile::tempdir().unwrap();
        let dir = journal(root.path(), "a", Kind::Dictation, true, State::Done);
        let report = sweep(root.path(), SystemTime::now() - days(30), KEEP);
        assert_eq!(report.kept, vec![(dir, Keep::TooNew)]);
    }

    #[test]
    fn retention_never_deletes_a_kept_segment() {
        let root = tempfile::tempdir().unwrap();
        let dir = journal(root.path(), "a", Kind::Dictation, true, State::Kept);
        let report = sweep(root.path(), after(days(400)), KEEP);
        assert_eq!(report.kept, vec![(dir.clone(), Keep::KeptSegment)]);
        assert!(dir.join("seg-0000.pcm").exists());
    }

    #[test]
    fn retention_never_deletes_a_dictation_with_one_kept_among_done_segments() {
        let root = tempfile::tempdir().unwrap();
        let mut j = Journal::create(root.path(), "a", Kind::Dictation, serde_json::Value::Null).unwrap();
        j.append(&[1, 2]).unwrap();
        j.cut().unwrap();
        j.append(&[3, 4]).unwrap();
        j.finish().unwrap();
        j.set_state(0, State::Done).unwrap();
        j.set_state(1, State::Kept).unwrap();
        j.deliver(Some(&[0])).unwrap();
        let dir = j.dir().to_owned();
        drop(j);
        let report = sweep(root.path(), after(days(400)), KEEP);
        assert_eq!(report.kept, vec![(dir, Keep::KeptSegment)]);
    }

    #[test]
    fn retention_never_deletes_a_memo() {
        let root = tempfile::tempdir().unwrap();
        let dir = journal(root.path(), "a", Kind::Memo, true, State::Done);
        let report = sweep(root.path(), after(days(400)), KEEP);
        assert_eq!(report.kept, vec![(dir.clone(), Keep::Memo)]);
        assert!(dir.join("seg-0000.pcm").exists());
    }

    #[test]
    fn retention_never_deletes_an_unfinished_dictation() {
        let root = tempfile::tempdir().unwrap();
        let dir = journal(root.path(), "a", Kind::Dictation, false, State::Done);
        let report = sweep(root.path(), after(days(400)), KEEP);
        assert_eq!(report.kept, vec![(dir.clone(), Keep::Unfinished)]);
        assert!(dir.join("seg-0000.pcm").exists());
    }

    #[test]
    fn retention_never_deletes_segments_still_waiting_for_text() {
        let root = tempfile::tempdir().unwrap();
        for (id, state) in [("p", State::Pending), ("c", State::Codex), ("l", State::Local)] {
            journal(root.path(), id, Kind::Dictation, true, state);
        }
        let report = sweep(root.path(), after(days(400)), KEEP);
        assert!(report.deleted.is_empty());
        assert_eq!(report.kept.len(), 3);
        assert!(report.kept.iter().all(|(_, why)| *why == Keep::NotDone));
    }

    #[test]
    fn retention_keeps_and_recovery_offers_text_never_delivered() {
        // Every segment transcribed and the recording finished, but the words
        // never reached the draft: the app died first.
        let root = tempfile::tempdir().unwrap();
        let mut j = Journal::create(root.path(), "a", Kind::Dictation, serde_json::Value::Null).unwrap();
        j.append(&[1, 2, 3, 4]).unwrap();
        j.finish().unwrap();
        j.update(0, |s| {
            s.state = State::Done;
            s.text = Some("words".into());
            s.source = Some("codex".into());
        })
        .unwrap();
        let dir = j.dir().to_owned();
        drop(j);
        let offered: Vec<PathBuf> = long::recoverable(root.path()).into_iter().map(|s| s.dir).collect();
        assert_eq!(offered, vec![dir.clone()], "offered at the next start");
        let report = sweep(root.path(), after(days(8)), KEEP);
        assert!(report.deleted.is_empty(), "deleted before its words were delivered");
        assert_eq!(report.kept, vec![(dir.clone(), Keep::Undelivered)]);
        assert!(dir.join("seg-0000.pcm").exists() && dir.join(JOURNAL).exists());
        // Never, however old.
        assert!(sweep(root.path(), after(days(400)), KEEP).deleted.is_empty());
    }

    #[test]
    fn retention_deletes_a_delivered_dictation_a_week_later_and_nothing_offers_it() {
        let root = tempfile::tempdir().unwrap();
        let mut j = Journal::create(root.path(), "a", Kind::Dictation, serde_json::Value::Null).unwrap();
        j.append(&[1, 2, 3, 4]).unwrap();
        j.cut().unwrap();
        j.append(&[5, 6]).unwrap();
        j.finish().unwrap();
        j.set_state(0, State::Done).unwrap();
        j.set_state(1, State::Done).unwrap();
        // Half in the draft: still offered, still kept.
        j.deliver(Some(&[1])).unwrap();
        let dir = j.dir().to_owned();
        assert_eq!(long::recoverable(root.path()).len(), 1);
        assert_eq!(sweep(root.path(), after(days(8)), KEEP).kept, vec![(dir.clone(), Keep::Undelivered)]);
        j.deliver(None).unwrap();
        drop(j);
        assert!(long::recoverable(root.path()).is_empty());
        assert_eq!(sweep(root.path(), after(days(6)), KEEP).kept, vec![(dir.clone(), Keep::TooNew)]);
        assert_eq!(sweep(root.path(), after(days(8)), KEEP).deleted, vec![dir]);
    }

    #[test]
    fn retention_reads_a_journal_from_before_delivered_as_not_delivered() {
        // journal.json as 151cf240 wrote it: no `delivered`.
        let root = tempfile::tempdir().unwrap();
        let dir = journal(root.path(), "a", Kind::Dictation, true, State::Done);
        let mut value: serde_json::Value = serde_json::from_slice(&fs::read(dir.join(JOURNAL)).unwrap()).unwrap();
        for s in value["segments"].as_array_mut().unwrap() {
            s.as_object_mut().unwrap().remove("delivered");
        }
        fs::write(dir.join(JOURNAL), serde_json::to_vec(&value).unwrap()).unwrap();
        let j = Journal::open(&dir).unwrap();
        assert!(!j.delivered());
        drop(j);
        assert_eq!(long::recoverable(root.path()).len(), 1);
        assert_eq!(sweep(root.path(), after(days(8)), KEEP).kept, vec![(dir, Keep::Undelivered)]);
    }

    #[test]
    fn retention_leaves_an_unreadable_journal_alone() {
        let root = tempfile::tempdir().unwrap();
        let bad = root.path().join("bad");
        fs::create_dir(&bad).unwrap();
        fs::write(bad.join(JOURNAL), b"{ not json").unwrap();
        fs::write(bad.join("seg-0000.pcm"), [0u8; 8]).unwrap();
        let empty = root.path().join("empty");
        fs::create_dir(&empty).unwrap();
        let report = sweep(root.path(), after(days(400)), KEEP);
        assert!(report.deleted.is_empty());
        assert_eq!(report.kept.len(), 2);
        assert!(report.kept.iter().all(|(_, why)| *why == Keep::Unreadable));
        assert!(bad.join("seg-0000.pcm").exists() && bad.join(JOURNAL).exists());
    }

    #[test]
    #[cfg(unix)]
    fn retention_does_not_follow_a_symlink_out_of_the_root() {
        let outside = tempfile::tempdir().unwrap();
        let target = journal(outside.path(), "a", Kind::Dictation, true, State::Done);
        let root = tempfile::tempdir().unwrap();
        // The link is named like the journal's id, so only the symlink rule can stop it.
        std::os::unix::fs::symlink(&target, root.path().join("a")).unwrap();
        let report = sweep(root.path(), after(days(400)), KEEP);
        assert!(report.deleted.is_empty());
        assert_eq!(report.kept, vec![(root.path().join("a"), Keep::NotADirectory)]);
        assert!(target.join(JOURNAL).exists() && target.join("seg-0000.pcm").exists());
    }

    #[test]
    #[cfg(unix)]
    fn retention_does_not_follow_a_symlink_inside_a_journal() {
        let outside = tempfile::tempdir().unwrap();
        let precious = outside.path().join("precious.txt");
        fs::write(&precious, b"mine").unwrap();
        let root = tempfile::tempdir().unwrap();
        let dir = journal(root.path(), "a", Kind::Dictation, true, State::Done);
        fs::remove_file(dir.join("seg-0000.pcm")).unwrap();
        std::os::unix::fs::symlink(&precious, dir.join("seg-0000.pcm")).unwrap();
        let report = sweep(root.path(), after(days(400)), KEEP);
        assert_eq!(report.kept, vec![(dir.clone(), Keep::Foreign)]);
        assert!(precious.exists() && dir.join(JOURNAL).exists());
    }

    #[test]
    fn retention_leaves_a_dir_with_files_it_does_not_know() {
        let root = tempfile::tempdir().unwrap();
        let dir = journal(root.path(), "a", Kind::Dictation, true, State::Done);
        fs::write(dir.join("notes.txt"), b"x").unwrap();
        let report = sweep(root.path(), after(days(400)), KEEP);
        assert_eq!(report.kept, vec![(dir.clone(), Keep::Foreign)]);
        assert!(dir.join("seg-0000.pcm").exists() && dir.join("notes.txt").exists());
    }

    #[test]
    fn retention_leaves_a_dir_whose_name_is_not_its_id() {
        let root = tempfile::tempdir().unwrap();
        let dir = journal(root.path(), "a", Kind::Dictation, true, State::Done);
        let moved = root.path().join("b");
        fs::rename(&dir, &moved).unwrap();
        let report = sweep(root.path(), after(days(400)), KEEP);
        assert_eq!(report.kept, vec![(moved, Keep::IdMismatch)]);
    }

    #[test]
    fn retention_ignores_loose_files_and_a_missing_root() {
        let root = tempfile::tempdir().unwrap();
        fs::write(root.path().join("stray.txt"), b"x").unwrap();
        let report = sweep(root.path(), after(days(400)), KEEP);
        assert_eq!(report.kept, vec![(root.path().join("stray.txt"), Keep::NotADirectory)]);
        assert!(root.path().join("stray.txt").exists());
        let none = sweep(&root.path().join("nope"), after(days(400)), KEEP);
        assert!(none.deleted.is_empty() && none.kept.is_empty());
    }

    #[test]
    fn retention_never_deletes_an_active_recording() {
        let root = tempfile::tempdir().unwrap();
        let dir = journal(root.path(), "a", Kind::Dictation, true, State::Done);
        let _held = long::Active::claim(&dir).unwrap();
        let report = sweep(root.path(), after(days(400)), KEEP);
        assert_eq!(report.kept, vec![(dir.clone(), Keep::Active)]);
        assert!(dir.join("seg-0000.pcm").exists());
    }

    #[test]
    fn retention_sweeps_each_dir_on_its_own() {
        let root = tempfile::tempdir().unwrap();
        let old = journal(root.path(), "a-old", Kind::Dictation, true, State::Done);
        let memo = journal(root.path(), "b-memo", Kind::Memo, true, State::Done);
        let kept = journal(root.path(), "c-kept", Kind::Dictation, true, State::Kept);
        let report = sweep(root.path(), after(days(8)), KEEP);
        assert_eq!(report.deleted, vec![old]);
        assert_eq!(report.kept.len(), 2);
        assert!(memo.exists() && kept.exists());
    }

    #[test]
    fn retention_thread_sweeps_at_start_and_again_and_stops_on_drop() {
        let root = tempfile::tempdir().unwrap();
        let first = journal(root.path(), "a", Kind::Dictation, true, State::Done);
        let handle = start_with(root.path(), KEEP, Duration::from_millis(30), || after(days(8)));
        let gone = |dir: &Path| {
            let deadline = Instant::now() + Duration::from_secs(5);
            while dir.exists() && Instant::now() < deadline {
                thread::sleep(Duration::from_millis(10));
            }
            !dir.exists()
        };
        assert!(gone(&first), "swept at start");
        let second = journal(root.path(), "b", Kind::Dictation, true, State::Done);
        assert!(gone(&second), "swept again");
        drop(handle);
        thread::sleep(Duration::from_millis(100)); // a sweep in flight ends
        let third = journal(root.path(), "c", Kind::Dictation, true, State::Done);
        thread::sleep(Duration::from_millis(200));
        assert!(third.exists(), "no sweep after drop");
    }
}
