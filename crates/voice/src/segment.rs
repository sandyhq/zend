//! Where to cut a recording into segments for transcription, streaming.
//!
//! Energy per 10 ms frame (RMS). The noise floor adapts: the 10th percentile
//! of the last 10 s of frames; a frame is quiet below twice the floor (+6 dB)
//! or below an absolute -60 dBFS. A segment is cut in the middle of a pause of
//! at least 600 ms once the cut leaves it at least 8 s long; a segment that
//! reaches 30 s without one is cut in its quietest 200 ms in the last 5 s,
//! between that window's two quietest neighbouring frames. No overlap: every sample is in exactly one segment. The cut at
//! stop is the recorder's.
use std::collections::VecDeque;

const FRAME_MS: usize = 10;
const MIN_SEGMENT_MS: usize = 8_000;
const MAX_SEGMENT_MS: usize = 30_000;
const PAUSE_MS: usize = 600;
const SEARCH_MS: usize = 5_000;
const WINDOW_MS: usize = 200;
const FLOOR_MS: usize = 10_000;
const FLOOR_EVERY_MS: usize = 100;
const FLOOR_PERCENTILE: usize = 10;
const QUIET_OVER_FLOOR: f32 = 2.0;
/// -60 dBFS in i16 units.
const ABSOLUTE_QUIET: f32 = 32.768;

pub struct Segmenter {
    frame: usize,
    /// Absolute sample position of the current segment's start.
    start: u64,
    /// RMS of each whole frame of the current segment (at most 30 s).
    energies: Vec<f32>,
    partial_sum: f64,
    partial_len: usize,
    quiet_run: usize,
    history: VecDeque<f32>,
    scratch: Vec<f32>,
    since_floor: usize,
    floor: f32,
}

impl Segmenter {
    pub fn new(rate: u32) -> Self {
        let frame = (rate as usize * FRAME_MS / 1000).max(1);
        let history = FLOOR_MS / FRAME_MS;
        Self {
            frame,
            start: 0,
            energies: Vec::with_capacity(MAX_SEGMENT_MS / FRAME_MS + 1),
            partial_sum: 0.0,
            partial_len: 0,
            quiet_run: 0,
            history: VecDeque::with_capacity(history + 1),
            scratch: Vec::with_capacity(history),
            since_floor: 0,
            floor: 0.0,
        }
    }

    /// Feed the next samples; returns the absolute sample positions (from
    /// the start of the recording) at which to cut, in order. A cut is never
    /// past what was fed.
    pub fn push(&mut self, samples: &[i16]) -> Vec<u64> {
        let mut cuts = Vec::new();
        let mut rest = samples;
        while !rest.is_empty() {
            let take = (self.frame - self.partial_len).min(rest.len());
            for &s in &rest[..take] {
                self.partial_sum += f64::from(s) * f64::from(s);
            }
            self.partial_len += take;
            rest = &rest[take..];
            if self.partial_len == self.frame {
                let rms = (self.partial_sum / self.frame as f64).sqrt() as f32;
                self.partial_sum = 0.0;
                self.partial_len = 0;
                if let Some(cut) = self.frame_done(rms) {
                    cuts.push(cut);
                }
            }
        }
        cuts
    }

    /// The current noise floor, RMS in i16 units.
    pub fn floor(&self) -> f32 {
        self.floor
    }

    fn frame_done(&mut self, rms: f32) -> Option<u64> {
        if self.history.len() == FLOOR_MS / FRAME_MS {
            self.history.pop_front();
        }
        self.history.push_back(rms);
        self.since_floor += 1;
        if self.history.len() == 1 || self.since_floor >= FLOOR_EVERY_MS / FRAME_MS {
            self.since_floor = 0;
            self.scratch.clear();
            self.scratch.extend(self.history.iter().copied());
            let k = (self.scratch.len() * FLOOR_PERCENTILE / 100).min(self.scratch.len() - 1);
            let (_, floor, _) = self.scratch.select_nth_unstable_by(k, f32::total_cmp);
            self.floor = *floor;
        }
        let quiet = rms < (self.floor * QUIET_OVER_FLOOR).max(ABSOLUTE_QUIET);
        self.quiet_run = if quiet { self.quiet_run + 1 } else { 0 };
        self.energies.push(rms);

        let n = self.energies.len();
        let min = MIN_SEGMENT_MS / FRAME_MS;
        if self.quiet_run >= PAUSE_MS / FRAME_MS {
            let at = n - self.quiet_run / 2;
            if at >= min {
                return Some(self.cut(at));
            }
        }
        if n >= MAX_SEGMENT_MS / FRAME_MS {
            let window = WINDOW_MS / FRAME_MS;
            let from = n - SEARCH_MS / FRAME_MS;
            let power = |i: usize| -> f32 { self.energies[i..i + window].iter().map(|e| e * e).sum() };
            let mut best = from;
            let mut best_power = power(from);
            for i in from + 1..=n - window {
                let p = power(i);
                if p < best_power {
                    best = i;
                    best_power = p;
                }
            }
            // Within it, between its two quietest neighbouring frames, so the
            // samples on both sides of the cut are quiet.
            let at = (best + 1..best + window)
                .min_by(|&a, &b| {
                    let pair = |k: usize| self.energies[k - 1] + self.energies[k];
                    pair(a).total_cmp(&pair(b))
                })
                .unwrap_or(best + window / 2);
            return Some(self.cut(at));
        }
        None
    }

