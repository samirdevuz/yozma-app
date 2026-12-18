//! Any decoded audio to what the backend takes: 16 kHz, 16-bit, mono.

use yozma_core::audio::SAMPLE_RATE;
use yozma_core::resample::Resampler;

/// Takes interleaved frames at any rate and channel count, in blocks of any size.
pub struct Mono16k {
    rate: u32,
    channels: usize,
    /// Frames taken in, which says how long the result is once the filter is emptied.
    frames_in: u64,
    resampler: Resampler,
    mono: Vec<f32>,
    resampled: Vec<f32>,
    out: Vec<i16>,
    /// Samples already handed over by `take`.
    taken: usize,
}

impl Mono16k {
    pub fn new(rate: u32, channels: usize) -> Self {
        Self {
            rate: rate.max(1),
            channels: channels.max(1),
            frames_in: 0,
            resampler: Resampler::new(rate.max(1), SAMPLE_RATE),
            mono: Vec::new(),
            resampled: Vec::new(),
            out: Vec::new(),
            taken: 0,
        }
    }

    /// Interleaved samples between -1 and 1. A frame cut off at the end of the block is dropped.
    pub fn push(&mut self, interleaved: &[f32]) {
        self.mono.clear();
        // Channels are averaged: a voice message recorded in stereo is the same voice twice.
        let scale = 1.0 / self.channels as f32;
        self.frames_in += (interleaved.len() / self.channels) as u64;
        self.mono.extend(interleaved.chunks_exact(self.channels).map(|frame| frame.iter().sum::<f32>() * scale));
        self.resampled.clear();
        self.resampler.process(&self.mono, &mut self.resampled);
        let max = f32::from(i16::MAX);
        self.out.extend(self.resampled.iter().map(|sample| (sample * max).clamp(f32::from(i16::MIN), max) as i16));
    }

    /// The same, for 16-bit samples as Android's decoders give them.
    pub fn push_i16(&mut self, interleaved: &[i16]) {
        let as_float: Vec<f32> = interleaved.iter().map(|&sample| f32::from(sample) / 32_768.0).collect();
        self.push(&as_float);
    }

    /// Seconds converted so far.
    pub fn seconds(&self) -> f64 {
        (self.taken + self.out.len()) as f64 / f64::from(SAMPLE_RATE)
    }

    /// What is ready so far, so a long file never has to sit in memory whole.
    pub fn take(&mut self) -> Vec<i16> {
        // Never past the length the input so far stands for, so taking in pieces ends the same.
        let ready = self.length().saturating_sub(self.taken).min(self.out.len());
        self.taken += ready;
        self.out.drain(..ready).collect()
    }

    fn length(&self) -> usize {
        (self.frames_in * u64::from(SAMPLE_RATE) / u64::from(self.rate)) as usize
    }

    /// Lets the last few milliseconds out of the filter and hands over the whole recording.
    pub fn finish(mut self) -> Vec<i16> {
        let length = self.length();
        // Silence pushes the end of the recording out of the filter; what comes after is padding.
        let frames_in = self.frames_in;
        self.push(&vec![0.0f32; self.channels * self.rate.div_ceil(100) as usize]);
        self.frames_in = frames_in;
        self.out.truncate(length.saturating_sub(self.taken));
        std::mem::take(&mut self.out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(rate: u32, seconds: f32, channels: usize) -> Vec<f32> {
        let frames = (rate as f32 * seconds) as usize;
        (0..frames)
            .flat_map(|index| {
                let value = (index as f32 * 440.0 * std::f32::consts::TAU / rate as f32).sin() * 0.5;
                std::iter::repeat_n(value, channels)
            })
            .collect()
    }

    #[test]
    fn stereo_48k_becomes_mono_16k_of_the_same_length() {
        let mut pcm = Mono16k::new(48_000, 2);
        for block in tone(48_000, 2.0, 2).chunks(4_801) {
            pcm.push(block);
        }
        let out = pcm.finish();
        let seconds = out.len() as f64 / 16_000.0;
        assert!((seconds - 2.0).abs() < 0.01, "{seconds}");
        let peak = out.iter().map(|sample| sample.unsigned_abs()).max().unwrap();
        assert!((15_000..17_500).contains(&peak), "{peak}");
    }

    #[test]
    fn taking_as_it_goes_gives_the_same_samples() {
        let input = tone(44_100, 1.5, 1);
        let mut whole = Mono16k::new(44_100, 1);
        whole.push(&input);
        let whole = whole.finish();
        let mut pieces = Mono16k::new(44_100, 1);
        let mut out = Vec::new();
        for block in input.chunks(1_000) {
            pieces.push(block);
            out.extend(pieces.take());
        }
        out.extend(pieces.finish());
        // Block edges can round the filter phase differently: a few steps of 32 768, far below hearing.
        assert_eq!(out.len(), whole.len());
        let worst = out.iter().zip(&whole).map(|(a, b)| (i32::from(*a) - i32::from(*b)).abs()).max().unwrap();
        assert!(worst <= 8, "{worst}");
    }

    #[test]
    fn sixteen_bit_input_and_16k_mono_pass_through() {
        let mut pcm = Mono16k::new(16_000, 1);
        pcm.push_i16(&[0, 16_384, -16_384, 0]);
        assert_eq!(pcm.finish(), vec![0, 16_383, -16_383, 0]);
    }
}
