//! Where audio comes from. Both sources hand the engine 16 kHz mono chunks and write nothing
//! to disk; the WAV source exists so a whole dictation can be exercised without speaking.

mod mic;
mod wav;

pub use mic::{MicChoice, MicSource, input_device_names, privacy_block};
pub use wav::{WavError, WavSource, decode_wav};
pub use yozma_core::resample::Resampler;

use yozma_core::audio::{CHUNK_SAMPLES, wipe_samples};

/// Collects resampled audio into the 100 ms pieces the rest of the app works with.
pub(crate) struct Chunker {
    pending: Vec<i16>,
}

impl Chunker {
    pub(crate) fn new() -> Self {
        Self { pending: Vec::with_capacity(CHUNK_SAMPLES) }
    }

    pub(crate) fn push(&mut self, samples: &[f32], mut emit: impl FnMut(Box<[i16]>)) {
        for &sample in samples {
            self.pending.push((sample * f32::from(i16::MAX)).clamp(f32::from(i16::MIN), f32::from(i16::MAX)) as i16);
            if self.pending.len() == CHUNK_SAMPLES {
                emit(self.pending.as_slice().into());
                wipe_samples(&mut self.pending);
                self.pending.clear();
            }
        }
    }
}

impl Drop for Chunker {
    fn drop(&mut self) {
        wipe_samples(&mut self.pending);
    }
}
