//! Keeps the person's own words, snippets, notes and settings in step with the account, so they
//! come back on a new device. The dictation history never goes. Each item stands alone and the
//! later change wins; the store decides that, this only carries the changes.
//!
//! One round takes in what the account has that this device has not seen, then sends what changed
//! here. It runs at start, a few seconds after a change, after signing in and every few minutes.
//! A failure only waits for the next round.

use crate::client::{Cloud, CloudError, ErrorKind, parse};
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::Duration;
use tokio::runtime::Handle;
use tokio::sync::Notify;
use yozma_core::library::{LibraryData, LibraryItem, LibraryKind, LibraryStore, RemoteStat, StatKind, StatRow};

const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
/// The most the backend takes in one request.
const BATCH: usize = 200;
/// Well under what the backend accepts, so a first upload of long notes still fits.
const BATCH_BYTES: usize = 1024 * 1024;
const EVERY: Duration = Duration::from_secs(5 * 60);
/// After a change, for the next few to join the same round.
const SETTLE: Duration = Duration::from_secs(3);
const FIRST_RETRY: Duration = Duration::from_secs(30);
const LONGEST_RETRY: Duration = Duration::from_secs(10 * 60);
/// A store that cannot note what was sent must not keep one round going for ever.
const MAX_PUSHES: usize = 100;

/// Rows of statistics in one request either way.
const STATS_BATCH: usize = 200;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SyncReport {
    pub pulled: usize,
    pub pushed: usize,
    /// Rows of statistics: numbers only. They never count as anything for the screens to read
    /// again, and a failure with them never fails the round.
    pub stats_pulled: usize,
    pub stats_pushed: usize,
    /// A setting came from the account, so whatever runs on them should read them again.
    pub settings_changed: bool,
}

#[derive(Deserialize)]
struct Page {
    account: String,
    cursor: u64,
    more: bool,
    items: Vec<Value>,
}

pub(crate) fn to_wire(item: &LibraryItem) -> Value {
    let mut wire = json!({ "kind": item.kind.as_str(), "id": item.id, "updatedAt": item.updated_at });
    if let Some(data) = &item.data {
        wire["data"] = match data {
            LibraryData::Term { term, sounds_like, learned } => json!({ "term": term, "soundsLike": sounds_like, "learned": learned }),
            LibraryData::Snippet { trigger, body } => json!({ "trigger": trigger, "body": body }),
            LibraryData::Note { body, created_at } => {
                json!({ "body": body, "createdAt": created_at })
            }
            LibraryData::Setting { value } => json!({ "value": value }),
            LibraryData::Transform { name, digit, prompt } => json!({ "name": name, "digit": digit, "prompt": prompt }),
        };
    }
    wire
}

/// `None` for anything this version does not know, which is skipped rather than refused.
pub(crate) fn from_wire(wire: &Value) -> Option<LibraryItem> {
    let kind = LibraryKind::parse(wire["kind"].as_str()?)?;
    let text = |value: &Value| value.as_str().map(String::from);
    let data = match &wire["data"] {
        Value::Null => None,
        data => Some(match kind {
            LibraryKind::Term => LibraryData::Term {
                term: text(&data["term"])?,
                sounds_like: data["soundsLike"].as_array()?.iter().filter_map(text).collect(),
                learned: data["learned"].as_bool().unwrap_or(false),
            },
            LibraryKind::Snippet => LibraryData::Snippet { trigger: text(&data["trigger"])?, body: text(&data["body"])? },
            LibraryKind::Note => LibraryData::Note { body: text(&data["body"])?, created_at: data["createdAt"].as_i64()? },
            LibraryKind::Setting => LibraryData::Setting { value: text(&data["value"])? },
            LibraryKind::Transform => LibraryData::Transform {
                name: text(&data["name"])?,
                // Absent or null alike: no digit.
                digit: data["digit"].as_u64().and_then(|digit| u8::try_from(digit).ok()),
                prompt: text(&data["prompt"])?,
            },
        }),
    };
    Some(LibraryItem { kind, id: text(&wire["id"])?, updated_at: wire["updatedAt"].as_i64()?, data })
}

/// The backend's limits, counted the way it counts them (UTF-16 units).
const MAX_TERM: usize = 64;
const MAX_SOUNDS_LIKE: usize = 20;
const MAX_SNIPPET_BODY: usize = 4_000;
const MAX_NOTE_BODY: usize = 20_000;
const MAX_SETTING_VALUE: usize = 1_000;
const MAX_TRANSFORM_NAME: usize = 40;
const MAX_TRANSFORM_PROMPT: usize = 1_000;
const MAX_ID: usize = 200;

fn units(text: &str) -> usize {
    text.encode_utf16().count()
}

