//! Streaming sample rate conversion with a table-driven windowed-sinc filter.
//!
//! Microphones run at 44.1 or 48 kHz and the speech model takes 16 kHz. A short FIR filter
//! does this with about a millisecond of delay, which matters because the sound still
//! inside the filter when the mic closes is the end of the user's sentence.

use std::f64::consts::PI;

/// Filter reach in zero crossings of the sinc on each side.
const LOBES: f64 = 16.0;
/// Fractional positions in the table. Nearest-phase error at this size sits far below the
/// noise of any microphone.
const PHASES: usize = 256;
/// Roll off slightly before Nyquist so the transition band does not alias into speech.
const CUTOFF_MARGIN: f64 = 0.95;

fn sinc(x: f64) -> f64 {
    if x.abs() < 1e-9 { 1.0 } else { (PI * x).sin() / (PI * x) }
}

fn blackman(position: f64) -> f64 {
    // position runs from -1 to 1 across the filter.
    let x = (position + 1.0) / 2.0;
    0.42 - 0.5 * (2.0 * PI * x).cos() + 0.08 * (4.0 * PI * x).cos()
}

pub struct Resampler {
    /// Input samples per output sample.
    step: f64,
    half: usize,
    table: Vec<f32>,
    history: Vec<f32>,
    /// Where the next output sample falls, in input samples from the start of `history`.
    position: f64,
    passthrough: bool,
}

impl Resampler {
    pub fn new(input_rate: u32, output_rate: u32) -> Self {
        let step = f64::from(input_rate) / f64::from(output_rate);
        let cutoff = (f64::from(output_rate) / f64::from(input_rate)).min(1.0) * CUTOFF_MARGIN;
        let half = (LOBES / cutoff).ceil() as usize;
        let width = half * 2;

        let mut table = vec![0.0f32; if input_rate == output_rate { 0 } else { PHASES * width }];
        for (phase, row) in table.chunks_exact_mut(width.max(1)).enumerate() {
            let fraction = phase as f64 / PHASES as f64;
            let mut sum = 0.0;
            let mut weights = vec![0.0f64; width];
            for (tap, weight) in weights.iter_mut().enumerate() {
                // Distance from this tap to the point being reconstructed.
                let x = tap as f64 - (half as f64 - 1.0) - fraction;
                *weight = cutoff * sinc(cutoff * x) * blackman((x / half as f64).clamp(-1.0, 1.0));
                sum += *weight;
            }
            // Normalised per row so silence stays silent and a constant signal stays constant.
            for (slot, weight) in row.iter_mut().zip(&weights) {
                *slot = (weight / sum) as f32;
            }
        }

        Self { step, half, table, history: vec![0.0; width], position: (half as f64) - 1.0, passthrough: input_rate == output_rate }
    }

    /// Appends the converted audio to `output`. Any block size gives the same result.
    pub fn process(&mut self, input: &[f32], output: &mut Vec<f32>) {
        if self.passthrough {
            output.extend_from_slice(input);
            return;
        }
        self.history.extend_from_slice(input);
        let width = self.half * 2;

        loop {
            let base = self.position.floor();
            let start = base as usize + 1 - (self.half - 1) - 1;
            if start + width > self.history.len() {
                break;
            }
            let fraction = self.position - base;
            let phase = ((fraction * PHASES as f64) as usize).min(PHASES - 1);
            let row = &self.table[phase * width..(phase + 1) * width];
            let window = &self.history[start..start + width];
            let sample: f32 = row.iter().zip(window).map(|(weight, value)| weight * value).sum();
            output.push(sample);
            self.position += self.step;
        }

        // Keep only what the next output sample can still reach.
        let keep_from = (self.position.floor() as usize + 1).saturating_sub(self.half);
        if keep_from > 0 {
            self.history.drain(..keep_from.min(self.history.len()));
            self.position -= keep_from as f64;
        }
    }
}

