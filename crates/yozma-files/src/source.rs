//! Where the audio comes from: a file on the computer, or Android's own decoders on the phone.

/// Decoded audio as it comes: interleaved samples between -1 and 1.
pub struct Block<'a> {
    pub samples: &'a [f32],
    pub rate: u32,
    pub channels: usize,
}

/// Whether to go on reading.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Flow {
    More,
    Stop,
}

/// Why a file cannot be read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReadError {
    /// Not audio, or a kind this build cannot decode.
    Unsupported,
    /// Audio, but damaged.
    Broken(String),
}

/// Audio that can be read from the start more than once. A file is read twice: first to find
/// where to cut it, then to send it, so a long recording is never held in memory whole.
pub trait AudioSource {
    fn read(&mut self, sink: &mut dyn FnMut(Block<'_>) -> Flow) -> Result<(), ReadError>;
}
