//! Convert device-rate mono capture to the model's 16 kHz input on the worker,
//! and a recording to a speaker's rate for playback.
use anyhow::{Result, ensure};
use rubato::{FftFixedInOut, Resampler};

pub(crate) const MODEL_RATE: u32 = 16_000;

pub(crate) fn for_model(samples: Vec<f32>, rate: u32) -> Result<Vec<f32>> {
    ensure!(
        (8_000..=192_000).contains(&rate),
        "Unsupported microphone sample rate"
    );
    convert(samples, rate, MODEL_RATE)
}

/// Mono `samples` at `from` Hz, at `to` Hz: the same duration, the delay
/// of the filter taken off.
pub(crate) fn convert(samples: Vec<f32>, from: u32, to: u32) -> Result<Vec<f32>> {
    ensure!(
        (8_000..=192_000).contains(&from) && (8_000..=192_000).contains(&to),
        "Unsupported sample rate"
    );
    if from == to || samples.is_empty() {
        return Ok(samples);
    }
    let length = (samples.len() as u64 * to as u64 / from as u64) as usize;
    let mut resampler = FftFixedInOut::<f32>::new(from as usize, to as usize, 1024, 1)?;
    let delay = resampler.output_delay();
    let chunk = resampler.input_frames_next();
    let mut input = vec![vec![0.0; chunk]];
    let mut output = resampler.output_buffer_allocate(true);
    let mut converted = Vec::with_capacity(length + delay + resampler.output_frames_max());
    let mut offset = 0;
    // Zero padding also flushes the filter tail. Remove its delay so short
    // utterances keep both their beginning and end and retain their duration.
    while converted.len() < length + delay {
        input[0].fill(0.0);
        let end = (offset + chunk).min(samples.len());
        if offset < end {
            input[0][..end - offset].copy_from_slice(&samples[offset..end]);
        }
        let (_, written) = resampler.process_into_buffer(&input, &mut output, None)?;
        converted.extend_from_slice(&output[0][..written]);
        offset = end;
    }
    converted.drain(..delay);
    converted.truncate(length);
    Ok(converted)
}

/// [`convert`] for a stream: fed in pieces of any size, it yields exactly
/// what `convert` yields for the whole, holding at most one chunk.
pub(crate) struct Stream {
    from: u32,
    to: u32,
    fft: Option<(FftFixedInOut<f32>, Vec<Vec<f32>>, Vec<Vec<f32>>)>,
    pending: Vec<f32>,
    /// Filter delay still to drop from the output.
    skip: usize,
    fed: u64,
    produced: u64,
}

impl Stream {
    pub(crate) fn new(from: u32, to: u32) -> Result<Self> {
        ensure!(
            (8_000..=192_000).contains(&from) && (8_000..=192_000).contains(&to),
            "Unsupported sample rate"
        );
        let (fft, skip) = if from == to {
            (None, 0)
        } else {
            let fft = FftFixedInOut::<f32>::new(from as usize, to as usize, 1024, 1)?;
            let skip = fft.output_delay();
            let input = vec![vec![0.0; fft.input_frames_next()]];
            let output = fft.output_buffer_allocate(true);
            (Some((fft, input, output)), skip)
        };
        Ok(Self { from, to, fft, pending: Vec::new(), skip, fed: 0, produced: 0 })
    }

    pub(crate) fn push(&mut self, samples: &[f32], out: &mut Vec<f32>) -> Result<()> {
        self.fed += samples.len() as u64;
        let Some((fft, input, output)) = self.fft.as_mut() else {
            out.extend_from_slice(samples);
            self.produced += samples.len() as u64;
            return Ok(());
        };
        self.pending.extend_from_slice(samples);
        let chunk = input[0].len();
        let mut offset = 0;
        while self.pending.len() - offset >= chunk {
            input[0].copy_from_slice(&self.pending[offset..offset + chunk]);
            let (_, written) = fft.process_into_buffer(input, output, None)?;
            offset += chunk;
            let s = self.skip.min(written);
            self.skip -= s;
            out.extend_from_slice(&output[0][s..written]);
            self.produced += (written - s) as u64;
        }
        self.pending.drain(..offset);
        Ok(())
    }