/// The item as the backend will take it, or `None` if it cannot. A heard form that is too long
/// is only dropped from the word; anything else too long keeps the item on this device.
pub(crate) fn fit(item: &LibraryItem) -> Option<LibraryItem> {
    let within = |text: &str, most: usize| (1..=most).contains(&units(text));
    if !within(&item.id, MAX_ID) {
        return None;
    }
    let data = match &item.data {
        None => None,
        Some(LibraryData::Term { term, sounds_like, learned }) => {
            if !within(term, MAX_TERM) {
                return None;
            }
            let sounds_like = sounds_like.iter().filter(|form| within(form, MAX_TERM)).take(MAX_SOUNDS_LIKE).cloned().collect();
            Some(LibraryData::Term { term: term.clone(), sounds_like, learned: *learned })
        }
        Some(LibraryData::Snippet { trigger, body }) => {
            (within(trigger, MAX_TERM) && within(body, MAX_SNIPPET_BODY)).then(|| item.data.clone())?
        }
        Some(LibraryData::Note { body, created_at }) => (within(body, MAX_NOTE_BODY) && *created_at >= 0).then(|| item.data.clone())?,
        Some(LibraryData::Setting { value }) => (units(value) <= MAX_SETTING_VALUE).then(|| item.data.clone())?,
        Some(LibraryData::Transform { name, digit, prompt }) => {
            if !within(name, MAX_TRANSFORM_NAME) || !within(prompt, MAX_TRANSFORM_PROMPT) {
                return None;
            }
            // A digit the backend would refuse is dropped; the transform still travels.
            let digit = digit.filter(|digit| (1..=9).contains(digit));
            Some(LibraryData::Transform { name: name.clone(), digit, prompt: prompt.clone() })
        }
    };
    Some(LibraryItem { data, ..item.clone() })
}

#[derive(Deserialize)]
struct StatsPage {
    account: String,
    cursor: u64,
    more: bool,
    rows: Vec<Value>,
}

pub(crate) fn stat_to_wire(row: &StatRow) -> Value {
    json!({
        "kind": row.kind.as_str(),
        "bucket": row.bucket,
        "words": row.words,
        "speakingMs": row.speaking_ms,
        "fixes": row.fixes,
        "dictionaryFixes": row.dictionary_fixes,
    })
}

/// `None` for a row this version does not understand.
pub(crate) fn stat_from_wire(wire: &Value) -> Option<RemoteStat> {
    let number = |name: &str| wire[name].as_u64();
    Some(RemoteStat {
        device: wire["device"].as_str()?.to_string(),
        row: StatRow {
            kind: StatKind::parse(wire["kind"].as_str()?)?,
            bucket: wire["bucket"].as_str()?.to_string(),
            words: number("words")?,
            speaking_ms: number("speakingMs").unwrap_or(0),
            fixes: number("fixes").unwrap_or(0),
            dictionary_fixes: number("dictionaryFixes").unwrap_or(0),
        },
    })
}

/// This device's statistics go up whole, then the other devices' come down. Numbers only.
async fn sync_stats(cloud: &Cloud, store: &dyn LibraryStore, account: &str, report: &mut SyncReport) -> Result<(), CloudError> {
    let Some(device) = store.stats_device() else { return Ok(()) };
    for _ in 0..MAX_PUSHES {
        let rows = store.pending_stats(STATS_BATCH);
        if rows.is_empty() {
            break;
        }
        let body = json!({ "device": device, "rows": rows.iter().map(stat_to_wire).collect::<Vec<_>>() }).to_string();
        let url = cloud.url("/v1/stats");
        cloud
            .authorized(|http| http.put(&url).header("content-type", "application/json").body(body.clone()).timeout(REQUEST_TIMEOUT))
            .await?;
        report.stats_pushed += rows.len();
        store.mark_stats_sent(&rows);
    }
    let mut since = store.stats_cursor(account);
    for _ in 0..MAX_PUSHES {
        let url = cloud.url(&format!("/v1/stats?since={since}&device={device}"));
        let bytes = cloud.authorized(|http| http.get(&url).timeout(REQUEST_TIMEOUT)).await?;
        let page: StatsPage = parse(&bytes)?;
        // Signed in as someone else since the round began: their numbers wait for their round.
        if page.account != account {
            break;
        }
        let rows: Vec<RemoteStat> = page.rows.iter().filter_map(stat_from_wire).filter(|remote| remote.device != device).collect();
        store.apply_stats(account, &rows, page.cursor).map_err(|error| CloudError::new(ErrorKind::Server, error))?;
        report.stats_pulled += rows.len();
        since = page.cursor;
        if !page.more {
            break;
        }
    }
    Ok(())
}

