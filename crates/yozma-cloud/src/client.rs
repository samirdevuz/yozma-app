//! Requests to the backend, with the access token kept fresh behind the scenes.

use crate::credentials::CredentialStore;
use crate::login::PendingLogin;
use serde::Deserialize;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use yozma_core::ErrorCode;
use yozma_core::ports::SttFailure;
use yozma_stt::redact;

const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
/// A token this close to expiring might die on the way.
const SAFETY_MARGIN: Duration = Duration::from_secs(30);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorKind {
    /// The request never reached the backend.
    Offline,
    Timeout,
    /// There is no valid login. Only the backend's own verdict leads here, or having none.
    AuthExpired,
    AccessRestricted,
    QuotaExceeded,
    RateLimited,
    /// The backend could not get an answer from the model.
    SpeechFailed,
    SpeechTimeout,
    /// The promo code does not exist, has ended or is used up. The backend does not say which.
    PromoInvalid,
    /// The invite code cannot be used: unknown, this account's own, too late or already given.
    ReferralInvalid,
    /// Donating voices is switched off, or this person has not agreed to it.
    VoiceRefused,
    /// The plan does not include this, such as files on Free.
    PlanRequired,
    /// Nothing there yet, such as a device's envelope before another device approved it.
    NotFound,
    /// Someone else was first, such as another device making the history's sync key.
    Conflict,
    /// Anything else the backend or an odd response came up with.
    Server,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CloudError {
    pub kind: ErrorKind,
    /// For the log. Never contains a token.
    pub detail: String,
}

impl CloudError {
    pub(crate) fn new(kind: ErrorKind, detail: impl Into<String>) -> Self {
        Self { kind, detail: detail.into() }
    }

    pub(crate) fn signed_out() -> Self {
        Self::new(ErrorKind::AuthExpired, "not signed in")
    }

    fn from_request(error: reqwest::Error) -> Self {
        let kind = if error.is_timeout() {
            ErrorKind::Timeout
        } else if error.is_connect() {
            ErrorKind::Offline
        } else {
            ErrorKind::Server
        };
        // Without the URL: it can carry dictation settings, and nothing here needs it.
        Self::new(kind, redact(&error.without_url().to_string()))
    }

    fn from_code(status: u16, code: &str) -> Self {
        let kind = match code {
            "AUTH_EXPIRED" => ErrorKind::AuthExpired,
            "ACCESS_RESTRICTED" => ErrorKind::AccessRestricted,
            "QUOTA_EXCEEDED" => ErrorKind::QuotaExceeded,
            "RATE_LIMITED" => ErrorKind::RateLimited,
            "STT_FAILED" => ErrorKind::SpeechFailed,
            "STT_TIMEOUT" => ErrorKind::SpeechTimeout,
            "PROMO_INVALID" => ErrorKind::PromoInvalid,
            "REFERRAL_INVALID" => ErrorKind::ReferralInvalid,
            "VOICE_DISABLED" | "CONSENT_REQUIRED" => ErrorKind::VoiceRefused,
            "PLAN_REQUIRED" => ErrorKind::PlanRequired,
            "NOT_FOUND" => ErrorKind::NotFound,
            "CONFLICT" => ErrorKind::Conflict,
            _ => ErrorKind::Server,
        };
        Self::new(kind, format!("backend answered {status} {code}"))
    }

    fn from_response(status: u16, body: &[u8]) -> Self {
        let value: serde_json::Value = serde_json::from_slice(body).unwrap_or_default();
        Self::from_code(status, value["error"]["code"].as_str().unwrap_or(""))
    }

    /// A socket refused without our header came from something in front of the backend, so it
    /// says nothing about the person and the other route is worth a try.
    pub(crate) fn from_socket_refusal(status: u16, code: Option<&str>) -> Self {
        let error = Self::from_code(status, code.unwrap_or(""));
        if error.kind == ErrorKind::Server { Self::new(ErrorKind::SpeechFailed, error.detail) } else { error }
    }

    /// In the words the dictation engine understands. No use trying the other route when the
    /// backend itself cannot be reached, because that route goes through it too.
    pub fn stt_failure(&self) -> SttFailure {
        let (code, try_fallback) = match self.kind {
            ErrorKind::Offline => (ErrorCode::NetOffline, false),
            ErrorKind::Timeout => (ErrorCode::SttTimeout, false),
            ErrorKind::AuthExpired => (ErrorCode::AuthExpired, false),
            ErrorKind::AccessRestricted => (ErrorCode::AccessRestricted, false),
            ErrorKind::QuotaExceeded => (ErrorCode::QuotaExceeded, false),
            ErrorKind::RateLimited => (ErrorCode::SttFailed, false),
            ErrorKind::SpeechTimeout => (ErrorCode::SttTimeout, true),
            ErrorKind::SpeechFailed
            | ErrorKind::Server
            | ErrorKind::PromoInvalid
            | ErrorKind::ReferralInvalid
            | ErrorKind::NotFound
            | ErrorKind::Conflict => (ErrorCode::SttFailed, true),
            ErrorKind::VoiceRefused | ErrorKind::PlanRequired => (ErrorCode::SttFailed, false),
        };
        SttFailure { code, try_fallback, detail: self.detail.clone() }
    }
}

impl std::fmt::Display for CloudError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:?}: {}", self.kind, self.detail)
    }
}

