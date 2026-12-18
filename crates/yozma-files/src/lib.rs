//! Audio files and voice messages to text, for Plus and Pro.
//!
//! A file is decoded to the same 16 kHz mono that dictation sends, cut into parts of at most
//! five minutes where the speaker pauses, and sent part by part. Nothing is written to disk and
//! the backend keeps neither the audio nor the text.

#[cfg(feature = "decode")]
pub mod decode;
pub mod job;
pub mod pcm;
pub mod source;
pub mod split;

pub use job::{FileError, FileOptions, FileText, Progress, transcribe};
pub use source::{AudioSource, Block, Flow, ReadError};
