//! Runs the session machine on one thread: everything that happens elsewhere arrives as an
//! event on a channel, and each effect the machine asks for is carried out here in order.

use crate::audio::{AudioBuffer, level_of};
use crate::errors::ErrorCode;
use crate::pipeline;
use crate::ports::{
    AudioCapture, AudioEvent, AudioSource, BarAction, BarSink, BarView, Desktop, InsertOutcome, Notice, PlanLimits, RewriteTask, Rewriter,
    SessionStore, SttEvent, SttProvider, SttRequest, SttSession, Target,
};
use crate::record::{InsertMethod, InsertionAttempt, LatencyReport, SessionRecord, app_category};
use crate::session::{Effect, Input, InsertResult, MIC_SILENCE_MS, Machine, Phase, SttRoute, Timer, Trigger};
use crate::settings::{Cleanup, Settings, StyleGroup, style_group};
use crate::transforms::{Transform, TransformAction};
use std::collections::{BTreeMap, VecDeque};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use yozma_text::{DictionaryEntry, Snippet, TextStyle, heard_as, vocabulary};

/// Anything shorter than this holds no words, and sending it would only earn an empty answer.
const MIN_AUDIO_MS: u64 = 200;
/// Below this peak the signal is the noise of a muted input, not a quiet room.
const SILENT_PEAK: i16 = 16;
/// A device that has been open this long but delivered too little audio to judge is as good as
/// silent: the warning is not held back for ever by a microphone that sends nothing at all.
const SILENCE_JUDGED_BY_MS: u64 = MIC_SILENCE_MS * 3 / 2;
/// How long a capture opened at the press of the dictation key waits for the dictation it was
/// opened for. Push-to-talk begins at 250 ms, so this only catches a release that went missing.
const PRIME_TIMEOUT_MS: u64 = 1_500;
/// What a primed capture keeps, a little more than the hold it covers. Older audio is wiped.
const PRIME_KEEP_CHUNKS: usize = 15;
/// The plan caps what goes to the model; more than this weakens the bias.
const VOCABULARY_LIMIT: usize = 100;
/// How long a dictation waits for a model before going with what it has. The text is already good
/// enough to use, so this is a matter of patience and not of safety.
const REWRITE_DEADLINE_MS: u64 = 4_000;
const REWRITE_MS_PER_WORD: u64 = 10;
/// Someone asked for this edit and is looking at the bar, so it can take as long as it reasonably needs.
const TRANSFORM_DEADLINE_MS: u64 = 20_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hotkey {
    Start(Trigger),
    Stop,
    Cancel,
    /// The dictation key was used in a shortcut right after push-to-talk began.
    Discard,
    InsertLast,
    CopyLast,
    /// The dictation key has been down long enough to be a hold rather than a tap: get the
    /// microphone going, so the words said before push-to-talk begins are not lost.
    Prime,
    /// It was not a hold after all, or the start has taken over: let go of what `Prime` began.
    Unprime,
}

#[derive(Debug)]
pub enum EngineEvent {
    Hotkey(Hotkey),
    Audio {
        capture: u64,
        event: AudioEvent,
    },
    Stt {
        attempt: u64,
        event: SttEvent,
    },
    Bar(BarAction),
    ForgetLastText,
    /// Something for the bar to say once it has nothing else to show.
    Announce(Notice),
    /// A model's edit of the dictation, or `None` when there will not be one.
    Rewritten {
        attempt: u64,
        text: Option<String>,
    },
    /// Win+Alt+digit, over whatever is selected.
    Transform(u8),
    /// A model's edit of selected text, or `None` when there will not be one.
    Transformed {
        ticket: u64,
        text: Option<String>,
    },
    SettingsChanged,
    Shutdown,
}

pub struct Deps {
    pub limits: Arc<PlanLimits>,
    pub audio: Box<dyn AudioSource>,
    pub stt: Arc<dyn SttProvider>,
    /// For whoever chose Russian, where `stt` would not write it in its own alphabet.
    pub russian: Option<Arc<dyn SttProvider>>,
    pub fallback: Option<Arc<dyn SttProvider>>,
    /// Without one, everything a model would do stays as the rules left it.
    pub rewriter: Option<Arc<dyn Rewriter>>,
    pub desktop: Box<dyn Desktop>,
    pub bar: Box<dyn BarSink>,
    pub store: Box<dyn SessionStore>,
}

/// Selected text on its way through a model, with the window it came from.
struct Editing {
    ticket: u64,
    target: Option<Target>,
}

/// Instants of one dictation, turned into a `LatencyReport` for the record.
#[derive(Default)]
struct Marks {
    pressed: Option<Instant>,
    mic_open: Option<Instant>,
    stt_ready: Option<Instant>,
    released: Option<Instant>,
    audio_ended: Option<Instant>,
    transcript: Option<Instant>,
    inserted: Option<Instant>,
}

