//! The running app's connection to the backend: sign-in, the refresh token in Credential Manager
//! and the usage reports.

use crate::deeplink::listen_for_links;
use std::sync::{Arc, Mutex};
use tokio::runtime::Handle;
use yozma_cloud::history::{HistorySync, HistorySyncError, HistorySyncRunner, TurnedOn};
use yozma_cloud::{
    Account, Cloud, CredentialStore, LibrarySync, LoginCheck, LoginProblem, MemoryCredentials, Provider, Surface, UnsentEvent, UsageOutbox,
    flush_usage, report_usage_forever,
};
use yozma_core::Locale;
use yozma_store::{Store, TextKey};
use yozma_stt::TokenPool;
use yozma_win::credentials::Credential;
use yozma_win::system::open_uri;

const CREDENTIAL_TARGET: &str = "Yozma/refresh-token";
/// The setting the Hub writes when the setup is finished on this computer.
pub const ONBOARDED_KEY: &str = "onboarded";
/// Which account went through the setup here, so that only that one is told it is done.
const ONBOARDED_BY_KEY: &str = "onboarded_by";
/// Whose lists this computer holds now. Written by the library sync.
const LIBRARY_ACCOUNT_KEY: &str = "library_account";

/// What to do about the setup once the backend has said who is signed in.
#[derive(Debug, PartialEq, Eq)]
pub enum OnboardingStep {
    /// The account already went through the setup on another computer: not again here.
    Skip,
    /// The setup was finished here by this account, and the backend does not know yet.
    Report,
    Nothing,
}

/// `done_by` is whoever finished the setup on this computer, when that is known. A copy from
/// before this was kept knows only whose lists it holds, which is that person in all likelihood.
pub fn onboarding_step(
    account_id: &str,
    account_done: bool,
    done_here: bool,
    done_by: Option<&str>,
    library_account: Option<&str>,
) -> OnboardingStep {
    match (account_done, done_here) {
        (true, false) => OnboardingStep::Skip,
        (false, true) if done_by.or(library_account) == Some(account_id) => OnboardingStep::Report,
        _ => OnboardingStep::Nothing,
    }
}

const HISTORY_KEY_TARGET: &str = "Yozma/history-key";
/// What a second start of the program says to the first: show yourself.
pub const OPEN_HUB_LINK: &str = "yozma://hub";

/// The key the history is sealed with. `None` only if Windows will not keep it, and then the app
/// writes no text down rather than leave it readable or lose it at the next start.
pub fn text_key(choice: CredentialChoice) -> Option<TextKey> {
    match choice {
        // A test run must not see someone's real history, and its own report has to read its text.
        CredentialChoice::Memory => Some(TextKey::from_bytes(*b"test-runs-only-not-a-secret-key!")),
        CredentialChoice::System => {
            let credential = Credential::new(HISTORY_KEY_TARGET);
            if let Some(key) = credential.read().as_deref().and_then(TextKey::from_encoded) {
                return Some(key);
            }
            let key = TextKey::generate();
            match credential.write(&key.encoded()) {
                Ok(()) => Some(key),
                Err(error) => {
                    log::error!("nowhere to keep the history's key, so no text will be kept: {error}");
                    None
                }
            }
        }
    }
}

struct WindowsCredentials(Credential);

impl CredentialStore for WindowsCredentials {
    fn load(&self) -> Option<String> {
        self.0.read()
    }

    fn save(&self, secret: &str) {
        if let Err(error) = self.0.write(secret) {
            // Signed in for this run; the next start will ask to sign in again.
            log::error!("could not keep the sign-in: {error}");
        }
    }

