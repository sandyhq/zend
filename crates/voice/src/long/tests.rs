use super::*;
use crate::{
    codex::{self, AuthPaths, CodexError},
    journal::State,
    queue::{Codex, Remote},
    recorder::Status,
    segment::tests::speech,
};
use std::{
    io::{Read, Write},
    net::TcpListener,
};

/// A short text that names a segment's audio.
fn fingerprint(pcm: &[i16]) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for s in pcm {
        for b in s.to_le_bytes() {
            hash = (hash ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3);
        }
    }
    format!("{} frames {hash:016x}.", pcm.len())
}

struct Fingerprint;
impl Remote for Fingerprint {
    fn transcribe(&mut self, pcm: &[i16], _: Option<&str>, _: Duration) -> Result<String, CodexError> {
        Ok(fingerprint(pcm))
    }
}

fn minute(seed: u64) -> Arc<Vec<i16>> {
    Arc::new(speech(60, (3_000, 9_000), (700, 1_600), 40.0, seed).0)
}

/// `audio` (16 kHz) over and over, as fast as the writer reads, ending
/// after `total` samples when given.
struct Looped {
    audio: Arc<Vec<i16>>,
    at: u64,
    total: Option<u64>,
}
impl Looped {
    fn new(audio: Arc<Vec<i16>>, total: Option<u64>) -> Self {
        Self { audio, at: 0, total }
    }
}
impl Source for Looped {
    fn rate(&self) -> u32 {
        RATE
    }
    fn read(&mut self, out: &mut Vec<f32>) -> Status {
        let n = self.total.map_or(3_200, |t| (t - self.at).min(3_200));
        let len = self.audio.len() as u64;
        out.extend((self.at..self.at + n).map(|i| f32::from(self.audio[(i % len) as usize]) / 32768.0));
        self.at += n;
        if self.total == Some(self.at) { Status::Ended(EndReason::SourceEnded) } else { Status::Live }
    }
}

fn fast() -> Options {
    Options {
        queue: queue::tests::fast(),
        recorder: recorder::Options { drain_every: Duration::from_millis(1), ..recorder::Options::default() },
        ..Options::default()
    }
}

/// Events until Settled (after Ended for a recording session).
fn settle(session: &Session, recording: bool, deadline: Duration) -> Vec<Event> {
    let until = Instant::now() + deadline;
    let mut out = Vec::new();
    let mut ended = !recording;
    while Instant::now() < until {
        let Some(e) = session.recv_timeout(Duration::from_millis(100)) else { continue };
        ended |= matches!(e, Event::Ended { .. });
        let done = ended && matches!(e, Event::Settled { .. });
        out.push(e);
        if done {
            return out;
        }
    }
    panic!("not settled in {deadline:?}: {out:?}")
}

fn texts(events: &[Event]) -> Vec<(u32, String, Via)> {
    events
        .iter()
        .filter_map(|e| match e {
            Event::Text { index, text, via } => Some((*index, text.clone(), *via)),
            _ => None,
        })
        .collect()
}

/// Each segment's text is its own audio's, in recording order.
fn assert_transcript(journal: &SharedJournal, events: &[Event]) {
    let texts = texts(events);
    let j = lock(journal);
    assert_eq!(texts.len(), j.segments().len());
    for ((index, text, via), s) in texts.iter().zip(j.segments()) {
        assert_eq!((*index, *via, s.state), (s.index, Via::Codex, State::Done));
        assert_eq!(*text, fingerprint(&j.read_segment(s.index).unwrap()), "segment {index}");
        assert_eq!(s.text.as_ref(), Some(text));
    }
}

