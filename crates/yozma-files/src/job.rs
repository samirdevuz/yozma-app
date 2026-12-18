//! One file from start to text: measure it, check the plan has the time, send the parts in order.

use crate::pcm::Mono16k;
use crate::source::{AudioSource, Block, Flow, ReadError};
use crate::split::Cutter;
use std::ops::Range;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use tokio::runtime::Handle;
use yozma_cloud::{Cloud, CloudError, ErrorKind, FilePart, FilePartRequest, FileUsage};
use yozma_core::audio::SAMPLE_RATE;

/// The backend takes at most this many parts of one file.
const MAX_PARTS: usize = 1000;
/// Waits before sending a part again after the network or the backend failed.
const RETRY_WAITS: [Duration; 3] = [Duration::from_secs(2), Duration::from_secs(5), Duration::from_secs(15)];

#[derive(Debug, Clone, Default)]
pub struct FileOptions {
    pub language_hints: Vec<String>,
    pub verbatim: bool,
    pub vocabulary: Vec<String>,
    /// Seconds of files the plan has left, from the account. `None`: no limit, or not known.
    pub seconds_left: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Progress {
    /// The first reading, which finds where to cut.
    Reading { seconds: u64 },
    /// `part` counts from 1.
    Sending { part: u32, parts: u32, seconds: u64 },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileText {
    pub text: String,
    pub seconds: u64,
    /// The plan's file seconds after this file, as the backend counted them.
    pub usage: Option<FileUsage>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileError {
    Unreadable(ReadError),
    /// No sound in it at all.
    Empty,
    /// Longer than the plan's seconds left. Nothing was sent.
    TooLong {
        seconds: u64,
        left: u64,
    },
    /// Stopped by the person. `text` is what came back before that.
    Cancelled {
        text: String,
    },
    /// The backend said no or could not be reached. `text` is what came back before that.
    Cloud {
        kind: ErrorKind,
        text: String,
    },
}

/// Runs on a thread of its own: it waits for the network. `progress` is told how far it got.
pub fn transcribe(
    source: &mut dyn AudioSource,
    cloud: &Cloud,
    runtime: &Handle,
    options: &FileOptions,
    progress: &dyn Fn(Progress),
    cancel: &AtomicBool,
) -> Result<FileText, FileError> {
    let parts = measure(source, progress, cancel)?;
    let samples = parts.last().map_or(0, |part| part.end);
    if samples == 0 {
        return Err(FileError::Empty);
    }
    if parts.len() > MAX_PARTS {
        return Err(FileError::TooLong { seconds: seconds(samples), left: options.seconds_left.unwrap_or(0) });
    }
    // The backend rounds each part up to a whole second.
    let needed: u64 = parts.iter().map(|part| seconds(part.len())).sum();
    if let Some(left) = options.seconds_left
        && needed > left
    {
        return Err(FileError::TooLong { seconds: needed, left });
    }

    let request = FilePartRequest {
        job: uuid::Uuid::new_v4().to_string(),
        parts: parts.len() as u32,
        language_hints: options.language_hints.clone(),
        verbatim: options.verbatim,
        vocabulary: options.vocabulary.clone(),
    };
    let mut sender = Sender { cloud, runtime, request: &request, progress, cancel, texts: Vec::new(), usage: None, failed: None };
    let mut buffer: Vec<i16> = Vec::new();
    let mut buffer_start = 0usize;
    let mut next = 0usize;

    let mut send_ready = |buffer: &mut Vec<i16>, buffer_start: &mut usize, sender: &mut Sender<'_>, last: bool| {
        while next < parts.len() && (parts[next].end <= *buffer_start + buffer.len() || last) {
            let range = parts[next].clone();
            let local = (range.start - *buffer_start)..(range.end - *buffer_start).min(buffer.len());
            let part: Vec<i16> = buffer[local.clone()].to_vec();
            buffer.drain(..local.end);
            *buffer_start += local.end;
            if !sender.send(next as u32, &part) {
                return Flow::Stop;
            }
            next += 1;
        }
        Flow::More
    };

    read_16k(source, &mut |samples| {
        buffer.extend_from_slice(samples);
        send_ready(&mut buffer, &mut buffer_start, &mut sender, false)
    })?;
    if sender.failed.is_none() && !cancel.load(Ordering::Relaxed) {
        send_ready(&mut buffer, &mut buffer_start, &mut sender, true);
    }
    // What was decoded is the person's voice: let it go now rather than when the frame ends.
    yozma_core::audio::wipe_samples(&mut buffer);

    let text = sender.texts.join(" ");
    if let Some(kind) = sender.failed {
        return Err(FileError::Cloud { kind, text });
    }
    if cancel.load(Ordering::Relaxed) {
        return Err(FileError::Cancelled { text });
    }
    Ok(FileText { text, seconds: needed, usage: sender.usage })
}

fn seconds(samples: usize) -> u64 {
    (samples as u64).div_ceil(u64::from(SAMPLE_RATE))
}

/// The first reading: only where to cut is kept.
fn measure(source: &mut dyn AudioSource, progress: &dyn Fn(Progress), cancel: &AtomicBool) -> Result<Vec<Range<usize>>, FileError> {
    let mut cutter = Cutter::default();
    let mut total = 0usize;
    let mut told = 0u64;
    read_16k(source, &mut |samples| {
        cutter.push(samples);
        total += samples.len();
        let now = seconds(total);
        if now >= told + 10 {
            told = now;
            progress(Progress::Reading { seconds: now });
        }
        if cancel.load(Ordering::Relaxed) { Flow::Stop } else { Flow::More }
    })?;
    if cancel.load(Ordering::Relaxed) {
        return Err(FileError::Cancelled { text: String::new() });
    }
    Ok(cutter.finish())
}

/// Reads the source once and hands over 16 kHz mono as it is ready. A change of rate or channels
/// midway, as some files have, starts a new converter.
fn read_16k(source: &mut dyn AudioSource, sink: &mut dyn FnMut(&[i16]) -> Flow) -> Result<(), FileError> {
    let mut converter: Option<(u32, usize, Mono16k)> = None;
    let mut flow = Flow::More;
    source
        .read(&mut |block: Block<'_>| {
            if flow == Flow::Stop {
                return Flow::Stop;
            }
            let same = converter.as_ref().is_some_and(|(rate, channels, _)| *rate == block.rate && *channels == block.channels);
            if !same {
                if let Some((_, _, old)) = converter.take() {
                    flow = sink(&old.finish());
                }
                converter = Some((block.rate, block.channels, Mono16k::new(block.rate, block.channels)));
            }
            let (_, _, pcm) = converter.as_mut().expect("set just above");
            pcm.push(block.samples);
            let ready = pcm.take();
            if flow == Flow::More && !ready.is_empty() {
                flow = sink(&ready);
            }
            flow
        })
        .map_err(FileError::Unreadable)?;
    if flow == Flow::More
        && let Some((_, _, pcm)) = converter
    {
        sink(&pcm.finish());
    }
    Ok(())
}

struct Sender<'a> {
    cloud: &'a Cloud,
    runtime: &'a Handle,
    request: &'a FilePartRequest,
    progress: &'a dyn Fn(Progress),
    cancel: &'a AtomicBool,
    texts: Vec<String>,
    usage: Option<FileUsage>,
    failed: Option<ErrorKind>,
}

