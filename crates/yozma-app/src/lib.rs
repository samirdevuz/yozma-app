//! The running app, without any window of its own. The Tauri shell and the headless test
//! runner both start this, so everything here can be exercised without a WebView.

mod account;
mod crash;
mod deeplink;
mod desktop;
mod learn;
mod logger;
mod setup;

use desktop::{HubOpener, WinDesktop};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Sender};
use std::thread::JoinHandle;
use yozma_audio::{MicChoice, MicSource, WavSource};
use yozma_bar::Bar;
use yozma_cloud::{Cloud, CloudConfig, CloudRewriter, CloudTokens};
use yozma_core::Trigger;
use yozma_core::engine::{Deps, Engine, EngineEvent, Hotkey};
use yozma_core::fake::FakeStt;
use yozma_core::ports::{AudioSource, Notice, PlanLimits, Rewriter, SessionStore, SttProvider};
use yozma_core::transforms::digit_mask;

pub use account::{CloudLink, CredentialChoice, OPEN_HUB_LINK, text_key};
pub use deeplink::forward_deep_link;
pub use setup::MicTest;
pub use yozma_audio::input_device_names;
pub use yozma_cloud::history::{HistorySync, HistorySyncError, TurnedOn};
pub use yozma_cloud::{Account, CloudError, ErrorKind, LoginCheck, LoginProblem, Provider, Referral};
pub use yozma_core::ports::BarAction;
use yozma_store::Store;
use yozma_stt::{
    EnvFile, GeminiFile, GeminiLive, LiveConfig, LocalKeyFile, LocalKeyTokens, MissingKey, TokenPool, find_env_file, network_runtime,
};
use yozma_win::clipboard::wait_for_pending_restore;
use yozma_win::gesture::GestureAction;
pub use yozma_win::hook::Hotkey as DictationKey;
use yozma_win::hook::{HookControl, HookEvent, KeyboardHook};
use yozma_win::system::SingleInstance;

pub use yozma_files::decode::EXTENSIONS as FILE_EXTENSIONS;
pub use yozma_files::{FileError, Progress as FileProgress, ReadError as FileReadError};
pub use yozma_store::{HistoryRow, Insights, LatencySummary, SnippetRow};

/// The same as dictation sends.
const FILE_VOCABULARY: usize = 100;

