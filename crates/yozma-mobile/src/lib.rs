//! What the Android app calls in Rust. Kotlin owns the screen, the microphone and the
//! accessibility service; everything else (the backend, sign-in, the dictation engine, the
//! Uzbek text rules, the local database) stays in the crates the desktop app already uses and tests.
//!
//! Calls that touch the network block, so Kotlin makes them off the main thread. Nothing here
//! logs what a person said or typed, or a token.

mod dictation;
mod files;
mod history;
mod invite;
mod learn;
mod library;
mod transforms;

pub use dictation::{BubbleAction, BubbleState, FieldProblem, FieldTarget, InsertResult, MicProblem, Microphone, Screen};
pub use invite::InviteInfo;
pub use library::{DictionaryTerm, HistoryItem, InsightSummary, NoteItem, SnippetItem};
pub use transforms::TransformItem;

use dictation::{AudioSlot, PhoneBubble, PhoneDesktop, PhoneMic, deliver, mic_code};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use yozma_cloud::{
    Account, Cloud, CloudConfig, CloudError, CloudRewriter, CredentialStore, Donor, ErrorKind, LibrarySync, LoginCheck, LoginProblem,
    Provider, Surface, UnsentEvent, UsageOutbox, flush_usage, report_usage_forever,
};
use yozma_core::Locale;
use yozma_core::engine::{Deps, Engine, EngineEvent, Hotkey};
use yozma_core::ports::{AudioEvent, BarAction, PlanLimits, Rewriter, SessionStore, SttProvider};
use yozma_store::{Store, TextKey};
use yozma_text::{ApostropheStyle, Script};

uniffi::setup_scaffolding!();

/// Small secrets the phone keeps for the core, by name: `refresh` (the sign-in) and `history`
/// (the key that seals dictated text in the local database). Kotlin keeps them encrypted under a
/// key in the Android Keystore, which never leaves the device.
#[uniffi::export(callback_interface)]
pub trait SecretStore: Send + Sync {
    fn load(&self, name: String) -> Option<String>;
    fn save(&self, name: String, secret: String);
    fn clear(&self, name: String);
}

const REFRESH: &str = "refresh";
const HISTORY: &str = "history";

struct ForeignSecrets(Arc<dyn SecretStore>);

impl CredentialStore for ForeignSecrets {
    fn load(&self) -> Option<String> {
        self.0.load(REFRESH.into())
    }

    fn save(&self, secret: &str) {
        self.0.save(REFRESH.into(), secret.to_string());
    }

    fn clear(&self) {
        self.0.clear(REFRESH.into());
    }
}

/// The key that seals dictated text, made on first start and kept from then on.
fn history_key(secrets: &dyn SecretStore) -> TextKey {
    if let Some(key) = secrets.load(HISTORY.into()).as_deref().and_then(TextKey::from_encoded) {
        return key;
    }
    let key = TextKey::generate();
    secrets.save(HISTORY.into(), key.encoded());
    key
}

struct StoreOutbox(Store);

impl UsageOutbox for StoreOutbox {
    fn unsent(&self, limit: u32) -> Vec<UnsentEvent> {
        match self.0.unsent_usage(limit) {
            Ok(rows) => rows.into_iter().map(|row| UnsentEvent { id: row.session_id, seconds: row.seconds, words: row.words }).collect(),
            Err(error) => {
                log::error!("could not read unsent usage: {error}");
                Vec::new()
            }
        }
    }

    fn mark_sent(&self, ids: &[String]) {
        if let Err(error) = self.0.mark_usage_sent(ids) {
            // Sent again next time, and the backend counts an id only once.
            log::error!("could not note the sent usage: {error}");
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Error)]
#[uniffi(flat_error)]
pub enum MobileError {
    Offline,
    SignedOut,
    LimitReached,
    /// The link was not for the sign-in in progress, or it had expired. Safe to ignore.
    NotOurs,
    Cancelled,
    /// A value from Kotlin the core does not know, such as an unknown provider.
    Invalid,
    Server,
    /// The dictionary already holds as many words of one's own as the account's plan allows.
    DictionaryFull,
}

impl std::fmt::Display for MobileError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}

impl From<CloudError> for MobileError {
    fn from(error: CloudError) -> Self {
        match error.kind {
            ErrorKind::Offline | ErrorKind::Timeout => Self::Offline,
            ErrorKind::AuthExpired => Self::SignedOut,
            ErrorKind::QuotaExceeded => Self::LimitReached,
            // A friend's invite code that is wrong, the person's own, or too late to type in.
            ErrorKind::ReferralInvalid => Self::Invalid,
            _ => Self::Server,
        }
    }
}

