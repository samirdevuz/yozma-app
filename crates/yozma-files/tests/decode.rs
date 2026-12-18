//! Real files in each format the window offers, one second of a 440 Hz tone each.
#![cfg(feature = "decode")]

use yozma_files::decode::{BytesSource, FileSource};
use yozma_files::pcm::Mono16k;
use yozma_files::{AudioSource, Flow, ReadError};

fn fixture(name: &str) -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures").join(name)
}

fn to_16k(source: &mut dyn AudioSource) -> Result<Vec<i16>, ReadError> {
    let mut converter: Option<Mono16k> = None;
    source.read(&mut |block| {
        converter.get_or_insert_with(|| Mono16k::new(block.rate, block.channels)).push(block.samples);
        Flow::More
    })?;
    Ok(converter.map(Mono16k::finish).unwrap_or_default())
}

#[test]
fn every_offered_format_decodes_to_a_second_of_16k_mono() {
    for name in ["tone.mp3", "tone.m4a", "tone.oga", "voice.ogg", "voice.webm", "stereo.flac"] {
        let samples = to_16k(&mut FileSource::new(fixture(name))).unwrap_or_else(|error| panic!("{name}: {error:?}"));
        let seconds = samples.len() as f64 / 16_000.0;
        // Encoders pad a little at either end; Opus and MP3 a few tens of milliseconds.
        assert!((0.95..1.1).contains(&seconds), "{name}: {seconds}");
        let middle = &samples[4_000..12_000];
        let peak = middle.iter().map(|sample| sample.unsigned_abs()).max().unwrap();
        // The tone is an eighth of full scale, and a little less where it was spread over two channels.
        assert!(peak > 2_000, "{name}: the tone is missing ({peak})");
    }
}

#[test]
fn a_voice_message_in_memory_reads_like_the_file() {
    let bytes = std::fs::read(fixture("voice.ogg")).unwrap();
    let from_memory = to_16k(&mut BytesSource::new(bytes, Some("ogg".into()))).unwrap();
    let from_file = to_16k(&mut FileSource::new(fixture("voice.ogg"))).unwrap();
    assert_eq!(from_memory, from_file);
}

#[test]
fn something_that_is_not_audio_says_so() {
    let mut source = BytesSource::new(b"this is a text file, not a song".to_vec(), Some("mp3".into()));
    assert_eq!(to_16k(&mut source), Err(ReadError::Unsupported));
    let mut missing = FileSource::new(fixture("nothing-here.mp3"));
    assert!(matches!(to_16k(&mut missing), Err(ReadError::Broken(_))));
}