pub enum FileInput {
    Path(PathBuf),
    /// Picked in the Hub and read there. The extension helps tell the format.
    Bytes {
        bytes: Vec<u8>,
        extension: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileDone {
    pub text: String,
    pub seconds: u64,
    /// The plan's file seconds after this one, when the backend said.
    pub seconds_left: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AudioChoice {
    Mic,
    /// Test clips, played in turn, one per dictation.
    Wav(Vec<PathBuf>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SttChoice {
    /// Through the backend, with every key safely on the server. What real users get.
    Backend { url: String },
    /// Gemini, on tokens minted here with the key from a local `.env`. Development and measuring only.
    LocalKey,
    /// Always answers with this text, with no network involved.
    Fake(String),
}

#[derive(Debug, Clone)]
pub struct AppConfig {
    pub data_dir: PathBuf,
    pub audio: AudioChoice,
    pub stt: SttChoice,
    pub credentials: CredentialChoice,
}

/// The release script says which version this is. Cargo's own stays 0.1.0 and means nothing.
pub const APP_VERSION: &str = match option_env!("YOZMA_VERSION") {
    Some(version) => version,
    None => env!("CARGO_PKG_VERSION"),
};

/// Release builds talk to the real backend, debug builds to one running on this machine.
/// `YOZMA_API_URL` at build time overrides both.
const BACKEND_URL: &str = match option_env!("YOZMA_API_URL") {
    Some(url) => url,
    None if cfg!(debug_assertions) => "http://127.0.0.1:8787",
    None => "https://api.yozma.app",
};

impl AppConfig {
    /// `%LOCALAPPDATA%\Yozma`, or Application Support on a Mac, unless `YOZMA_DATA_DIR` says otherwise.
    pub fn default_data_dir() -> PathBuf {
        if let Some(dir) = std::env::var_os("YOZMA_DATA_DIR") {
            return PathBuf::from(dir);
        }
        #[cfg(target_os = "macos")]
        let base = std::env::var_os("HOME").map_or_else(|| PathBuf::from("."), PathBuf::from).join("Library/Application Support");
        #[cfg(not(target_os = "macos"))]
        let base = std::env::var_os("LOCALAPPDATA").map_or_else(|| PathBuf::from("."), PathBuf::from);
        base.join("Yozma")
    }

    /// Real microphone, real speech provider, signed in through the backend.
    pub fn standard() -> Self {
        Self {
            data_dir: Self::default_data_dir(),
            audio: AudioChoice::Mic,
            stt: SttChoice::Backend { url: BACKEND_URL.to_string() },
            credentials: CredentialChoice::System,
        }
    }
}

#[derive(Debug)]
pub enum StartError {
    AlreadyRunning,
    Io(std::io::Error),
    Store(yozma_store::StoreError),
    /// The keyboard hook or the bar could not start.
    Platform(String),
}

impl std::fmt::Display for StartError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::AlreadyRunning => write!(f, "Yozma is already running"),
            Self::Io(error) => write!(f, "cannot prepare the data folder: {error}"),
            Self::Store(error) => write!(f, "cannot open the database: {error}"),
            Self::Platform(error) => write!(f, "cannot set up the keyboard hook or the bar: {error}"),
        }
    }
}

impl std::error::Error for StartError {}

fn hotkey_for(event: HookEvent) -> Option<Hotkey> {
    Some(match event {
        HookEvent::Gesture(GestureAction::StartPushToTalk) => Hotkey::Start(Trigger::PushToTalk),
        HookEvent::Gesture(GestureAction::StartHandsFree) => Hotkey::Start(Trigger::HandsFree),
        HookEvent::Gesture(GestureAction::StopPushToTalk | GestureAction::StopHandsFree) => Hotkey::Stop,
        // The hook replays a plain tap itself; nobody else needs to hear about it.
        HookEvent::Gesture(GestureAction::Tap) => return None,
        // The key was part of a shortcut: whatever push-to-talk began is dropped.
        HookEvent::Gesture(GestureAction::AbandonPushToTalk) => Hotkey::Discard,
        HookEvent::Gesture(GestureAction::Combo) => return None,
        // Held long enough that it may be push-to-talk: the microphone gets going, and what it
        // hears is wiped unless the dictation starts.
        HookEvent::Prime(true) => Hotkey::Prime,
        HookEvent::Prime(false) => Hotkey::Unprime,
        // Not about dictating, so not a dictation key.
        HookEvent::Transform(_) => return None,
        HookEvent::Cancel => Hotkey::Cancel,
        HookEvent::InsertLast => Hotkey::InsertLast,
        HookEvent::CopyLast => Hotkey::CopyLast,
    })
}

struct Speech {
    primary: Arc<dyn SttProvider>,
    russian: Option<Arc<dyn SttProvider>>,
    fallback: Option<Arc<dyn SttProvider>>,
    backend: Option<(Arc<Cloud>, Arc<TokenPool>)>,
}

/// The routes themselves live in yozma-cloud, shared with the phone.
fn backend_speech(url: &str, config: &AppConfig, limits: &Arc<PlanLimits>, runtime: &tokio::runtime::Handle) -> Result<Speech, CloudError> {
    let cloud_config = CloudConfig { base_url: url.to_string(), app_version: APP_VERSION.to_string() };
    let cloud = Cloud::new(cloud_config, account::credential_store(config.credentials))?;
    let routes = yozma_cloud::backend_routes(&cloud, limits, runtime);
    let (primary, russian) = on_device_first(&cloud, routes.primary, routes.russian);
    Ok(Speech { primary, russian: Some(russian), fallback: Some(routes.fallback), backend: Some((cloud, routes.tokens)) })
}

/// Test builds only (`local-stt`): a signed-in account dictates on this computer (tinyasr), in
/// both speech settings, with no word limit; the backend's routes are the backup. See yozma-local.
#[cfg(feature = "local-stt")]
fn on_device_first(
    cloud: &Arc<Cloud>,
    uzbek: Arc<dyn SttProvider>,
    russian: Arc<dyn SttProvider>,
) -> (Arc<dyn SttProvider>, Arc<dyn SttProvider>) {
    use yozma_local::{Gate, LocalFirst, ModelSource, TinyAsr, Voice};
    let Some(source) = ModelSource::find() else {
        log::error!("local-stt: no tinyasr model found, speech stays with the backend");
        return (uzbek, russian);
    };
    let local = Arc::new(TinyAsr::new(source));
    let signed_in = cloud.clone();
    let gate = Gate::new(move || signed_in.is_signed_in());
    (
        Arc::new(LocalFirst::new(local.clone(), Voice::Uzbek, uzbek, gate.clone())),
        Arc::new(LocalFirst::new(local, Voice::Russian, russian, gate)),
    )
}

#[cfg(not(feature = "local-stt"))]
fn on_device_first(
    _cloud: &Arc<Cloud>,
    uzbek: Arc<dyn SttProvider>,
    russian: Arc<dyn SttProvider>,
) -> (Arc<dyn SttProvider>, Arc<dyn SttProvider>) {
    (uzbek, russian)
}

/// A dictation fails with a clear message, the same as with any other missing setup.
fn no_speech(runtime: &tokio::runtime::Handle) -> Speech {
    let tokens = TokenPool::new(Arc::new(MissingKey), runtime.clone());
    Speech {
        primary: Arc::new(GeminiLive::new(LiveConfig::default(), tokens, runtime.clone())),
        russian: None,
        fallback: None,
        backend: None,
    }
}

fn speech_providers(config: &AppConfig, limits: &Arc<PlanLimits>, runtime: &tokio::runtime::Handle) -> Speech {
    match &config.stt {
        SttChoice::Fake(text) => Speech { primary: Arc::new(FakeStt::text(text)), russian: None, fallback: None, backend: None },
        SttChoice::Backend { url } => backend_speech(url, config, limits, runtime).unwrap_or_else(|error| {
            log::error!("the backend address is not usable: {error}");
            no_speech(runtime)
        }),
        SttChoice::LocalKey => {
            // Never compiled in and never shown. Ordinary release builds cannot pick this.
            let env = find_env_file().and_then(|path| EnvFile::load(&path).ok());
            let Some(key) = env.as_ref().and_then(|env| env.get("GEMINI_API_KEY")) else {
                log::error!("no GEMINI_API_KEY found in a local .env");
                return no_speech(runtime);
            };
            let tokens = TokenPool::new(Arc::new(LocalKeyTokens::new(key)), runtime.clone());
            let fallback = GeminiFile::new(Arc::new(LocalKeyFile::new(key)), runtime.clone());
            Speech {
                primary: Arc::new(GeminiLive::new(LiveConfig::default(), tokens, runtime.clone())),
                russian: None,
                fallback: Some(Arc::new(fallback)),
                backend: None,
            }
        }
    }
}

/// The digits the keyboard hook takes for itself. None while transforms are switched off, so that
/// Windows keeps its own Win+Alt+digit.
fn transform_digits(store: &Store) -> u32 {
    if store.settings().transforms_enabled { digit_mask(&store.transforms()) } else { 0 }
}

/// Only the backend connection, with no hook, bar or audio, for testing it on a machine someone
/// is working on. The runtime goes with it: it stops when dropped.
pub fn probe_cloud_link(url: &str, data_dir: &Path, credentials: CredentialChoice) -> (CloudLink, tokio::runtime::Runtime) {
    let runtime = network_runtime();
    std::fs::create_dir_all(data_dir).expect("preparing the data folder");
    let store = Store::open(&data_dir.join("yozma.db"), account::text_key(credentials)).expect("opening the database");
    let config = CloudConfig { base_url: url.to_string(), app_version: APP_VERSION.to_string() };
    let cloud = Cloud::new(config, account::credential_store(credentials)).expect("the backend address");
    let tokens = TokenPool::new(Arc::new(CloudTokens(cloud.clone())), runtime.handle().clone());
    (CloudLink::start(cloud, tokens, store, runtime.handle().clone(), || {}), runtime)
}

/// Whoever wants to hear that the account brought changes. Only the shell knows who that is.
type LibraryListener = Arc<std::sync::Mutex<Option<Box<dyn Fn() + Send + Sync>>>>;

/// Everything that runs while the app is up. Dropping it shuts down cleanly.
pub struct App {
    sender: Sender<EngineEvent>,
    store: Store,
    cloud: Option<CloudLink>,
    engine: Option<JoinHandle<()>>,
    hook_control: Arc<HookControl>,
    mic_test: MicTest,
    mic_choice: MicChoice,
    open_hub: HubOpener,
    /// Told when the account brought words, snippets, notes, transforms or settings.
    library_pulled: LibraryListener,
    wants_plans: Arc<AtomicBool>,
    _hook: KeyboardHook,
    _runtime: tokio::runtime::Runtime,
    _instance: SingleInstance,
}

impl App {
    pub fn start(config: AppConfig) -> Result<Self, StartError> {
        let instance = SingleInstance::acquire("Local\\YozmaDictation").ok_or(StartError::AlreadyRunning)?;
        std::fs::create_dir_all(&config.data_dir).map_err(StartError::Io)?;
        logger::install(&config.data_dir);
        crash::install(&config.data_dir);
        let store = Store::open(&config.data_dir.join("yozma.db"), account::text_key(config.credentials)).map_err(StartError::Store)?;

        let (sender, events) = mpsc::channel();

        let from_hook = sender.clone();
        let hook = KeyboardHook::start(move |event| {
            if let HookEvent::Transform(digit) = event {
                let _ = from_hook.send(EngineEvent::Transform(digit));
            } else if let Some(hotkey) = hotkey_for(event) {
                let _ = from_hook.send(EngineEvent::Hotkey(hotkey));
            }
        })
        .map_err(|error| StartError::Platform(error.to_string()))?;

        let from_bar = sender.clone();
        let bar_place = store.clone();
        let bar = Bar::start(
            move |action| {
                let _ = from_bar.send(EngineEvent::Bar(action));
            },
            move |x| {
                if let Err(error) = bar_place.set_setting("bar_x", &x.to_string()) {
                    log::warn!("keeping the bar's place: {error}");
                }
            },
        )
        .map_err(|error| StartError::Platform(error.to_string()))?;

        if let Some(hotkey) = store.hub_setting("hotkey").ok().flatten().as_deref().and_then(DictationKey::parse) {
            hook.control().set_hotkey(hotkey);
        }
        hook.control().set_transform_digits(transform_digits(&store));
        let mic_choice = MicChoice::default();
        *mic_choice.lock().unwrap() = store.hub_setting("mic_device").ok().flatten().unwrap_or_default();

        let runtime = network_runtime();
        crash::send_waiting(&config.data_dir, runtime.handle());
        let limits = Arc::new(PlanLimits::default());
        let speech = speech_providers(&config, &limits, runtime.handle());
        let rewriter = speech
            .backend
            .as_ref()
            .map(|(cloud, _)| Arc::new(CloudRewriter { cloud: cloud.clone(), runtime: runtime.handle().clone() }) as Arc<dyn Rewriter>);
        let library_pulled = LibraryListener::default();
        let (to_engine, digits, pulled_store, listener) = (sender.clone(), hook.control(), store.clone(), library_pulled.clone());
        let on_pulled = move || {
            let _ = to_engine.send(EngineEvent::SettingsChanged);
            // A transform from another device may have brought a Win+Alt digit.
            digits.set_transform_digits(transform_digits(&pulled_store));
            if let Some(listener) = listener.lock().unwrap().as_ref() {
                listener();
            }
        };
        let cloud =
            speech.backend.map(|(cloud, tokens)| CloudLink::start(cloud, tokens, store.clone(), runtime.handle().clone(), on_pulled));
        let audio: Box<dyn AudioSource> = match config.audio {
            AudioChoice::Mic => {
                let mic = MicSource::new(mic_choice.clone());
                // Built now and kept paused, so even the first dictation starts warm. Not before the
                // setup is finished: on a Mac, setting up the microphone shows the permission dialog,
                // and that belongs to the setup's microphone step, not to the app's launch.
                if store.hub_setting("onboarded").ok().flatten().is_some() {
                    mic.prepare();
                }
                Box::new(mic)
            }
            AudioChoice::Wav(paths) => Box::new(WavSource::new(paths)),
        };

        let open_hub = HubOpener::default();
        let wants_plans = Arc::new(AtomicBool::new(false));
        let donor = cloud.as_ref().map(CloudLink::donor);
        let deps = Deps {
            limits,
            audio,
            stt: speech.primary,
            russian: speech.russian,
            fallback: speech.fallback,
            rewriter,
            desktop: Box::new(WinDesktop::new(
                hook.control(),
                open_hub.clone(),
                wants_plans.clone(),
                learn::Learner::new(store.clone(), sender.clone(), donor.clone()),
            )),
            bar: Box::new(bar),
            store: Box::new(AnnouncingStore { store: store.clone(), engine: sender.clone(), donor }),
        };
        let engine = Engine::new(deps, events, sender.clone());
        let thread =
            std::thread::Builder::new().name("yozma-engine".into()).spawn(move || engine.run()).expect("spawning the engine thread");

        log::info!("started");
        Ok(Self {
            sender,
            store,
            cloud,
            engine: Some(thread),
            hook_control: hook.control(),
            mic_test: MicTest::new(mic_choice.clone()),
            mic_choice,
            open_hub,
            library_pulled,
            wants_plans,
            _hook: hook,
            _runtime: runtime,
            _instance: instance,
        })
    }

    pub fn store(&self) -> &Store {
        &self.store
    }

    pub fn hook(&self) -> &HookControl {
        &self.hook_control
    }

    pub fn mic_test(&self) -> &MicTest {
        &self.mic_test
    }

    /// From the next time the microphone opens.
    pub fn choose_mic(&self, name: &str) {
        name.clone_into(&mut self.mic_choice.lock().unwrap());
    }

    /// How the bar's "sign in" button reaches the Hub, which only the shell can open.
    pub fn on_open_hub(&self, open: impl Fn() + Send + 'static) {
        *self.open_hub.lock().unwrap() = Some(Box::new(open));
    }

    /// For the Hub to show what the account brought without being reopened.
    pub fn on_library_pulled(&self, listener: impl Fn() + Send + Sync + 'static) {
        *self.library_pulled.lock().unwrap() = Some(Box::new(listener));
    }

    /// Whether the bar asked for the plans since the Hub last looked. Asking clears it.
    pub fn take_plans_request(&self) -> bool {
        self.wants_plans.swap(false, Ordering::SeqCst)
    }

    /// A kept dictation's audio as a WAV file, 16 kHz mono, for playing or saving.
    pub fn session_wav(&self, session_id: &str) -> Option<Vec<u8>> {
        self.store.session_audio(session_id).map(|samples| yozma_stt::wav_bytes(&samples))
    }

    /// Transcribes a kept dictation again and keeps the new text. Cleanup runs as for a dictation
    /// with nowhere to go; a model's rewrite does not. Returns the new text.
    pub async fn retry_session(&self, session_id: &str) -> Result<String, String> {
        use yozma_core::ports::SessionStore;
        let link = self.cloud.as_ref().ok_or("signed out")?;
        let samples = self.store.session_audio(session_id).ok_or("no audio")?;
        let settings = self.store.settings();
        let dictionary = self.store.dictionary();
        let snippets = self.store.snippets();
        let request = yozma_core::ports::SttRequest {
            language_hints: settings.language_hints.clone(),
            vocabulary: dictionary.iter().map(|entry| entry.term.clone()).take(50).collect(),
            mode: settings.stt_mode,
            ..Default::default()
        };
        let raw = link.transcribe_again(samples, request).await?;
        if raw.is_empty() {
            return Err(yozma_core::ErrorCode::SttEmpty.as_str().into());
        }
        let context = yozma_core::pipeline::Context {
            settings: &settings,
            dictionary: &dictionary,
            snippets: &snippets,
            style: settings.style_other,
            plain: false,
        };
        let processed = yozma_core::pipeline::process(&raw, context);
        self.store.replace_text(session_id, &raw, &processed.normalized, &processed.final_text).map_err(|error| error.to_string())?;
        Ok(processed.final_text)
    }

    /// A file or voice message to text, Plus and Pro: the path of a dropped file, or the bytes of a
    /// picked one with its extension. The text goes through the same cleanup as a dictation and is
    /// not kept in the history. Blocks while the parts go: call it from a thread of its own.
    /// `seconds_left` is the plan's, from the account; the backend checks it again either way.
    pub fn transcribe_file(
        &self,
        file: FileInput,
        seconds_left: Option<u64>,
        progress: &dyn Fn(FileProgress),
        cancel: &AtomicBool,
    ) -> Result<FileDone, FileError> {
        let link = self.cloud.as_ref().ok_or(FileError::Cloud { kind: ErrorKind::AuthExpired, text: String::new() })?;
        let settings = self.store.settings();
        let dictionary = self.store.dictionary();
        let options = yozma_files::FileOptions {
            language_hints: settings.language_hints.clone(),
            verbatim: settings.stt_mode == yozma_core::settings::SttMode::Verbatim,
            vocabulary: yozma_text::vocabulary(&dictionary, FILE_VOCABULARY),
            seconds_left,
        };
        let mut source: Box<dyn yozma_files::AudioSource> = match file {
            FileInput::Path(path) => Box::new(yozma_files::decode::FileSource::new(path)),
            FileInput::Bytes { bytes, extension } => Box::new(yozma_files::decode::BytesSource::new(bytes, Some(extension))),
        };
        let clean = |raw: &str| {
            let snippets = self.store.snippets();
            let context = yozma_core::pipeline::Context {
                settings: &settings,
                dictionary: &dictionary,
                snippets: &snippets,
                style: settings.style_other,
                plain: false,
            };
            yozma_core::pipeline::process(raw, context).final_text
        };
        match link.transcribe_file(source.as_mut(), &options, progress, cancel) {
            Ok(done) => Ok(FileDone {
                text: clean(&done.text),
                seconds: done.seconds,
                seconds_left: done.usage.and_then(|usage| usage.remaining_seconds),
            }),
            // What came back before the stop is still worth showing, cleaned up the same way.
            Err(FileError::Cancelled { text }) => Err(FileError::Cancelled { text: clean(&text) }),
            Err(FileError::Cloud { kind, text }) => Err(FileError::Cloud { kind, text: clean(&text) }),
            Err(other) => Err(other),
        }
    }

    /// `None` when dictation does not go through the backend: fake speech or a local key.
    pub fn cloud(&self) -> Option<&CloudLink> {
        self.cloud.as_ref()
    }

    /// Tells the engine to pick up changed settings and dictionary.
    pub fn settings_changed(&self) {
        let _ = self.sender.send(EngineEvent::SettingsChanged);
    }

    /// The same, and the keyboard hook hears which digits are now taken.
    pub fn transforms_changed(&self) {
        self.hook_control.set_transform_digits(transform_digits(&self.store));
        self.settings_changed();
    }

    /// After clearing history or signing out, "insert the last text" has nothing left to insert.
    pub fn forget_last_text(&self) {
        let _ = self.sender.send(EngineEvent::ForgetLastText);
    }

    /// The bar says this once it has nothing else to show.
    pub fn announce(&self, notice: Notice) {
        let _ = self.sender.send(EngineEvent::Announce(notice));
    }

    /// The same thing a click on the bar does.
    pub fn press_bar_button(&self, action: BarAction) {
        let _ = self.sender.send(EngineEvent::Bar(action));
    }
}

/// The store as the engine sees it, which also notices when the voice profile opens.
struct AnnouncingStore {
    store: Store,
    engine: std::sync::mpsc::Sender<EngineEvent>,
    /// Given each finished dictation; sends nothing unless the person agreed to donate.
    donor: Option<yozma_cloud::Donor>,
}

impl SessionStore for AnnouncingStore {
    fn save(&self, record: yozma_core::record::SessionRecord) {
        let finished = record.word_count > 0 && matches!(record.state.as_str(), "done" | "copied");
        if finished && let Some(donor) = &self.donor {
            donor.finished(&record);
        }
        self.store.save(record);
        if finished {
            // Counting waits for the write, and the engine must not.
            let (store, engine) = (self.store.clone(), self.engine.clone());
            let _ = std::thread::Builder::new().name("yozma-voice-ready".into()).spawn(move || {
                if store.voice_profile_newly_ready().unwrap_or(false) {
                    let _ = engine.send(EngineEvent::Announce(Notice::VoiceReady));
                }
            });
        }
    }

    fn dictionary(&self) -> Vec<yozma_text::DictionaryEntry> {
        self.store.dictionary()
    }

    fn settings(&self) -> yozma_core::settings::Settings {
        self.store.settings()
    }

    fn snippets(&self) -> Vec<yozma_text::Snippet> {
        self.store.snippets()
    }

    fn transforms(&self) -> Vec<yozma_core::transforms::Transform> {
        self.store.transforms()
    }
}

impl Drop for App {
    fn drop(&mut self) {
        let _ = self.sender.send(EngineEvent::Shutdown);
        if let Some(engine) = self.engine.take() {
            let _ = engine.join();
        }
        // Otherwise a paste in the last half second would leave the user's clipboard replaced.
        wait_for_pending_restore();
        self.store.flush();
        log::info!("stopped");
    }
}

/// Reads the store of a data folder without starting anything, for reports.
pub fn open_store(data_dir: &Path, credentials: CredentialChoice) -> Result<Store, StartError> {
    Store::open(&data_dir.join("yozma.db"), account::text_key(credentials)).map_err(StartError::Store)
}