impl std::error::Error for CloudError {}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Quota {
    pub limit_words: Option<u64>,
    pub used_words: u64,
    pub remaining_words: Option<u64>,
    pub resets_at: u64,
    /// `week` or `plan`. Missing from a backend older than the plans.
    #[serde(default = "a_week")]
    pub period: String,
}

fn a_week() -> String {
    "week".into()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
pub struct Access {
    /// `free` means Google may read what is sent, and the app must say so.
    #[serde(deserialize_with = "is_free_tier", rename = "tier")]
    pub free_tier: bool,
    pub allowed: bool,
    /// Missing from a backend older than the plans.
    #[serde(default, rename = "maxDictationSeconds")]
    pub max_dictation_seconds: Option<u64>,
    #[serde(default, rename = "clarionFirst")]
    pub clarion_first: bool,
    /// Missing from a backend older than its own model, which means no.
    #[serde(default, rename = "fileFirst")]
    pub file_first: bool,
}

fn is_free_tier<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<bool, D::Error> {
    // Anything but an explicit "paid" shows the warning.
    Ok(String::deserialize(deserializer)? != "paid")
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Account {
    pub id: String,
    pub display_name: Option<String>,
    pub email: Option<String>,
    pub plan: String,
    /// When a plan given by a promo code ends. Missing from a backend older than promo codes.
    #[serde(default)]
    pub plan_until: Option<u64>,
    pub quota: Quota,
    pub access: Access,
    #[serde(default)]
    pub payments_enabled: bool,
    /// Independent of the older Payme/Click switch. Older servers omit it.
    #[serde(default)]
    pub runpay_enabled: bool,
    /// Whether the backend takes donated voices at all right now.
    #[serde(default)]
    pub voice_donation_enabled: bool,
    /// A short note from the owner, already in the person's language.
    #[serde(default)]
    pub announcement: Option<Announcement>,
    /// This copy is older than the owner allows and should be updated.
    #[serde(default)]
    pub update_required: bool,
    /// Set while the person waits to be let in.
    #[serde(default)]
    pub waitlist: Option<WaitlistPlace>,
    /// Where this account has been through the setup already. Missing from an older backend,
    /// which means nowhere as far as anyone can tell.
    #[serde(default)]
    pub onboarded: Onboarded,
    /// What the plan opens beyond words, and its limits. Missing from a backend older than Plus,
    /// or one that could not read them just then.
    #[serde(default)]
    pub entitlements: Option<Entitlements>,
}

/// What the plan opens beyond words (docs/api/plus-contract.md in the server's repository). Only
/// the parts the app reads; the rest of the answer is ignored.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
pub struct Entitlements {
    #[serde(default)]
    pub features: Features,
    #[serde(default)]
    pub limits: PlanLimits,
    #[serde(default)]
    pub usage: PlanUsage,
}

/// Each is false when the backend does not say.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Features {
    #[serde(default)]
    pub custom_styles: bool,
    #[serde(default)]
    pub files: bool,
    #[serde(default)]
    pub history_sync: bool,
    #[serde(default)]
    pub library_sync: bool,
    #[serde(default)]
    pub early_access: bool,
}

/// `None` is no limit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanLimits {
    #[serde(default)]
    pub dictionary_terms: Option<u32>,
    #[serde(default)]
    pub file_seconds: Option<u64>,
}