impl Marks {
    fn report(&self) -> LatencyReport {
        let since = |from: Option<Instant>, to: Option<Instant>| Some(to?.saturating_duration_since(from?).as_millis() as u64);
        LatencyReport {
            mic_open_ms: since(self.pressed, self.mic_open),
            stt_ready_ms: since(self.pressed, self.stt_ready),
            release_to_text_ms: since(self.released, self.inserted),
            stt_final_ms: since(self.audio_ended, self.transcript),
        }
    }
}

/// A capture begun at the press, before anyone knows whether a dictation follows. Its audio stays
/// in memory only, and is wiped the moment it turns out not to be wanted.
struct Primed {
    id: u64,
    capture: Option<Box<dyn AudioCapture>>,
    opened: bool,
    chunks: VecDeque<Box<[i16]>>,
    until: Instant,
}

impl Drop for Primed {
    fn drop(&mut self) {
        for chunk in &mut self.chunks {
            crate::audio::wipe_samples(chunk);
        }
    }
}

struct Current {
    record: SessionRecord,
    target: Option<Target>,
    marks: Marks,
    input_stamp: u64,
}

pub struct Engine {
    machine: Machine,
    deps: Deps,
    events: Receiver<EngineEvent>,
    sender: Sender<EngineEvent>,
    settings: Settings,
    dictionary: Vec<DictionaryEntry>,
    snippets: Vec<Snippet>,
    transforms: Vec<Transform>,
    timers: BTreeMap<Timer, Instant>,
    audio: AudioBuffer,
    capture: Option<Box<dyn AudioCapture>>,
    /// Which capture's events count. Every capture, primed or not, gets a number never used before.
    capture_id: u64,
    captures_made: u64,
    primed: Option<Primed>,
    /// What a primed capture heard before the dictation took it over, handed on in order.
    replay: Vec<AudioEvent>,
    stt: Option<Box<dyn SttSession>>,
    attempt: u64,
    current: Option<Current>,
    silent_warned: bool,
    last_text: Option<String>,
    to_announce: Option<Notice>,
    /// What a long dictation already has when a retry sends the rest.
    kept_text: String,
    /// The whole dictation, compressed, while it is kept. The buffer above lets go of what was sent.
    recording: Option<crate::adpcm::Encoder>,
    /// This dictation's text is out with a model. Its first answer or its deadline ends the wait.
    rewriting: bool,
    editing: Option<Editing>,
    edit_ticket: u64,
}

fn primary_provider(deps: &Deps, settings: &Settings) -> Arc<dyn SttProvider> {
    let russian = settings.language_hints.first().is_some_and(|hint| hint.starts_with("ru"));
    match &deps.russian {
        Some(provider) if russian => provider.clone(),
        _ => deps.stt.clone(),
    }
}

/// What a dictation needs from a model, if anything. A transform someone asked for comes first,
/// then their own style.
fn rewrite_task(settings: &Settings, transforms: &[Transform], style: TextStyle) -> Option<RewriteTask> {
    if settings.transforms_enabled
        && let Some(TransformAction::Edit(task)) =
            transforms.iter().find(|transform| transform.key == settings.transform_auto).map(Transform::action)
    {
        return Some(task);
    }
    if style == TextStyle::Own {
        return Some(RewriteTask::Instruction(own_style_instruction(&settings.style_own)));
    }
    // A style changes punctuation and capitals by rule, never words, so no style asks a model.
    (settings.cleanup == Cleanup::Medium).then_some(RewriteTask::Style("smooth"))
}

/// The person's own words for how their text should read, put to the model as a style rather than
/// a one-off edit, so it keeps what was said and changes only how it reads.
fn own_style_instruction(described: &str) -> String {
    format!("Rewrite the text in this style, keeping its meaning, facts and language: {}", described.trim())
}

/// Sends text to a model on its own thread. Whichever comes first counts, the answer or the
/// deadline: a model that never answers must not hold anything back.
fn ask_model(
    rewriter: Arc<dyn Rewriter>,
    task: RewriteTask,
    text: String,
    deadline_ms: u64,
    sender: &Sender<EngineEvent>,
    event: impl Fn(Option<String>) -> EngineEvent + Clone + Send + 'static,
) {
    let (answers, answer_event) = (sender.clone(), event.clone());
    std::thread::spawn(move || {
        let answer = rewriter.rewrite(&task, &text).filter(|answer| !answer.trim().is_empty());
        let _ = answers.send(answer_event(answer));
    });
    let timeouts = sender.clone();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(deadline_ms));
        let _ = timeouts.send(event(None));
    });
}

fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |elapsed| elapsed.as_millis() as u64)
}

impl Engine {
    pub fn new(deps: Deps, events: Receiver<EngineEvent>, sender: Sender<EngineEvent>) -> Self {
        let settings = deps.store.settings();
        let dictionary = deps.store.dictionary();
        let snippets = deps.store.snippets();
        let transforms = deps.store.transforms();
        deps.bar.set_locale(settings.locale);
        deps.bar.set_position(settings.bar_position, settings.bar_x);
        primary_provider(&deps, &settings).prepare();
        Self {
            machine: Machine::new(deps.fallback.is_some()),
            deps,
            events,
            sender,
            settings,
            dictionary,
            snippets,
            transforms,
            timers: BTreeMap::new(),
            audio: AudioBuffer::default(),
            capture: None,
            capture_id: 0,
            captures_made: 0,
            primed: None,
            replay: Vec::new(),
            stt: None,
            attempt: 0,
            current: None,
            silent_warned: false,
            last_text: None,
            to_announce: None,
            kept_text: String::new(),
            recording: None,
            rewriting: false,
            editing: None,
            edit_ticket: 0,
        }
    }

    pub fn run(mut self) {
        loop {
            let primed_until = self.primed.as_ref().map(|primed| primed.until);
            let next = self.timers.values().copied().chain(primed_until).min();
            let received = match next {
                Some(at) => self.events.recv_timeout(at.saturating_duration_since(Instant::now())),
                // Nothing scheduled: sleep until something happens. An idle engine costs nothing.
                None => self.events.recv().map_err(|_| RecvTimeoutError::Disconnected),
            };
            match received {
                Ok(EngineEvent::Shutdown) | Err(RecvTimeoutError::Disconnected) => break,
                Ok(event) => self.on_event(event),
                Err(RecvTimeoutError::Timeout) => {}
            }
            self.fire_due_timers();
            self.expire_primed();
            self.announce_when_free();
        }
    }

    /// Never while a dictation is under way: the microphone is either already in use or must not
    /// be. A denied or missing microphone fails on its own and the primed capture is let go.
    fn prime(&mut self) {
        if self.primed.is_some() || self.machine.phase().is_active() || self.editing.is_some() {
            return;
        }
        let id = self.next_capture_id();
        let sender = self.sender.clone();
        let events = Arc::new(move |event| {
            let _ = sender.send(EngineEvent::Audio { capture: id, event });
        });
        let capture = self.deps.audio.start(events);
        // A held key almost always becomes a dictation, so a token that went stale during a
        // quiet spell starts being replaced now rather than at the start, 120 ms later.
        primary_provider(&self.deps, &self.settings).prepare();
        self.primed = Some(Primed {
            id,
            capture: Some(capture),
            opened: false,
            chunks: VecDeque::new(),
            until: Instant::now() + Duration::from_millis(PRIME_TIMEOUT_MS),
        });
    }

    fn on_primed_audio(&mut self, event: AudioEvent) {
        let Some(primed) = &mut self.primed else { return };
        match event {
            AudioEvent::Opened => primed.opened = true,
            AudioEvent::Chunk(chunk) => {
                primed.chunks.push_back(chunk);
                if primed.chunks.len() > PRIME_KEEP_CHUNKS
                    && let Some(mut oldest) = primed.chunks.pop_front()
                {
                    crate::audio::wipe_samples(&mut oldest);
                }
            }
            AudioEvent::Failed(code) => {
                // The dictation, if one follows, opens the device again and says why it cannot.
                log::info!("mic could not be primed: {}", code.as_str());
                self.primed = None;
            }
        }
    }

    fn expire_primed(&mut self) {
        if self.primed.as_ref().is_some_and(|primed| primed.until <= Instant::now()) {
            log::info!("mic: no dictation followed the press; let go");
            self.primed = None;
        }
    }

    fn next_capture_id(&mut self) -> u64 {
        self.captures_made += 1;
        self.captures_made
    }

    /// Never over a dictation, over the moment undo is on offer, or over another notice.
    fn announce_when_free(&mut self) {
        if self.machine.phase() == Phase::Idle
            && self.editing.is_none()
            && !self.timers.contains_key(&Timer::Notice)
            && let Some(notice) = self.to_announce.take()
        {
            self.feed(Input::Say(notice));
        }
    }

    fn fire_due_timers(&mut self) {
        let now = Instant::now();
        let due: Vec<Timer> = self.timers.iter().filter(|(_, at)| **at <= now).map(|(timer, _)| *timer).collect();
        for timer in due {
            self.timers.remove(&timer);
            self.feed(Input::TimerFired(timer));
        }
    }