#[test]
fn long_cap_warning_and_transcript_in_order() {
    let root = tempfile::tempdir().unwrap();
    let options = Options { limit: Duration::from_secs(60), warn_at: Duration::from_secs(45), ..fast() };
    let engines = Engines { codex: Some(Box::new(Fingerprint)), local: None };
    let mut session =
        Session::start_with(root.path(), Kind::Dictation, serde_json::json!({"to": "c1"}), Looped::new(minute(1), None), engines, options)
            .unwrap();
    assert!(recoverable(root.path()).is_empty(), "a running session is not offered");
    let events = settle(&session, true, Duration::from_secs(60));
    let warning = events.iter().position(|e| matches!(e, Event::Warning { .. })).expect("a warning");
    let ended = events.iter().position(|e| matches!(e, Event::Ended { .. })).unwrap();
    assert!(warning < ended);
    let Event::Warning { remaining } = events[warning] else { unreachable!() };
    assert!(remaining <= Duration::from_secs(15), "{remaining:?}");
    assert_eq!(events[ended], Event::Ended { reason: EndReason::Limit, frames: 960_000 });
    assert_eq!(events.last(), Some(&Event::Settled { kept: 0 }));
    let cuts = events.iter().filter(|e| matches!(e, Event::Cut { .. })).count();
    assert!(cuts >= 3);
    assert_transcript(&session.journal(), &events);
    assert_eq!(session.stop().unwrap().reason, EndReason::Limit);
    assert!(!session.is_recording());
    assert!(session.seconds() >= 59.9);
}

#[test]
fn long_stop_kept_segments_recover_and_resume_in_order() {
    let root = tempfile::tempdir().unwrap();
    // Nothing can transcribe: every segment is kept.
    let mut session = Session::start_with(
        root.path(),
        Kind::Memo,
        serde_json::Value::Null,
        Looped::new(minute(2), Some(16_000 * 50)),
        Engines { codex: None, local: None },
        fast(),
    )
    .unwrap();
    let events = settle(&session, true, Duration::from_secs(60));
    let kept = events.iter().filter(|e| matches!(e, Event::Kept { .. })).count() as u32;
    assert!(kept >= 2, "{events:?}");
    assert_eq!(events.last(), Some(&Event::Settled { kept }));
    assert_eq!(session.stop().unwrap().frames, 800_000);
    let dir = session.dir().to_owned();
    assert!(recoverable(root.path()).is_empty());
    assert!(Session::resume(&dir, Engines { codex: None, local: None }, queue::tests::fast()).is_err(), "held by the session");
    drop(session);
    let until = Instant::now() + Duration::from_secs(5);
    while is_active(&dir) && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(10));
    }

    let offered = recoverable(root.path());
    assert_eq!(offered.len(), 1);
    assert_eq!(offered[0].frames(), 800_000);
    let resumed = Session::resume(&dir, Engines { codex: Some(Box::new(Fingerprint)), local: None }, queue::tests::fast()).unwrap();
    let events = settle(&resumed, false, Duration::from_secs(30));
    assert_eq!(events.last(), Some(&Event::Settled { kept: 0 }));
    assert_transcript(&resumed.journal(), &events);
    drop(resumed);
    let until = Instant::now() + Duration::from_secs(5);
    while is_active(&dir) && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(journal::unfinished(root.path()).is_empty(), "all done");
}

// ---- 30 minutes through the whole pipeline ----

struct Mock {
    url: String,
    prompts: Arc<Mutex<Vec<Option<String>>>>,
}

fn find(hay: &[u8], needle: &[u8], from: usize) -> Option<usize> {
    hay.get(from..)?.windows(needle.len()).position(|w| w == needle).map(|i| i + from)
}

/// Codex's transcribe endpoint: answers each request with the fingerprint
/// of the audio it got, and notes the prompt.
fn mock_codex() -> Mock {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/backend-api/transcribe", listener.local_addr().unwrap());
    let prompts = Arc::new(Mutex::new(Vec::new()));
    let seen = prompts.clone();
    std::thread::spawn(move || {
        for sock in listener.incoming() {
            let Ok(mut sock) = sock else { continue };
            let mut buf = Vec::new();
            let mut chunk = [0u8; 65536];
            let split = loop {
                if let Some(i) = find(&buf, b"\r\n\r\n", 0) {
                    break i + 4;
                }
                match sock.read(&mut chunk) {
                    Ok(0) | Err(_) => break 0,
                    Ok(n) => buf.extend_from_slice(&chunk[..n]),
                }
            };
            if split == 0 {
                continue;
            }
            let head = String::from_utf8_lossy(&buf[..split]).to_string();
            let header = |name: &str| {
                head.lines()
                    .find(|l| l.to_ascii_lowercase().starts_with(name))
                    .map(|l| l[name.len()..].trim().to_owned())
            };
            let length: usize = header("content-length:").and_then(|v| v.parse().ok()).unwrap_or(0);
            let boundary = header("content-type:").and_then(|v| v.split("boundary=").nth(1).map(str::to_owned)).unwrap_or_default();
            while buf.len() < split + length {
                match sock.read(&mut chunk) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => buf.extend_from_slice(&chunk[..n]),
                }
            }
            let body = &buf[split..];
            let marker = b"name=\"prompt\"\r\n\r\n";
            let prompt = find(body, marker, 0).map(|at| {
                let start = at + marker.len();
                let end = find(body, b"\r\n--", start).unwrap();
                String::from_utf8(body[start..end].to_vec()).unwrap()
            });
            let file = b"Content-Type: audio/wav\r\n\r\n";
            let start = find(body, file, 0).expect("a file part") + file.len();
            let end = body.len() - format!("\r\n--{boundary}--\r\n").len();
            let pcm: Vec<i16> = body[start + 44..end].chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]])).collect();
            seen.lock().unwrap().push(prompt);
            let json = serde_json::json!({ "text": fingerprint(&pcm) }).to_string();
            let _ = write!(
                sock,
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{json}",
                json.len()
            );
        }
    });
    Mock { url, prompts }
}

