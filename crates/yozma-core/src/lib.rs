//! Everything about a dictation that does not depend on the operating system.
//!
//! `session` decides what should happen and `engine` makes it happen through the traits in
//! `ports`. Microphone, speech provider, insertion and the bar are all behind those traits,
//! so a whole dictation can run in a test with no sound card, network or desktop.

pub mod adpcm;
pub mod audio;
pub mod engine;
pub mod errors;
pub mod fake;
pub mod history_sync;
pub mod library;
pub mod pipeline;
pub mod ports;
pub mod record;
pub mod resample;
pub mod session;
pub mod settings;
pub mod strings;
pub mod transforms;

pub use errors::{ErrorCode, Locale, Message, Recovery};
pub use session::{Phase, Trigger};
