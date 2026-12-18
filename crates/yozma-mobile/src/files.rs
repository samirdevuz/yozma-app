//! Files and voice messages to text, Plus and Pro. Android decodes the file with its own codecs
//! and hands over 16-bit PCM; the core cuts it at pauses into parts of at most five minutes and
//! sends them in turn, the same as on the computer. Neither the audio nor the text is kept.

use crate::Yozma;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, SyncSender, sync_channel};
use std::sync::{Arc, Mutex};
use yozma_cloud::ErrorKind;
use yozma_core::ports::SessionStore;
use yozma_files::{AudioSource, Block, FileError, FileOptions, Flow, Progress, ReadError};

/// The same as dictation sends.
const FILE_VOCABULARY: usize = 100;
/// Blocks waiting between Android's decoder and the core: enough to keep both busy, little memory.
const QUEUE: usize = 8;

/// Samples, rate and channels of one decoded block.
type Pcm = (Vec<f32>, u32, usize);

/// How reading a file went, from Android's side.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum ReadOutcome {
    /// Read to the end, or stopped because the sink asked.
    Done,
    /// Not audio, or a codec the phone does not have.
    Unsupported,
    Broken,
}

/// Android's side of a file: decodes it from the start each time it is asked. It is asked twice,
/// once to find where to cut and once to send.
#[uniffi::export(callback_interface)]
pub trait AudioReader: Send + Sync {
    fn read(&self, sink: Arc<PcmSink>) -> ReadOutcome;
}

/// What the screen hears while a file is on its way.
#[uniffi::export(callback_interface)]
pub trait FileListener: Send + Sync {
    /// `stage` is `reading`, with how many seconds were read, or `sending`, with the part (from 1)
    /// out of how many.
    fn progress(&self, stage: String, part: u32, parts: u32, seconds: u64);
}

/// Where Android puts decoded audio.
#[derive(uniffi::Object)]
pub struct PcmSink {
    blocks: Mutex<Option<SyncSender<Pcm>>>,
}