    fn on_event(&mut self, event: EngineEvent) {
        match event {
            EngineEvent::Hotkey(Hotkey::Prime) => self.prime(),
            // Dropping it closes the device and wipes what it heard.
            EngineEvent::Hotkey(Hotkey::Unprime) => self.primed = None,
            EngineEvent::Hotkey(hotkey) => self.feed(match hotkey {
                Hotkey::Start(trigger) => Input::Start(trigger),
                Hotkey::Stop => Input::Stop,
                Hotkey::Cancel => Input::Cancel,
                Hotkey::Discard => Input::Discard,
                Hotkey::InsertLast => Input::InsertLast,
                Hotkey::CopyLast => Input::CopyLast,
                Hotkey::Prime | Hotkey::Unprime => return,
            }),
            EngineEvent::Audio { capture, event } if capture == self.capture_id => self.on_audio(event),
            EngineEvent::Audio { capture, event } if self.primed.as_ref().is_some_and(|primed| primed.id == capture) => {
                self.on_primed_audio(event)
            }
            EngineEvent::Audio { .. } => {}
            EngineEvent::Stt { attempt, event } if attempt == self.attempt => self.on_stt(event),
            EngineEvent::Stt { .. } => {}
            EngineEvent::Bar(action) => self.feed(Input::Action(action)),
            EngineEvent::Rewritten { attempt, text } if attempt == self.attempt => self.on_rewritten(text),
            EngineEvent::Rewritten { .. } => {}
            EngineEvent::Transform(digit) => self.on_transform(digit),
            EngineEvent::Transformed { ticket, text } => self.on_transformed(ticket, text),
            EngineEvent::ForgetLastText => self.last_text = None,
            EngineEvent::Announce(notice) => self.to_announce = Some(notice),
            EngineEvent::SettingsChanged => {
                self.settings = self.deps.store.settings();
                self.dictionary = self.deps.store.dictionary();
                self.snippets = self.deps.store.snippets();
                self.transforms = self.deps.store.transforms();
                self.deps.bar.set_locale(self.settings.locale);
                self.deps.bar.set_position(self.settings.bar_position, self.settings.bar_x);
                primary_provider(&self.deps, &self.settings).prepare();
            }
            EngineEvent::Shutdown => {}
        }
    }

    fn on_audio(&mut self, event: AudioEvent) {
        match event {
            AudioEvent::Opened => {
                if let Some(current) = &mut self.current {
                    current.marks.mic_open = Some(Instant::now());
                }
                self.feed(Input::MicOpened);
            }
            AudioEvent::Chunk(chunk) => {
                self.deps.bar.level(level_of(&chunk));
                if let Some(recording) = &mut self.recording {
                    recording.push(&chunk);
                }
                let session_keeps_it = self.stt.as_mut().is_some_and(|stt| {
                    stt.push(&chunk);
                    stt.owns_audio()
                });
                if session_keeps_it {
                    self.audio.let_go();
                    self.audio.count_only(chunk);
                } else {
                    self.audio.push(chunk);
                }
                if self.silent_warned && self.audio.peak() >= SILENT_PEAK {
                    self.silent_warned = false;
                    self.feed(Input::MicRecovered);
                }
            }
            AudioEvent::Failed(code) => self.feed(Input::MicFailed(code)),
        }
    }

    fn on_stt(&mut self, event: SttEvent) {
        match event {
            SttEvent::Ready => {
                if let Some(current) = &mut self.current {
                    current.marks.stt_ready.get_or_insert_with(Instant::now);
                }
            }
            SttEvent::Final(text) => {
                if let Some(current) = &mut self.current {
                    current.marks.transcript = Some(Instant::now());
                }
                let text = self.after_what_was_kept(&text);
                self.feed(Input::SttFinal(text));
            }
            SttEvent::Progress(text) => {
                let text = self.after_what_was_kept(&text);
                if let Some(current) = &mut self.current {
                    current.record.final_text = Some(text);
                }
                self.persist(self.machine.phase());
            }
            SttEvent::Kept { text, unsent } => {
                self.kept_text = self.after_what_was_kept(&text);
                self.audio.wipe();
                self.audio.push(unsent.into_boxed_slice());
                if let Some(current) = &mut self.current {
                    current.record.final_text = Some(self.kept_text.clone());
                }
            }
            SttEvent::Failed(failure) => {
                log::warn!("stt failed: {} ({})", failure.code.as_str(), failure.detail);
                self.feed(Input::SttFailed(failure));
            }
        }
    }

    /// Text from before a retry comes first.
    fn after_what_was_kept(&self, text: &str) -> String {
        if self.kept_text.is_empty() { text.to_string() } else { format!("{} {text}", self.kept_text) }
    }