async fn pull(cloud: &Cloud, since: u64) -> Result<Page, CloudError> {
    let url = cloud.url(&format!("/v1/library?since={since}"));
    let bytes = cloud.authorized(|http| http.get(&url).timeout(REQUEST_TIMEOUT)).await?;
    parse(&bytes)
}

async fn push(cloud: &Cloud, items: &[Value]) -> Result<(), CloudError> {
    let url = cloud.url("/v1/library");
    let body = json!({ "items": items }).to_string();
    cloud.authorized(|http| http.put(&url).header("content-type", "application/json").body(body.clone()).timeout(REQUEST_TIMEOUT)).await?;
    Ok(())
}

/// One full round. Takes in first, so that a newer change from elsewhere is not overwritten.
pub async fn sync_library(cloud: &Cloud, store: &dyn LibraryStore) -> Result<SyncReport, CloudError> {
    let mut report = SyncReport::default();
    let mut state = store.library_cursor();
    let mut since = state.cursor;
    loop {
        let page = pull(cloud, since).await?;
        if state.account.as_deref() != Some(page.account.as_str()) {
            // Someone else, or the first time: what is here joins that account, from its beginning.
            store.adopt_account(&page.account);
            state.account = Some(page.account.clone());
            if since != 0 {
                since = 0;
                continue;
            }
        }
        let items: Vec<LibraryItem> = page.items.iter().filter_map(from_wire).collect();
        report.settings_changed |= store.apply(&items).map_err(|error| CloudError::new(ErrorKind::Server, error))?;
        report.pulled += items.len();
        since = page.cursor;
        store.set_library_cursor(since);
        if !page.more {
            break;
        }
    }
    for _ in 0..MAX_PUSHES {
        let pending = store.pending(BATCH);
        if pending.is_empty() {
            break;
        }
        let (mut wire, mut bytes, mut taken) = (Vec::new(), 0, 0);
        for item in &pending {
            taken += 1;
            // One the backend would refuse must not hold back the rest for ever: it stays here only.
            let Some(item) = fit(item) else {
                log::warn!("a {} too long for the account stays on this device", item.kind.as_str());
                continue;
            };
            let one = to_wire(&item);
            let size = one.to_string().len();
            if !wire.is_empty() && bytes + size > BATCH_BYTES {
                taken -= 1;
                break;
            }
            bytes += size;
            wire.push(one);
        }
        if !wire.is_empty() {
            push(cloud, &wire).await?;
            report.pushed += wire.len();
        }
        store.mark_sent(&pending[..taken]);
    }
    if let Some(account) = state.account.as_deref()
        && let Err(error) = sync_stats(cloud, store, account, &mut report).await
    {
        // A backend older than this, or a hiccup: the numbers stay here and go next round.
        log::warn!("statistics not in step: {error}");
    }
    Ok(report)
}

/// Runs the rounds for the life of the app. Clones share the same rounds, and one round runs at a
/// time, however it was asked for.
#[derive(Clone)]
pub struct LibrarySync(Arc<Inner>);

struct Inner {
    cloud: Arc<Cloud>,
    store: Arc<dyn LibraryStore>,
    nudge: Notify,
    round: tokio::sync::Mutex<()>,
    on_pulled: Box<dyn Fn() + Send + Sync>,
}

impl LibrarySync {
    /// `on_pulled` runs after anything came from the account, for whatever reads the dictionary
    /// and settings to read them again. The first round starts at once.
    pub fn start(runtime: &Handle, cloud: Arc<Cloud>, store: Arc<dyn LibraryStore>, on_pulled: impl Fn() + Send + Sync + 'static) -> Self {
        // The dictionary's size follows the plan, on the phone and the computer alike.
        let capped = store.clone();
        cloud.on_account(move |account| capped.set_dictionary_cap(account.dictionary_limit()));
        let sync = Self(Arc::new(Inner {
            cloud,
            store,
            nudge: Notify::new(),
            round: tokio::sync::Mutex::new(()),
            on_pulled: Box::new(on_pulled),
        }));
        runtime.spawn(run(sync.0.clone()));
        sync
    }

    /// Something changed here, or someone just signed in: a round soon rather than in minutes.
    pub fn nudge(&self) {
        self.0.nudge.notify_one();
    }

    /// For the store's change listener, which outlives any borrow of this.
    pub fn nudger(&self) -> impl Fn() + Send + Sync + 'static {
        let inner = self.0.clone();
        move || inner.nudge.notify_one()
    }

    /// One round now, for a screen that wants to show the result. Nothing at all when signed out.
    pub async fn now(&self) -> Result<SyncReport, CloudError> {
        round(&self.0).await
    }
}

