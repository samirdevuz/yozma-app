//! A long recording in parts the backend takes, cut where the speaker pauses.
//!
//! The backend takes at most five minutes in one request. A cut in the middle of a word loses
//! that word on both sides, so each cut goes at the quietest moment of the last minute before
//! the limit.

use std::ops::Range;
use yozma_core::audio::SAMPLE_RATE;

/// The backend's limit for one part.
pub const MAX_PART_SECONDS: u32 = 300;
/// How far back from the limit a pause is looked for.
const SEARCH_SECONDS: u32 = 60;
/// Pauses are measured in 20 ms frames.
const FRAME: usize = SAMPLE_RATE as usize / 50;

/// Where each part starts and ends, in samples. Together the parts cover the whole recording.
pub fn parts(samples: &[i16]) -> Vec<Range<usize>> {
    let mut cutter = Cutter::default();
    cutter.push(samples);
    cutter.finish()
}

/// Finds the same cuts as `parts` while the audio streams past, holding at most one part.
pub struct Cutter {
    max: usize,
    search: usize,
    pending: Vec<i16>,
    /// Where `pending` starts in the whole recording.
    offset: usize,
    cuts: Vec<usize>,
}

impl Default for Cutter {
    fn default() -> Self {
        let rate = SAMPLE_RATE as usize;
        Self::within(MAX_PART_SECONDS as usize * rate, SEARCH_SECONDS as usize * rate)
    }
}

impl Cutter {
    fn within(max: usize, search: usize) -> Self {
        Self { max, search, pending: Vec::new(), offset: 0, cuts: Vec::new() }
    }

    pub fn push(&mut self, samples: &[i16]) {
        self.pending.extend_from_slice(samples);
        while self.pending.len() > self.max {
            let from = self.max - self.search;
            let cut = quietest(&self.pending[from..self.max]).map_or(self.max, |at| from + at);
            self.cuts.push(self.offset + cut);
            self.pending.drain(..cut);
            self.offset += cut;
        }
    }

    /// The parts of everything pushed, as `parts` gives them.
    pub fn finish(self) -> Vec<Range<usize>> {
        let end = self.offset + self.pending.len();
        let mut starts = vec![0];
        starts.extend(&self.cuts);
        let mut ends = self.cuts.clone();
        ends.push(end);
        starts.into_iter().zip(ends).map(|(start, end)| start..end).collect()
    }
}

/// The middle of the quietest frame; of equally quiet ones the last, so parts stay long.
fn quietest(window: &[i16]) -> Option<usize> {
    window
        .as_chunks::<FRAME>()
        .0
        .iter()
        .enumerate()
        .map(|(index, frame)| (frame.iter().map(|&sample| i64::from(sample).pow(2)).sum::<i64>(), index))
        .min_by(|a, b| a.0.cmp(&b.0).then(b.1.cmp(&a.1)))
        .map(|(_, index)| index * FRAME + FRAME / 2)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Speech-like noise with silence at the given seconds.
    fn recording(seconds: usize, pauses: &[usize]) -> Vec<i16> {
        let mut seed = 7u32;
        (0..seconds * 16_000)
            .map(|index| {
                seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
                let second = index / 16_000;
                if pauses.contains(&second) { 0 } else { ((seed >> 16) as i16) / 4 }
            })
            .collect()
    }

    #[test]
    fn a_short_recording_is_one_part() {
        let samples = recording(30, &[]);
        assert_eq!(parts(&samples), vec![0..samples.len()]);
        assert_eq!(parts(&[]), vec![0..0]);
    }

    #[test]
    fn a_long_recording_is_cut_in_its_pauses_and_no_part_is_too_long() {
        let samples = recording(700, &[262, 530]);
        let found = parts(&samples);
        assert_eq!(found.len(), 3);
        assert_eq!(found.first().unwrap().start, 0);
        assert_eq!(found.last().unwrap().end, samples.len());
        for pair in found.windows(2) {
            assert_eq!(pair[0].end, pair[1].start);
        }
        for part in &found {
            assert!(part.len() <= 300 * 16_000);
        }
        assert_eq!(found[0].end / 16_000, 262);
        assert_eq!(found[1].end / 16_000, 530);
    }

    #[test]
    fn the_streaming_cutter_finds_the_same_parts() {
        let samples = recording(700, &[262, 530]);
        let mut cutter = Cutter::default();
        for block in samples.chunks(48_000) {
            cutter.push(block);
        }
        assert_eq!(cutter.finish(), parts(&samples));
        assert_eq!(Cutter::default().finish(), vec![0..0]);
    }

    #[test]
    fn without_any_pause_it_still_cuts_within_the_limit() {
        let samples = recording(650, &[]);
        let found = parts(&samples);
        assert_eq!(found.len(), 3);
        assert!(found.iter().all(|part| part.len() <= 300 * 16_000));
    }
}