/// What has been used of the limits this period. Zero when the backend does not say.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanUsage {
    #[serde(default)]
    pub file_seconds: u64,
}

impl Entitlements {
    /// Seconds of files left this period. `None` is no limit; a plan without files has none left.
    pub fn file_seconds_left(&self) -> Option<u64> {
        if !self.features.files {
            return Some(0);
        }
        self.limits.file_seconds.map(|limit| limit.saturating_sub(self.usage.file_seconds))
    }
}

impl Account {
    /// How many words of one's own the plan lets the dictionary hold. `None` is no limit, which is
    /// also what a backend that does not say means.
    pub fn dictionary_limit(&self) -> Option<u32> {
        self.entitlements.and_then(|entitlements| entitlements.limits.dictionary_terms)
    }
}

/// Each kind of device goes through the setup once per account, not once per installation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
pub struct Onboarded {
    /// A computer: Windows or a Mac.
    #[serde(default)]
    pub desktop: bool,
    #[serde(default)]
    pub phone: bool,
}

/// The kind of device the setup was finished on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Surface {
    Desktop,
    Phone,
}

impl Surface {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Desktop => "desktop",
            Self::Phone => "phone",
        }
    }
}

/// This account's invite code and link, and what inviting has earned so far.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Referral {
    pub enabled: bool,
    /// `words` or `plus_trial`.
    pub mode: String,
    pub code: String,
    pub link: String,
    pub invited: u64,
    pub qualified: u64,
    pub reward_words: u64,
    pub bonus_words: u64,
    pub trial: ReferralTrial,
    pub can_enter_code: bool,
    pub invited_by: bool,
}

/// A week of Plus for inviting a few friends who really use Yozma.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, serde::Serialize)]
pub struct ReferralTrial {
    pub friends: u64,
    pub days: u64,
    pub words: u64,
    pub granted: bool,
}

/// A place in line while Yozma is not yet open to this account.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct WaitlistPlace {
    pub position: u64,
    pub waiting: u64,
}

/// What the owner's panel has to say to everyone, until it ends.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Announcement {
    /// `info` or `maintenance`.
    pub kind: String,
    pub text: String,
}

/// Where one donated voice goes.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VoiceUpload {
    pub id: String,
    pub upload_url: String,
}

/// What the backend says about the login kept on this machine. Having one proves nothing: a
/// refresh token stays in Windows long after it stops being good.
/// Made once at the start and once per sign-in, so its size does not matter.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LoginCheck {
    Verified(Account),
    /// The backend refused it, or there was none. Either way nothing is kept any more.
    NoLogin,
    /// No verdict, because of the network or the backend. The login stays, and proves nothing yet.
    NoAnswer,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct TokenPair {
    pub access_token: String,
    pub access_expires_in_seconds: u64,
    pub refresh_token: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SpeechSession {
    pub token: String,
    pub usable_for_seconds: u64,
    pub access: Access,
}

struct AccessToken {
    value: String,
    usable_until: Instant,
}

#[derive(Debug, Clone)]
pub struct CloudConfig {
    /// `https://host`, or plain http on this machine for development.
    pub base_url: String,
    pub app_version: String,
}

pub type AccessListener = Box<dyn Fn(Access) + Send + Sync>;
pub type AccountListener = Box<dyn Fn(&Account) + Send + Sync>;

pub struct Cloud {
    pub(crate) config: CloudConfig,
    pub(crate) http: reqwest::Client,
    pub(crate) credentials: Arc<dyn CredentialStore>,
    /// An async lock, held across a refresh so that many callers wait for one new token instead
    /// of each spending the refresh token, which only works once.
    access: tokio::sync::Mutex<Option<AccessToken>>,
    pub(crate) pending_login: Mutex<Option<PendingLogin>>,
    /// Set by signing out here: the next sign-in skips the browser's yozma.app session, because
    /// someone who just signed out may want another account.
    pub(crate) skip_site_session: std::sync::atomic::AtomicBool,
    access_listener: Mutex<Option<AccessListener>>,
    account_listeners: Mutex<Vec<AccountListener>>,
}

impl std::fmt::Debug for Cloud {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Cloud").field("base_url", &self.config.base_url).finish_non_exhaustive()
    }
}