impl Sender<'_> {
    /// False when it is time to stop: cancelled, or the backend said no.
    fn send(&mut self, part: u32, samples: &[i16]) -> bool {
        if self.cancel.load(Ordering::Relaxed) {
            return false;
        }
        (self.progress)(Progress::Sending { part: part + 1, parts: self.request.parts, seconds: seconds(samples.len()) });
        let wav = yozma_stt::wav_bytes(samples);
        let mut waits = RETRY_WAITS.iter();
        loop {
            match self.runtime.block_on(self.cloud.transcribe_file_part(self.request, part, wav.clone())) {
                Ok(FilePart { text, usage }) => {
                    let text = text.trim();
                    if !text.is_empty() {
                        self.texts.push(text.to_string());
                    }
                    self.usage = usage.or(self.usage);
                    return true;
                }
                Err(error) => {
                    // Sending the same part again is not charged twice, so a failure of the network
                    // or of the model is worth another try.
                    match waits.next() {
                        Some(wait) if worth_retrying(&error) => {
                            log::info!("file part {part} failed, trying again: {error}");
                            if !self.wait(*wait) {
                                return false;
                            }
                        }
                        _ => {
                            log::warn!("file part {part} failed: {error}");
                            self.failed = Some(error.kind);
                            return false;
                        }
                    }
                }
            }
        }
    }

    fn wait(&self, total: Duration) -> bool {
        let step = Duration::from_millis(200);
        let mut waited = Duration::ZERO;
        while waited < total {
            if self.cancel.load(Ordering::Relaxed) {
                return false;
            }
            std::thread::sleep(step);
            waited += step;
        }
        true
    }
}

fn worth_retrying(error: &CloudError) -> bool {
    matches!(
        error.kind,
        ErrorKind::Offline
            | ErrorKind::Timeout
            | ErrorKind::RateLimited
            | ErrorKind::SpeechFailed
            | ErrorKind::SpeechTimeout
            | ErrorKind::Server
    )
}