#[uniffi::export]
impl PcmSink {
    /// 16-bit little-endian PCM, the channels interleaved, as MediaCodec gives it. False when the
    /// core wants no more: the person stopped, or the reading is over.
    pub fn push(&self, pcm: Vec<u8>, rate: u32, channels: u32) -> bool {
        if rate == 0 || channels == 0 {
            return true;
        }
        let samples: Vec<f32> = pcm.as_chunks::<2>().0.iter().map(|pair| f32::from(i16::from_le_bytes(*pair)) / 32_768.0).collect();
        let sender = self.blocks.lock().unwrap().clone();
        sender.is_some_and(|sender| sender.send((samples, rate, channels as usize)).is_ok())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum FileOutcome {
    Done {
        text: String,
        seconds: u64,
        /// The plan's file seconds after this one, when the backend said.
        seconds_left: Option<u64>,
    },
    /// `code` is one of plan, quota, too_long, unsupported, broken, empty, cancelled, offline,
    /// signed_out, busy and failed. `text` is what came back before a stop; `seconds` and `left`
    /// come with too_long.
    Failed { code: String, text: String, seconds: u64, left: u64 },
}

impl FileOutcome {
    fn code(code: &str) -> Self {
        Self::Failed { code: code.to_string(), text: String::new(), seconds: 0, left: 0 }
    }
}

/// Android's reader as a source the file job can read: its decoding runs on a thread of its
/// own and hands blocks over one by one, so a stop here stops the decoder too.
struct ForeignSource(Arc<dyn AudioReader>);

impl AudioSource for ForeignSource {
    fn read(&mut self, sink: &mut dyn FnMut(Block<'_>) -> Flow) -> Result<(), ReadError> {
        let (sender, blocks): (_, Receiver<Pcm>) = sync_channel(QUEUE);
        let pcm = Arc::new(PcmSink { blocks: Mutex::new(Some(sender)) });
        let (reader, handed) = (self.0.clone(), pcm.clone());
        let decoder = std::thread::Builder::new()
            .name("yozma-file-read".into())
            .spawn(move || {
                let outcome = reader.read(handed.clone());
                // No more blocks: the loop below sees the end.
                handed.blocks.lock().unwrap().take();
                outcome
            })
            .map_err(|error| ReadError::Broken(error.to_string()))?;
        let mut flow = Flow::More;
        while let Ok((samples, rate, channels)) = blocks.recv() {
            flow = sink(Block { samples: &samples, rate, channels });
            if flow == Flow::Stop {
                break;
            }
        }
        // A stop: whatever Android pushes next is refused, and what waits is dropped.
        pcm.blocks.lock().unwrap().take();
        while blocks.try_recv().is_ok() {}
        drop(blocks);
        match decoder.join() {
            Ok(ReadOutcome::Done) => Ok(()),
            Ok(ReadOutcome::Unsupported) => Err(ReadError::Unsupported),
            // Asked to stop partway, a decoder may call the end broken; the stop is what counts.
            Ok(ReadOutcome::Broken) if flow == Flow::Stop => Ok(()),
            Ok(ReadOutcome::Broken) => Err(ReadError::Broken("the phone could not decode the file".into())),
            Err(_) => Err(ReadError::Broken("the phone's decoder stopped".into())),
        }
    }
}

fn cloud_code(kind: ErrorKind) -> &'static str {
    match kind {
        ErrorKind::PlanRequired | ErrorKind::AccessRestricted => "plan",
        ErrorKind::QuotaExceeded => "quota",
        ErrorKind::Offline | ErrorKind::Timeout => "offline",
        ErrorKind::AuthExpired => "signed_out",
        _ => "failed",
    }
}

#[uniffi::export]
impl Yozma {
    /// One file to text. Blocks for as long as the parts take, minutes for a long file: run it on
    /// a thread of its own, not the one the other calls share. One file at a time.
    pub fn transcribe_file(&self, reader: Box<dyn AudioReader>, listener: Box<dyn FileListener>) -> FileOutcome {
        // The plan's word first, so a free account hears so before a long file is read. The
        // backend checks again on every part.
        let account = match self.runtime.block_on(self.cloud.account()) {
            Ok(account) => account,
            Err(error) => return FileOutcome::code(cloud_code(error.kind)),
        };
        if account.entitlements.as_ref().is_some_and(|entitlements| !entitlements.features.files) {
            return FileOutcome::code("plan");
        }
        let seconds_left = account.entitlements.as_ref().and_then(|entitlements| entitlements.file_seconds_left());

        let cancel = Arc::new(AtomicBool::new(false));
        {
            let mut running = self.file_job.lock().unwrap();
            if running.is_some() {
                return FileOutcome::code("busy");
            }
            *running = Some(cancel.clone());
        }
        let outcome = self.run_file(Arc::from(reader), listener.as_ref(), seconds_left, &cancel);
        *self.file_job.lock().unwrap() = None;
        outcome
    }

    /// Stops the file on its way. What came back so far is still handed over.
    pub fn cancel_file(&self) {
        if let Some(cancel) = self.file_job.lock().unwrap().as_ref() {
            cancel.store(true, Ordering::Relaxed);
        }
    }
}

impl Yozma {
    fn run_file(
        &self,
        reader: Arc<dyn AudioReader>,
        listener: &dyn FileListener,
        seconds_left: Option<u64>,
        cancel: &AtomicBool,
    ) -> FileOutcome {
        let settings = SessionStore::settings(&self.store);
        let dictionary = SessionStore::dictionary(&self.store);
        let options = FileOptions {
            language_hints: settings.language_hints.clone(),
            verbatim: settings.stt_mode == yozma_core::settings::SttMode::Verbatim,
            vocabulary: yozma_text::vocabulary(&dictionary, FILE_VOCABULARY),
            seconds_left,
        };
        let progress = |step: Progress| match step {
            Progress::Reading { seconds } => listener.progress("reading".into(), 0, 0, seconds),
            Progress::Sending { part, parts, seconds } => listener.progress("sending".into(), part, parts, seconds),
        };
        // The same cleanup as a dictation: the alphabet, the dictionary's spellings, the style's
        // punctuation. A model's rewrite does not run on a whole file.
        let clean = |raw: &str| {
            let snippets = SessionStore::snippets(&self.store);
            let context = yozma_core::pipeline::Context {
                settings: &settings,
                dictionary: &dictionary,
                snippets: &snippets,
                style: settings.style_other,
                plain: false,
            };
            yozma_core::pipeline::process(raw, context).final_text
        };
        let mut source = ForeignSource(reader);
        match yozma_files::transcribe(&mut source, &self.cloud, self.runtime.handle(), &options, &progress, cancel) {
            Ok(done) => FileOutcome::Done {
                text: clean(&done.text),
                seconds: done.seconds,
                seconds_left: done.usage.and_then(|usage| usage.remaining_seconds),
            },
            Err(FileError::Unreadable(ReadError::Unsupported)) => FileOutcome::code("unsupported"),
            Err(FileError::Unreadable(ReadError::Broken(detail))) => {
                log::warn!("a file could not be read: {detail}");
                FileOutcome::code("broken")
            }
            Err(FileError::Empty) => FileOutcome::code("empty"),
            Err(FileError::TooLong { seconds, left }) => {
                FileOutcome::Failed { code: "too_long".into(), text: String::new(), seconds, left }
            }
            Err(FileError::Cancelled { text }) => FileOutcome::Failed { code: "cancelled".into(), text: clean(&text), seconds: 0, left: 0 },
            Err(FileError::Cloud { kind, text }) => {
                FileOutcome::Failed { code: cloud_code(kind).into(), text: clean(&text), seconds: 0, left: 0 }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    /// Pushes `blocks` blocks of 0.1 s of 48 kHz stereo and counts the ones the core took.
    struct Phone {
        blocks: usize,
        taken: AtomicUsize,
        outcome: ReadOutcome,
    }

    impl AudioReader for Phone {
        fn read(&self, sink: Arc<PcmSink>) -> ReadOutcome {
            let block: Vec<u8> = (0..4800 * 2).flat_map(|index| ((index % 200) as i16 * 100).to_le_bytes()).collect();
            for _ in 0..self.blocks {
                if !sink.push(block.clone(), 48_000, 2) {
                    break;
                }
                self.taken.fetch_add(1, Ordering::Relaxed);
            }
            self.outcome
        }
    }

    fn phone(blocks: usize, outcome: ReadOutcome) -> Arc<Phone> {
        Arc::new(Phone { blocks, taken: AtomicUsize::new(0), outcome })
    }

    #[test]
    fn what_android_decodes_arrives_in_order_and_whole() {
        let reader = phone(30, ReadOutcome::Done);
        let mut source = ForeignSource(reader.clone());
        let mut seen = Vec::new();
        source
            .read(&mut |block| {
                seen.push((block.samples.len(), block.rate, block.channels, block.samples[2]));
                Flow::More
            })
            .unwrap();
        assert_eq!(seen.len(), 30);
        assert!(seen.iter().all(|&(len, rate, channels, _)| len == 9600 && rate == 48_000 && channels == 2));
        // The third sample is 2 × 100 out of 32 768.
        assert!((seen[0].3 - 200.0 / 32_768.0).abs() < 1e-6);
    }

    #[test]
    fn a_stop_reaches_the_decoder_and_it_pushes_no_more() {
        let reader = phone(10_000, ReadOutcome::Broken);
        let mut source = ForeignSource(reader.clone());
        let mut seen = 0;
        let result = source.read(&mut |_| {
            seen += 1;
            if seen == 3 { Flow::Stop } else { Flow::More }
        });
        // A decoder cut off partway may call the end broken; the stop is what counts.
        assert!(result.is_ok());
        assert_eq!(seen, 3);
        assert!(reader.taken.load(Ordering::Relaxed) < 3 + QUEUE + 2, "{}", reader.taken.load(Ordering::Relaxed));
    }

    #[test]
    fn a_file_the_phone_cannot_read_says_so() {
        let mut source = ForeignSource(phone(0, ReadOutcome::Unsupported));
        assert_eq!(source.read(&mut |_| Flow::More), Err(ReadError::Unsupported));
        let mut source = ForeignSource(phone(2, ReadOutcome::Broken));
        assert!(matches!(source.read(&mut |_| Flow::More), Err(ReadError::Broken(_))));
    }
}