/// Tokens must not cross the network in the clear, except to this very machine.
fn is_acceptable_url(base_url: &str) -> bool {
    let Ok(url) = url::Url::parse(base_url) else { return false };
    match url.scheme() {
        "https" => true,
        "http" => matches!(url.host_str(), Some("127.0.0.1" | "localhost" | "[::1]")),
        _ => false,
    }
}

impl Cloud {
    pub fn new(mut config: CloudConfig, credentials: Arc<dyn CredentialStore>) -> Result<Arc<Self>, CloudError> {
        if !is_acceptable_url(&config.base_url) {
            return Err(CloudError::new(ErrorKind::Server, "the backend address must be https"));
        }
        config.base_url = config.base_url.trim_end_matches('/').to_string();
        Ok(Arc::new(Self {
            config,
            http: yozma_stt::net::http_client(),
            credentials,
            access: tokio::sync::Mutex::new(None),
            pending_login: Mutex::new(None),
            skip_site_session: std::sync::atomic::AtomicBool::new(false),
            access_listener: Mutex::new(None),
            account_listeners: Mutex::new(Vec::new()),
        }))
    }

    pub fn is_signed_in(&self) -> bool {
        self.credentials.load().is_some()
    }

    /// Called whenever the backend says which tier this account is on.
    pub fn on_access(&self, listener: impl Fn(Access) + Send + Sync + 'static) {
        *self.access_listener.lock().unwrap() = Some(Box::new(listener));
    }

    /// Called whenever the whole profile is read again: `/v1/me` and a promo code. Each listener
    /// is kept.
    pub fn on_account(&self, listener: impl Fn(&Account) + Send + Sync + 'static) {
        self.account_listeners.lock().unwrap().push(Box::new(listener));
    }

    fn tell_account(&self, account: &Account) {
        for listener in self.account_listeners.lock().unwrap().iter() {
            listener(account);
        }
    }

    pub(crate) fn tell_access(&self, access: Access) {
        if let Some(listener) = self.access_listener.lock().unwrap().as_ref() {
            listener(access);
        }
    }

    pub(crate) fn url(&self, path: &str) -> String {
        format!("{}{path}", self.config.base_url)
    }

    pub(crate) async fn store_tokens(&self, pair: TokenPair) {
        // The old refresh token no longer works, so this has to land before anything else.
        self.credentials.save(&pair.refresh_token);
        *self.access.lock().await = Some(AccessToken {
            value: pair.access_token,
            usable_until: Instant::now() + Duration::from_secs(pair.access_expires_in_seconds),
        });
    }

    pub(crate) fn socket_url(&self, path: &str) -> String {
        // The address was checked when this was built: https, or plain http on this machine.
        let base = self
            .config
            .base_url
            .strip_prefix("https://")
            .map_or_else(|| format!("ws://{}", self.config.base_url.trim_start_matches("http://")), |host| format!("wss://{host}"));
        format!("{base}{path}")
    }

    pub(crate) async fn access_token(&self) -> Result<String, CloudError> {
        let mut slot = self.access.lock().await;
        if let Some(token) = slot.as_ref()
            && Instant::now() + SAFETY_MARGIN < token.usable_until
        {
            return Ok(token.value.clone());
        }
        *slot = None;
        let refresh_token = self.credentials.load().ok_or_else(CloudError::signed_out)?;
        let body = serde_json::json!({ "refreshToken": refresh_token, "appVersion": self.config.app_version }).to_string();
        let (status, bytes) = self.send(self.http.post(self.url("/v1/auth/refresh")), body).await?;
        if status != 200 {
            let error = CloudError::from_response(status, &bytes);
            // Only the backend's verdict ends a login. A bad network must never sign anyone out.
            if error.kind == ErrorKind::AuthExpired {
                self.credentials.clear();
            }
            return Err(error);
        }
        let pair: TokenPair = parse(&bytes)?;
        self.credentials.save(&pair.refresh_token);
        let value = pair.access_token.clone();
        *slot = Some(AccessToken {
            value: pair.access_token,
            usable_until: Instant::now() + Duration::from_secs(pair.access_expires_in_seconds),
        });
        Ok(value)
    }