    /// Flush the filter: the output is now `fed * to / from` long in all.
    pub(crate) fn finish(&mut self, out: &mut Vec<f32>) -> Result<()> {
        let length = self.fed * self.to as u64 / self.from as u64;
        let Some((fft, input, output)) = self.fft.as_mut() else {
            return Ok(());
        };
        while self.produced < length {
            input[0].fill(0.0);
            let n = self.pending.len().min(input[0].len());
            input[0][..n].copy_from_slice(&self.pending[..n]);
            self.pending.drain(..n);
            let (_, written) = fft.process_into_buffer(input, output, None)?;
            let s = self.skip.min(written);
            self.skip -= s;
            let take = ((written - s) as u64).min(length - self.produced) as usize;
            out.extend_from_slice(&output[0][s..s + take]);
            self.produced += take as u64;
        }
        self.pending.clear();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn stream_matches_convert_for_any_pieces() {
        for (from, seconds) in [(48_000, 3), (44_100, 2), (16_000, 2), (8_000, 1)] {
            let input = tone(from, 700.0).repeat(seconds);
            let whole = convert(input.clone(), from, MODEL_RATE).unwrap();
            let mut stream = Stream::new(from, MODEL_RATE).unwrap();
            let mut out = Vec::new();
            let mut at = 0;
            let mut step = 1;
            while at < input.len() {
                let n = step.min(input.len() - at);
                stream.push(&input[at..at + n], &mut out).unwrap();
                at += n;
                step = step * 7 % 3001 + 1;
            }
            stream.finish(&mut out).unwrap();
            assert_eq!(out.len(), whole.len(), "{from}");
            assert!(out.iter().zip(&whole).all(|(a, b)| (a - b).abs() < 1e-6), "{from}");
        }
    }
    fn tone(rate: u32, hz: f32) -> Vec<f32> {
        (0..rate)
            .map(|i| (std::f32::consts::TAU * hz * i as f32 / rate as f32).sin())
            .collect()
    }
    fn rms(samples: &[f32]) -> f32 {
        (samples.iter().map(|s| s * s).sum::<f32>() / samples.len() as f32).sqrt()
    }
    #[test]
    fn device_rates_preserve_duration_and_speech_band() {
        for rate in [8_000, 16_000, 24_000, 44_100, 48_000, 96_000] {
            let converted = for_model(tone(rate, 1_000.0), rate).unwrap();
            assert_eq!(converted.len(), MODEL_RATE as usize, "{rate}");
            // FFT filtering can leave a fractional-sample phase offset at
            // noninteger ratios. Assert frequency and amplitude, not phase.
            let steady = &converted[1000..15000];
            let cycles = steady
                .windows(2)
                .filter(|w| w[0] <= 0.0 && w[1] > 0.0)
                .count();
            assert!((874..=876).contains(&cycles), "{rate}: {cycles}");
            assert!(
                (rms(steady) - std::f32::consts::FRAC_1_SQRT_2).abs() < 0.01,
                "{rate}"
            );
        }
    }
    #[test]
    fn downsampling_filters_frequencies_above_model_nyquist() {
        let converted = for_model(tone(48_000, 12_000.0), 48_000).unwrap();
        assert!(rms(&converted[1000..15000]) < 0.01);
    }
    #[test]
    fn playback_upsampling_keeps_duration_and_pitch() {
        // A memo recorded at 16 kHz, played on a 48 kHz speaker.
        let converted = convert(tone(16_000, 440.0), 16_000, 48_000).unwrap();
        assert_eq!(converted.len(), 48_000);
        let steady = &converted[3000..45000];
        let cycles = steady.windows(2).filter(|w| w[0] <= 0.0 && w[1] > 0.0).count();
        assert!((384..=386).contains(&cycles), "{cycles}");
        assert!(convert(vec![1.0], 16_000, 0).is_err());
    }
    #[test]
    fn short_capture_and_invalid_rates_are_bounded() {
        assert_eq!(for_model(vec![0.0; 147], 44_100).unwrap().len(), 53);
        assert!(for_model(Vec::new(), 48_000).unwrap().is_empty());
        assert!(for_model(vec![1.0], 0).is_err());
    }
}
