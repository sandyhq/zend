//! Where a memo's sound comes from: the voice crate's [`VoiceSource`], the
//! microphone, or for an offscreen test instance a WAV file played into it
//! in real time (`ZEND_IDEAS_TEST_MIC`).
use std::{path::PathBuf, sync::Arc, time::Instant};
use zend_voice::recorder::{EndReason, Source as VoiceSource, Status};

use super::wav;

/// Opens the sound for one recording, on a thread of its own (the
/// microphone can take a moment). The argument is the chosen input device.
pub type MakeSource = Arc<dyn Fn(Option<String>) -> Result<Box<dyn VoiceSource>, String> + Send + Sync>;

/// A boxed source is a source.
pub struct Boxed(pub Box<dyn VoiceSource>);
impl VoiceSource for Boxed {
    fn rate(&self) -> u32 {
        self.0.rate()
    }
    fn read(&mut self, out: &mut Vec<f32>) -> Status {
        self.0.read(out)
    }
    fn dropped(&self) -> u64 {
        self.0.dropped()
    }
}

/// The microphone (`device`: an input device id; none: the default).
pub fn microphone() -> MakeSource {
    Arc::new(|device: Option<String>| {
        zend_voice::Microphone::start(device.as_deref())
            .map(|m| Box::new(m) as Box<dyn VoiceSource>)
            .map_err(|e| e.to_string())
    })
}

/// A WAV file as if it were said into the microphone: as much of it as has
/// "been said" by the time it is read; at its end the source ends.
struct FileMic {
    samples: Vec<f32>,
    rate: u32,
    started: Instant,
    given: usize,
}
impl VoiceSource for FileMic {
    fn rate(&self) -> u32 {
        self.rate
    }
    fn read(&mut self, out: &mut Vec<f32>) -> Status {
        let said = ((self.started.elapsed().as_secs_f64() * f64::from(self.rate)) as usize).min(self.samples.len());
        out.extend_from_slice(&self.samples[self.given..said]);
        self.given = said;
        if said >= self.samples.len() { Status::Ended(EndReason::SourceEnded) } else { Status::Live }
    }
}

/// Only for an offscreen test instance with no microphone.
pub fn file(path: PathBuf) -> MakeSource {
    Arc::new(move |_device| {
        let bytes = std::fs::read(&path).map_err(|e| format!("No microphone available ({}: {e})", path.display()))?;
        let (samples, rate) = wav::decode(&bytes)?;
        Ok(Box::new(FileMic { samples, rate, started: Instant::now(), given: 0 }) as Box<dyn VoiceSource>)
    })
}