    /// Cut after "at" whole frames of the current segment.
    fn cut(&mut self, at: usize) -> u64 {
        let position = self.start + (at * self.frame) as u64;
        self.energies.drain(..at);
        self.quiet_run = self.quiet_run.min(self.energies.len());
        self.start = position;
        position
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    const RATE: usize = 16_000;

    /// Deterministic noise, so a failure reproduces.
    pub(crate) struct Noise(u64);
    impl Noise {
        pub(crate) fn new(seed: u64) -> Self {
            Self(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1)
        }
        pub(crate) fn next(&mut self) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0
        }
        /// In lo..hi.
        pub(crate) fn range(&mut self, lo: usize, hi: usize) -> usize {
            lo + (self.next() % (hi - lo) as u64) as usize
        }
        fn sample(&mut self, amplitude: f32) -> i16 {
            let u = (self.next() >> 11) as f32 / (1u64 << 53) as f32 * 2.0 - 1.0;
            (u * amplitude) as i16
        }
    }

    /// Speech-like audio at 16 kHz: syllables of loud noise with short gaps
    /// at the floor between them, sentences of sentence_ms, and pauses of
    /// pause_ms between sentences (none when pause_ms.1 is 0). Returns the
    /// samples and the pauses as sample ranges.
    pub(crate) fn speech(
        seconds: usize,
        sentence_ms: (usize, usize),
        pause_ms: (usize, usize),
        floor: f32,
        seed: u64,
    ) -> (Vec<i16>, Vec<std::ops::Range<usize>>) {
        let mut noise = Noise::new(seed);
        let mut out = Vec::with_capacity(seconds * RATE);
        let mut pauses = Vec::new();
        let ms = |n: usize| n * RATE / 1000;
        while out.len() < seconds * RATE {
            let sentence_end = out.len() + ms(noise.range(sentence_ms.0, sentence_ms.1));
            while out.len() < sentence_end {
                let loud = noise.range(2_000, 9_000) as f32;
                for _ in 0..ms(noise.range(120, 260)) {
                    let s = noise.sample(loud);
                    out.push(s);
                }
                for _ in 0..ms(noise.range(30, 140)) {
                    let s = noise.sample(floor);
                    out.push(s);
                }
            }
            if pause_ms.1 > 0 {
                let start = out.len();
                for _ in 0..ms(noise.range(pause_ms.0, pause_ms.1)) {
                    let s = noise.sample(floor);
                    out.push(s);
                }
                pauses.push(start..out.len());
            }
        }
        out.truncate(seconds * RATE);
        (out, pauses)
    }

    /// Cuts for audio fed in chunks of random size, as a writer would.
    fn cut(audio: &[i16], seed: u64) -> Vec<u64> {
        let mut segmenter = Segmenter::new(RATE as u32);
        let mut noise = Noise::new(seed);
        let mut cuts = Vec::new();
        let mut at = 0;
        while at < audio.len() {
            let n = noise.range(1, 4_000).min(audio.len() - at);
            let found = segmenter.push(&audio[at..at + n]);
            at += n;
            assert!(found.iter().all(|&c| c <= at as u64), "a cut past what was fed");
            cuts.extend(found);
        }
        cuts
    }

    fn lengths(cuts: &[u64], total: usize) -> Vec<f32> {
        let mut bounds = vec![0];
        bounds.extend_from_slice(cuts);
        bounds.push(total as u64);
        bounds.windows(2).map(|w| (w[1] - w[0]) as f32 / RATE as f32).collect()
    }