    fn feed(&mut self, input: Input) {
        let mut queue = VecDeque::from([input]);
        while let Some(input) = queue.pop_front() {
            for effect in self.machine.step(input) {
                self.apply(effect, &mut queue);
            }
        }
        self.deps.desktop.set_cancel_armed(self.machine.phase().can_cancel());
        // After the start's own effects, so the dictation hears the audio with its connection
        // open. Anything newer from the device is still in the channel and comes after this.
        for event in std::mem::take(&mut self.replay) {
            self.on_audio(event);
        }
    }

    fn apply(&mut self, effect: Effect, queue: &mut VecDeque<Input>) {
        match effect {
            Effect::NewSession(trigger) => {
                self.kept_text.clear();
                self.new_session(trigger);
            }
            Effect::OpenMic => self.open_mic(),
            Effect::CloseMic => {
                self.capture = None;
                self.capture_id = self.next_capture_id();
                if let Some(current) = &mut self.current {
                    // Noted now: the audio itself is wiped before the session ends.
                    current.record.duration_ms = self.audio.duration_ms();
                }
                log::info!("mic closed: {} ms captured, peak {}", self.audio.duration_ms(), self.audio.peak());
                if self.audio.duration_ms() < MIN_AUDIO_MS {
                    queue.push_back(Input::NoAudio);
                }
            }
            Effect::WipeAudio => self.audio.wipe(),
            Effect::CheckSilence => {
                let captured = self.audio.duration_ms();
                let open_for =
                    self.current.as_ref().and_then(|current| current.marks.mic_open).map_or(0, |at| at.elapsed().as_millis() as u64);
                if captured < MIC_SILENCE_MS && open_for < SILENCE_JUDGED_BY_MS {
                    // A device often starts slowly: judge it on enough of its own audio.
                    let wait = (MIC_SILENCE_MS - captured).min(SILENCE_JUDGED_BY_MS - open_for).max(50);
                    self.timers.insert(Timer::MicSilence, Instant::now() + Duration::from_millis(wait));
                } else if self.audio.peak() < SILENT_PEAK {
                    self.silent_warned = true;
                    queue.push_back(Input::MicSilent);
                }
            }
            Effect::MarkReleased => {
                if let Some(current) = &mut self.current {
                    current.marks.released = Some(Instant::now());
                }
            }
            Effect::OpenStt(route) => self.open_stt(route),
            Effect::ResendAudio => {
                if self.audio.duration_ms() < MIN_AUDIO_MS {
                    queue.push_back(Input::NoAudio);
                }
                if let Some(stt) = &mut self.stt {
                    for chunk in self.audio.chunks() {
                        stt.push(chunk);
                    }
                }
            }
            Effect::FinishStt => {
                if let Some(current) = &mut self.current {
                    current.marks.audio_ended = Some(Instant::now());
                }
                if let Some(stt) = &mut self.stt {
                    stt.finish();
                }
            }
            Effect::CloseStt => {
                self.stt = None;
                // Anything the old connection still reports no longer matters.
                self.attempt += 1;
            }
            Effect::Process(raw) => queue.extend(self.process(raw)),
            Effect::Insert => queue.push_back(self.insert_final()),
            Effect::InsertLast => queue.push_back(self.insert_last()),
            Effect::Copy => queue.push_back(self.copy()),
            Effect::UndoInsert { restore_original } => queue.push_back(self.undo(restore_original)),
            Effect::Show(view) => self.deps.bar.show(view),
            Effect::SetTimer(timer, ms) => {
                // A long recording sent in one go takes the model longer to get through.
                let extra = if timer == Timer::SttDeadline { self.audio.duration_ms() / 4 } else { 0 };
                // How long a dictation may be depends on the plan.
                let ms = if timer == Timer::MaxLength { self.deps.limits.max_recording_ms() } else { ms };
                self.timers.insert(timer, Instant::now() + Duration::from_millis(ms + extra));
            }
            Effect::CancelTimer(timer) => {
                self.timers.remove(&timer);
            }
            Effect::ResetGesture => self.deps.desktop.reset_gesture(),
            Effect::LatchGesture => self.deps.desktop.latch_gesture(),
            Effect::OpenSettings(code) => self.deps.desktop.open_settings(code),
            Effect::Cue(cue) => {
                if self.settings.sounds {
                    self.deps.desktop.play_cue(cue);
                }
            }
            Effect::Persist(phase) => self.persist(phase),
        }
    }