    /// Opens the connection to the backend and renews the login if it is about to run out, so a
    /// dictation's first request does neither. Nothing is sent but the status check.
    pub(crate) async fn warm(&self) {
        let started = Instant::now();
        if let Err(error) = self.access_token().await {
            log::info!("warming up: no login ready ({:?})", error.kind);
            return;
        }
        let ready = self.http.get(self.url("/v1/status")).timeout(REQUEST_TIMEOUT).send().await.is_ok();
        log::info!("warming up took {}ms connected={ready}", started.elapsed().as_millis());
    }

    pub(crate) async fn forget_access(&self, rejected: &str) {
        let mut slot = self.access.lock().await;
        if slot.as_ref().is_some_and(|token| token.value == rejected) {
            *slot = None;
        }
    }

    pub(crate) async fn clear_access(&self) {
        *self.access.lock().await = None;
    }

    async fn send(&self, request: reqwest::RequestBuilder, body: String) -> Result<(u16, Vec<u8>), CloudError> {
        let response = request
            .header("content-type", "application/json")
            .body(body)
            .timeout(REQUEST_TIMEOUT)
            .send()
            .await
            .map_err(CloudError::from_request)?;
        read(response).await
    }

    /// Who the access token says is signed in, and on which of the account's devices. Read from
    /// the token itself, which only the backend checks: good for naming, never for trust.
    pub async fn identity(&self) -> Result<Identity, CloudError> {
        let token = self.access_token().await?;
        identity_of(&token).ok_or_else(|| CloudError::new(ErrorKind::Server, "the access token does not say who it is for"))
    }

    /// Sends with the current access token. If the backend rejects it, gets a new one and tries
    /// once more. `build` runs for each try, because a request cannot be sent twice.
    pub(crate) async fn authorized(&self, build: impl Fn(&reqwest::Client) -> reqwest::RequestBuilder) -> Result<Vec<u8>, CloudError> {
        for last_try in [false, true] {
            let token = self.access_token().await?;
            let response = build(&self.http).bearer_auth(&token).send().await.map_err(CloudError::from_request)?;
            let (status, bytes) = read(response).await?;
            if (200..300).contains(&status) {
                return Ok(bytes);
            }
            let error = CloudError::from_response(status, &bytes);
            if error.kind != ErrorKind::AuthExpired || last_try {
                return Err(error);
            }
            self.forget_access(&token).await;
        }
        unreachable!("the last try always returns")
    }

    pub(crate) async fn post_json<T: for<'de> Deserialize<'de>>(&self, path: &str, body: String) -> Result<T, CloudError> {
        let url = self.url(path);
        let bytes = self
            .authorized(|http| http.post(&url).header("content-type", "application/json").body(body.clone()).timeout(REQUEST_TIMEOUT))
            .await?;
        parse(&bytes)
    }

    /// The profile, the week's words and the tier. Also keeps the trial sign up to date.
    pub async fn account(&self) -> Result<Account, CloudError> {
        let url = self.url("/v1/me");
        let bytes = self.authorized(|http| http.get(&url).timeout(REQUEST_TIMEOUT)).await?;
        let account: Account = parse(&bytes)?;
        self.tell_access(account.access);
        self.tell_account(&account);
        Ok(account)
    }

    /// That this person accepted these versions of the Terms and the Privacy pages.
    pub async fn record_consent(&self, version: &str) -> Result<(), CloudError> {
        for kind in ["terms", "privacy"] {
            let body = serde_json::json!({ "kind": kind, "version": version, "granted": true }).to_string();
            let _: serde_json::Value = self.post_json("/v1/consent", body).await?;
        }
        Ok(())
    }

    /// That this account finished the setup on this kind of device, so a new installation of the
    /// same kind skips it. Saying it again changes nothing.
    pub async fn mark_onboarded(&self, surface: Surface) -> Result<(), CloudError> {
        let body = serde_json::json!({ "surface": surface.as_str() }).to_string();
        let url = self.url("/v1/me/onboarded");
        self.authorized(|http| http.post(&url).header("content-type", "application/json").body(body.clone()).timeout(REQUEST_TIMEOUT))
            .await?;
        Ok(())
    }

    /// Answers to the setup questions. Nothing depends on them.
    pub async fn record_survey(&self, source: Option<&str>, uses: &[String], role: Option<&str>) -> Result<(), CloudError> {
        let body = serde_json::json!({ "source": source, "uses": uses, "role": role }).to_string();
        let url = self.url("/v1/me/survey");
        self.authorized(|http| http.post(&url).header("content-type", "application/json").body(body.clone()).timeout(REQUEST_TIMEOUT))
            .await?;
        Ok(())
    }

