#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

//! The Windows app: a tray icon around the dictation core, plus the Hub window.
//!
//! The core does not depend on anything here. The WebView2 behind the Hub costs hundreds of
//! megabytes, so it exists only while the Hub is open and is destroyed when it closes.

mod updates;

use serde::{Deserialize, Serialize};
#[cfg_attr(target_os = "macos", allow(unused_imports))]
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use tauri::menu::{Menu, MenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Emitter, Manager, RunEvent, State, WebviewUrl, WebviewWindowBuilder, WindowEvent};
use updates::Updates;
use yozma_app::{
    Account, App, AppConfig, AudioChoice, CloudLink, DictationKey, ErrorKind, FileError, FileInput, FileProgress, FileReadError,
    HistorySync, HistorySyncError, LoginCheck, OPEN_HUB_LINK, Provider, Referral, StartError, SttChoice, TurnedOn, forward_deep_link,
};
use yozma_core::Locale;
use yozma_core::ports::{Notice, SessionStore};
use yozma_core::settings::{Cleanup, Retention};
use yozma_core::transforms::Transform;
use yozma_text::{ApostropheStyle, DictionaryEntry, Script, TermKind, TextStyle};
use yozma_win::system::{register_url_scheme, set_run_at_login, show_error};

pub(crate) const HUB_LABEL: &str = "hub";
const HISTORY_ROWS: u32 = 500;
const MAX_MIC_NAME: usize = 256;
const MAX_TRANSFORM_KEY: usize = 64;
const LATENCY_WINDOW: u32 = 100;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SessionDto {
    id: String,
    state: String,
    started_at_ms: u64,
    word_count: u32,
    app_category: String,
    error_code: Option<String>,
    release_to_text_ms: Option<u64>,
    duration_ms: u64,
    text: Option<String>,
    has_audio: bool,
    original: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct LatencyDto {
    count: u32,
    p50_ms: u64,
    p95_ms: u64,
}

#[derive(Serialize)]
struct SettingsDto {
    language_hints: String,
    script: &'static str,
    apostrophe: &'static str,
    locale: &'static str,
    retention: &'static str,
    bar_position: &'static str,
    sounds: &'static str,
    save_audio: &'static str,
    /// Changed only through `voice_donation_set`, after the backend has the answer.
    voice_donation: &'static str,
    learn_words: String,
    theme: String,
    mic_device: String,
    hotkey: String,
    launch_at_login: String,
    style_personal: &'static str,
    style_work: &'static str,
    style_email: &'static str,
    style_other: &'static str,
    style_own: String,
    cleanup: &'static str,
    transforms_enabled: &'static str,
    transform_auto: String,
    onboarded: bool,
}

#[derive(Serialize)]
struct MicDeviceDto {
    id: String,
    name: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct StatsDto {
    words: u64,
    speaking_ms: u64,
    days: Vec<i64>,
    voice_profile_words: u64,
}

#[derive(Serialize)]
struct DayDto {
    day: i64,
    words: u64,
}

#[derive(Serialize)]
struct AppUseDto {
    category: String,
    words: u64,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct InsightsDto {
    words: u64,
    speaking_ms: u64,
    fixes: u64,
    dictionary_fixes: u64,
    /// Words said in each local hour of the day, midnight first.
    hours: Vec<u64>,
    /// How many words open the voice profile.
    voice_profile_words: u64,
    saved_hours: f64,
    days: Vec<DayDto>,
    apps: Vec<AppUseDto>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct DictionaryWordDto {
    term: String,
    sounds_like: Vec<String>,
    /// The Hub only tells apart what someone wrote from what came with the app.
    source: &'static str,
}

impl From<DictionaryEntry> for DictionaryWordDto {
    fn from(entry: DictionaryEntry) -> Self {
        Self { source: if entry.kind == TermKind::User { "user" } else { "seed" }, term: entry.term, sounds_like: entry.sounds_like }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ImportedWordDto {
    term: String,
    sounds_like: Vec<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct NoteDto {
    id: i64,
    body: String,
    created_at: i64,
    updated_at: i64,
}

#[derive(Serialize)]
struct SnippetDto {
    id: i64,
    trigger: String,
    body: String,
}

#[derive(Serialize)]
struct TransformDto {
    key: String,
    name: String,
    custom: bool,
    digit: Option<u8>,
    prompt: String,
}

impl From<Transform> for TransformDto {
    fn from(transform: Transform) -> Self {
        Self { key: transform.key, name: transform.name, custom: transform.custom, digit: transform.digit, prompt: transform.prompt }
    }
}

#[derive(Serialize)]
struct MicLevelDto {
    level: f32,
    failure: Option<&'static str>,
}

#[derive(Serialize)]
struct KeyStateDto {
    held: bool,
    presses: u32,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct AuthStateDto {
    /// False when dictation does not go through the backend, as with a local key in development.
    available: bool,
    signed_in: bool,
    /// `cancelled` or `failed`, about the login that just ended.
    login_problem: Option<&'static str>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct AccountDto {
    display_name: Option<String>,
    email: Option<String>,
    plan: String,
    plan_until: Option<u64>,
    used_words: u64,
    limit_words: Option<u64>,
    period: String,
    /// When the words of this week or month start over, in milliseconds since the epoch.
    resets_at: u64,
    payments_enabled: bool,
    runpay_enabled: bool,
    free_tier: bool,
    allowed: bool,
    voice_donation_enabled: bool,
    /// `info` or `maintenance`, with the text, while the owner has one up.
    announcement: Option<AnnouncementDto>,
    update_required: bool,
    /// The place in line while the account waits to be let in.
    waitlist_position: Option<u64>,
    /// This account went through the setup on a computer before, here or elsewhere.
    onboarded_desktop: bool,
    /// How many words of their own the plan keeps in the dictionary. `None` is no limit.
    dictionary_words: Option<u32>,
    /// Files and voice messages to text. `None` when the backend did not say.
    files: Option<bool>,
    /// Seconds of files left this month. `None` is no limit, or not known.
    file_seconds_left: Option<u64>,
}

#[derive(Serialize)]
struct AnnouncementDto {
    kind: String,
    text: String,
}

impl From<Account> for AccountDto {
    fn from(account: Account) -> Self {
        Self {
            display_name: account.display_name,
            email: account.email,
            plan: account.plan,
            plan_until: account.plan_until,
            used_words: account.quota.used_words,
            limit_words: account.quota.limit_words,
            period: account.quota.period,
            resets_at: account.quota.resets_at,
            payments_enabled: account.payments_enabled,
            runpay_enabled: account.runpay_enabled,
            free_tier: account.access.free_tier,
            allowed: account.access.allowed,
            voice_donation_enabled: account.voice_donation_enabled,
            announcement: account.announcement.map(|note| AnnouncementDto { kind: note.kind, text: note.text }),
            update_required: account.update_required,
            waitlist_position: account.waitlist.map(|place| place.position),
            onboarded_desktop: account.onboarded.desktop,
            files: account.entitlements.as_ref().map(|entitlements| entitlements.features.files),
            file_seconds_left: account.entitlements.as_ref().and_then(|entitlements| entitlements.file_seconds_left()),
            dictionary_words: account.entitlements.and_then(|entitlements| entitlements.limits.dictionary_terms),
        }
    }
}

#[derive(Serialize)]
#[serde(tag = "status", rename_all = "camelCase")]
enum LoginCheckDto {
    Verified { account: Box<AccountDto> },
    NoLogin,
    NoAnswer,
}

/// Errors reach the Hub as a plain string, already free of any text the user dictated.
/// What the Hub reads when a new word does not fit the plan. The same text is in `words.ts`.
const DICTIONARY_FULL: &str = "DICTIONARY_FULL";

fn describe(error: impl std::fmt::Display) -> String {
    error.to_string()
}

fn cloud<'a>(app: &'a State<'_, App>) -> Result<&'a CloudLink, String> {
    app.cloud().ok_or_else(|| "this build does not use the backend".to_string())
}

/// One file at a time: the stop switch of the one being turned into text.
#[derive(Default)]
struct FileJob(std::sync::Mutex<Option<Arc<AtomicBool>>>);

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct FileDoneDto {
    text: String,
    seconds: u64,
    seconds_left: Option<u64>,
}

/// `code` is one of plan, quota, too_long, unsupported, broken, empty, cancelled, offline,
/// signed_out, busy and failed. `text` is what came back before a stop.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct FileFailDto {
    code: &'static str,
    text: String,
    seconds: u64,
    left: u64,
}

impl FileFailDto {
    fn code(code: &'static str) -> Self {
        Self { code, text: String::new(), seconds: 0, left: 0 }
    }
}

impl From<FileError> for FileFailDto {
    fn from(error: FileError) -> Self {
        match error {
            FileError::Unreadable(FileReadError::Unsupported) => Self::code("unsupported"),
            FileError::Unreadable(FileReadError::Broken(detail)) => {
                log::warn!("a file could not be read: {detail}");
                Self::code("broken")
            }
            FileError::Empty => Self::code("empty"),
            FileError::TooLong { seconds, left } => Self { code: "too_long", text: String::new(), seconds, left },
            FileError::Cancelled { text } => Self { text, ..Self::code("cancelled") },
            FileError::Cloud { kind, text } => Self { text, ..Self::code(cloud_code(kind)) },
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

#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
struct FileProgressDto {
    /// reading, then sending.
    stage: &'static str,
    part: u32,
    parts: u32,
    seconds: u64,
}

/// A file dropped on the Hub: Tauri hands over its path.
#[tauri::command]
async fn file_transcribe_path(handle: AppHandle, app: State<'_, App>, path: String) -> Result<FileDoneDto, FileFailDto> {
    run_file_job(handle, &app, FileInput::Path(PathBuf::from(path))).await
}

/// A file picked in the Hub, read there: the bytes come as the body, the extension in a header.
#[tauri::command]
async fn file_transcribe_bytes(
    handle: AppHandle,
    app: State<'_, App>,
    request: tauri::ipc::Request<'_>,
) -> Result<FileDoneDto, FileFailDto> {
    let tauri::ipc::InvokeBody::Raw(bytes) = request.body() else {
        return Err(FileFailDto::code("unsupported"));
    };
    let extension = request
        .headers()
        .get("x-file-extension")
        .and_then(|value| value.to_str().ok())
        .map(|value| value.trim_start_matches('.').to_ascii_lowercase())
        .unwrap_or_default();
    run_file_job(handle, &app, FileInput::Bytes { bytes: bytes.clone(), extension }).await
}

#[tauri::command]
fn file_cancel(job: State<'_, FileJob>) {
    if let Some(cancel) = job.0.lock().unwrap().as_ref() {
        cancel.store(true, Ordering::Relaxed);
    }
}

async fn run_file_job(handle: AppHandle, app: &App, file: FileInput) -> Result<FileDoneDto, FileFailDto> {
    let link = app.cloud().ok_or(FileFailDto::code("signed_out"))?;
    // The plan's word first, so a free account hears so before a long file is read. The backend
    // checks again on every part.
    let account = link.account().await.map_err(|error| FileFailDto::code(cloud_code(error.kind)))?;
    let entitlements = account.entitlements;
    if entitlements.as_ref().is_some_and(|entitlements| !entitlements.features.files) {
        return Err(FileFailDto::code("plan"));
    }
    let seconds_left = entitlements.and_then(|entitlements| entitlements.file_seconds_left());

    let cancel = Arc::new(AtomicBool::new(false));
    {
        let job = handle.state::<FileJob>();
        let mut running = job.0.lock().unwrap();
        if running.is_some() {
            return Err(FileFailDto::code("busy"));
        }
        *running = Some(cancel.clone());
    }
    let worker = handle.clone();
    let result = tauri::async_runtime::spawn_blocking(move || {
        let progress = |step: FileProgress| {
            let dto = match step {
                FileProgress::Reading { seconds } => FileProgressDto { stage: "reading", part: 0, parts: 0, seconds },
                FileProgress::Sending { part, parts, seconds } => FileProgressDto { stage: "sending", part, parts, seconds },
            };
            let _ = worker.emit("file-progress", dto);
        };
        worker.state::<App>().transcribe_file(file, seconds_left, &progress, &cancel)
    })
    .await;
    *handle.state::<FileJob>().0.lock().unwrap() = None;
    let done = result.map_err(|error| {
        log::error!("the file job stopped: {error}");
        FileFailDto::code("failed")
    })??;
    Ok(FileDoneDto { text: done.text, seconds: done.seconds, seconds_left: done.seconds_left })
}

/// The history sync, for the privacy settings.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct HistorySyncDto {
    /// not_on_plan, off, waiting or on.
    state: &'static str,
    /// While waiting: the six digits to match on a device that has the key.
    code: Option<String>,
    waiting: Vec<WaitingDeviceDto>,
    recovery: bool,
    items: u64,
    limit_items: Option<u64>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct WaitingDeviceDto {
    device_id: String,
    platform: String,
    registered_at: u64,
}

/// first (with the recovery code, shown once), joined, or waiting (with the digits).
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct TurnedOnDto {
    kind: &'static str,
    recovery_code: Option<String>,
    code: Option<String>,
}

/// plan, wrong_code, no_key, full, offline, signed_out or failed.
fn history_code(error: HistorySyncError) -> String {
    match error {
        HistorySyncError::NotOnPlan => "plan",
        HistorySyncError::WrongCode => "wrong_code",
        HistorySyncError::NoKey => "no_key",
        HistorySyncError::Full => "full",
        HistorySyncError::Cloud(error) if matches!(error.kind, ErrorKind::Offline | ErrorKind::Timeout) => "offline",
        HistorySyncError::Cloud(error) if error.kind == ErrorKind::AuthExpired => "signed_out",
        other => {
            log::warn!("history sync: {other}");
            "failed"
        }
    }
    .to_string()
}

#[tauri::command]
async fn history_sync(app: State<'_, App>) -> Result<HistorySyncDto, String> {
    let empty = |state| HistorySyncDto { state, code: None, waiting: Vec::new(), recovery: false, items: 0, limit_items: None };
    Ok(match cloud(&app)?.history_sync().await.map_err(history_code)? {
        HistorySync::NotOnPlan => empty("not_on_plan"),
        HistorySync::Off => empty("off"),
        HistorySync::WaitingForApproval { code } => HistorySyncDto { code: Some(code), ..empty("waiting") },
        HistorySync::On(details) => HistorySyncDto {
            waiting: details
                .waiting
                .into_iter()
                .map(|device| WaitingDeviceDto {
                    device_id: device.device_id,
                    platform: device.platform,
                    registered_at: device.registered_at,
                })
                .collect(),
            recovery: details.recovery,
            items: details.usage.items,
            limit_items: details.usage.limit_items,
            ..empty("on")
        },
    })
}

#[tauri::command]
async fn history_sync_on(app: State<'_, App>) -> Result<TurnedOnDto, String> {
    Ok(match cloud(&app)?.turn_on_history_sync().await.map_err(history_code)? {
        TurnedOn::First { recovery_code } => TurnedOnDto { kind: "first", recovery_code: Some(recovery_code), code: None },
        TurnedOn::Joined => TurnedOnDto { kind: "joined", recovery_code: None, code: None },
        TurnedOn::WaitingForApproval { code } => TurnedOnDto { kind: "waiting", recovery_code: None, code: Some(code) },
    })
}

#[tauri::command]
async fn history_sync_approve(app: State<'_, App>, device_id: String, code: String) -> Result<(), String> {
    cloud(&app)?.approve_history_device(device_id, code).await.map_err(history_code)
}

#[tauri::command]
async fn history_sync_recover(app: State<'_, App>, code: String) -> Result<(), String> {
    cloud(&app)?.recover_history(code).await.map_err(history_code)
}

#[tauri::command]
async fn history_sync_new_code(app: State<'_, App>) -> Result<String, String> {
    cloud(&app)?.new_history_recovery_code().await.map_err(history_code)
}

#[tauri::command]
async fn history_sync_off(app: State<'_, App>) -> Result<(), String> {
    cloud(&app)?.turn_off_history_sync().await.map_err(history_code)
}

#[tauri::command]
async fn history_sync_start_over(app: State<'_, App>) -> Result<(), String> {
    cloud(&app)?.start_history_over().await.map_err(history_code)
}

#[tauri::command]
fn auth_state(app: State<'_, App>) -> AuthStateDto {
    let link = app.cloud();
    AuthStateDto {
        available: link.is_some(),
        signed_in: link.is_some_and(CloudLink::is_signed_in),
        login_problem: link.and_then(CloudLink::login_problem),
    }
}

#[tauri::command]
fn sign_in(app: State<'_, App>, provider: String) -> Result<(), String> {
    let provider = Provider::parse(&provider).ok_or_else(|| format!("unknown provider {provider}"))?;
    cloud(&app)?.begin_login(provider, app.store().settings().locale);
    Ok(())
}

/// True once after the bar's "plans" button, so the Hub shows them when it comes to the front.
#[tauri::command]
fn take_plans_request(app: State<'_, App>) -> bool {
    app.take_plans_request()
}

#[tauri::command]
async fn account(app: State<'_, App>) -> Result<AccountDto, String> {
    Ok(cloud(&app)?.account().await.map_err(describe)?.into())
}

/// `invalid` when the code cannot be used, so the Hub can tell that apart from having no internet.
#[tauri::command]
async fn redeem_promo(app: State<'_, App>, code: String) -> Result<AccountDto, String> {
    match cloud(&app)?.redeem_promo(code).await {
        Ok(account) => Ok(account.into()),
        Err(error) if error.kind == ErrorKind::PromoInvalid => Err("invalid".to_string()),
        Err(error) => Err(describe(error)),
    }
}

/// This account's invite code and link, with what inviting friends has earned so far.
#[tauri::command]
async fn referral(app: State<'_, App>) -> Result<Referral, String> {
    cloud(&app)?.referral().await.map_err(describe)
}

/// `invalid` when the friend's code cannot be used, so the Hub can tell that apart from no internet.
#[tauri::command]
async fn enter_referral(app: State<'_, App>, code: String) -> Result<Referral, String> {
    match cloud(&app)?.enter_referral(code).await {
        Ok(referral) => Ok(referral),
        Err(error) if error.kind == ErrorKind::ReferralInvalid => Err("invalid".to_string()),
        Err(error) => Err(describe(error)),
    }
}

#[tauri::command]
async fn check_login(app: State<'_, App>) -> Result<LoginCheckDto, String> {
    let link = cloud(&app)?;
    Ok(match link.check_login().await {
        LoginCheck::Verified(account) => {
            // Someone who went through the setup on another computer does not go through it again.
            if link.settle_onboarding(&account) {
                app.settings_changed();
            }
            LoginCheckDto::Verified { account: Box::new(account.into()) }
        }
        LoginCheck::NoLogin => LoginCheckDto::NoLogin,
        LoginCheck::NoAnswer => LoginCheckDto::NoAnswer,
    })
}

#[tauri::command]
async fn sign_out(app: State<'_, App>) -> Result<(), String> {
    app.forget_last_text();
    cloud(&app)?.sign_out().await;
    Ok(())
}

#[tauri::command]
async fn delete_account(app: State<'_, App>) -> Result<(), String> {
    app.forget_last_text();
    cloud(&app)?.delete_account().await.map_err(describe)
}

#[tauri::command]
fn recent_sessions(app: State<'_, App>) -> Result<Vec<SessionDto>, String> {
    app.store().purge_expired().map_err(describe)?;
    let rows = app.store().history(HISTORY_ROWS).map_err(describe)?;
    Ok(rows
        .into_iter()
        .map(|row| SessionDto {
            id: row.id,
            state: row.state,
            started_at_ms: row.started_at_ms,
            word_count: row.word_count,
            app_category: row.app_category,
            error_code: row.error_code,
            release_to_text_ms: row.release_to_text_ms,
            duration_ms: row.duration_ms,
            text: row.text,
            has_audio: row.has_audio,
            original: row.original,
        })
        .collect())
}

/// The audio as WAV bytes, straight to the page without turning them into text on the way.
#[tauri::command]
fn session_audio(app: State<'_, App>, id: String) -> Result<tauri::ipc::Response, String> {
    app.session_wav(&id).map(tauri::ipc::Response::new).ok_or_else(|| "no audio".to_string())
}

/// Saves the audio into Downloads and returns where. The name comes from the Hub, made safe here.
#[tauri::command]
fn export_session_audio(app: State<'_, App>, id: String, name: String) -> Result<String, String> {
    let wav = app.session_wav(&id).ok_or("no audio")?;
    let home = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).ok_or("no home folder")?;
    let folder = std::path::PathBuf::from(home).join("Downloads");
    std::fs::create_dir_all(&folder).map_err(describe)?;
    let safe: String = name.chars().filter(|c| c.is_ascii_alphanumeric() || matches!(c, ' ' | '-' | '_' | '.')).take(60).collect();
    let stem = if safe.trim().is_empty() { "Yozma".to_string() } else { safe.trim().to_string() };
    let mut path = folder.join(format!("{stem}.wav"));
    for copy in 2..100 {
        if !path.exists() {
            break;
        }
        path = folder.join(format!("{stem} ({copy}).wav"));
    }
    std::fs::write(&path, wav).map_err(describe)?;
    Ok(path.display().to_string())
}

#[tauri::command]
fn delete_session(app: State<'_, App>, id: String) -> Result<(), String> {
    app.store().delete_session(&id).map_err(describe)
}

/// "Undo AI edit": the text from before cleanup or a style becomes the one kept.
#[tauri::command]
fn restore_original(app: State<'_, App>, id: String) -> Result<Option<String>, String> {
    app.store().restore_original(&id).map_err(describe)
}

#[tauri::command]
async fn retry_session(app: State<'_, App>, id: String) -> Result<String, String> {
    app.retry_session(&id).await
}

#[tauri::command]
async fn send_feedback(app: State<'_, App>, transcript: String, expected: String) -> Result<(), String> {
    cloud(&app)?.send_feedback(transcript, expected).await.map_err(describe)
}

#[tauri::command]
fn latency(app: State<'_, App>) -> Result<LatencyDto, String> {
    let summary = app.store().latency_summary(LATENCY_WINDOW).map_err(describe)?;
    Ok(LatencyDto { count: summary.count, p50_ms: summary.p50_ms, p95_ms: summary.p95_ms })
}

#[tauri::command]
fn stats(app: State<'_, App>, utc_offset_minutes: i32) -> Result<StatsDto, String> {
    let stats = app.store().usage_stats(utc_offset_minutes).map_err(describe)?;
    Ok(StatsDto {
        words: stats.words,
        speaking_ms: stats.speaking_ms,
        days: stats.days,
        voice_profile_words: yozma_store::VOICE_PROFILE_WORDS,
    })
}

#[tauri::command]
fn insights(app: State<'_, App>, utc_offset_minutes: i32) -> Result<InsightsDto, String> {
    let insights = app.store().insights(utc_offset_minutes).map_err(describe)?;
    Ok(InsightsDto {
        saved_hours: insights.saved_hours(),
        words: insights.words,
        speaking_ms: insights.speaking_ms,
        fixes: insights.fixes,
        dictionary_fixes: insights.dictionary_fixes,
        hours: insights.hours.to_vec(),
        voice_profile_words: yozma_store::VOICE_PROFILE_WORDS,
        days: insights.days.into_iter().map(|(day, words)| DayDto { day, words }).collect(),
        apps: insights.apps.into_iter().map(|(category, words)| AppUseDto { category, words }).collect(),
    })
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct CountedDto {
    text: String,
    count: u32,
}

impl From<(String, u32)> for CountedDto {
    fn from((text, count): (String, u32)) -> Self {
        Self { text, count }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct VoiceProfileDto {
    /// Kept dictations it was read from. Zero when no history is kept.
    dictations: u32,
    words: u32,
    sentences: u32,
    top_word: Option<CountedDto>,
    catchphrase: Option<CountedDto>,
    most_fixed: Option<CountedDto>,
}

/// Read from the history here and now; nothing of it is kept or sent.
#[tauri::command]
fn voice_profile(app: State<'_, App>) -> Result<VoiceProfileDto, String> {
    let profile = app.store().voice_profile().map_err(describe)?;
    Ok(VoiceProfileDto {
        dictations: profile.text.dictations,
        words: profile.text.words,
        sentences: profile.text.sentences,
        top_word: profile.text.top_word.map(Into::into),
        catchphrase: profile.text.catchphrase.map(Into::into),
        most_fixed: profile.most_fixed.map(Into::into),
    })
}

/// Yes or no to donating voices, recorded on the backend before anything changes here.
#[tauri::command]
async fn voice_donation_set(app: State<'_, App>, granted: bool, version: String) -> Result<(), String> {
    cloud(&app)?.set_voice_donation(granted, version).await.map_err(describe)?;
    app.settings_changed();
    Ok(())
}

/// Every voice given so far, deleted. Works whether or not donating is on.
#[tauri::command]
async fn voice_delete(app: State<'_, App>) -> Result<u64, String> {
    cloud(&app)?.delete_voices().await.map_err(describe)
}

/// `null` while too few people can be compared, or offline.
#[tauri::command]
async fn pace_rank(app: State<'_, App>) -> Result<Option<u8>, String> {
    cloud(&app)?.pace_rank().await.map_err(describe)
}

/// Someone's own words first: the starting list is long.
#[tauri::command]
fn dictionary_list(app: State<'_, App>) -> Vec<DictionaryWordDto> {
    let mut words = app.store().dictionary();
    words.sort_by_key(|word| word.kind != TermKind::User);
    let learned = app.store().learned_terms().unwrap_or_default();
    words
        .into_iter()
        .map(|entry| {
            let is_learned = learned.contains(&entry.term);
            let mut dto = DictionaryWordDto::from(entry);
            if is_learned {
                dto.source = "learned";
            }
            dto
        })
        .collect()
}

#[tauri::command]
fn dictionary_add(app: State<'_, App>, term: String, sounds_like: Vec<String>) -> Result<(), String> {
    app.store().add_term(&term, &sounds_like).map_err(|error| match error {
        // The Hub tells this apart from a bad word, and offers the plans.
        yozma_store::StoreError::DictionaryFull(_) => DICTIONARY_FULL.to_string(),
        other => describe(other),
    })?;
    app.settings_changed();
    Ok(())
}

#[tauri::command]
fn dictionary_delete(app: State<'_, App>, term: String) -> Result<(), String> {
    app.store().delete_term(&term).map_err(describe)?;
    app.settings_changed();
    Ok(())
}

#[tauri::command]
fn dictionary_import(app: State<'_, App>, words: Vec<ImportedWordDto>) -> u32 {
    let words: Vec<(String, Vec<String>)> = words.into_iter().map(|word| (word.term, word.sounds_like)).collect();
    let kept = app.store().import_terms(&words);
    app.settings_changed();
    kept
}

#[tauri::command]
fn snippets_list(app: State<'_, App>) -> Result<Vec<SnippetDto>, String> {
    let rows = app.store().snippet_rows().map_err(describe)?;
    Ok(rows.into_iter().map(|row| SnippetDto { id: row.id, trigger: row.trigger, body: row.body }).collect())
}

#[tauri::command]
fn snippet_save(app: State<'_, App>, id: Option<i64>, trigger: String, body: String) -> Result<(), String> {
    app.store().save_snippet(id, &trigger, &body).map_err(describe)?;
    app.settings_changed();
    Ok(())
}

#[tauri::command]
fn snippet_delete(app: State<'_, App>, id: i64) -> Result<(), String> {
    app.store().delete_snippet(id).map_err(describe)?;
    app.settings_changed();
    Ok(())
}

#[tauri::command]
fn notes_list(app: State<'_, App>) -> Result<Vec<NoteDto>, String> {
    let rows = app.store().note_rows().map_err(describe)?;
    Ok(rows.into_iter().map(|row| NoteDto { id: row.id, body: row.body, created_at: row.created_at, updated_at: row.updated_at }).collect())
}

#[tauri::command]
fn note_save(app: State<'_, App>, id: Option<i64>, body: String) -> Result<i64, String> {
    app.store().save_note(id, &body).map_err(describe)
}

#[tauri::command]
fn note_delete(app: State<'_, App>, id: i64) -> Result<(), String> {
    app.store().delete_note(id).map_err(describe)
}

#[tauri::command]
fn transforms_list(app: State<'_, App>) -> Vec<TransformDto> {
    app.store().transforms().into_iter().map(TransformDto::from).collect()
}

#[tauri::command]
fn transform_save(app: State<'_, App>, key: Option<String>, name: String, digit: Option<u8>, prompt: String) -> Result<(), String> {
    app.store().save_transform(key.as_deref(), &name, digit, &prompt).map_err(describe)?;
    app.transforms_changed();
    Ok(())
}

#[tauri::command]
fn transform_delete(app: State<'_, App>, key: String) -> Result<(), String> {
    app.store().delete_transform(&key).map_err(describe)?;
    app.transforms_changed();
    Ok(())
}

#[tauri::command]
fn transforms_reset(app: State<'_, App>) -> Result<(), String> {
    app.store().reset_transforms().map_err(describe)?;
    app.transforms_changed();
    Ok(())
}

#[tauri::command]
fn mic_devices() -> Vec<MicDeviceDto> {
    yozma_app::input_device_names().into_iter().map(|name| MicDeviceDto { id: name.clone(), name }).collect()
}

/// What the Hub keeps for itself, with what it means when nothing has been chosen yet.
fn hub_setting_or(app: &App, key: &str, default: &str) -> String {
    app.store().hub_setting(key).ok().flatten().unwrap_or_else(|| default.to_string())
}

#[tauri::command]
fn settings(app: State<'_, App>) -> SettingsDto {
    let settings = app.store().settings();
    SettingsDto {
        language_hints: settings.language_hints.join(","),
        script: if settings.script == Script::Cyrillic { "cyrillic" } else { "latin" },
        apostrophe: match settings.apostrophe {
            ApostropheStyle::New => "new",
            ApostropheStyle::Official => "official",
            ApostropheStyle::Ascii => "ascii",
        },
        locale: settings.locale.as_str(),
        retention: settings.retention.as_str(),
        bar_position: settings.bar_position.as_str(),
        sounds: if settings.sounds { "on" } else { "off" },
        save_audio: if settings.save_audio { "on" } else { "off" },
        voice_donation: if settings.donate_voice { "on" } else { "off" },
        learn_words: hub_setting_or(&app, "learn_words", "on"),
        theme: hub_setting_or(&app, "theme", "system"),
        mic_device: hub_setting_or(&app, "mic_device", ""),
        hotkey: hub_setting_or(&app, "hotkey", yozma_win::hook::DEFAULT_HOTKEY),
        launch_at_login: hub_setting_or(&app, "launch_at_login", "off"),
        style_personal: settings.style_personal.as_str(),
        style_work: settings.style_work.as_str(),
        style_email: settings.style_email.as_str(),
        style_other: settings.style_other.as_str(),
        style_own: settings.style_own,
        cleanup: settings.cleanup.as_str(),
        transforms_enabled: if settings.transforms_enabled { "on" } else { "off" },
        transform_auto: settings.transform_auto,
        onboarded: is_onboarded(&app),
    }
}

/// Someone who has already dictated has nothing left to learn from the setup, whichever build
/// they started on.
fn is_onboarded(app: &App) -> bool {
    let finished = app.store().hub_setting("onboarded").ok().flatten().is_some();
    finished || app.store().has_dictated().unwrap_or(false)
}

#[tauri::command]
fn mic_test_start(app: State<'_, App>) {
    app.mic_test().start();
}

#[tauri::command]
fn mic_test_stop(app: State<'_, App>) {
    app.mic_test().stop();
}

#[tauri::command]
fn mic_level(app: State<'_, App>) -> MicLevelDto {
    MicLevelDto { level: app.mic_test().level(), failure: app.mic_test().failure() }
}

#[tauri::command]
fn open_mic_settings() {
    yozma_win::system::open_uri(yozma_win::system::MIC_SETTINGS);
}

#[tauri::command]
fn key_test_start(app: State<'_, App>) {
    app.hook().start_key_test();
}

#[tauri::command]
fn key_test_stop(app: State<'_, App>) {
    app.hook().stop_key_test();
}

/// Listens for the next key pressed, for choosing the dictation key. It reaches no app meanwhile.
#[tauri::command]
fn shortcut_capture_start(app: State<'_, App>) {
    app.hook().start_capture();
}

#[tauri::command]
fn shortcut_capture_stop(app: State<'_, App>) {
    app.hook().stop_capture();
}

/// The key pressed since capturing began, as the hook numbers it, once.
#[tauri::command]
fn shortcut_capture_take(app: State<'_, App>) -> Option<u32> {
    app.hook().take_capture()
}

#[tauri::command]
fn fn_key_free() -> bool {
    yozma_win::system::fn_key_is_free()
}

#[tauri::command]
fn open_keyboard_settings() {
    yozma_win::system::open_uri(yozma_win::system::KEYBOARD_SETTINGS);
}

#[tauri::command]
fn key_state(app: State<'_, App>) -> KeyStateDto {
    let probe = app.hook().key_test();
    KeyStateDto { held: probe.is_held(), presses: probe.presses() }
}

/// Only values the Hub can actually offer are accepted, so a bad call cannot corrupt settings.
fn is_valid_setting(key: &str, value: &str) -> bool {
    match key {
        "language_hints" => matches!(value, "uz-UZ,en-US" | "ru-RU,en-US"),
        "theme" => matches!(value, "system" | "light" | "dark"),
        // Any name: which microphones exist changes, and an unknown one falls back to the default.
        "mic_device" => value.len() <= MAX_MIC_NAME,
        "hotkey" => DictationKey::parse(value).is_some(),
        "launch_at_login" => matches!(value, "on" | "off"),
        "onboarded" => value == "1",
        "bar_position" => yozma_core::settings::BarPosition::parse(value).is_some(),
        "sounds" => matches!(value, "on" | "off"),
        "save_audio" => matches!(value, "on" | "off"),
        "learn_words" => matches!(value, "on" | "off"),
        "script" => matches!(value, "latin" | "cyrillic"),
        "apostrophe" => matches!(value, "new" | "official" | "ascii"),
        "locale" => yozma_core::Locale::parse(value).is_some(),
        "retention" => Retention::parse(value).is_some(),
        "style_personal" | "style_work" | "style_email" | "style_other" => TextStyle::parse(value).is_some(),
        "style_own" => value.chars().count() <= yozma_core::settings::MAX_OWN_STYLE_CHARS,
        "cleanup" => Cleanup::parse(value).is_some(),
        "transforms_enabled" => matches!(value, "on" | "off"),
        // Any key: a transform that is gone by the time it matters simply does not run.
        "transform_auto" => value.len() <= MAX_TRANSFORM_KEY,
        _ => false,
    }
}

#[tauri::command]
fn set_setting(app: State<'_, App>, tray: State<'_, TrayMenu>, key: String, value: String) -> Result<(), String> {
    if !is_valid_setting(&key, &value) {
        return Err(format!("unknown setting {key}"));
    }
    // Windows first: a setting that says "on" must not outlive a failure to turn it on.
    if key == "launch_at_login" {
        let exe = std::env::current_exe().map_err(describe)?;
        set_run_at_login("Yozma", (value == "on").then_some(exe.as_path())).map_err(describe)?;
    }
    app.store().set_setting(&key, &value).map_err(describe)?;
    app.settings_changed();
    match key.as_str() {
        "locale" => tray.relabel(app.store().settings().locale),
        "retention" => app.store().purge_expired().map_err(describe)?,
        "mic_device" => app.choose_mic(&value),
        "transforms_enabled" => app.transforms_changed(),
        // The account hears of it, so that another computer skips the setup.
        "onboarded" => {
            if let Some(link) = app.cloud() {
                link.setup_finished();
            }
        }
        "hotkey" => {
            if let Some(hotkey) = DictationKey::parse(&value) {
                app.hook().set_hotkey(hotkey);
            }
        }
        _ => {}
    }
    Ok(())
}

/// Only open the requested provider's checkout, never an arbitrary URL from the backend.
fn is_payment_address(provider: &str, url: &str) -> bool {
    match provider {
        // RunPay answers on its own domain and on its subdomains: live checkouts come from
        // `app.runpay.uz`, not `runpay.uz`, so the whole domain has to count.
        "runpay" => tauri::Url::parse(url).is_ok_and(|parsed| {
            let host = parsed.host_str().unwrap_or_default().to_ascii_lowercase();
            parsed.scheme() == "https"
                && (host == "runpay.uz" || host.ends_with(".runpay.uz"))
                && parsed.path().strip_prefix("/o/").is_some_and(|order| !order.trim_matches('/').is_empty())
        }),
        "payme" => url.starts_with("https://checkout.paycom.uz/"),
        "click" => url.starts_with("https://my.click.uz/"),
        _ => false,
    }
}

#[tauri::command]
async fn pay_for_plan(app: State<'_, App>, plan: String, provider: String) -> Result<(), String> {
    let url = cloud(&app)?.payment_url(plan, provider.clone()).await.map_err(describe)?;
    if !is_payment_address(&provider, &url) {
        return Err("unexpected payment address".into());
    }
    yozma_win::system::open_uri(&url);
    Ok(())
}

/// Custom plans and purchases without online checkout go through Telegram.
/// A fixed address: nothing the page sends can change where this goes.
#[tauri::command]
fn open_sales_chat() {
    yozma_win::system::open_uri("https://t.me/abdumuminov_samir");
}

/// Where the first try after setup can happen, chosen from a fixed list: the page names only
/// which one, never an address.
fn try_place_address(place: &str) -> Option<&'static str> {
    match place {
        "ai" => Some("https://chatgpt.com/"),
        "document" => Some("https://docs.new/"),
        "email" => Some("https://mail.google.com/mail/?view=cm&fs=1"),
        _ => None,
    }
}

#[tauri::command]
fn open_try_place(place: String) -> Result<(), String> {
    let address = try_place_address(&place).ok_or("unknown place")?;
    yozma_win::system::open_uri(address);
    Ok(())
}

/// Only these two pages, on the app's own site, whatever the page asks for.
#[tauri::command]
fn open_legal_page(app: State<'_, App>, page: String) -> Result<(), String> {
    let path = match page.as_str() {
        "terms" => "terms",
        "privacy" => "privacy",
        _ => return Err("unknown page".into()),
    };
    let prefix = match app.store().settings().locale {
        yozma_core::Locale::UzLatin => "",
        yozma_core::Locale::UzCyrillic => "uz-cyrl/",
        yozma_core::Locale::Russian => "ru/",
        yozma_core::Locale::English => "en/",
    };
    yozma_win::system::open_uri(&format!("https://yozma.app/{prefix}{path}/"));
    Ok(())
}

#[tauri::command]
async fn record_consent(app: State<'_, App>, version: String) -> Result<(), String> {
    cloud(&app)?.record_consent(version).await.map_err(describe)
}

#[tauri::command]
async fn record_survey(app: State<'_, App>, source: Option<String>, uses: Vec<String>, role: Option<String>) -> Result<(), String> {
    cloud(&app)?.record_survey(source, uses, role).await.map_err(describe)
}

#[tauri::command]
fn update_ready(updates: State<'_, Updates>) -> Option<String> {
    updates.ready_version()
}

#[tauri::command]
async fn update_check(handle: AppHandle) -> Result<Option<String>, String> {
    updates::check_now(handle).await
}

#[tauri::command]
fn update_install(handle: AppHandle) -> Result<(), String> {
    updates::install(&handle)
}

/// Whether this is the copy the installer put in place, not a build run from some folder.
#[cfg(not(target_os = "macos"))]
fn is_installed_copy(exe: &Path, local_app_data: Option<&Path>) -> bool {
    local_app_data.is_some_and(|base| exe.starts_with(base.join("Yozma")))
}

/// On a Mac the app is whatever bundle it was dragged out of the disk image as.
#[cfg(target_os = "macos")]
fn this_copy_is_installed() -> bool {
    std::env::current_exe().is_ok_and(|exe| exe.to_string_lossy().contains(".app/Contents/MacOS/"))
}

#[cfg(not(target_os = "macos"))]
fn this_copy_is_installed() -> bool {
    let local = std::env::var_os("LOCALAPPDATA").map(PathBuf::from);
    // The installer lets a person pick another folder, and that copy must still get security fixes.
    std::env::current_exe().is_ok_and(|exe| is_installed_copy(&exe, local.as_deref()) || exe.with_file_name("uninstall.exe").exists())
}

/// Dictation is for whenever the thought comes, so an installed copy starts with Windows from the
/// first time, and whatever the person chooses after that stands, updates included.
fn start_with_windows_once(core: &App) {
    if !this_copy_is_installed() || core.store().hub_setting("launch_at_login").ok().flatten().is_some() {
        return;
    }
    let turned_on = std::env::current_exe().map_err(describe).and_then(|exe| set_run_at_login("Yozma", Some(&exe)).map_err(describe));
    match turned_on {
        Ok(()) => {
            let _ = core.store().set_setting("launch_at_login", "on");
        }
        Err(error) => log::warn!("could not start with Windows: {error}"),
    }
}

/// Someone who already uses Yozma hears that it changed. A new copy has nothing to compare with.
fn say_if_updated(core: &App) {
    let store = core.store();
    let last = store.hub_setting("last_version").ok().flatten();
    let _ = store.set_setting("last_version", yozma_app::APP_VERSION);
    let used_before = last.is_some() || store.hub_setting("onboarded").ok().flatten().is_some();
    if this_copy_is_installed() && used_before && last.as_deref() != Some(yozma_app::APP_VERSION) {
        core.announce(Notice::Updated);
    }
}

/// The tray menu's two lines, in the language of the interface.
fn tray_labels(locale: Locale) -> (&'static str, &'static str) {
    match locale {
        Locale::UzLatin => ("Yozma'ni ochish", "Chiqish"),
        Locale::UzCyrillic => ("Yozma'ни очиш", "Чиқиш"),
        Locale::Russian => ("Открыть Yozma", "Выйти"),
        Locale::English => ("Open Yozma", "Quit"),
    }
}

struct TrayMenu {
    open: MenuItem<tauri::Wry>,
    quit: MenuItem<tauri::Wry>,
}

impl TrayMenu {
    fn relabel(&self, locale: Locale) {
        let (open, quit) = tray_labels(locale);
        if let Err(error) = self.open.set_text(open).and_then(|()| self.quit.set_text(quit)) {
            log::warn!("could not relabel the tray menu: {error}");
        }
    }
}

#[tauri::command]
fn copy_text(text: String) -> Result<(), String> {
    yozma_win::clipboard::copy_text(&text).map_err(describe)
}

#[tauri::command]
fn clear_history(app: State<'_, App>) -> Result<(), String> {
    app.forget_last_text();
    app.store().clear_history().map_err(describe)
}

fn open_hub(handle: &AppHandle) {
    if let Some(window) = handle.get_webview_window(HUB_LABEL) {
        let _ = window.unminimize();
        let _ = window.set_focus();
        return;
    }
    let built = WebviewWindowBuilder::new(handle, HUB_LABEL, WebviewUrl::App("index.html".into()))
        .title("Yozma")
        .inner_size(1024.0, 644.0)
        .min_inner_size(760.0, 540.0);
    // The window's own buttons are the system's on a Mac, sitting on the Hub's title bar.
    #[cfg(target_os = "macos")]
    let built = built.title_bar_style(tauri::TitleBarStyle::Overlay).hidden_title(true);
    #[cfg(not(target_os = "macos"))]
    let built = built.decorations(false);
    let built = built.build();
    if let Err(error) = built {
        log::error!("could not open the Hub: {error}");
    }
}

/// For testing without speaking and without a Google account: `YOZMA_AUDIO=wav:a.wav,b.wav`,
/// `YOZMA_STT=fake:text` or `YOZMA_STT=local-key`, and `YOZMA_API_URL=http://127.0.0.1:8787`.
/// Ordinary release builds have none of this, so they can only ever use the backend's tokens.
fn dev_overrides(config: &mut AppConfig) {
    if !(cfg!(debug_assertions) || cfg!(feature = "dev-sources")) {
        return;
    }
    if let Some(clips) = std::env::var("YOZMA_AUDIO").ok().and_then(|value| value.strip_prefix("wav:").map(String::from)) {
        config.audio = AudioChoice::Wav(clips.split(',').map(PathBuf::from).collect());
    }
    if let Ok(url) = std::env::var("YOZMA_API_URL") {
        config.stt = SttChoice::Backend { url };
    }
    match std::env::var("YOZMA_STT").ok().as_deref() {
        Some("local-key") => config.stt = SttChoice::LocalKey,
        Some(value) => {
            if let Some(text) = value.strip_prefix("fake:") {
                config.stt = SttChoice::Fake(text.to_string());
            }
        }
        None => {}
    }
}

fn main() {
    // The browser hands `yozma://` to a new process, but the running app is the one that asked.
    let link = std::env::args().skip(1).find(|arg| arg.starts_with("yozma://"));
    if link.as_deref().is_some_and(forward_deep_link) {
        return;
    }

    let mut config = AppConfig::standard();
    dev_overrides(&mut config);
    let core = match App::start(config) {
        Ok(core) => core,
        // Someone started it again, looking for the window. There is nothing wrong to report.
        Err(StartError::AlreadyRunning) if forward_deep_link(OPEN_HUB_LINK) => return,
        Err(error) => {
            show_error("Yozma", &error.to_string());
            return;
        }
    };
    if core.cloud().is_some() {
        match std::env::current_exe().map_err(|error| error.to_string()) {
            Ok(exe) => {
                if let Err(error) = register_url_scheme("yozma", "Yozma", &exe) {
                    log::error!("sign-in links will not reach this app: {error}");
                }
            }
            Err(error) => log::error!("sign-in links will not reach this app: {error}"),
        }
    }

    let built = tauri::Builder::default()
        // By default tao registers for raw keyboard input, for device events nothing here uses.
        // While a process registered like that has focus, Windows skips its low-level hook: in the
        // Hub, Caps Lock went unseen, turned on capitals, and the key step could never succeed.
        .device_event_filter(tauri::DeviceEventFilter::Always)
        .plugin(tauri_plugin_updater::Builder::new().build())
        .manage(core)
        .manage(Updates::default())
        .manage(FileJob::default())
        .invoke_handler(tauri::generate_handler![
            update_ready,
            file_transcribe_path,
            file_transcribe_bytes,
            file_cancel,
            history_sync,
            history_sync_on,
            history_sync_approve,
            history_sync_recover,
            history_sync_new_code,
            history_sync_off,
            history_sync_start_over,
            update_check,
            update_install,
            recent_sessions,
            latency,
            stats,
            take_plans_request,
            session_audio,
            export_session_audio,
            delete_session,
            restore_original,
            retry_session,
            send_feedback,
            insights,
            voice_profile,
            pace_rank,
            voice_donation_set,
            voice_delete,
            dictionary_list,
            dictionary_add,
            dictionary_delete,
            dictionary_import,
            snippets_list,
            snippet_save,
            snippet_delete,
            transforms_list,
            transform_save,
            transform_delete,
            transforms_reset,
            mic_devices,
            settings,
            set_setting,
            copy_text,
            clear_history,
            auth_state,
            sign_in,
            account,
            redeem_promo,
            referral,
            enter_referral,
            pay_for_plan,
            open_legal_page,
            open_sales_chat,
            open_try_place,
            notes_list,
            note_save,
            note_delete,
            record_consent,
            record_survey,
            check_login,
            sign_out,
            delete_account,
            mic_test_start,
            mic_test_stop,
            mic_level,
            open_mic_settings,
            key_test_start,
            key_test_stop,
            key_state,
            shortcut_capture_start,
            shortcut_capture_stop,
            shortcut_capture_take,
            fn_key_free,
            open_keyboard_settings
        ])
        .setup(|app| {
            let (open_label, quit_label) = tray_labels(app.state::<App>().store().settings().locale);
            let open = MenuItem::with_id(app, "open", open_label, true, None::<&str>)?;
            let quit = MenuItem::with_id(app, "quit", quit_label, true, None::<&str>)?;
            let menu = Menu::with_items(app, &[&open, &quit])?;
            app.manage(TrayMenu { open: open.clone(), quit: quit.clone() });
            let mut tray = TrayIconBuilder::with_id("yozma")
                .tooltip("Yozma. Gapir.")
                .menu(&menu)
                .show_menu_on_left_click(false)
                .on_menu_event(|handle, event| match event.id().as_ref() {
                    "open" => open_hub(handle),
                    "quit" => handle.exit(0),
                    _ => {}
                })
                .on_tray_icon_event(|tray, event| {
                    if let TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. } = event {
                        open_hub(tray.app_handle());
                    }
                });
            if let Some(icon) = app.default_window_icon() {
                tray = tray.icon(icon.clone());
            }
            tray.build(app)?;
            let core = app.state::<App>();
            start_with_windows_once(&core);
            say_if_updated(&core);
            updates::start(app.handle().clone(), this_copy_is_installed());
            let for_bar = app.handle().clone();
            core.on_open_hub(move || {
                let for_main = for_bar.clone();
                let _ = for_bar.run_on_main_thread(move || open_hub(&for_main));
            });
            // Words, snippets, notes, transforms or settings from another device: the open page reads again.
            let for_hub = app.handle().clone();
            core.on_library_pulled(move || {
                let _ = for_hub.emit("library-changed", ());
            });
            if let Some(link) = core.cloud() {
                // Back from the browser: this is what the person is looking for now.
                let handle = app.handle().clone();
                link.on_login_finished(move || {
                    let for_main = handle.clone();
                    let _ = handle.run_on_main_thread(move || open_hub(&for_main));
                });
            }
            // Normally the app starts quietly in the tray. Without a login it could not do anything,
            // and whoever has never been through the setup would not know it is there.
            let needs_login = core.cloud().is_some_and(|link| !link.is_signed_in());
            let needs_setup = !is_onboarded(&core);
            if needs_login || needs_setup || std::env::args().any(|arg| arg == "--hub" || arg.starts_with("yozma://")) {
                open_hub(app.handle());
            }
            Ok(())
        })
        .build(tauri::generate_context!());

    let app = match built {
        Ok(app) => app,
        Err(error) => {
            show_error("Yozma", &error.to_string());
            return;
        }
    };
    app.run(|handle, event| match event {
        // Closing the Hub destroys its WebView and frees the memory; dictation keeps running.
        // Only "Chiqish" in the tray menu carries an exit code.
        RunEvent::ExitRequested { api, code: None, .. } => api.prevent_exit(),
        // The page cannot be trusted to say goodbye: a microphone left open would stay open, and a
        // dictation key left in its test would stop dictating.
        RunEvent::WindowEvent { event: WindowEvent::Destroyed, .. } => {
            let core = handle.state::<App>();
            core.mic_test().stop();
            core.hook().stop_key_test();
            core.hook().stop_capture();
        }
        // Managed state is not dropped on exit, so what must not be lost is finished here.
        RunEvent::Exit => {
            yozma_win::clipboard::wait_for_pending_restore();
            handle.state::<App>().store().flush();
        }
        // A click on the Dock icon, and a yozma:// link the system hands to the running app.
        #[cfg(target_os = "macos")]
        RunEvent::Reopen { .. } => open_hub(handle),
        #[cfg(target_os = "macos")]
        RunEvent::Opened { urls } => {
            for url in urls {
                forward_deep_link(url.as_str());
            }
        }
        _ => {}
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_first_try_opens_only_known_places() {
        assert_eq!(try_place_address("ai"), Some("https://chatgpt.com/"));
        assert!(try_place_address("email").is_some_and(|address| address.starts_with("https://mail.google.com/")));
        assert_eq!(try_place_address("note"), None);
        assert_eq!(try_place_address("https://example.com"), None);
    }

    #[test]
    fn checkout_is_limited_to_the_selected_provider() {
        assert!(is_payment_address("runpay", "https://runpay.uz/o/abc123?lang=uz"));
        assert!(
            is_payment_address("runpay", "https://app.runpay.uz/o/Abc123Def456Ghi789Jkl012Mno345Pq"),
            "the live API answers on app.runpay.uz"
        );
        for url in [
            "http://runpay.uz/o/x",
            "http://app.runpay.uz/o/x",
            "https://runpay.uz.example/o/x",
            "https://runpayuz/o/x",
            "https://runpay.uz/o/",
            "https://runpay.uz/o/../x",
            "https://my.click.uz/x",
        ] {
            assert!(!is_payment_address("runpay", url), "{url}");
        }
        assert!(is_payment_address("payme", "https://checkout.paycom.uz/x"));
        assert!(is_payment_address("click", "https://my.click.uz/x"));
    }

    #[test]
    fn the_tray_menu_speaks_every_language() {
        for locale in Locale::ALL {
            let (open, quit) = tray_labels(locale);
            assert!(open.contains("Yozma"), "{locale:?}");
            assert!(!quit.is_empty(), "{locale:?}");
        }
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn only_the_copy_in_the_install_folder_counts_as_installed() {
        let local = Path::new("C:/Users/x/AppData/Local");
        assert!(is_installed_copy(Path::new("C:/Users/x/AppData/Local/Yozma/Yozma.exe"), Some(local)));
        assert!(!is_installed_copy(Path::new("D:/yozma/target/release/yozma-desktop.exe"), Some(local)));
        assert!(!is_installed_copy(Path::new("C:/Users/x/AppData/Local/Yozma2/Yozma.exe"), Some(local)));
        assert!(!is_installed_copy(Path::new("C:/Users/x/AppData/Local/Yozma/Yozma.exe"), None));
    }

    #[test]
    fn raw_input_stays_off_or_the_hook_goes_deaf_while_the_hub_has_focus() {
        // Nothing fails to compile and no unit test notices: only `key-step-e2e.mjs` would.
        assert!(include_str!("main.rs").contains(concat!(".device_event_filter(tauri::DeviceEventFilter::", "Always)")));
    }

    #[test]
    fn only_offered_setting_values_are_accepted() {
        assert!(is_valid_setting("script", "cyrillic"));
        assert!(is_valid_setting("locale", "uz-Cyrl"));
        assert!(is_valid_setting("retention", "never"));
        assert!(is_valid_setting("language_hints", "ru-RU,en-US"));
        assert!(is_valid_setting("theme", "dark"));
        assert!(is_valid_setting("bar_position", "top"));
        assert!(!is_valid_setting("bar_position", "left"));
        assert!(is_valid_setting("sounds", "off"));
        assert!(!is_valid_setting("sounds", "loud"));
        assert!(is_valid_setting("mic_device", ""));
        assert!(is_valid_setting("mic_device", "(SHUNCCM) (USB)"));
        assert!(!is_valid_setting("mic_device", &"x".repeat(300)));
        assert!(is_valid_setting("hotkey", "vk:20"));
        assert!(is_valid_setting("hotkey", "mouse:x2"));
        assert!(!is_valid_setting("hotkey", "vk:13"), "Enter is needed for typing");
        assert!(is_valid_setting("launch_at_login", "on"));
        assert!(!is_valid_setting("launch_at_login", "yes"));
        assert!(is_valid_setting("style_work", "very_casual"));
        assert!(!is_valid_setting("style_work", "loud"));
        assert!(is_valid_setting("style_work", "own"));
        assert!(is_valid_setting("style_own", "Qisqa va samimiy"));
        assert!(!is_valid_setting("style_own", &"x".repeat(501)));
        assert!(is_valid_setting("cleanup", "medium"));
        assert!(!is_valid_setting("cleanup", "heavy"));
        assert!(is_valid_setting("transforms_enabled", "off"));
        assert!(is_valid_setting("transform_auto", ""));
        assert!(!is_valid_setting("transform_auto", &"x".repeat(65)));
        assert!(is_valid_setting("onboarded", "1"));
        assert!(!is_valid_setting("onboarded", "0"), "the setup is only ever finished, never undone");
        assert!(!is_valid_setting("theme", "neon"));
        assert!(!is_valid_setting("script", "arabic"));
        assert!(!is_valid_setting("language_hints", "uz-UZ"), "alone it turned Russian into Uzbek");
        assert!(!is_valid_setting("anything", "x"));
    }
}