    #[test]
    fn segment_cuts_fall_in_pauses() {
        for seed in 1..=5 {
            let (audio, pauses) = speech(180, (3_000, 9_000), (700, 1_600), 40.0, seed);
            let cuts = cut(&audio, seed * 7);
            assert!(cuts.len() >= 10, "seed {seed}: {} cuts", cuts.len());
            for &c in &cuts {
                let c = c as usize;
                let Some(pause) = pauses.iter().find(|p| p.contains(&c)) else {
                    panic!("seed {seed}: cut at {:.3} s is not in a pause", c as f32 / RATE as f32)
                };
                // Not at the pause's edge: some silence stays on each side.
                assert!(
                    c - pause.start >= RATE / 10 && pause.end - c >= RATE / 10,
                    "seed {seed}: cut at the edge of {pause:?}: {c}"
                );
            }
            assert!(cuts.windows(2).all(|w| w[0] < w[1]));
        }
    }

    #[test]
    fn segment_continuous_speech_is_cut_by_thirty_seconds() {
        // Syllables only: no gap reaches 600 ms.
        let (audio, pauses) = speech(125, (200_000, 200_001), (0, 0), 40.0, 11);
        assert!(pauses.is_empty());
        let cuts = cut(&audio, 3);
        let lengths = lengths(&cuts, audio.len());
        assert!(cuts.len() >= 4, "{lengths:?}");
        for l in &lengths[..lengths.len() - 1] {
            assert!((25.0..=30.0).contains(l), "{lengths:?}");
        }
        // The forced cut lands in the quietest window: inside a syllable gap
        // (at the floor), not in a syllable.
        for &c in &cuts {
            let c = c as usize;
            let around = &audio[c - 40..c + 40];
            assert!(around.iter().all(|s| s.abs() <= 40), "cut at {c} is in a syllable");
        }
    }

    #[test]
    fn segment_never_shorter_than_eight_seconds_except_the_last() {
        // A pause every 1-3 s: plenty of chances to cut too early.
        for seed in 20..25 {
            let (audio, _) = speech(200, (800, 3_000), (650, 1_200), 40.0, seed);
            let cuts = cut(&audio, seed);
            let lengths = lengths(&cuts, audio.len());
            assert!(cuts.len() >= 15, "{lengths:?}");
            for l in &lengths[..lengths.len() - 1] {
                assert!((8.0..=30.0).contains(l), "seed {seed}: {lengths:?}");
            }
        }
    }

    #[test]
    fn segment_floor_adapts_to_a_louder_room() {
        // The room gets 20 dB noisier after a minute; pauses still count.
        let (mut audio, mut pauses) = speech(60, (3_000, 9_000), (700, 1_600), 30.0, 31);
        let (loud, loud_pauses) = speech(120, (3_000, 9_000), (700, 1_600), 300.0, 32);
        let offset = audio.len();
        audio.extend(loud);
        pauses.extend(loud_pauses.into_iter().map(|p| p.start + offset..p.end + offset));
        let cuts = cut(&audio, 5);
        let late: Vec<_> = cuts.iter().filter(|&&c| c as usize > offset + 15 * RATE).collect();
        assert!(late.len() >= 4, "{cuts:?}");
        for &&c in &late {
            assert!(pauses.iter().any(|p| p.contains(&(c as usize))), "cut at {c} not in a pause");
        }
    }

    #[test]
    fn segment_silence_and_tiny_chunks() {
        // Digital silence is one long pause: cut every 8 s, no more often (a
        // pause is cut in its middle, so each cut is seen 8 s later).
        let mut s = Segmenter::new(RATE as u32);
        let mut cuts = Vec::new();
        let chunks = 50 * RATE / 7;
        for _ in 0..chunks {
            cuts.extend(s.push(&[0; 7]));
        }
        let lengths = lengths(&cuts, chunks * 7);
        assert_eq!(cuts.len(), 5, "{lengths:?}");
        assert!(lengths[..5].iter().all(|l| (8.0..8.4).contains(l)), "{lengths:?}");
        // Memory stays bounded however long it runs.
        assert!(s.energies.capacity() <= MAX_SEGMENT_MS / FRAME_MS + 1);
        assert!(s.history.len() <= FLOOR_MS / FRAME_MS);
    }
}