    /// What someone said a dictation should have been. Only what they chose to send, with its text.
    pub async fn send_feedback(&self, transcript: &str, expected: &str, app_version: &str) -> Result<(), CloudError> {
        let body = serde_json::json!({ "transcript": transcript, "expected": expected, "appVersion": app_version }).to_string();
        let url = self.url("/v1/me/feedback");
        self.authorized(|http| http.post(&url).header("content-type", "application/json").body(body.clone()).timeout(REQUEST_TIMEOUT))
            .await?;
        Ok(())
    }

    /// The share of people at least as fast, in percent, or `None` while too few can be compared.
    pub async fn pace_rank(&self) -> Result<Option<u8>, CloudError> {
        #[derive(Deserialize)]
        struct Pace {
            top: Option<u8>,
        }
        let url = self.url("/v1/me/pace");
        let bytes = self.authorized(|http| http.get(&url).timeout(REQUEST_TIMEOUT)).await?;
        Ok(parse::<Pace>(&bytes)?.top)
    }

    /// Yes or no to donating voices. A no also deletes every voice already given.
    pub async fn voice_consent(&self, granted: bool, version: &str) -> Result<(), CloudError> {
        let body = serde_json::json!({ "kind": "voice_donation", "version": version, "granted": granted }).to_string();
        let _: serde_json::Value = self.post_json("/v1/consent", body).await?;
        Ok(())
    }

    /// Starts a donated voice. `transcript` is what the model heard.
    pub async fn voice_upload(
        &self,
        locale: &str,
        duration_ms: u64,
        size: usize,
        transcript: Option<&str>,
    ) -> Result<VoiceUpload, CloudError> {
        let body =
            serde_json::json!({ "locale": locale, "durationMs": duration_ms, "sizeBytes": size, "transcript": transcript }).to_string();
        self.post_json("/v1/voice/uploads", body).await
    }

    /// Straight to storage with the signed address: no login goes with it.
    pub async fn put_voice(&self, upload_url: &str, wav: Vec<u8>) -> Result<(), CloudError> {
        let response = self
            .http
            .put(upload_url)
            .header("content-type", "audio/wav")
            .body(wav)
            .timeout(std::time::Duration::from_secs(60))
            .send()
            .await
            .map_err(CloudError::from_request)?;
        let (status, bytes) = read(response).await?;
        if (200..300).contains(&status) { Ok(()) } else { Err(CloudError::from_response(status, &bytes)) }
    }

    pub async fn voice_complete(&self, id: &str) -> Result<(), CloudError> {
        let url = self.url(&format!("/v1/voice/uploads/{id}/complete"));
        self.authorized(|http| http.post(&url).timeout(REQUEST_TIMEOUT)).await?;
        Ok(())
    }

    /// What the person fixed a donated dictation to, where it landed.
    pub async fn voice_correction(&self, id: &str, corrected: &str) -> Result<(), CloudError> {
        let body = serde_json::json!({ "corrected": corrected }).to_string();
        let url = self.url(&format!("/v1/voice/uploads/{id}/correction"));
        self.authorized(|http| http.post(&url).header("content-type", "application/json").body(body.clone()).timeout(REQUEST_TIMEOUT))
            .await?;
        Ok(())
    }

    /// Every voice this person gave, gone from storage. Returns how many.
    pub async fn delete_voices(&self) -> Result<u64, CloudError> {
        #[derive(Deserialize)]
        struct Deleted {
            deleted: u64,
        }
        let url = self.url("/v1/voice");
        let bytes = self.authorized(|http| http.delete(&url).timeout(REQUEST_TIMEOUT)).await?;
        Ok(parse::<Deleted>(&bytes)?.deleted)
    }

    /// The page where this month of this plan can be paid for.
    pub async fn payment_url(&self, plan: &str, provider: &str) -> Result<String, CloudError> {
        #[derive(Deserialize)]
        struct Order {
            url: String,
        }
        if !matches!(plan, "plus" | "pro") || !matches!(provider, "runpay" | "payme" | "click") {
            return Err(CloudError::new(ErrorKind::Server, "unsupported payment option"));
        }
        let order: Order = self.post_json("/v1/pay/orders", serde_json::json!({ "plan": plan, "provider": provider }).to_string()).await?;
        Ok(order.url)
    }