fn resident_kb() -> u64 {
    std::fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|s| s.lines().find(|l| l.starts_with("VmRSS:"))?.split_whitespace().nth(1)?.parse().ok())
        .unwrap_or(0)
}

/// 31 minutes of speech offered, faster than real time: the 30-minute cap
/// ends it, and every segment comes back from a mock Codex server through
/// the real client, in order. Heavy: run with --run-ignored.
#[test]
#[ignore]
fn long_thirty_minutes_through_the_whole_pipeline_in_order() {
    let root = tempfile::tempdir().unwrap();
    let auth = tempfile::tempdir().unwrap();
    std::fs::write(auth.path().join("auth.json"), r#"{"tokens":{"access_token":"test-token","account_id":"acct"}}"#).unwrap();
    let mock = mock_codex();
    let codex = Codex::new(
        codex::Client::with_url(&mock.url),
        AuthPaths { codex: auth.path().join("auth.json"), pi: auth.path().join("none.json") },
    );
    let audio = minute(3);
    let started = Instant::now();
    let before = resident_kb();
    let mut peak = before;
    let mut session = Session::start_with(
        root.path(),
        Kind::Dictation,
        serde_json::Value::Null,
        Looped::new(audio, Some(16_000 * 60 * 31)),
        Engines { codex: Some(Box::new(codex)), local: None },
        Options { recorder: fast().recorder, ..Options::default() },
    )
    .unwrap();
    let mut events = Vec::new();
    let mut ended = false;
    let mut recorded_in = Duration::ZERO;
    let until = Instant::now() + Duration::from_secs(15 * 60);
    loop {
        assert!(Instant::now() < until, "not settled: {} events", events.len());
        peak = peak.max(resident_kb());
        let Some(e) = session.recv_timeout(Duration::from_millis(100)) else { continue };
        if matches!(e, Event::Ended { .. }) {
            ended = true;
            recorded_in = started.elapsed();
        }
        let done = ended && matches!(e, Event::Settled { .. });
        events.push(e);
        if done {
            break;
        }
    }
    peak = peak.max(resident_kb());
    let segments = texts(&events).len();
    eprintln!(
        "rss before {before} kB, peak {peak} kB (+{} kB); {segments} segments; recorded in {recorded_in:?}, settled in {:?}",
        peak - before,
        started.elapsed()
    );
    assert!(events.contains(&Event::Ended { reason: EndReason::Limit, frames: 30 * 60 * 16_000 }), "{:?}", events.last());
    let warnings: Vec<_> = events.iter().filter(|e| matches!(e, Event::Warning { .. })).collect();
    assert_eq!(warnings.len(), 1);
    let Event::Warning { remaining } = warnings[0] else { unreachable!() };
    assert!(*remaining <= Duration::from_secs(300), "{remaining:?}");
    assert_eq!(events.last(), Some(&Event::Settled { kept: 0 }));
    assert!(segments >= 60, "{segments}");
    assert_transcript(&session.journal(), &events);
    assert_eq!(lock(&session.journal()).segments().iter().map(|s| s.frames).sum::<u64>(), 30 * 60 * 16_000);
    // One request per segment, each with the text before as its prompt.
    let prompts = mock.prompts.lock().unwrap().clone();
    assert_eq!(prompts.len(), segments);
    let texts = texts(&events);
    assert_eq!(prompts[0], None);
    for k in 1..segments {
        assert_eq!(prompts[k].as_deref(), Some(texts[k - 1].1.as_str()), "prompt of segment {k}");
    }
    assert_eq!(session.stop().unwrap().reason, EndReason::Limit);
    assert!(peak - before < 50 * 1024, "resident memory grew by {} kB", peak - before);
}

// ---- killed at minute ten ----

const KILL_ENV: &str = "ZEND_VOICE_KILL_CHILD";
const MARKER: &str = "minute-ten";

/// The child of the kill test: records into $ZEND_VOICE_KILL_CHILD until
/// it is killed. Does nothing without it.
#[test]
#[ignore]
fn long_kill_child() {
    let Some(root) = std::env::var_os(KILL_ENV) else { return };
    let session = Session::start_with(
        Path::new(&root),
        Kind::Dictation,
        serde_json::json!({"child": true}),
        Looped::new(minute(4), None),
        Engines { codex: Some(Box::new(Fingerprint)), local: None },
        Options { limit: Duration::from_secs(3600), warn_at: Duration::from_secs(3600), ..fast() },
    )
    .unwrap();
    while session.seconds() < 600.0 {
        std::thread::sleep(Duration::from_millis(2));
    }
    // A file, not stdout: the test harness may capture what a test prints.
    let marker = Path::new(&root).join(MARKER);
    std::fs::write(marker.with_extension("tmp"), format!("{}", session.seconds())).unwrap();
    std::fs::rename(marker.with_extension("tmp"), marker).unwrap();
    // Recording goes on until the parent kills this process.
    loop {
        std::thread::sleep(Duration::from_secs(1));
    }
}

/// A recording process gets SIGKILL once it has recorded ten minutes; its
/// journal recovers all of it, sample for sample, and transcribes.
#[cfg(unix)]
#[test]
#[ignore]
fn long_killed_at_minute_ten_recovers_the_audio() {
    use std::os::unix::process::ExitStatusExt;
    let root = tempfile::tempdir().unwrap();
    let started = Instant::now();
    let mut child = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "long::tests::long_kill_child", "--ignored", "--nocapture", "--test-threads=1"])
        .env(KILL_ENV, root.path())
        .stdout(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let marker = root.path().join(MARKER);
    let said = loop {
        if let Ok(said) = std::fs::read_to_string(&marker) {
            break said;
        }
        if let Some(status) = child.try_wait().unwrap() {
            panic!("the child ended without reaching minute ten: {status:?}");
        }
        if started.elapsed() > Duration::from_secs(300) {
            let _ = child.kill();
            panic!("the child did not reach minute ten in 5 min");
        }
        std::thread::sleep(Duration::from_millis(2));
    };
    // std's kill is SIGKILL on Unix: no destructor, no flush, no fsync.
    child.kill().unwrap();
    let status = child.wait().unwrap();
    assert_eq!(status.signal(), Some(9), "{status:?}");
    eprintln!("child had recorded {said} s after {:?}", started.elapsed());
    std::fs::remove_file(&marker).unwrap();

    let offered = recoverable(root.path());
    assert_eq!(offered.len(), 1);
    assert!(!offered[0].record.finished);
    let dir = offered[0].dir.clone();
    let journal = Journal::open(&dir).unwrap();
    let frames: u64 = journal.segments().iter().map(|s| s.frames).sum();
    eprintln!("recovered {:.1} s in {} segments", frames as f64 / 16_000.0, journal.segments().len());
    assert!(frames >= 599 * 16_000, "recovered only {frames} frames");
    let audio = minute(4);
    let mut at = 0usize;
    for s in journal.segments() {
        let pcm = journal.read_segment(s.index).unwrap();
        assert!(pcm.iter().enumerate().all(|(i, &v)| v == audio[(at + i) % audio.len()]), "segment {} differs", s.index);
        at += pcm.len();
    }
    drop(journal);

    let resumed = Session::resume(&dir, Engines { codex: Some(Box::new(Fingerprint)), local: None }, queue::tests::fast()).unwrap();
    let events = settle(&resumed, false, Duration::from_secs(120));
    assert_eq!(events.last(), Some(&Event::Settled { kept: 0 }));
    assert_transcript(&resumed.journal(), &events);
}