    fn clear(&self) {
        self.0.delete();
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CredentialChoice {
    /// Windows Credential Manager, for the real app.
    System,
    /// Gone when the process ends. Test runs must not touch the sign-in of whoever runs them.
    Memory,
}

pub(crate) fn credential_store(choice: CredentialChoice) -> Arc<dyn CredentialStore> {
    match choice {
        CredentialChoice::System => Arc::new(WindowsCredentials(Credential::new(CREDENTIAL_TARGET))),
        CredentialChoice::Memory => Arc::new(MemoryCredentials::default()),
    }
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

/// The plan's limits have to be right from the first dictation, and they come with the profile.
async fn learn_the_tier(cloud: Arc<Cloud>) {
    if !cloud.is_signed_in() {
        return;
    }
    if let Err(error) = cloud.account().await {
        log::warn!("could not read the profile: {error}");
    }
}

type Listener = Box<dyn Fn() + Send + Sync>;

/// Everything about being signed in. Only exists when dictation goes through the backend.
pub struct CloudLink {
    cloud: Arc<Cloud>,
    tokens: Arc<TokenPool>,
    store: Store,
    runtime: Handle,
    login_problem: Arc<Mutex<Option<&'static str>>>,
    on_login_finished: Arc<Mutex<Option<Listener>>>,
    /// The words, snippets, notes and settings that follow the account.
    library: LibrarySync,
    /// The dictation history on the account's other devices, sealed there. Plus and Pro.
    history: HistorySyncRunner,
}

impl CloudLink {
    /// `on_pulled` runs when the account brought words or settings, for the engine to read them again.
    pub(crate) fn start(
        cloud: Arc<Cloud>,
        tokens: Arc<TokenPool>,
        store: Store,
        runtime: Handle,
        on_pulled: impl Fn() + Send + Sync + 'static,
    ) -> Self {
        let on_pulled: Arc<dyn Fn() + Send + Sync> = Arc::new(on_pulled);
        let library_pulled = on_pulled.clone();
        let library = LibrarySync::start(&runtime, cloud.clone(), Arc::new(store.clone()), move || library_pulled());
        let history = HistorySyncRunner::start(&runtime, cloud.clone(), Arc::new(store.clone()), move || on_pulled());
        store.on_library_change(library.nudger());
        let link = Self {
            cloud,
            tokens,
            store: store.clone(),
            runtime: runtime.clone(),
            login_problem: Arc::new(Mutex::new(None)),
            on_login_finished: Arc::new(Mutex::new(None)),
            library,
            history,
        };
        runtime.spawn(report_usage_forever(link.cloud.clone(), Arc::new(StoreOutbox(store))));
        runtime.spawn(learn_the_tier(link.cloud.clone()));

        let (cloud, problem, listener, library) =
            (link.cloud.clone(), link.login_problem.clone(), link.on_login_finished.clone(), link.library.clone());
        listen_for_links(&runtime, move |deep_link| {
            let (cloud, problem, listener, library) = (cloud.clone(), problem.clone(), listener.clone(), library.clone());
            async move {
                if deep_link == OPEN_HUB_LINK {
                    if let Some(listener) = listener.lock().unwrap().as_ref() {
                        listener();
                    }
                    return;
                }
                match cloud.complete_login(&deep_link).await {
                    Ok(()) => {
                        log::info!("signed in");
                        *problem.lock().unwrap() = None;
                        // The lists of this account come here, and what is here goes to it.
                        library.nudge();
                        learn_the_tier(cloud).await;
                    }
                    // Someone else's link: the login in progress goes on, and nothing needs showing.
                    Err(LoginProblem::NotOurs) => {
                        log::warn!("{}", LoginProblem::NotOurs);
                        return;
                    }
                    Err(LoginProblem::Cancelled) => *problem.lock().unwrap() = Some("cancelled"),
                    Err(failure) => {
                        log::warn!("{failure}");
                        *problem.lock().unwrap() = Some("failed");
                    }
                }
                if let Some(listener) = listener.lock().unwrap().as_ref() {
                    listener();
                }
            }
        });
        link
    }

    pub fn is_signed_in(&self) -> bool {
        self.cloud.is_signed_in()
    }

    pub fn login_problem(&self) -> Option<&'static str> {
        *self.login_problem.lock().unwrap()
    }

    /// Called when the browser part of a login is over, however it went.
    pub fn on_login_finished(&self, listener: impl Fn() + Send + Sync + 'static) {
        *self.on_login_finished.lock().unwrap() = Some(Box::new(listener));
    }

    /// Opens the default browser on the provider's sign-in page.
    pub fn begin_login(&self, provider: Provider, locale: Locale) {
        open_uri(&self.login_address(provider, locale));
    }

    /// Starts a login without opening anything, for whoever will open the address itself.
    pub fn login_address(&self, provider: Provider, locale: Locale) -> String {
        *self.login_problem.lock().unwrap() = None;
        self.cloud.begin_login(provider, locale)
    }

    pub async fn account(&self) -> Result<Account, yozma_cloud::CloudError> {
        let cloud = self.cloud.clone();
        self.runtime.spawn(async move { cloud.account().await }).await.expect("the account request panicked")
    }

    pub async fn record_consent(&self, version: String) -> Result<(), yozma_cloud::CloudError> {
        let cloud = self.cloud.clone();
        self.runtime.spawn(async move { cloud.record_consent(&version).await }).await.expect("the consent request panicked")
    }

    pub async fn send_feedback(&self, transcript: String, expected: String) -> Result<(), yozma_cloud::CloudError> {
        let cloud = self.cloud.clone();
        self.runtime
            .spawn(async move { cloud.send_feedback(&transcript, &expected, crate::APP_VERSION).await })
            .await
            .expect("the feedback request panicked")
    }

    pub async fn pace_rank(&self) -> Result<Option<u8>, yozma_cloud::CloudError> {
        let cloud = self.cloud.clone();
        self.runtime.spawn(async move { cloud.pace_rank().await }).await.expect("the pace request panicked")
    }

    /// The part that donates voices, for the store and the learner to hand dictations to.
    pub(crate) fn donor(&self) -> yozma_cloud::Donor {
        use yozma_core::ports::SessionStore;
        let store = self.store.clone();
        // A computer is on a fixed line: any voice the backend takes is worth sending.
        yozma_cloud::Donor::new(
            self.cloud.clone(),
            std::sync::Arc::new(move || store.settings().donate_voice),
            std::sync::Arc::new(|| usize::MAX),
            self.runtime.clone(),
        )
    }

    /// Yes or no on the backend first: only then does the switch here change. A no deletes too.
    pub async fn set_voice_donation(&self, granted: bool, version: String) -> Result<(), yozma_cloud::CloudError> {
        let cloud = self.cloud.clone();
        self.runtime.spawn(async move { cloud.voice_consent(granted, &version).await }).await.expect("the consent request panicked")?;
        if let Err(error) = self.store.set_setting("voice_donation", if granted { "on" } else { "off" }) {
            log::error!("could not keep the voice donation choice: {error}");
        }
        Ok(())
    }

    pub async fn delete_voices(&self) -> Result<u64, yozma_cloud::CloudError> {
        let cloud = self.cloud.clone();
        self.runtime.spawn(async move { cloud.delete_voices().await }).await.expect("the delete request panicked")
    }

    /// A kept dictation, sent again through the file routes, a minute at a time. Russian takes the
    /// route that knows Russian, the rest the cheaper one for long audio. The words were counted
    /// the first time, and the history does not report them again.
    pub async fn transcribe_again(&self, samples: Vec<i16>, request: yozma_core::ports::SttRequest) -> Result<String, &'static str> {
        use yozma_stt::FileRoute;
        const PIECE: usize = 16_000 * 60;
        let cloud = self.cloud.clone();
        self.runtime
            .spawn(async move {
                let russian = request.language_hints.iter().any(|hint| hint.starts_with("ru"));
                let route: Box<dyn FileRoute> = if samples.len() <= PIECE || russian {
                    Box::new(yozma_cloud::CloudFile(cloud))
                } else {
                    Box::new(yozma_cloud::CloudChunk(cloud))
                };
                let mut texts = Vec::new();
                for piece in samples.chunks(PIECE) {
                    let text =
                        route.transcribe(yozma_stt::wav_bytes(piece), request.clone()).await.map_err(|failure| failure.code.as_str())?;
                    texts.push(text.trim().to_string());
                }
                Ok(texts.join(" ").trim().to_string())
            })
            .await
            .expect("the transcription panicked")
    }

    /// One audio file or voice message to text, a part at a time. Blocks while the parts go: call
    /// it from a thread of its own, never from the runtime.
    pub fn transcribe_file(
        &self,
        source: &mut dyn yozma_files::AudioSource,
        options: &yozma_files::FileOptions,
        progress: &dyn Fn(yozma_files::Progress),
        cancel: &std::sync::atomic::AtomicBool,
    ) -> Result<yozma_files::FileText, yozma_files::FileError> {
        yozma_files::transcribe(source, &self.cloud, &self.runtime, options, progress, cancel)
    }

    /// Where the history sync stands for this computer.
    pub async fn history_sync(&self) -> Result<HistorySync, HistorySyncError> {
        let history = self.history.clone();
        self.history.nudge();
        self.runtime.spawn(async move { history.status().await }).await.expect("the history sync panicked")
    }

    pub async fn turn_on_history_sync(&self) -> Result<TurnedOn, HistorySyncError> {
        let history = self.history.clone();
        self.runtime.spawn(async move { history.turn_on().await }).await.expect("the history sync panicked")
    }

    /// `code` is what the person read on the waiting device.
    pub async fn approve_history_device(&self, device_id: String, code: String) -> Result<(), HistorySyncError> {
        let history = self.history.clone();
        self.runtime
            .spawn(async move {
                let HistorySync::On(details) = history.status().await? else { return Err(HistorySyncError::NoKey) };
                let device = details.waiting.into_iter().find(|device| device.device_id == device_id).ok_or(HistorySyncError::WrongCode)?;
                history.approve(&device, &code).await
            })
            .await
            .expect("the history sync panicked")
    }

    pub async fn recover_history(&self, code: String) -> Result<(), HistorySyncError> {
        let history = self.history.clone();
        self.runtime.spawn(async move { history.recover(&code).await }).await.expect("the history sync panicked")
    }

    pub async fn new_history_recovery_code(&self) -> Result<String, HistorySyncError> {
        let history = self.history.clone();
        self.runtime.spawn(async move { history.new_recovery_code().await }).await.expect("the history sync panicked")
    }

    pub async fn turn_off_history_sync(&self) -> Result<(), HistorySyncError> {
        let history = self.history.clone();
        self.runtime.spawn(async move { history.turn_off().await }).await.expect("the history sync panicked")
    }

    pub async fn start_history_over(&self) -> Result<(), HistorySyncError> {
        let history = self.history.clone();
        self.runtime.spawn(async move { history.start_over().await }).await.expect("the history sync panicked")
    }

    pub async fn record_survey(
        &self,
        source: Option<String>,
        uses: Vec<String>,
        role: Option<String>,
    ) -> Result<(), yozma_cloud::CloudError> {
        let cloud = self.cloud.clone();
        self.runtime
            .spawn(async move { cloud.record_survey(source.as_deref(), &uses, role.as_deref()).await })
            .await
            .expect("the survey request panicked")
    }

    pub async fn payment_url(&self, plan: String, provider: String) -> Result<String, yozma_cloud::CloudError> {
        let cloud = self.cloud.clone();
        self.runtime.spawn(async move { cloud.payment_url(&plan, &provider).await }).await.expect("the payment request panicked")
    }

    pub async fn redeem_promo(&self, code: String) -> Result<Account, yozma_cloud::CloudError> {
        let cloud = self.cloud.clone();
        self.runtime.spawn(async move { cloud.redeem_promo(&code).await }).await.expect("the promo request panicked")
    }

    pub async fn referral(&self) -> Result<yozma_cloud::Referral, yozma_cloud::CloudError> {
        let cloud = self.cloud.clone();
        self.runtime.spawn(async move { cloud.referral().await }).await.expect("the invite request panicked")
    }

    pub async fn enter_referral(&self, code: String) -> Result<yozma_cloud::Referral, yozma_cloud::CloudError> {
        let cloud = self.cloud.clone();
        self.runtime.spawn(async move { cloud.enter_referral(&code).await }).await.expect("the invite request panicked")
    }

    /// The backend's word on the login kept in Windows, which on its own proves nothing.
    pub async fn check_login(&self) -> LoginCheck {
        let cloud = self.cloud.clone();
        let check = self.runtime.spawn(async move { cloud.check_login().await }).await.expect("the login check panicked");
        if check == LoginCheck::NoLogin {
            self.tokens.discard();
        }
        check
    }

    /// For test runs, on their own in-memory credentials: the same check of a chosen refresh token.
    pub async fn check_login_with(&self, refresh_token: &str) -> LoginCheck {
        self.cloud.replace_login_for_test(refresh_token).await;
        self.check_login().await
    }

    /// Brings this computer and the account into step about the setup, after the backend said who
    /// is signed in. True when the setup should not be shown here: it was finished on a computer
    /// before, under this account. Telling the backend happens on its own and may fail quietly.
    pub fn settle_onboarding(&self, account: &Account) -> bool {
        let setting = |key| self.store.hub_setting(key).ok().flatten();
        let step = onboarding_step(
            &account.id,
            account.onboarded.desktop,
            setting(ONBOARDED_KEY).is_some(),
            setting(ONBOARDED_BY_KEY).as_deref(),
            setting(LIBRARY_ACCOUNT_KEY).as_deref(),
        );
        match step {
            OnboardingStep::Skip => {
                if let Err(error) =
                    self.store.set_setting(ONBOARDED_KEY, "1").and_then(|()| self.store.set_setting(ONBOARDED_BY_KEY, &account.id))
                {
                    log::error!("could not keep that the setup is done: {error}");
                    return false;
                }
                log::info!("the setup was finished on another computer");
                true
            }
            OnboardingStep::Report => {
                let _ = self.store.set_setting(ONBOARDED_BY_KEY, &account.id);
                let cloud = self.cloud.clone();
                self.runtime.spawn(async move {
                    if let Err(error) = cloud.mark_onboarded(Surface::Desktop).await {
                        log::warn!("the backend was not told the setup is done: {error}");
                    }
                });
                false
            }
            OnboardingStep::Nothing => false,
        }
    }

    /// The setup was just finished on this computer: the account is told, so that another computer
    /// skips it. Without an answer now, the next login check tells it.
    pub fn setup_finished(&self) {
        let (cloud, store) = (self.cloud.clone(), self.store.clone());
        self.runtime.spawn(async move {
            let account = match cloud.account().await {
                Ok(account) => account,
                Err(error) => return log::warn!("the account could not be read after the setup: {error}"),
            };
            if let Err(error) = store.set_setting(ONBOARDED_BY_KEY, &account.id) {
                log::error!("could not keep who finished the setup: {error}");
            }
            if let Err(error) = cloud.mark_onboarded(Surface::Desktop).await {
                log::warn!("the backend was not told the setup is done: {error}");
            }
        });
    }

    pub async fn sign_out(&self) {
        let (cloud, store, library) = (self.cloud.clone(), self.store.clone(), self.library.clone());
        // What changed here goes to the account before the login is gone, so nothing waits for an
        // account that may never sign in here again. What is here stays, put aside under it.
        let synced = self.runtime.spawn(async move { library.now().await }).await;
        if let Ok(Err(error)) = synced {
            log::warn!("library not in step before signing out: {error}");
        }
        self.tokens.discard();
        let done = self.runtime.spawn(async move {
            if let Err(error) = flush_usage(&cloud, &StoreOutbox(store.clone())).await {
                log::warn!("usage not reported before signing out: {error}");
            }
            if let Err(error) = store.forget_unsent_usage() {
                log::error!("could not forget unsent usage: {error}");
            }
            cloud.sign_out().await;
        });
        let _ = done.await;
    }

    pub async fn delete_account(&self) -> Result<(), yozma_cloud::CloudError> {
        let (cloud, store) = (self.cloud.clone(), self.store.clone());
        self.tokens.discard();
        self.runtime
            .spawn(async move {
                cloud.delete_account().await?;
                if let Err(error) = store.forget_unsent_usage() {
                    log::error!("could not forget unsent usage: {error}");
                }
                Ok(())
            })
            .await
            .expect("the delete request panicked")
    }

    /// For test runs against a backend in fake mode. Blocks, so never from the network runtime.
    pub fn sign_in_fake(&self, provider: Provider, person: &str) -> Result<(), LoginProblem> {
        let result = self.runtime.block_on(self.cloud.sign_in_fake(provider, person));
        self.tokens.refill();
        self.library.nudge();
        result
    }
}

#[cfg(test)]
mod tests {
    use super::{OnboardingStep, onboarding_step};

    #[test]
    fn the_setup_is_gone_through_once_per_account_on_computers() {
        // Finished on another computer: not again here.
        assert_eq!(onboarding_step("a", true, false, None, None), OnboardingStep::Skip);
        // Finished here, and the backend already knows.
        assert_eq!(onboarding_step("a", true, true, Some("a"), Some("a")), OnboardingStep::Nothing);
        // Finished here by this account, before the backend could be told, or by an older copy.
        assert_eq!(onboarding_step("a", false, true, Some("a"), Some("b")), OnboardingStep::Report);
        assert_eq!(onboarding_step("a", false, true, None, Some("a")), OnboardingStep::Report);
        // Someone else went through it here: this account has not seen the setup.
        assert_eq!(onboarding_step("b", false, true, Some("a"), Some("b")), OnboardingStep::Nothing);
        assert_eq!(onboarding_step("b", false, true, None, Some("a")), OnboardingStep::Nothing);
        // A new person on a new computer goes through it.
        assert_eq!(onboarding_step("a", false, false, None, None), OnboardingStep::Nothing);
    }
}