    /// Whatever the code gives is on the account the moment this returns.
    pub async fn redeem_promo(&self, code: &str) -> Result<Account, CloudError> {
        let account: Account = self.post_json("/v1/me/promo", serde_json::json!({ "code": code }).to_string()).await?;
        self.tell_access(account.access);
        self.tell_account(&account);
        Ok(account)
    }

    /// This account's invite code and link. The backend makes the code the first time.
    pub async fn referral(&self) -> Result<Referral, CloudError> {
        let url = self.url("/v1/me/referral");
        let bytes = self.authorized(|http| http.get(&url).timeout(REQUEST_TIMEOUT)).await?;
        parse(&bytes)
    }

    /// A friend's invite code typed in by hand. Every refusal is the same `ReferralInvalid`.
    pub async fn enter_referral(&self, code: &str) -> Result<Referral, CloudError> {
        self.post_json("/v1/me/referral", serde_json::json!({ "code": code }).to_string()).await
    }

    /// For test runs: from here on this is the kept login.
    pub async fn replace_login_for_test(&self, refresh_token: &str) {
        self.clear_access().await;
        self.credentials.save(refresh_token);
    }

    /// Asks the backend whether this login is still good. Only its own verdict ends the login.
    pub async fn check_login(&self) -> LoginCheck {
        match self.account().await {
            Ok(account) => LoginCheck::Verified(account),
            Err(error) if error.kind == ErrorKind::AuthExpired => {
                self.clear_access().await;
                self.credentials.clear();
                LoginCheck::NoLogin
            }
            Err(error) => {
                log::warn!("could not check the login: {error}");
                LoginCheck::NoAnswer
            }
        }
    }

    /// Signed out on this machine whatever happens. The backend is told if it can be reached.
    pub async fn sign_out(&self) {
        self.skip_site_session.store(true, std::sync::atomic::Ordering::Relaxed);
        self.clear_access().await;
        let Some(refresh_token) = self.credentials.load() else { return };
        self.credentials.clear();
        let body = serde_json::json!({ "refreshToken": refresh_token }).to_string();
        if let Err(error) = self.send(self.http.post(self.url("/v1/auth/logout")), body).await {
            log::warn!("could not tell the backend about signing out: {error}");
        }
    }

    /// Unlike signing out this has to reach the backend, or nothing was deleted.
    pub async fn delete_account(&self) -> Result<(), CloudError> {
        let url = self.url("/v1/me");
        self.authorized(|http| http.delete(&url).timeout(REQUEST_TIMEOUT)).await?;
        self.skip_site_session.store(true, std::sync::atomic::Ordering::Relaxed);
        self.clear_access().await;
        self.credentials.clear();
        Ok(())
    }

    pub(crate) async fn speech_session(&self) -> Result<SpeechSession, CloudError> {
        let session: SpeechSession = self.post_json("/v1/stt/session", String::new()).await?;
        self.tell_access(session.access);
        Ok(session)
    }

    pub(crate) async fn unauthenticated_post(&self, path: &str, body: String) -> Result<Vec<u8>, CloudError> {
        let (status, bytes) = self.send(self.http.post(self.url(path)), body).await?;
        if (200..300).contains(&status) { Ok(bytes) } else { Err(CloudError::from_response(status, &bytes)) }
    }
}

async fn read(response: reqwest::Response) -> Result<(u16, Vec<u8>), CloudError> {
    let status = response.status().as_u16();
    let bytes = response.bytes().await.map_err(CloudError::from_request)?;
    Ok((status, bytes.to_vec()))
}

/// The account and the device an access token was made for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Identity {
    pub account: String,
    pub device: String,
}

/// The middle of a JWT, as the backend makes it: `sub` the account, `did` the device.
fn identity_of(token: &str) -> Option<Identity> {
    use base64::Engine as _;
    let payload = token.split('.').nth(1)?;
    let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(payload.trim_end_matches('=')).ok()?;
    let claims: serde_json::Value = serde_json::from_slice(&bytes).ok()?;
    Some(Identity { account: claims["sub"].as_str()?.to_string(), device: claims["did"].as_str()?.to_string() })
}