impl From<LoginProblem> for MobileError {
    fn from(problem: LoginProblem) -> Self {
        match problem {
            LoginProblem::NotOurs => Self::NotOurs,
            LoginProblem::Cancelled => Self::Cancelled,
            LoginProblem::Failed(error) => error.into(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct AccountInfo {
    pub id: String,
    pub display_name: Option<String>,
    pub email: Option<String>,
    /// `free`, `plus`, `pro` or `custom`.
    pub plan: String,
    pub used_words: u64,
    /// None for a plan without a word limit.
    pub limit_words: Option<u64>,
    /// Unix milliseconds.
    pub resets_at: u64,
    /// `week` or `plan`.
    pub period: String,
    /// Whether dictation is open to this account right now.
    pub allowed: bool,
    /// Whether the backend takes donated voices at all right now.
    pub voice_donation_enabled: bool,
    /// The owner's note, already in the person's language, while there is one.
    pub announcement: Option<String>,
    /// The note is about maintenance: shown as a warning.
    pub maintenance: bool,
    /// This copy is older than the owner allows.
    pub update_required: bool,
    /// The place in line while Yozma is not yet open to this account.
    pub waitlist_position: Option<u64>,
    /// This account went through the setup on a phone before, this one or another. False from a
    /// backend that does not say.
    pub onboarded_phone: bool,
    /// How many words of one's own the plan lets the dictionary hold. None is no limit, which is
    /// also what a backend that does not say means.
    pub dictionary_words: Option<u32>,
    /// Files and voice messages to text. None when the backend did not say.
    pub files: Option<bool>,
    /// Seconds of files left this month. None is no limit, or not known.
    pub file_seconds_left: Option<u64>,
}

impl From<Account> for AccountInfo {
    fn from(account: Account) -> Self {
        Self {
            id: account.id,
            display_name: account.display_name,
            email: account.email,
            plan: account.plan,
            used_words: account.quota.used_words,
            limit_words: account.quota.limit_words,
            resets_at: account.quota.resets_at,
            period: account.quota.period,
            allowed: account.access.allowed,
            voice_donation_enabled: account.voice_donation_enabled,
            maintenance: account.announcement.as_ref().is_some_and(|note| note.kind == "maintenance"),
            announcement: account.announcement.map(|note| note.text),
            update_required: account.update_required,
            waitlist_position: account.waitlist.map(|place| place.position),
            onboarded_phone: account.onboarded.phone,
            files: account.entitlements.as_ref().map(|entitlements| entitlements.features.files),
            file_seconds_left: account.entitlements.as_ref().and_then(|entitlements| entitlements.file_seconds_left()),
            dictionary_words: account.entitlements.and_then(|entitlements| entitlements.limits.dictionary_terms),
        }
    }
}

/// What onboarding asks and the settings screen changes.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct PhoneSettings {
    /// BCP 47 hints in order of preference, such as `uz-UZ`, `ru-RU`, `en-US`.
    pub languages: Vec<String>,
    pub cyrillic: bool,
    /// How Uzbek Latin is written: `new` (2026: ö ğ ş ç), `official` (1995: oʻ gʻ) or `ascii` (o' g').
    pub apostrophe: String,
    /// The interface language: `uz-Latn`, `uz-Cyrl`, `ru` or `en`.
    pub locale: String,
    /// The person agreed to donate their voice to improve the model.
    pub donate_voice: bool,
    /// `formal`, `casual` or `very_casual`: punctuation and capitals only, Plus and Pro only.
    /// `own`: a model rewrites the text as `style_own` describes, Plus and Pro only.
    pub style: String,
    /// How the person describes their own style, at most 500 characters.
    pub style_own: String,
}

/// The styles a person may choose. "Official" rewrote words through a model and is gone: a choice
/// left from it reads as Formal. "Own" is the person's own description, which a model applies.
const STYLES: [&str; 4] = ["formal", "casual", "very_casual", "own"];
const STYLE_KEYS: [&str; 4] = ["style_personal", "style_work", "style_email", "style_other"];

fn chosen_style(style: yozma_text::TextStyle) -> String {
    let name = style.as_str();
    if STYLES.contains(&name) { name } else { "formal" }.to_string()
}

/// On mobile data a voice is sent only when it is this small: about five seconds.
const METERED_VOICE_BYTES: usize = 44 + 5 * 16_000 * 2;

/// The store as the engine sees it, which also hands each finished dictation to the donor.
struct DonatingStore {
    store: Store,
    donor: Donor,
    /// Sends the words just said to the account at once. Android may end the app well before the
    /// half-minute report comes round, and words left on the phone never count against the plan.
    report: Arc<dyn Fn() + Send + Sync>,
}

impl SessionStore for DonatingStore {
    fn save(&self, record: yozma_core::record::SessionRecord) {
        let counted = record.word_count > 0 && matches!(record.state.as_str(), "done" | "copied");
        if counted {
            self.donor.finished(&record);
        }
        self.store.save(record);
        if counted {
            (self.report)();
        }
    }

    fn dictionary(&self) -> Vec<yozma_text::DictionaryEntry> {
        self.store.dictionary()
    }

    fn settings(&self) -> yozma_core::settings::Settings {
        SessionStore::settings(&self.store)
    }

    fn snippets(&self) -> Vec<yozma_text::Snippet> {
        self.store.snippets()
    }

    fn transforms(&self) -> Vec<yozma_core::transforms::Transform> {
        self.store.transforms()
    }
}

// UniFFI hands the account to Kotlin by value, so boxing it would gain nothing.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum LoginState {
    SignedIn {
        account: AccountInfo,
    },
    SignedOut,
    /// No answer from the backend: the login stays, but is not proven.
    Unknown,
}

struct Speech {
    primary: Arc<dyn SttProvider>,
    russian: Arc<dyn SttProvider>,
    fallback: Arc<dyn SttProvider>,
}

struct Running {
    sender: Sender<EngineEvent>,
    thread: JoinHandle<()>,
}

#[derive(uniffi::Object)]
pub struct Yozma {
    runtime: tokio::runtime::Runtime,
    cloud: Arc<Cloud>,
    store: Store,
    limits: Arc<PlanLimits>,
    speech: Speech,
    rewriter: Arc<dyn Rewriter>,
    audio: AudioSlot,
    engine: Arc<Mutex<Option<Running>>>,
    /// The words, snippets, notes and settings that follow the account.
    library: LibrarySync,
    /// Sends finished dictations' audio, only after a yes, and only small ones on mobile data.
    donor: Donor,
    /// Wi-Fi or another network that costs nothing per byte, as Android last said.
    unmetered: Arc<AtomicBool>,
    /// The stop switch of the file being turned into text, while there is one.
    file_job: Mutex<Option<Arc<AtomicBool>>>,
    /// The dictation history on the account's other devices, sealed there. Plus and Pro.
    history: yozma_cloud::history::HistorySyncRunner,
}

#[uniffi::export]
impl Yozma {
    /// `base_url` is `https://api.yozma.app` in a release build; `data_dir` is the app's private
    /// files folder, where the local database lives.
    #[uniffi::constructor]
    pub fn new(base_url: String, app_version: String, data_dir: String, secrets: Box<dyn SecretStore>) -> Result<Arc<Self>, MobileError> {
        init_logging();
        let secrets: Arc<dyn SecretStore> = Arc::from(secrets);
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("yozma-core")
            .enable_all()
            .build()
            .map_err(|_| MobileError::Server)?;
        let config = CloudConfig { base_url, app_version };
        let cloud = Cloud::new(config, Arc::new(ForeignSecrets(secrets.clone())))?;

        let dir = PathBuf::from(data_dir);
        std::fs::create_dir_all(&dir).map_err(|_| MobileError::Invalid)?;
        let store = Store::open(&dir.join("yozma.db"), Some(history_key(secrets.as_ref()))).map_err(|error| {
            log::error!("cannot open the database: {error}");
            MobileError::Server
        })?;

        let limits = Arc::new(PlanLimits::default());
        let routes = yozma_cloud::backend_routes(&cloud, &limits, runtime.handle());
        let speech = Speech { primary: routes.primary, russian: routes.russian, fallback: routes.fallback };
        let rewriter: Arc<dyn Rewriter> = Arc::new(CloudRewriter { cloud: cloud.clone(), runtime: runtime.handle().clone() });

        runtime.spawn(report_usage_forever(cloud.clone(), Arc::new(StoreOutbox(store.clone()))));
        let engine: Arc<Mutex<Option<Running>>> = Arc::default();
        let running = engine.clone();
        // What came from the account reaches the next dictation without a restart.
        let library = LibrarySync::start(runtime.handle(), cloud.clone(), Arc::new(store.clone()), move || {
            if let Some(running) = running.lock().unwrap().as_ref() {
                let _ = running.sender.send(EngineEvent::SettingsChanged);
            }
        });
        store.on_library_change(library.nudger());
        // Dictations from another device show the next time the history screen reads.
        let history = yozma_cloud::history::HistorySyncRunner::start(runtime.handle(), cloud.clone(), Arc::new(store.clone()), || {});
        // The plan's limits have to be right from the first dictation, and they come with the profile.
        let early = cloud.clone();
        runtime.spawn(async move {
            if early.is_signed_in()
                && let Err(error) = early.account().await
            {
                log::warn!("could not read the profile: {error}");
            }
        });
        let unmetered = Arc::new(AtomicBool::new(false));
        let (wants, free) = (store.clone(), unmetered.clone());
        let donor = Donor::new(
            cloud.clone(),
            Arc::new(move || SessionStore::settings(&wants).donate_voice),
            Arc::new(move || if free.load(Ordering::Relaxed) { usize::MAX } else { METERED_VOICE_BYTES }),
            runtime.handle().clone(),
        );
        log::info!("core ready");
        Ok(Arc::new(Self {
            runtime,
            cloud,
            store,
            limits,
            speech,
            rewriter,
            audio: AudioSlot::default(),
            engine,
            library,
            donor,
            unmetered,
            file_job: Mutex::default(),
            history,
        }))
    }

    /// Starts dictation with the phone's screen and microphone. Starting again replaces the
    /// engine that was running, as when Android restarts the service.
    pub fn start_engine(&self, screen: Box<dyn Screen>, microphone: Box<dyn Microphone>) {
        self.stop_engine();
        let screen: Arc<dyn Screen> = Arc::from(screen);
        let (sender, events) = mpsc::channel();
        let locale: Arc<Mutex<Locale>> = Arc::new(Mutex::new(Locale::default()));
        let view: Arc<Mutex<yozma_core::ports::BarView>> = Arc::new(Mutex::new(yozma_core::ports::BarView::Idle));
        let learner = learn::Learner { store: self.store.clone(), engine: sender.clone(), screen: screen.clone(), latest: Arc::default() };
        let deps = Deps {
            limits: self.limits.clone(),
            audio: Box::new(PhoneMic { mic: Arc::from(microphone), slot: self.audio.clone() }),
            stt: self.speech.primary.clone(),
            russian: Some(self.speech.russian.clone()),
            fallback: Some(self.speech.fallback.clone()),
            rewriter: Some(self.rewriter.clone()),
            desktop: Box::new(PhoneDesktop { screen: screen.clone(), learner }),
            bar: Box::new(PhoneBubble { screen, locale, view }),
            store: Box::new(DonatingStore { store: self.store.clone(), donor: self.donor.clone(), report: self.usage_reporter() }),
        };
        let engine = Engine::new(deps, events, sender.clone());
        let thread =
            std::thread::Builder::new().name("yozma-engine".into()).spawn(move || engine.run()).expect("spawning the engine thread");
        *self.engine.lock().unwrap() = Some(Running { sender, thread });
        log::info!("engine started");
    }

    pub fn stop_engine(&self) {
        let running = self.engine.lock().unwrap().take();
        if let Some(running) = running {
            let _ = running.sender.send(EngineEvent::Shutdown);
            let _ = running.thread.join();
            log::info!("engine stopped");
        }
    }

    /// A tap on the floating button.
    pub fn bubble(&self, action: BubbleAction) {
        let event = match action {
            // Held down, like the desktop key: listening until it is let go.
            BubbleAction::HoldStart => EngineEvent::Hotkey(Hotkey::Start(yozma_core::Trigger::PushToTalk)),
            BubbleAction::HoldEnd => EngineEvent::Hotkey(Hotkey::Stop),
            other => EngineEvent::Bar(Self::bar_action(other)),
        };
        if let Some(running) = self.engine.lock().unwrap().as_ref() {
            let _ = running.sender.send(event);
        }
    }

    /// The microphone is capturing: whatever is said from now on is kept.
    pub fn audio_opened(&self) {
        deliver(&self.audio, AudioEvent::Opened);
    }

    /// 16 kHz mono PCM, about a tenth of a second at a time.
    pub fn push_audio(&self, samples: Vec<i16>) {
        deliver(&self.audio, AudioEvent::Chunk(samples.into_boxed_slice()));
    }

    pub fn audio_failed(&self, problem: MicProblem) {
        deliver(&self.audio, AudioEvent::Failed(mic_code(problem)));
    }

    pub fn settings(&self) -> PhoneSettings {
        let settings = SessionStore::settings(&self.store);
        PhoneSettings {
            languages: settings.language_hints,
            cyrillic: settings.script == Script::Cyrillic,
            apostrophe: match settings.apostrophe {
                ApostropheStyle::New => "new",
                ApostropheStyle::Official => "official",
                ApostropheStyle::Ascii => "ascii",
            }
            .to_string(),
            locale: settings.locale.as_str().to_string(),
            donate_voice: settings.donate_voice,
            style: chosen_style(settings.style_other),
            style_own: settings.style_own,
        }
    }

    /// One style for every app, as on the desktop: the engine keeps one key per kind of app.
    pub fn set_style(&self, style: String) -> Result<(), MobileError> {
        if !STYLES.contains(&style.as_str()) {
            return Err(MobileError::Invalid);
        }
        for key in STYLE_KEYS {
            self.set(key, &style)?;
        }
        Ok(())
    }

    /// The person's own style, in their words. It applies only while the style is `own`.
    pub fn set_own_style(&self, text: String) -> Result<(), MobileError> {
        let text = text.trim();
        if text.chars().count() > yozma_core::settings::MAX_OWN_STYLE_CHARS {
            return Err(MobileError::Invalid);
        }
        self.set("style_own", text)
    }

    /// Yes or no on the backend first: only then does the switch here change. A no deletes every
    /// voice this person gave, on the backend's side.
    pub fn set_voice_donation(&self, granted: bool, version: String) -> Result<(), MobileError> {
        self.runtime.block_on(self.cloud.voice_consent(granted, &version))?;
        if let Err(error) = self.store.set_setting("voice_donation", if granted { "on" } else { "off" }) {
            log::error!("could not keep the voice donation choice: {error}");
        }
        Ok(())
    }

    /// Android tells the core whenever the network changes: big voices wait for Wi-Fi, small ones
    /// go anyway, and none is kept for later.
    pub fn set_unmetered(&self, unmetered: bool) {
        self.unmetered.store(unmetered, Ordering::Relaxed);
    }

    pub fn set_languages(&self, languages: Vec<String>) -> Result<(), MobileError> {
        if languages.is_empty() || languages.iter().any(|hint| hint.contains(',') || hint.trim().is_empty()) {
            return Err(MobileError::Invalid);
        }
        self.set("language_hints", &languages.join(","))
    }

    pub fn set_script(&self, cyrillic: bool) -> Result<(), MobileError> {
        self.set("script", if cyrillic { "cyrillic" } else { "latin" })
    }

    pub fn set_apostrophe(&self, style: String) -> Result<(), MobileError> {
        if !matches!(style.as_str(), "new" | "official" | "ascii") {
            return Err(MobileError::Invalid);
        }
        self.set("apostrophe", &style)
    }

    pub fn set_locale(&self, locale: String) -> Result<(), MobileError> {
        let locale = Locale::parse(&locale).ok_or(MobileError::Invalid)?;
        self.set("locale", locale.as_str())
    }

    /// Records agreement to the terms and privacy policy of `version`. Called once setup is
    /// finished, as on the desktop, so nobody is asked twice. Blocks.
    pub fn record_consent(&self, version: String) -> Result<(), MobileError> {
        Ok(self.runtime.block_on(self.cloud.record_consent(&version))?)
    }

    pub fn is_signed_in(&self) -> bool {
        self.cloud.is_signed_in()
    }

    /// The address to open in a Custom Tab. `provider` is `google` or `telegram`.
    pub fn begin_login(&self, provider: String, locale: String) -> Result<String, MobileError> {
        let provider = Provider::parse(&provider).ok_or(MobileError::Invalid)?;
        let locale = Locale::parse(&locale).unwrap_or_default();
        Ok(self.cloud.begin_login(provider, locale))
    }

    /// The sign-in in progress, for Kotlin to keep while the browser is open. Holds a secret.
    pub fn pending_login(&self) -> Option<String> {
        self.cloud.pending_login_snapshot()
    }

    pub fn restore_login(&self, snapshot: String) -> bool {
        self.cloud.restore_pending_login(&snapshot)
    }

    /// Finishes sign-in with the `yozma://auth/callback?...` link. Blocks.
    pub fn complete_login(&self, link: String) -> Result<(), MobileError> {
        self.runtime.block_on(self.cloud.complete_login(&link))?;
        log::info!("signed in");
        // The lists of this account come here, and what is here goes to it.
        self.library.nudge();
        Ok(())
    }

    /// Brings the dictionary, snippets, notes and settings in step with the account, for when the
    /// app comes to the front. Returns how many changes came in, so the screens know to read again.
    /// Changes made here need no call: they go on their own a few seconds later. Blocks.
    pub fn sync_library(&self) -> Result<u32, MobileError> {
        let report = self.runtime.block_on(self.library.now())?;
        // Numbers from the account's other devices count too: the statistics should show them.
        Ok((report.pulled + report.stats_pulled) as u32)
    }

    /// Tells the account that the setup was finished on a phone, so that another phone skips all
    /// but the permissions. Saying it again changes nothing. False when it did not get through;
    /// the app says it again at the next login check. Blocks.
    pub fn mark_onboarded(&self, account_id: String) -> bool {
        if let Err(error) = self.store.set_setting(ONBOARDED_BY_KEY, &account_id) {
            log::error!("could not keep who finished the setup: {error}");
        }
        match self.runtime.block_on(self.cloud.mark_onboarded(Surface::Phone)) {
            Ok(()) => true,
            Err(error) => {
                log::warn!("the backend was not told the setup is done: {error}");
                false
            }
        }
    }

    /// Asks the backend whether the kept login still holds. Blocks.
    pub fn check_login(&self) -> LoginState {
        match self.runtime.block_on(self.cloud.check_login()) {
            LoginCheck::Verified(account) => LoginState::SignedIn { account: account.into() },
            LoginCheck::NoLogin => LoginState::SignedOut,
            LoginCheck::NoAnswer => LoginState::Unknown,
        }
    }

    /// Blocks. Words said on this phone go up first, so the count shown includes them.
    pub fn account(&self) -> Result<AccountInfo, MobileError> {
        let account = self.runtime.block_on(async {
            if let Err(error) = flush_usage(&self.cloud, &StoreOutbox(self.store.clone())).await {
                log::warn!("usage not reported before reading the account: {error}");
            }
            self.cloud.account().await
        })?;
        Ok(account.into())
    }

    /// After a login check, on a phone where the setup was finished: tells the account, when it was
    /// this account that went through it here and the account does not know yet. A copy from
    /// before this was kept knows only whose lists it holds, which is that person in all likelihood.
    /// Another account that signs in here later has not seen the setup, and is not told. Blocks.
    pub fn settle_onboarding(&self, account: AccountInfo, done_here: bool) -> bool {
        let setting = |key| self.store.hub_setting(key).ok().flatten();
        let done_by = setting(ONBOARDED_BY_KEY).or_else(|| setting(LIBRARY_ACCOUNT_KEY));
        if account.onboarded_phone || !done_here || done_by.as_deref() != Some(account.id.as_str()) {
            return false;
        }
        self.mark_onboarded(account.id)
    }

    /// Blocks. As on the desktop: what is unsent goes to this account, and whatever could not go is
    /// forgotten, so that it is never counted against the next one to sign in.
    pub fn sign_out(&self) {
        self.runtime.block_on(async {
            // What changed here goes to the account first. What is here stays, put aside under it,
            // and comes back when it signs in here again.
            if let Err(error) = self.library.now().await {
                log::warn!("library not in step before signing out: {error}");
            }
            if let Err(error) = flush_usage(&self.cloud, &StoreOutbox(self.store.clone())).await {
                log::warn!("usage not reported before signing out: {error}");
            }
            if let Err(error) = self.store.forget_unsent_usage() {
                log::error!("could not forget unsent usage: {error}");
            }
            self.cloud.sign_out().await;
        });
    }
}

impl Yozma {
    /// Starts sending the unsent usage in the background, when someone is signed in.
    fn usage_reporter(&self) -> Arc<dyn Fn() + Send + Sync> {
        let (cloud, store, handle) = (self.cloud.clone(), self.store.clone(), self.runtime.handle().clone());
        Arc::new(move || {
            let (cloud, store) = (cloud.clone(), store.clone());
            handle.spawn(async move {
                if cloud.is_signed_in()
                    && let Err(error) = flush_usage(&cloud, &StoreOutbox(store)).await
                {
                    log::warn!("usage report after a dictation failed: {error}");
                }
            });
        })
    }

    /// The bar button a tap on the floating button stands for.
    fn bar_action(action: BubbleAction) -> BarAction {
        match action {
            BubbleAction::Start => BarAction::StartHandsFree,
            BubbleAction::Finish => BarAction::FinishDictation,
            BubbleAction::Cancel => BarAction::CancelDictation,
            BubbleAction::Undo => BarAction::UndoInsert,
            BubbleAction::Restore => BarAction::UndoCancel,
            BubbleAction::Retry => BarAction::Retry,
            BubbleAction::Copy => BarAction::Copy,
            // Holding is a key, not a bar button; `bubble` sends it as one before reaching here.
            BubbleAction::Dismiss | BubbleAction::HoldStart | BubbleAction::HoldEnd => BarAction::Dismiss,
        }
    }

    fn set(&self, key: &str, value: &str) -> Result<(), MobileError> {
        self.store.set_setting(key, value).map_err(|error| {
            log::error!("could not keep the setting {key}: {error}");
            MobileError::Server
        })?;
        // The engine reads its settings once; this makes it read them again.
        if let Some(running) = self.engine.lock().unwrap().as_ref() {
            let _ = running.sender.send(EngineEvent::SettingsChanged);
        }
        Ok(())
    }
}

impl Drop for Yozma {
    fn drop(&mut self) {
        self.stop_engine();
    }
}

/// Uzbek Latin to Cyrillic, or back. The same rules as the desktop's Cyrillic-Latin transform.
#[uniffi::export]
pub fn convert_script(text: String, to_cyrillic: bool) -> String {
    if to_cyrillic { yozma_text::latin_to_cyrillic(&text) } else { yozma_text::cyrillic_to_latin(&text, ApostropheStyle::New) }
}

fn init_logging() {
    #[cfg(target_os = "android")]
    android_logger::init_once(android_logger::Config::default().with_tag("YozmaCore").with_max_level(log::LevelFilter::Info));
}

/// Which account went through the setup on this phone, so that only that one is told it is done.
const ONBOARDED_BY_KEY: &str = "onboarded_by";
/// Whose lists this phone holds now. Written by the library sync.
const LIBRARY_ACCOUNT_KEY: &str = "library_account";

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::sync::atomic::{AtomicU32, Ordering};

    #[derive(Default, Clone)]
    struct Kept(Arc<Mutex<HashMap<String, String>>>);

    impl SecretStore for Kept {
        fn load(&self, name: String) -> Option<String> {
            self.0.lock().unwrap().get(&name).cloned()
        }
        fn save(&self, name: String, secret: String) {
            self.0.lock().unwrap().insert(name, secret);
        }
        fn clear(&self, name: String) {
            self.0.lock().unwrap().remove(&name);
        }
    }

    fn scratch_dir() -> String {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let name = format!("yozma-mobile-test-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::SeqCst));
        std::env::temp_dir().join(name).to_string_lossy().into_owned()
    }

    fn core_with(secrets: Kept) -> Arc<Yozma> {
        Yozma::new("http://127.0.0.1:9".into(), "test".into(), scratch_dir(), Box::new(secrets)).unwrap()
    }

    fn core() -> Arc<Yozma> {
        core_with(Kept::default())
    }

    #[test]
    fn a_login_starts_on_the_backend_and_can_be_kept() {
        let yozma = core();
        let url = yozma.begin_login("telegram".into(), "uz-Cyrl".into()).unwrap();
        assert!(url.starts_with("http://127.0.0.1:9/v1/auth/telegram/start?"));
        assert!(url.contains("locale=uz-Cyrl"));
        let kept = yozma.pending_login().unwrap();
        assert!(core().restore_login(kept));
    }

    #[test]
    fn an_unknown_provider_is_refused() {
        assert_eq!(core().begin_login("facebook".into(), "uz-Latn".into()), Err(MobileError::Invalid));
    }

    #[test]
    fn a_foreign_link_does_not_end_the_login() {
        let yozma = core();
        yozma.begin_login("google".into(), "uz-Latn".into()).unwrap();
        let stray = yozma.complete_login("yozma://auth/callback?state=other&code=x".into());
        assert_eq!(stray, Err(MobileError::NotOurs));
        assert!(yozma.pending_login().is_some());
    }

    #[test]
    fn no_backend_means_no_verdict() {
        let kept = Kept::default();
        kept.save("refresh".into(), "token".into());
        assert_eq!(core_with(kept).check_login(), LoginState::Unknown);
    }

    #[test]
    fn the_history_key_is_made_once_and_kept() {
        let kept = Kept::default();
        drop(core_with(kept.clone()));
        let first = kept.load("history".into()).expect("a key was made");
        drop(core_with(kept.clone()));
        assert_eq!(kept.load("history".into()), Some(first));
    }

    /// What a phone would have done, written down instead.
    #[derive(Default)]
    struct Phone {
        states: Mutex<Vec<BubbleState>>,
        inserted: Mutex<Vec<(Option<FieldTarget>, String)>>,
        mic_open: std::sync::atomic::AtomicBool,
    }

    struct PhoneScreen(Arc<Phone>);

    impl Screen for PhoneScreen {
        fn capture_target(&self) -> Option<FieldTarget> {
            Some(FieldTarget { package_name: "org.telegram.messenger".into(), window_id: 7 })
        }
        fn insert(&self, target: Option<FieldTarget>, text: String) -> InsertResult {
            self.0.inserted.lock().unwrap().push((target, text));
            InsertResult::Inserted { pasted: false }
        }
        fn copy(&self, _text: String) -> bool {
            true
        }
        fn undo(&self, _target: FieldTarget) -> bool {
            true
        }
        fn show(&self, state: BubbleState) {
            self.0.states.lock().unwrap().push(state);
        }
        fn level(&self, _level: f32) {}
        fn cue(&self, _start: bool) {}
        fn open_app(&self, _reason: String) {}
        fn read_field(&self, _target: FieldTarget) -> Option<String> {
            None
        }
    }

    struct PhoneMicrophone(Arc<Phone>);

    impl Microphone for PhoneMicrophone {
        fn open(&self) {
            self.0.mic_open.store(true, Ordering::SeqCst);
        }
        fn close(&self) {
            self.0.mic_open.store(false, Ordering::SeqCst);
        }
    }

    fn wait_for(what: &str, done: impl Fn() -> bool) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while !done() {
            assert!(std::time::Instant::now() < deadline, "timed out waiting for {what}");
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }

    #[test]
    fn a_tap_a_voice_and_a_check_mark_put_text_in_the_field() {
        let mut yozma = Arc::try_unwrap(core()).ok().expect("nothing else holds the core yet");
        let heard: Arc<dyn SttProvider> = Arc::new(yozma_core::fake::FakeStt::text("salom dunyo"));
        yozma.speech = Speech { primary: heard.clone(), russian: heard.clone(), fallback: heard };
        let phone = Arc::new(Phone::default());
        yozma.start_engine(Box::new(PhoneScreen(phone.clone())), Box::new(PhoneMicrophone(phone.clone())));

        yozma.bubble(BubbleAction::Start);
        wait_for("the microphone", || phone.mic_open.load(Ordering::SeqCst));
        yozma.audio_opened();
        // A second of a tone: long enough to count, loud enough not to be silence.
        for chunk in 0..10 {
            let samples = (0..1_600).map(|i| (((chunk * 1_600 + i) as f32 * 0.07).sin() * 8_000.0) as i16).collect();
            yozma.push_audio(samples);
        }
        yozma.bubble(BubbleAction::Finish);

        wait_for("the text", || !phone.inserted.lock().unwrap().is_empty());
        let (target, text) = phone.inserted.lock().unwrap()[0].clone();
        assert_eq!(target.unwrap().package_name, "org.telegram.messenger");
        assert!(text.to_lowercase().contains("salom dunyo"), "inserted {text:?}");
        wait_for("the microphone to close", || !phone.mic_open.load(Ordering::SeqCst));
        let states = phone.states.lock().unwrap().clone();
        assert!(states.iter().any(|state| matches!(state, BubbleState::Listening { .. })));
        assert!(states.iter().any(|state| matches!(state, BubbleState::Inserted { .. })));
        yozma.stop_engine();
    }

    #[test]
    fn onboarding_choices_are_kept() {
        let yozma = core();
        let first = yozma.settings();
        assert!(!first.cyrillic);
        assert_eq!(first.apostrophe, "new", "the 2026 alphabet is the default");
        yozma.set_languages(vec!["uz-UZ".into(), "ru-RU".into()]).unwrap();
        yozma.set_script(true).unwrap();
        yozma.set_apostrophe("ascii".into()).unwrap();
        assert_eq!(yozma.set_apostrophe("other".into()), Err(MobileError::Invalid));
        yozma.set_locale("uz-Cyrl".into()).unwrap();
        // The store writes on its own thread; reading through it waits for that.
        let kept = yozma.settings();
        assert_eq!(kept.languages, ["uz-UZ", "ru-RU"]);
        assert!(kept.cyrillic && kept.apostrophe == "ascii");
        assert_eq!(kept.locale, "uz-Cyrl");
        assert_eq!(yozma.set_languages(vec![]), Err(MobileError::Invalid));
        assert_eq!(yozma.set_languages(vec!["uz-UZ,ru-RU".into()]), Err(MobileError::Invalid));
        assert_eq!(yozma.set_locale("de".into()), Err(MobileError::Invalid));
    }

    #[test]
    fn the_screens_read_and_edit_the_local_database() {
        let yozma = core();
        yozma.add_term("Payme".into(), vec!["peymi".into(), " ".into()]).unwrap();
        let own: Vec<_> = yozma.dictionary().into_iter().filter(|term| term.own).collect();
        assert_eq!(own.len(), 1);
        assert_eq!(own[0].term, "Payme");
        assert_eq!(own[0].sounds_like, ["peymi"]);
        assert_eq!(yozma.add_term("  ".into(), vec![]), Err(MobileError::Invalid));

        // A plan that holds one word of one's own: the next new word is refused by name, the word
        // already there can still be changed.
        yozma.store.set_dictionary_cap(Some(1));
        assert_eq!(yozma.add_term("Click".into(), vec![]), Err(MobileError::DictionaryFull));
        yozma.add_term("Payme".into(), vec!["peyme".into()]).unwrap();
        yozma.store.set_dictionary_cap(None);
        yozma.add_term("Click".into(), vec![]).unwrap();

        yozma.save_snippet(None, "manzil".into(), "Toshkent, Chilonzor 5".into()).unwrap();
        let snippets = yozma.snippets().unwrap();
        assert_eq!(snippets[0].body, "Toshkent, Chilonzor 5");
        yozma.delete_snippet(snippets[0].id).unwrap();
        assert!(yozma.snippets().unwrap().is_empty());

        let id = yozma.save_note(None, "ertaga bozorga".into()).unwrap();
        assert_eq!(yozma.save_note(Some(id), "ertaga bozorga, non".into()).unwrap(), id);
        assert_eq!(yozma.notes().unwrap()[0].body, "ertaga bozorga, non");

        assert!(yozma.history(50).unwrap().is_empty());
        assert_eq!(yozma.insights(300).unwrap().words, 0);
        yozma.set_retention("never".into()).unwrap();
        assert_eq!(yozma.retention(), "never");
        assert_eq!(yozma.set_retention("week".into()), Err(MobileError::Invalid));

        yozma.set_style("own".into()).unwrap();
        yozma.set_own_style("  qisqa va samimiy  ".into()).unwrap();
        let settings = yozma.settings();
        assert_eq!((settings.style.as_str(), settings.style_own.as_str()), ("own", "qisqa va samimiy"));
        assert_eq!(yozma.set_own_style("a".repeat(501)), Err(MobileError::Invalid));
    }

    #[test]
    fn holding_the_button_dictates_until_it_is_let_go() {
        let mut yozma = Arc::try_unwrap(core()).ok().expect("nothing else holds the core yet");
        let heard: Arc<dyn SttProvider> = Arc::new(yozma_core::fake::FakeStt::text("ushlab turib gapirdim"));
        yozma.speech = Speech { primary: heard.clone(), russian: heard.clone(), fallback: heard };
        let phone = Arc::new(Phone::default());
        yozma.start_engine(Box::new(PhoneScreen(phone.clone())), Box::new(PhoneMicrophone(phone.clone())));

        yozma.bubble(BubbleAction::HoldStart);
        wait_for("the microphone", || phone.mic_open.load(Ordering::SeqCst));
        yozma.audio_opened();
        for chunk in 0..8 {
            let samples = (0..1_600).map(|i| (((chunk * 1_600 + i) as f32 * 0.05).sin() * 9_000.0) as i16).collect();
            yozma.push_audio(samples);
        }
        yozma.bubble(BubbleAction::HoldEnd);

        wait_for("the text", || !phone.inserted.lock().unwrap().is_empty());
        assert!(phone.inserted.lock().unwrap()[0].1.to_lowercase().contains("uşlab turib gapirdim"));
        yozma.stop_engine();
    }

    #[test]
    fn the_selection_menu_switches_the_alphabet_without_the_network() {
        let yozma = core();
        let keys: Vec<String> = yozma.transforms().into_iter().map(|transform| transform.key).collect();
        assert!(keys.contains(&"script".to_string()) && keys.contains(&"polish".to_string()));
        assert_eq!(yozma.run_transform("script".into(), "salom dunyo".into()).unwrap(), "салом дунё");
        assert_eq!(yozma.run_transform("script".into(), "салом дунё".into()).unwrap(), "salom dunyo");
        assert_eq!(yozma.run_transform("script".into(), "  ".into()), Err(MobileError::Invalid));
        assert_eq!(yozma.run_transform("nonsense".into(), "salom".into()), Err(MobileError::Invalid));
        // No backend here: an edit by the model fails cleanly rather than hanging.
        assert_eq!(yozma.run_transform("polish".into(), "salom".into()), Err(MobileError::Server));
    }

    #[test]
    fn scripts_convert_both_ways() {
        assert_eq!(convert_script("salom".into(), true), "салом");
        assert_eq!(convert_script("салом".into(), false), "salom");
    }
}
