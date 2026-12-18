//! Audio files on the computer: mp3, m4a/aac, ogg (Vorbis and Telegram's Opus), webm, flac, wav,
//! aiff and caf. Symphonia reads every container and most codecs; Opus goes to libopus.

use crate::source::{AudioSource, Block, Flow, ReadError};
use std::fs::File;
use std::path::PathBuf;
use symphonia::core::codecs::audio::AudioDecoderOptions;
use symphonia::core::codecs::audio::well_known::CODEC_ID_OPUS;
use symphonia::core::errors::Error;
use symphonia::core::formats::probe::Hint;
use symphonia::core::formats::{FormatOptions, FormatReader, TrackType};
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;

/// Opus always decodes at 48 kHz; 120 ms is the longest frame it has.
const OPUS_RATE: u32 = 48_000;
const OPUS_MAX_FRAME: usize = 48 * 120;

/// The file extensions the window offers. Others are tried too, by their content.
pub const EXTENSIONS: [&str; 12] = ["mp3", "m4a", "aac", "mp4", "ogg", "oga", "opus", "webm", "flac", "wav", "aiff", "caf"];

/// A file read from disk each time it is read. Nothing decoded is written anywhere.
pub struct FileSource {
    path: PathBuf,
}

impl FileSource {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }
}

impl AudioSource for FileSource {
    fn read(&mut self, sink: &mut dyn FnMut(Block<'_>) -> Flow) -> Result<(), ReadError> {
        let file = File::open(&self.path).map_err(|error| ReadError::Broken(error.kind().to_string()))?;
        let mut hint = Hint::new();
        if let Some(extension) = self.path.extension().and_then(|extension| extension.to_str()) {
            hint.with_extension(&extension.to_ascii_lowercase());
        }
        read_stream(MediaSourceStream::new(Box::new(file), Default::default()), &hint, sink)
    }
}

/// Bytes already in memory, such as a voice message dropped from another app.
pub struct BytesSource {
    bytes: Vec<u8>,
    extension: Option<String>,
}

impl BytesSource {
    pub fn new(bytes: Vec<u8>, extension: Option<String>) -> Self {
        Self { bytes, extension }
    }
}

impl AudioSource for BytesSource {
    fn read(&mut self, sink: &mut dyn FnMut(Block<'_>) -> Flow) -> Result<(), ReadError> {
        let mut hint = Hint::new();
        if let Some(extension) = &self.extension {
            hint.with_extension(&extension.to_ascii_lowercase());
        }
        let cursor = std::io::Cursor::new(self.bytes.clone());
        read_stream(MediaSourceStream::new(Box::new(cursor), Default::default()), &hint, sink)
    }
}

fn read_stream(stream: MediaSourceStream<'static>, hint: &Hint, sink: &mut dyn FnMut(Block<'_>) -> Flow) -> Result<(), ReadError> {
    let mut format = symphonia::default::get_probe()
        .probe(hint, stream, FormatOptions::default(), MetadataOptions::default())
        .map_err(|_| ReadError::Unsupported)?;
    let track = format.default_track(TrackType::Audio).ok_or(ReadError::Unsupported)?;
    let track_id = track.id;
    let delay = track.delay.unwrap_or(0) as usize;
    let params = track.codec_params.as_ref().and_then(|params| params.audio()).ok_or(ReadError::Unsupported)?.clone();

    if params.codec == CODEC_ID_OPUS {
        let channels = params.channels.as_ref().map_or(1, |channels| channels.count());
        return read_opus(format.as_mut(), track_id, channels, delay, sink);
    }

    let mut decoder = symphonia::default::get_codecs()
        .make_audio_decoder(&params, &AudioDecoderOptions::default())
        .map_err(|_| ReadError::Unsupported)?;
    let mut samples: Vec<f32> = Vec::new();
    loop {
        let packet = match format.next_packet() {
            Ok(Some(packet)) => packet,
            Ok(None) | Err(Error::ResetRequired) => return Ok(()),
            Err(Error::IoError(error)) if error.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(()),
            Err(error) => return Err(ReadError::Broken(error.to_string())),
        };
        if packet.track_id != track_id {
            continue;
        }
        match decoder.decode(&packet) {
            Ok(decoded) => {
                let rate = decoded.spec().rate();
                let channels = decoded.spec().channels().count();
                decoded.copy_to_vec_interleaved(&mut samples);
                if sink(Block { samples: &samples, rate, channels }) == Flow::Stop {
                    return Ok(());
                }
            }
            // One damaged packet costs a few milliseconds, not the file.
            Err(Error::DecodeError(_) | Error::IoError(_)) => continue,
            Err(error) => return Err(ReadError::Broken(error.to_string())),
        }
    }
}

fn read_opus(
    format: &mut dyn FormatReader,
    track_id: u32,
    channels: usize,
    delay: usize,
    sink: &mut dyn FnMut(Block<'_>) -> Flow,
) -> Result<(), ReadError> {
    let layout = match channels {
        1 => opus::Channels::Mono,
        2 => opus::Channels::Stereo,
        // Surround Opus is rare in speech; it would need libopus's multistream decoder.
        _ => return Err(ReadError::Unsupported),
    };
    let mut decoder = opus::Decoder::new(OPUS_RATE, layout).map_err(|error| ReadError::Broken(error.to_string()))?;
    let mut buffer = vec![0.0f32; OPUS_MAX_FRAME * channels];
    // Opus starts with a few milliseconds the encoder added; the file says how many to drop.
    let mut skip = delay * channels;
    loop {
        let packet = match format.next_packet() {
            Ok(Some(packet)) => packet,
            Ok(None) | Err(Error::ResetRequired) => return Ok(()),
            Err(Error::IoError(error)) if error.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(()),
            Err(error) => return Err(ReadError::Broken(error.to_string())),
        };
        if packet.track_id != track_id {
            continue;
        }
        let frames = match decoder.decode_float(&packet.data, &mut buffer, false) {
            Ok(frames) => frames,
            Err(error) => {
                log::debug!("an opus packet did not decode: {error}");
                continue;
            }
        };
        let decoded = &buffer[..frames * channels];
        let start = skip.min(decoded.len());
        skip -= start;
        if start < decoded.len() && sink(Block { samples: &decoded[start..], rate: OPUS_RATE, channels }) == Flow::Stop {
            return Ok(());
        }
    }
}