    fn new_session(&mut self, trigger: Trigger) {
        let target = self.deps.desktop.capture_target();
        let record = SessionRecord {
            id: uuid::Uuid::new_v4().to_string(),
            state: Phase::Arming.as_str().into(),
            trigger: trigger.as_str(),
            locale_hint: self.settings.language_hints.join(","),
            started_at_ms: now_ms(),
            app_category: target.as_ref().map_or("other", |target| app_category(&target.process_name)),
            ..SessionRecord::default()
        };
        let marks = Marks { pressed: Some(Instant::now()), ..Marks::default() };
        self.current = Some(Current { record, target, marks, input_stamp: 0 });
        self.silent_warned = false;
        // The store keeps it only when saving audio is on; donating needs it either way.
        let keep_audio =
            (self.settings.save_audio && self.settings.retention != crate::settings::Retention::Never) || self.settings.donate_voice;
        self.recording = keep_audio.then(crate::adpcm::Encoder::default);
    }

    fn open_mic(&mut self) {
        // The press already got the device going: the dictation takes it over, with what it heard.
        if let Some(mut primed) = self.primed.take() {
            self.capture = primed.capture.take();
            self.capture_id = primed.id;
            if primed.opened {
                self.replay.push(AudioEvent::Opened);
            }
            let held: usize = primed.chunks.iter().map(|chunk| chunk.len()).sum();
            self.replay.extend(primed.chunks.drain(..).map(AudioEvent::Chunk));
            log::info!(
                "mic: the press's capture carries on, {} ms heard before the start",
                held as u64 * 1_000 / u64::from(crate::audio::SAMPLE_RATE)
            );
            return;
        }
        self.capture_id = self.next_capture_id();
        let capture = self.capture_id;
        let sender = self.sender.clone();
        let events = Arc::new(move |event| {
            let _ = sender.send(EngineEvent::Audio { capture, event });
        });
        self.capture = Some(self.deps.audio.start(events));
    }

    fn open_stt(&mut self, route: SttRoute) {
        let provider = match route {
            SttRoute::Primary => Some(primary_provider(&self.deps, &self.settings)),
            SttRoute::Fallback => self.deps.fallback.clone(),
        };
        let Some(provider) = provider else { return };
        if let Some(current) = &mut self.current {
            current.record.stt_provider = provider.name().to_string();
            current.record.stt_model = provider.model().to_string();
        }
        self.attempt += 1;
        let attempt = self.attempt;
        let sender = self.sender.clone();
        let events = Arc::new(move |event| {
            let _ = sender.send(EngineEvent::Stt { attempt, event });
        });
        let target = self.current.as_ref().and_then(|current| current.target.as_ref());
        let request = SttRequest {
            language_hints: self.settings.language_hints.clone(),
            vocabulary: vocabulary(&self.dictionary, VOCABULARY_LIMIT),
            heard_as: heard_as(&self.dictionary, VOCABULARY_LIMIT),
            mode: self.settings.stt_mode,
            // Only the broad kind, as in the history; the program's name never leaves.
            app: target.map(|target| app_category(&target.process_name)),
            // The own style is a rewrite after the words are in, so speech hears it as Formal.
            style: self.chosen_style().map(|style| if style == TextStyle::Own { TextStyle::Formal } else { style }.as_str()),
        };
        self.stt = Some(provider.open(request, events));
    }

    /// Styles are for Plus and Pro: `None` on Free, whatever was chosen. "Official" rewrote words
    /// through a model, which Yozma no longer does, so a choice left over from it counts as Formal.
    /// So does the own style while nothing is written for it.
    fn chosen_style(&self) -> Option<TextStyle> {
        if !self.deps.limits.paid() {
            return None;
        }
        let target = self.current.as_ref().and_then(|current| current.target.as_ref());
        Some(match self.settings.style_for(target.map_or(StyleGroup::Other, |target| style_group(&target.process_name))) {
            TextStyle::Official => TextStyle::Formal,
            TextStyle::Own if self.settings.style_own.trim().is_empty() => TextStyle::Formal,
            style => style,
        })
    }

    /// On Free the text stays as it was said.
    fn style_now(&self) -> TextStyle {
        self.chosen_style().unwrap_or(TextStyle::Formal)
    }