impl Drop for Resampler {
    fn drop(&mut self) {
        // The history holds the tail of what the user said.
        for sample in &mut self.history {
            // SAFETY: the reference is valid; volatile keeps this write from being removed.
            unsafe { std::ptr::write_volatile(sample, 0.0) };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine(frequency: f64, rate: u32, seconds: f64) -> Vec<f32> {
        let count = (f64::from(rate) * seconds) as usize;
        (0..count).map(|index| (2.0 * PI * frequency * index as f64 / f64::from(rate)).sin() as f32 * 0.5).collect()
    }

    fn rms(samples: &[f32]) -> f64 {
        (samples.iter().map(|&s| f64::from(s) * f64::from(s)).sum::<f64>() / samples.len() as f64).sqrt()
    }

    /// Goertzel: how much of one frequency is in the signal.
    fn power_at(samples: &[f32], frequency: f64, rate: f64) -> f64 {
        let omega = 2.0 * PI * frequency / rate;
        let (mut previous, mut before) = (0.0, 0.0);
        for &sample in samples {
            let current = f64::from(sample) + 2.0 * omega.cos() * previous - before;
            before = previous;
            previous = current;
        }
        (previous * previous + before * before - 2.0 * omega.cos() * previous * before).sqrt() / samples.len() as f64 * 2.0
    }

    fn convert(input: &[f32], from: u32, to: u32) -> Vec<f32> {
        let mut resampler = Resampler::new(from, to);
        let mut output = Vec::new();
        resampler.process(input, &mut output);
        output
    }

    #[test]
    fn speech_frequencies_pass_unharmed() {
        for rate in [44_100, 48_000, 96_000] {
            for frequency in [200.0, 1_000.0, 3_400.0, 6_000.0] {
                let output = convert(&sine(frequency, rate, 1.0), rate, 16_000);
                let body = &output[100..output.len() - 100];
                let gain = rms(body) / (0.5 / 2f64.sqrt());
                assert!((gain - 1.0).abs() < 0.02, "{rate} Hz, {frequency} Hz: gain {gain}");
                assert!((power_at(body, frequency, 16_000.0) - 0.5).abs() < 0.02, "{rate} Hz, {frequency} Hz");
            }
        }
    }

    #[test]
    fn what_cannot_exist_at_16_khz_is_removed_rather_than_folded_back() {
        for rate in [44_100, 48_000] {
            for frequency in [9_000.0, 12_000.0, 15_000.0, 20_000.0] {
                let output = convert(&sine(frequency, rate, 1.0), rate, 16_000);
                let body = &output[100..output.len() - 100];
                let gain = rms(body) / (0.5 / 2f64.sqrt());
                assert!(gain < 0.01, "{rate} Hz, {frequency} Hz leaked through at gain {gain}");
            }
        }
    }

    #[test]
    fn output_length_follows_the_ratio() {
        for rate in [8_000, 22_050, 44_100, 48_000] {
            let output = convert(&vec![0.0; rate as usize], rate, 16_000);
            assert!((output.len() as i64 - 16_000).abs() < 64, "{rate} Hz gave {}", output.len());
        }
    }

    #[test]
    fn block_size_makes_no_difference() {
        let input = sine(440.0, 48_000, 0.5);
        let whole = convert(&input, 48_000, 16_000);
        let mut resampler = Resampler::new(48_000, 16_000);
        let mut pieces = Vec::new();
        for block in input.chunks(137) {
            resampler.process(block, &mut pieces);
        }
        assert_eq!(whole.len(), pieces.len());
        for (a, b) in whole.iter().zip(&pieces) {
            assert!((a - b).abs() < 1e-5);
        }
    }

    #[test]
    fn matching_rates_pass_through_untouched() {
        let input = sine(440.0, 16_000, 0.1);
        assert_eq!(convert(&input, 16_000, 16_000), input);
    }

    #[test]
    fn silence_stays_silent_and_the_delay_is_short() {
        assert!(convert(&vec![0.0; 4_800], 48_000, 16_000).iter().all(|&s| s == 0.0));
        // An impulse must come out within the filter's reach: under 2 ms at 48 kHz.
        let mut input = vec![0.0; 4_800];
        input[2_400] = 1.0;
        let output = convert(&input, 48_000, 16_000);
        let peak = output.iter().enumerate().max_by(|a, b| a.1.abs().total_cmp(&b.1.abs())).map(|(index, _)| index).unwrap();
        assert!((peak as i64 - 800).abs() <= 32, "impulse emerged at {peak}");
    }
}