async fn round(inner: &Inner) -> Result<SyncReport, CloudError> {
    if !inner.cloud.is_signed_in() {
        return Ok(SyncReport::default());
    }
    let _alone = inner.round.lock().await;
    let report = sync_library(&inner.cloud, inner.store.as_ref()).await?;
    if report.pulled + report.pushed > 0 {
        log::info!("library in step: {} in, {} out", report.pulled, report.pushed);
    }
    // Numbers from another device count too: the statistics page should show them.
    if report.pulled + report.stats_pulled > 0 {
        (inner.on_pulled)();
    }
    Ok(report)
}

fn retry_after(failures: u32) -> Duration {
    FIRST_RETRY.saturating_mul(1 << failures.saturating_sub(1).min(8)).min(LONGEST_RETRY)
}

async fn run(inner: Arc<Inner>) {
    let mut failures = 0;
    loop {
        match round(&inner).await {
            Ok(_) => failures = 0,
            Err(error) => {
                failures += 1;
                log::warn!("library sync failed: {error}");
            }
        }
        let wait = if failures == 0 { EVERY } else { retry_after(failures) };
        if tokio::time::timeout(wait, inner.nudge.notified()).await.is_ok() {
            tokio::time::sleep(SETTLE).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn items_cross_the_wire_unchanged() {
        let items = [
            LibraryItem {
                kind: LibraryKind::Transform,
                id: "custom-1".into(),
                updated_at: 10,
                data: Some(LibraryData::Transform { name: "Qisqa".into(), digit: Some(4), prompt: "Qisqaroq".into() }),
            },
            LibraryItem {
                kind: LibraryKind::Transform,
                id: "custom-2".into(),
                updated_at: 11,
                data: Some(LibraryData::Transform { name: "Ingliz".into(), digit: None, prompt: "Inglizcha".into() }),
            },
            LibraryItem {
                kind: LibraryKind::Term,
                id: "payme".into(),
                updated_at: 5,
                data: Some(LibraryData::Term { term: "Payme".into(), sounds_like: vec!["peymi".into()], learned: true }),
            },
            LibraryItem {
                kind: LibraryKind::Snippet,
                id: "manzil".into(),
                updated_at: 6,
                data: Some(LibraryData::Snippet { trigger: "manzil".into(), body: "Toshkent".into() }),
            },
            LibraryItem {
                kind: LibraryKind::Note,
                id: "8f14e45f-ceea-467a-9b36-111111111111".into(),
                updated_at: 7,
                data: Some(LibraryData::Note { body: "non".into(), created_at: 3 }),
            },
            LibraryItem {
                kind: LibraryKind::Setting,
                id: "script".into(),
                updated_at: 8,
                data: Some(LibraryData::Setting { value: "cyrillic".into() }),
            },
            LibraryItem { kind: LibraryKind::Note, id: "8f14e45f-ceea-467a-9b36-111111111111".into(), updated_at: 9, data: None },
        ];
        for item in items {
            assert_eq!(from_wire(&to_wire(&item)), Some(item));
        }
        assert_eq!(
            to_wire(&LibraryItem { kind: LibraryKind::Term, id: "a".into(), updated_at: 1, data: None }),
            json!({ "kind": "term", "id": "a", "updatedAt": 1 })
        );
    }

    #[test]
    fn something_unknown_from_a_newer_backend_is_skipped() {
        assert_eq!(from_wire(&json!({ "kind": "macro", "id": "x", "updatedAt": 1 })), None);
        assert_eq!(from_wire(&json!({ "kind": "term", "id": "x", "updatedAt": 1, "data": { "nonsense": true } })), None);
    }

    #[test]
    fn what_the_backend_would_refuse_is_trimmed_or_kept_back() {
        let word = |forms: Vec<String>| LibraryItem {
            kind: LibraryKind::Term,
            id: "payme".into(),
            updated_at: 1,
            data: Some(LibraryData::Term { term: "Payme".into(), sounds_like: forms, learned: false }),
        };
        let trimmed = fit(&word(vec!["peymi".into(), "x".repeat(65)])).unwrap();
        assert_eq!(trimmed, word(vec!["peymi".into()]));
        // An emoji is two units for the backend, so 2 001 of them are too many for a snippet.
        let snippet = LibraryItem {
            kind: LibraryKind::Snippet,
            id: "s".into(),
            updated_at: 1,
            data: Some(LibraryData::Snippet { trigger: "s".into(), body: "😀".repeat(2_001) }),
        };
        assert_eq!(fit(&snippet), None);
        let deleted = LibraryItem { kind: LibraryKind::Note, id: "n".into(), updated_at: 1, data: None };
        assert_eq!(fit(&deleted), Some(deleted));
    }

    #[test]
    fn retries_wait_longer_each_time_up_to_a_limit() {
        assert_eq!(retry_after(1), FIRST_RETRY);
        assert_eq!(retry_after(2), FIRST_RETRY * 2);
        assert_eq!(retry_after(30), LONGEST_RETRY);
    }
}