    fn context(&self) -> pipeline::Context<'_> {
        let target = self.current.as_ref().and_then(|current| current.target.as_ref());
        let plain = target.is_some_and(|target| app_category(&target.process_name) == "terminal");
        pipeline::Context {
            settings: &self.settings,
            dictionary: &self.dictionary,
            snippets: &self.snippets,
            style: self.style_now(),
            plain,
        }
    }

    /// `None` means the answer comes later, as `EngineEvent::Rewritten`.
    fn process(&mut self, raw: String) -> Option<Input> {
        let processed = pipeline::process(&raw, self.context());
        if let Some(current) = &mut self.current {
            current.record.raw = Some(raw);
            current.record.normalized = Some(processed.normalized.clone());
        }
        let task = rewrite_task(&self.settings, &self.transforms, self.style_now()).filter(|_| !processed.snippet_fired);
        let input = self.finish_text(processed.final_text);
        if let Some(current) = &mut self.current {
            current.record.dictionary_fixes = processed.dictionary_fixes;
            // A long body behind a short trigger must not inflate the pace, use up the word
            // limit or pass for words Yozma fixed.
            if processed.snippet_fired {
                current.record.word_count = pipeline::word_count(&processed.cleaned);
                current.record.fixes = pipeline::count_fixes(&processed.normalized, &processed.cleaned);
            }
        }
        let (Some(task), Some(rewriter)) = (task, self.deps.rewriter.clone()) else { return Some(input) };
        self.rewriting = true;
        let attempt = self.attempt;
        let deadline = REWRITE_DEADLINE_MS + u64::from(pipeline::word_count(&processed.cleaned)) * REWRITE_MS_PER_WORD;
        ask_model(rewriter, task, processed.cleaned, deadline, &self.sender, move |text| EngineEvent::Rewritten { attempt, text });
        None
    }

    fn on_rewritten(&mut self, text: Option<String>) {
        if !std::mem::take(&mut self.rewriting) {
            return;
        }
        let rewritten = text.map(|text| pipeline::after_rewrite(&text, self.context()));
        let local = self.current.as_ref().and_then(|current| current.record.final_text.clone());
        if let Some(final_text) = rewritten.or(local) {
            let input = self.finish_text(final_text);
            self.feed(input);
        }
    }

    /// Notes the text this dictation ends with. Nothing is written down until the machine says so.
    fn finish_text(&mut self, final_text: String) -> Input {
        let mut changed = false;
        if let Some(current) = &mut self.current {
            current.record.word_count = pipeline::word_count(&final_text);
            current.record.fixes =
                current.record.normalized.as_deref().map_or(0, |normalized| pipeline::count_fixes(normalized, &final_text));
            changed = current.record.raw.as_deref().is_some_and(|raw| final_text != raw.trim());
            current.record.final_text = Some(final_text.clone());
        }
        self.last_text = Some(final_text);
        Input::Processed { changed }
    }

    fn on_transform(&mut self, digit: u8) {
        if !self.settings.transforms_enabled {
            return;
        }
        let Some(transform) = self.transforms.iter().find(|transform| transform.digit == Some(digit)).cloned() else { return };
        if self.machine.phase().is_active() || self.editing.is_some() {
            self.feed(Input::Say(Notice::Busy));
            return;
        }
        let target = self.deps.desktop.capture_target();
        let Some(selected) = self.deps.desktop.selected_text() else {
            self.feed(Input::Say(Notice::NothingSelected));
            return;
        };
        match transform.action() {
            TransformAction::OtherScript => {
                let converted = pipeline::in_other_script(&selected, &self.settings, &self.dictionary);
                self.put_back(target, converted);
            }
            TransformAction::Edit(task) => {
                let Some(rewriter) = self.deps.rewriter.clone() else {
                    self.feed(Input::Say(Notice::TransformFailed));
                    return;
                };
                self.edit_ticket += 1;
                let ticket = self.edit_ticket;
                self.editing = Some(Editing { ticket, target });
                self.deps.bar.show(BarView::Processing);
                ask_model(rewriter, task, selected, TRANSFORM_DEADLINE_MS, &self.sender, move |text| EngineEvent::Transformed {
                    ticket,
                    text,
                });
            }
        }
    }

    fn on_transformed(&mut self, ticket: u64, text: Option<String>) {
        let Some(editing) = self.editing.take_if(|editing| editing.ticket == ticket) else { return };
        match text {
            Some(text) => self.put_back(editing.target, text),
            None => self.feed(Input::Say(Notice::TransformFailed)),
        }
    }

    /// The edit replaces the selection, unless the person has moved on: then it waits on the clipboard.
    fn put_back(&mut self, target: Option<Target>, text: String) {
        let outcome = if self.machine.phase().is_active() { None } else { Some(self.deps.desktop.insert(target.as_ref(), &text)) };
        let notice = match outcome {
            Some(InsertOutcome::Inserted { .. }) => Notice::Transformed,
            _ if self.deps.desktop.copy(&text).is_ok() => Notice::Copied,
            _ => Notice::TransformFailed,
        };
        self.last_text = Some(text);
        self.feed(Input::Say(notice));
    }

    fn insert_final(&mut self) -> Input {
        let Some(current) = &mut self.current else {
            return Input::InsertDone(InsertResult::NotInserted(ErrorCode::InsertFailed));
        };
        let text = pipeline::for_insertion(current.record.final_text.as_deref().unwrap_or_default());
        let outcome = self.deps.desktop.insert(current.target.as_ref(), &text);
        current.input_stamp = self.deps.desktop.input_stamp();
        let result = note_attempt(current, outcome);
        Input::InsertDone(result)
    }

    fn insert_last(&mut self) -> Input {
        let Some(text) = self.last_text.clone() else { return Input::NothingToInsert };
        let text = pipeline::for_insertion(&text);
        match self.deps.desktop.insert(None, &text) {
            InsertOutcome::Inserted { .. } => Input::LastInsertDone(InsertResult::Ok),
            InsertOutcome::Refused(code) | InsertOutcome::Failed(code) => Input::LastInsertDone(InsertResult::NotInserted(code)),
        }
    }

    fn copy(&mut self) -> Input {
        let Some(text) = self.last_text.clone() else { return Input::NothingToInsert };
        Input::CopyDone(self.deps.desktop.copy(&text))
    }

    fn undo(&mut self, restore_original: bool) -> Input {
        let Some(current) = &mut self.current else { return Input::UndoDone { ok: false } };
        let Some(target) = current.target.clone() else { return Input::UndoDone { ok: false } };
        let ok = self.deps.desktop.undo(&target, current.input_stamp);
        if ok {
            current.record.attempts.push(InsertionAttempt {
                id: uuid::Uuid::new_v4().to_string(),
                method: Some(InsertMethod::Undo),
                result: "ok",
                error_code: None,
                at_ms: now_ms(),
            });
            if restore_original && let Some(raw) = current.record.raw.clone() {
                let text = pipeline::for_insertion(raw.trim());
                let outcome = self.deps.desktop.insert(Some(&target), &text);
                note_attempt(current, outcome);
                self.last_text = Some(raw.trim().to_string());
            }
        }
        self.persist(self.machine.phase());
        Input::UndoDone { ok }
    }

    fn persist(&mut self, phase: Phase) {
        let Some(current) = &mut self.current else { return };
        current.record.state = phase.as_str().into();
        current.record.latency = current.marks.report();
        current.record.error_code = match phase {
            Phase::Failed(code) => Some(code.as_str()),
            _ => current.record.attempts.last().and_then(|attempt| attempt.error_code),
        };
        // What was said into a password field may be a password. It stays in memory for the Copy
        // button and never reaches the history.
        if current.record.error_code == Some(ErrorCode::TargetPassword.as_str()) {
            current.record.raw = None;
            current.record.normalized = None;
            current.record.final_text = None;
            self.recording = None;
        }
        // Failures keep their audio too: trying again from the history needs it most. A cancelled
        // dictation keeps it in memory only, in case Undo brings it back; the next one drops it.
        if matches!(phase, Phase::Done | Phase::Copied | Phase::Failed(_))
            && let Some(recording) = self.recording.take().filter(|recording| !recording.is_empty())
        {
            current.record.audio = Some(crate::record::RecordedAudio(std::sync::Arc::new(recording.finish())));
        }
        if matches!(phase, Phase::Done | Phase::Copied | Phase::Cancelled | Phase::Failed(_)) {
            current.record.ended_at_ms = Some(now_ms());
            let latency = current.record.latency;
            let marks = &current.marks;
            let between = |from: Option<Instant>, to: Option<Instant>| Some(to?.saturating_duration_since(from?).as_millis() as u64);
            // Where the wait after the release went: the tail of the recording, the model, the insert.
            log::info!(
                "session {} {} provider={} audio={}ms mic_open={:?} stt_ready={:?} tail={:?} stt_final={:?} insert={:?} release_to_text={:?} error={:?}",
                current.record.id,
                current.record.state,
                current.record.stt_provider,
                current.record.duration_ms,
                latency.mic_open_ms,
                latency.stt_ready_ms,
                between(marks.released, marks.audio_ended),
                latency.stt_final_ms,
                between(marks.transcript, marks.inserted),
                latency.release_to_text_ms,
                current.record.error_code,
            );
        }
        self.deps.store.save(current.record.clone());
    }
}

fn note_attempt(current: &mut Current, outcome: InsertOutcome) -> InsertResult {
    let (method, result, code, input) = match outcome {
        InsertOutcome::Inserted { method, at } => {
            // Only the first one is the dictation's latency; a later one is the user's own request.
            current.marks.inserted.get_or_insert(at);
            (Some(method), "ok", None, InsertResult::Ok)
        }
        InsertOutcome::Refused(code) => (None, "refused", Some(code.as_str()), InsertResult::NotInserted(code)),
        InsertOutcome::Failed(code) => (None, "failed", Some(code.as_str()), InsertResult::NotInserted(code)),
    };
    current.record.attempts.push(InsertionAttempt {
        id: uuid::Uuid::new_v4().to_string(),
        method,
        result,
        error_code: code,
        at_ms: now_ms(),
    });
    input
}
