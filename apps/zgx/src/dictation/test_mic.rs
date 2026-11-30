//! A microphone for an offscreen test instance, which has none: a WAV file
//! said into it in real time, over and over until the recording stops
//! (`ZEND_DICTATION_TEST_MIC=<file.wav>`). Also as fast as the writer reads
//! (`fast`), for tests.
use std::time::Instant;
use zend_voice::recorder::{Source, Status};

pub struct WavMic {
    samples: Vec<f32>,
    rate: u32,
    /// Samples handed out so far.
    at: u64,
    started: Instant,
    /// As fast as read, not in real time.
    fast: bool,
    /// Ends after this many samples (else it loops until stopped).
    total: Option<u64>,
}

impl WavMic {
    pub fn open(path: &std::path::Path) -> Result<Self, String> {
        let bytes = std::fs::read(path).map_err(|e| format!("No microphone available ({}: {e})", path.display()))?;
        let (samples, rate) = decode(&bytes)?;
        Ok(Self::new(samples, rate))
    }
    pub fn new(samples: Vec<f32>, rate: u32) -> Self {
        Self { samples, rate, at: 0, started: Instant::now(), fast: false, total: None }
    }
    /// As fast as the writer reads, ending after `total` samples when given.
    pub fn fast(mut self, total: Option<u64>) -> Self {
        self.fast = true;
        self.total = total;
        self
    }
}

impl Source for WavMic {
    fn rate(&self) -> u32 {
        self.rate
    }
    fn read(&mut self, out: &mut Vec<f32>) -> Status {
        let len = self.samples.len() as u64;
        if len == 0 {
            return Status::Ended(zend_voice::recorder::EndReason::SourceEnded);
        }
        let said = if self.fast {
            self.at + u64::from(self.rate) / 5
        } else {
            (self.started.elapsed().as_secs_f64() * f64::from(self.rate)) as u64
        };
        let until = self.total.map_or(said, |t| said.min(t));
        out.extend((self.at..until).map(|i| self.samples[(i % len) as usize]));
        self.at = self.at.max(until);
        if self.total == Some(self.at) {
            Status::Ended(zend_voice::recorder::EndReason::SourceEnded)
        } else {
            Status::Live
        }
    }
}

/// A 16-bit PCM WAV's samples, mixed to mono, and its rate.
pub fn decode(bytes: &[u8]) -> Result<(Vec<f32>, u32), String> {
    let bad = || "This audio file can't be read (16-bit PCM WAV only)".to_string();
    if bytes.len() < 12 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return Err(bad());
    }
    let (mut at, mut format) = (12, None);
    while at + 8 <= bytes.len() {
        let id = &bytes[at..at + 4];
        let size = u32::from_le_bytes(bytes[at + 4..at + 8].try_into().unwrap()) as usize;
        let body = &bytes[at + 8..(at + 8 + size).min(bytes.len())];
        if id == b"fmt " && body.len() >= 16 {
            let kind = u16::from_le_bytes([body[0], body[1]]);
            let channels = u16::from_le_bytes([body[2], body[3]]).max(1) as usize;
            let rate = u32::from_le_bytes(body[4..8].try_into().unwrap());
            let bits = u16::from_le_bytes([body[14], body[15]]);
            if kind != 1 || bits != 16 {
                return Err(bad());
            }
            format = Some((channels, rate));
        } else if id == b"data" {
            let (channels, rate) = format.ok_or_else(bad)?;
            let samples = body
                .chunks_exact(2 * channels)
                .map(|frame| {
                    frame.chunks_exact(2).map(|s| f32::from(i16::from_le_bytes([s[0], s[1]])) / 32768.0).sum::<f32>()
                        / channels as f32
                })
                .collect();
            return Ok((samples, rate));
        }
        at += 8 + size + (size & 1);
    }
    Err(bad())
}