pub(crate) fn parse<T: for<'de> Deserialize<'de>>(bytes: &[u8]) -> Result<T, CloudError> {
    serde_json::from_slice(bytes).map_err(|_| CloudError::new(ErrorKind::Server, "unreadable answer from the backend"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_access_token_says_whose_it_is_and_for_which_device() {
        // {"sub":"u-1","did":"d-9","exp":1}
        let token = "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiJ1LTEiLCJkaWQiOiJkLTkiLCJleHAiOjF9.c2ln";
        assert_eq!(identity_of(token), Some(Identity { account: "u-1".into(), device: "d-9".into() }));
        assert_eq!(identity_of("not-a-token"), None);
    }

    #[test]
    fn tokens_only_travel_encrypted_except_on_this_machine() {
        assert!(is_acceptable_url("https://yozma-api.example.workers.dev"));
        assert!(is_acceptable_url("http://127.0.0.1:8787"));
        assert!(is_acceptable_url("http://localhost:8787"));
        assert!(!is_acceptable_url("http://yozma-api.example.workers.dev"));
        assert!(!is_acceptable_url("http://127.0.0.1.evil.example"));
        assert!(!is_acceptable_url("ftp://127.0.0.1"));
        assert!(!is_acceptable_url("nonsense"));
    }

    #[test]
    fn a_refused_socket_says_why_through_the_header_alone() {
        // Two of these share a status, which is why the status alone would not do.
        assert_eq!(CloudError::from_socket_refusal(429, Some("QUOTA_EXCEEDED")).kind, ErrorKind::QuotaExceeded);
        assert_eq!(CloudError::from_socket_refusal(429, Some("RATE_LIMITED")).kind, ErrorKind::RateLimited);
        assert_eq!(CloudError::from_socket_refusal(403, Some("ACCESS_RESTRICTED")).kind, ErrorKind::AccessRestricted);
        assert_eq!(CloudError::from_socket_refusal(401, Some("AUTH_EXPIRED")).kind, ErrorKind::AuthExpired);
        let from_something_else = CloudError::from_socket_refusal(403, None);
        assert_eq!(from_something_else.kind, ErrorKind::SpeechFailed);
        assert!(from_something_else.stt_failure().try_fallback);
    }

    #[test]
    fn the_socket_address_keeps_the_encryption_of_the_backend_address() {
        let client = |base_url: &str| {
            Cloud::new(CloudConfig { base_url: base_url.into(), app_version: "0".into() }, Arc::new(crate::MemoryCredentials::default()))
                .unwrap()
        };
        assert_eq!(client("https://yozma.example.dev/").socket_url("/v1/stt/realtime"), "wss://yozma.example.dev/v1/stt/realtime");
        assert_eq!(client("http://127.0.0.1:8787").socket_url("/v1/stt/realtime"), "ws://127.0.0.1:8787/v1/stt/realtime");
    }

    #[test]
    fn the_backends_answers_become_what_the_bar_can_say() {
        let cases = [
            ("AUTH_EXPIRED", ErrorCode::AuthExpired, false),
            ("ACCESS_RESTRICTED", ErrorCode::AccessRestricted, false),
            ("QUOTA_EXCEEDED", ErrorCode::QuotaExceeded, false),
            ("RATE_LIMITED", ErrorCode::SttFailed, false),
            ("STT_FAILED", ErrorCode::SttFailed, true),
            ("STT_TIMEOUT", ErrorCode::SttTimeout, true),
            ("INTERNAL", ErrorCode::SttFailed, true),
        ];
        for (code, expected, fallback) in cases {
            let body = format!(r#"{{"error":{{"code":"{code}"}}}}"#);
            let failure = CloudError::from_response(500, body.as_bytes()).stt_failure();
            assert_eq!(failure.code, expected, "{code}");
            assert_eq!(failure.try_fallback, fallback, "{code}");
        }
        assert_eq!(CloudError::from_response(502, b"<html>bad gateway</html>").stt_failure().code, ErrorCode::SttFailed);
    }

    #[test]
    fn an_unknown_tier_counts_as_free() {
        let access: Access = serde_json::from_str(r#"{"tier":"paid","allowed":true}"#).unwrap();
        assert!(!access.free_tier);
        let access: Access = serde_json::from_str(r#"{"tier":"free","allowed":true}"#).unwrap();
        assert!(access.free_tier);
        let access: Access = serde_json::from_str(r#"{"tier":"something new","allowed":true}"#).unwrap();
        assert!(access.free_tier);
    }
}
