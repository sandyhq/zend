//! The lock-free path from the audio callback to the recorder's writer: a
//! single-producer single-consumer ring of mono f32 samples. The callback
//! only downmixes and pushes; it never locks, allocates or blocks. What
//! doesn't fit is dropped and counted.
use crate::recorder::{EndReason, Source, Status};
use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicU64, Ordering},
};

struct Shared {
    dropped: AtomicU64,
    failed: AtomicBool,
}

/// The callback's end.
pub struct Producer {
    ring: rtrb::Producer<f32>,
    shared: Arc<Shared>,
}

/// The writer's end: a [Source] that ends when the producer is dropped (and
/// the ring is drained) or fails.
pub struct RingSource {
    ring: rtrb::Consumer<f32>,
    shared: Arc<Shared>,
    rate: u32,
}

/// A ring holding "capacity" mono samples at "rate" Hz.
pub fn channel(rate: u32, capacity: usize) -> (Producer, RingSource) {
    let (producer, consumer) = rtrb::RingBuffer::new(capacity.max(1));
    let shared = Arc::new(Shared {
        dropped: AtomicU64::new(0),
        failed: AtomicBool::new(false),
    });
    (
        Producer {
            ring: producer,
            shared: shared.clone(),
        },
        RingSource {
            ring: consumer,
            shared,
            rate,
        },
    )
}

impl Producer {
    /// From the audio callback: interleaved frames of "channels" samples,
    /// downmixed to mono.
    pub fn push_frames<T: cpal::Sample>(&mut self, data: &[T], channels: usize)
    where
        f32: cpal::FromSample<T>,
    {
        let channels = channels.max(1);
        let frames = data.len() / channels;
        let n = frames.min(self.ring.slots());
        if n > 0
            && let Ok(chunk) = self.ring.write_chunk_uninit(n)
        {
            chunk.fill_from_iter(data.chunks_exact(channels).map(|frame| {
                frame.iter().map(|s| s.to_sample::<f32>()).sum::<f32>() / channels as f32
            }));
        }
        if n < frames {
            self.shared
                .dropped
                .fetch_add((frames - n) as u64, Ordering::Relaxed);
        }
    }

    /// Mono samples; what doesn't fit is dropped and counted. Returns how
    /// many were taken.
    pub fn push(&mut self, mono: &[f32]) -> usize {
        let n = mono.len().min(self.ring.slots());
        if n > 0
            && let Ok(chunk) = self.ring.write_chunk_uninit(n)
        {
            chunk.fill_from_iter(mono.iter().copied());
        }
        if n < mono.len() {
            self.shared
                .dropped
                .fetch_add((mono.len() - n) as u64, Ordering::Relaxed);
        }
        n
    }

    /// Free room, in samples.
    pub fn slots(&self) -> usize {
        self.ring.slots()
    }

    /// A handle the stream's error callback can set: the device is gone.
    pub fn failure(&self) -> Failure {
        Failure(self.shared.clone())
    }
}

#[derive(Clone)]
pub struct Failure(Arc<Shared>);
impl Failure {
    pub fn fail(&self) {
        self.0.failed.store(true, Ordering::Release);
    }
}

impl Source for RingSource {
    fn rate(&self) -> u32 {
        self.rate
    }
    fn read(&mut self, out: &mut Vec<f32>) -> Status {
        // Seen before reading: everything pushed before it is in the ring.
        let abandoned = self.ring.is_abandoned();
        let failed = self.shared.failed.load(Ordering::Acquire);
        let n = self.ring.slots();
        if n > 0
            && let Ok(chunk) = self.ring.read_chunk(n)
        {
            let (a, b) = chunk.as_slices();
            out.extend_from_slice(a);
            out.extend_from_slice(b);
            chunk.commit_all();
        }
        if failed {
            Status::Ended(EndReason::DeviceLost)
        } else if abandoned && self.ring.is_empty() {
            Status::Ended(EndReason::SourceEnded)
        } else {
            Status::Live
        }
    }
    fn dropped(&self) -> u64 {
        self.shared.dropped.load(Ordering::Relaxed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cpal::Sample;

    #[test]
    fn ring_downmixes_every_format_and_counts_what_overflows() {
        fn check<T: cpal::Sample + cpal::FromSample<f32>>()
        where
            f32: cpal::FromSample<T>,
        {
            let (mut producer, mut source) = channel(16_000, 4);
            let input: Vec<T> = [-0.5_f32, 0.5, 0.25, 0.75, 0.0, 0.0, 1.0, 0.0, 0.5, 0.5, -1.0, -1.0]
                .into_iter()
                .map(|s| s.to_sample::<T>())
                .collect();
            producer.push_frames(&input, 2);
            assert_eq!(source.dropped(), 2, "six frames into four slots");
            let mut out = Vec::new();
            assert_eq!(source.read(&mut out), Status::Live);
            let expected = [0.0, 0.5, 0.0, 0.5];
            assert_eq!(out.len(), 4);
            assert!(out.iter().zip(expected).all(|(a, b)| (a - b).abs() < 0.01), "{out:?}");
            drop(producer);
            out.clear();
            assert_eq!(source.read(&mut out), Status::Ended(EndReason::SourceEnded));
        }
        check::<i8>();
        check::<i16>();
        check::<cpal::I24>();
        check::<i32>();
        check::<i64>();
        check::<u8>();
        check::<u16>();
        check::<cpal::U24>();
        check::<u32>();
        check::<u64>();
        check::<f32>();
        check::<f64>();
    }

    #[test]
    fn ring_drains_before_it_ends_and_reports_a_lost_device() {
        let (mut producer, mut source) = channel(16_000, 100);
        assert_eq!(producer.push(&[0.1; 60]), 60);
        drop(producer);
        let mut out = Vec::new();
        // Abandoned with samples left: those come out, and it ends.
        assert_eq!(source.read(&mut out), Status::Ended(EndReason::SourceEnded));
        assert_eq!(out.len(), 60);

        let (mut producer, mut source) = channel(16_000, 100);
        producer.push(&[0.1; 10]);
        producer.failure().fail();
        out.clear();
        assert_eq!(source.read(&mut out), Status::Ended(EndReason::DeviceLost));
        assert_eq!(out.len(), 10, "what came before the failure is kept");
    }
}
