//! The dictation history on every device of a Plus or Pro account, sealed on the devices
//! (docs/api/plus-contract.md §4 in the server's repository). The server keeps only ciphertext:
//! it can neither read the history nor open the key it was sealed with.
//!
//! Turning it on makes this device's key pair. The first device of the account then makes the
//! sync key and a recovery code, shown once. Every later device waits until one that has the key
//! approves it, after the person checks both show the same six digits, or until the person types
//! the recovery code on it.

pub mod api;
pub mod crypto;

use crate::client::{Cloud, CloudError, ErrorKind};
use api::{HistoryUsage, PendingDevice, WireItem};
use crypto::{CryptoError, DeviceKey, RecoveryCode, SyncKey, approval_code, seal_for_device};
use serde::{Deserialize, Serialize};
use yozma_core::history_sync::{HistoryEntry, HistoryStore, SyncSecret, SyncedEntry};

/// Version 1 of the key: rotation is not in this version of the contract.
const KEY_VERSION: u32 = 1;
/// The backend takes at most this many in one push.
const PUSH_ITEMS: usize = 200;
/// Under the backend's 2 MB for one push, with room for the JSON around the blobs.
const PUSH_BYTES: usize = 1_500_000;
/// A store that cannot note what was sent must not keep one round going for ever.
const MAX_PUSHES: usize = 100;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HistorySyncError {
    Cloud(CloudError),
    /// The plan does not include the history sync.
    NotOnPlan,
    /// This device does not have the key yet.
    NoKey,
    /// The recovery code typed is not the account's.
    WrongCode,
    /// The account's history is as big as the plan allows.
    Full,
    Store(String),
}

impl From<CloudError> for HistorySyncError {
    fn from(error: CloudError) -> Self {
        match error.kind {
            ErrorKind::PlanRequired => Self::NotOnPlan,
            _ => Self::Cloud(error),
        }
    }
}

impl std::fmt::Display for HistorySyncError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Cloud(error) => write!(f, "{error}"),
            Self::NotOnPlan => f.write_str("the plan does not include the history sync"),
            Self::NoKey => f.write_str("this device does not have the sync key yet"),
            Self::WrongCode => f.write_str("the recovery code does not open the key"),
            Self::Full => f.write_str("the account's history is full"),
            Self::Store(error) => write!(f, "the local history: {error}"),
        }
    }
}

/// Where the sync stands for this device.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HistorySync {
    /// The plan does not include it.
    NotOnPlan,
    /// Not turned on here.
    Off,
    /// On here, waiting for a device with the key to approve this one. Both show `code`.
    WaitingForApproval { code: String },
    /// This device has the key and syncs.
    On(SyncDetails),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyncDetails {
    /// Devices waiting for this one to approve them, each with the digits it shows.
    pub waiting: Vec<WaitingDevice>,
    /// The account has a recovery code.
    pub recovery: bool,
    pub usage: HistoryUsage,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WaitingDevice {
    pub device_id: String,
    pub platform: String,
    pub code: String,
    pub registered_at: u64,
    /// Needed to seal the key for it; checked against `code` again at approval.
    pub public_key: String,
}

impl From<PendingDevice> for WaitingDevice {
    fn from(device: PendingDevice) -> Self {
        Self {
            code: approval_code(&device.public_key).unwrap_or_default(),
            device_id: device.device_id,
            platform: device.platform,
            registered_at: device.registered_at,
            public_key: device.public_key,
        }
    }
}

/// What turning it on did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TurnedOn {
    /// This was the account's first device: the key is made, and this is the recovery code, to
    /// show once and never keep.
    First { recovery_code: String },
    /// Another device made the key before; this one already had it, or got it now.
    Joined,
    /// Another device has the key and has to approve this one, or the recovery code typed here.
    WaitingForApproval { code: String },
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct WireEntry {
    text: String,
    created_at: u64,
    #[serde(default)]
    app: String,
    #[serde(default)]
    words: u32,
    #[serde(default)]
    language: String,
    #[serde(default)]
    duration_ms: u64,
}

impl From<&HistoryEntry> for WireEntry {
    fn from(entry: &HistoryEntry) -> Self {
        Self {
            text: entry.text.clone(),
            created_at: entry.created_at,
            app: entry.app.clone(),
            words: entry.words,
            language: entry.language.clone(),
            duration_ms: entry.duration_ms,
        }
    }
}

impl From<WireEntry> for HistoryEntry {
    fn from(wire: WireEntry) -> Self {
        Self {
            text: wire.text,
            created_at: wire.created_at,
            app: wire.app,
            words: wire.words,
            language: wire.language,
            duration_ms: wire.duration_ms,
        }
    }
}

fn device_key(store: &dyn HistoryStore, account: &str) -> DeviceKey {
    if let Some(bytes) = store.sync_secret(account, SyncSecret::Device) {
        return DeviceKey::from_bytes(bytes);
    }
    let key = DeviceKey::generate();
    store.set_sync_secret(account, SyncSecret::Device, Some(*key.as_bytes()));
    key
}

fn sync_key(store: &dyn HistoryStore, account: &str) -> Option<SyncKey> {
    store.sync_secret(account, SyncSecret::History).map(SyncKey::from_bytes)
}

/// Where things stand, for the settings to show. Asks the backend.
pub async fn history_status(cloud: &Cloud, store: &dyn HistoryStore) -> Result<HistorySync, HistorySyncError> {
    let state = cloud.sync_state().await?;
    if !state.allowed {
        return Ok(HistorySync::NotOnPlan);
    }
    let identity = cloud.identity().await?;
    let Some(device) = store.sync_secret(&identity.account, SyncSecret::Device).map(DeviceKey::from_bytes) else {
        return Ok(HistorySync::Off);
    };
    // The account started over elsewhere: the key here is no more, and this device is off until
    // the person turns it on again, which makes the new key.
    if state.key_version.is_none() {
        turn_off_here(store, &identity.account);
        return Ok(HistorySync::Off);
    }
    // Signed in again, which makes a new device on the backend. With the key still here it only
    // has to say its public key again; without it, it is off.
    if !state.device.registered {
        if sync_key(store, &identity.account).is_none() {
            turn_off_here(store, &identity.account);
            return Ok(HistorySync::Off);
        }
        cloud.register_sync_device(&device.public_key()).await?;
    }
    if sync_key(store, &identity.account).is_none() {
        if !state.device.has_envelope {
            return Ok(HistorySync::WaitingForApproval { code: own_code(&device) });
        }
        // Approved since the last look: the key is waiting in its envelope.
        take_envelope(cloud, store, &device).await?;
    }
    Ok(HistorySync::On(SyncDetails {
        waiting: state.pending.into_iter().map(WaitingDevice::from).collect(),
        recovery: state.recovery,
        usage: state.usage,
    }))
}

fn own_code(device: &DeviceKey) -> String {
    approval_code(&device.public_key()).unwrap_or_default()
}

async fn take_envelope(cloud: &Cloud, store: &dyn HistoryStore, device: &DeviceKey) -> Result<bool, HistorySyncError> {
    let Some(sealed) = cloud.sync_envelope().await? else {
        return Ok(false);
    };
    let identity = cloud.identity().await?;
    let key = device
        .open_sync_key(&sealed.envelope, &identity.account, &identity.device, sealed.key_version)
        .map_err(|error| HistorySyncError::Store(format!("the envelope for this device: {error}")))?;
    store.set_sync_secret(&identity.account, SyncSecret::History, Some(*key.as_bytes()));
    Ok(true)
}

/// Turns the sync on here. Slow on the first device of an account: the recovery code is
/// stretched on purpose, about a second.
pub async fn turn_on(cloud: &Cloud, store: &dyn HistoryStore) -> Result<TurnedOn, HistorySyncError> {
    let state = cloud.sync_state().await?;
    if !state.allowed {
        return Err(HistorySyncError::NotOnPlan);
    }
    let identity = cloud.identity().await?;
    let device = device_key(store, &identity.account);
    cloud.register_sync_device(&device.public_key()).await?;
    if state.key_version.is_none() {
        let key = SyncKey::generate();
        let code = RecoveryCode::generate();
        let envelope = seal_for_device(&key, &device.public_key(), &identity.account, &identity.device, KEY_VERSION)
            .map_err(|error| HistorySyncError::Store(error.to_string()))?;
        let (recovery, kdf) = code.seal_sync_key(&key, &identity.account, KEY_VERSION);
        match cloud.create_sync_key(&envelope, Some((&recovery, &kdf))).await {
            Ok(()) => {
                store.set_sync_secret(&identity.account, SyncSecret::History, Some(*key.as_bytes()));
                return Ok(TurnedOn::First { recovery_code: code.display() });
            }
            // Another device of the account was first, a moment ago: this one joins it.
            Err(error) if error.kind == ErrorKind::Conflict => {}
            Err(error) => return Err(error.into()),
        }
    }
    if sync_key(store, &identity.account).is_some() || take_envelope(cloud, store, &device).await? {
        return Ok(TurnedOn::Joined);
    }
    Ok(TurnedOn::WaitingForApproval { code: own_code(&device) })
}

/// Hands the key to a device waiting for it. `code` is what the person saw on that device; it
/// is checked against the device's key here too, so a key slipped in by anyone else is refused.
pub async fn approve(cloud: &Cloud, store: &dyn HistoryStore, device: &WaitingDevice, code: &str) -> Result<(), HistorySyncError> {
    let identity = cloud.identity().await?;
    let key = sync_key(store, &identity.account).ok_or(HistorySyncError::NoKey)?;
    if approval_code(&device.public_key).as_deref() != Some(code.trim()) {
        return Err(HistorySyncError::WrongCode);
    }
    let envelope = seal_for_device(&key, &device.public_key, &identity.account, &device.device_id, KEY_VERSION)
        .map_err(|error| HistorySyncError::Store(error.to_string()))?;
    cloud.approve_sync_device(&device.device_id, KEY_VERSION, &envelope).await?;
    Ok(())
}

/// The recovery code typed on a device without the key. Slow on purpose, about a second.
pub async fn recover(cloud: &Cloud, store: &dyn HistoryStore, typed: &str) -> Result<(), HistorySyncError> {
    let code = RecoveryCode::parse(typed).ok_or(HistorySyncError::WrongCode)?;
    let sealed = cloud.sync_recovery().await?.ok_or(HistorySyncError::NoKey)?;
    let identity = cloud.identity().await?;
    let key = code.open_sync_key(&sealed.envelope, &sealed.kdf, &identity.account, sealed.key_version).map_err(|error| match error {
        CryptoError::WrongKey => HistorySyncError::WrongCode,
        CryptoError::Malformed => HistorySyncError::Store("the recovery envelope is not one this version reads".into()),
    })?;
    store.set_sync_secret(&identity.account, SyncSecret::History, Some(*key.as_bytes()));
    Ok(())
}

/// A new recovery code in place of the old, which stops working. Shown once.
pub async fn new_recovery_code(cloud: &Cloud, store: &dyn HistoryStore) -> Result<String, HistorySyncError> {
    let identity = cloud.identity().await?;
    let key = sync_key(store, &identity.account).ok_or(HistorySyncError::NoKey)?;
    let code = RecoveryCode::generate();
    let (envelope, kdf) = code.seal_sync_key(&key, &identity.account, KEY_VERSION);
    cloud.set_sync_recovery(KEY_VERSION, &envelope, &kdf).await?;
    Ok(code.display())
}

/// Stops the sync on this device. The history here stays, and so does the account's.
pub fn turn_off_here(store: &dyn HistoryStore, account: &str) {
    store.set_sync_secret(account, SyncSecret::History, None);
    store.set_sync_secret(account, SyncSecret::Device, None);
}

/// The same, for whoever is signed in.
pub async fn turn_off(cloud: &Cloud, store: &dyn HistoryStore) -> Result<(), HistorySyncError> {
    let identity = cloud.identity().await?;
    turn_off_here(store, &identity.account);
    Ok(())
}

/// Every device and the recovery code lost: the account's key and its synced history go, for
/// all devices. The history on each device stays there.
pub async fn start_over(cloud: &Cloud, store: &dyn HistoryStore) -> Result<(), HistorySyncError> {
    let identity = cloud.identity().await?;
    cloud.reset_sync().await?;
    turn_off_here(store, &identity.account);
    Ok(())
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct HistoryReport {
    pub pulled: usize,
    pub pushed: usize,
    /// Items that did not open: sealed with another key, or damaged. Skipped.
    pub unreadable: usize,
}

/// One round: takes in first, so a newer change from elsewhere is not overwritten, then sends.
/// Does nothing on a device without the key.
pub async fn sync_history(cloud: &Cloud, store: &dyn HistoryStore) -> Result<HistoryReport, HistorySyncError> {
    let identity = cloud.identity().await?;
    let key = sync_key(store, &identity.account).ok_or(HistorySyncError::NoKey)?;
    let mut report = HistoryReport::default();
    let mut state = store.history_cursor();
    let mut since = state.cursor;
    let account = loop {
        let page = cloud.pull_history(since).await?;
        if state.account.as_deref() != Some(page.account.as_str()) {
            // Another account signed in here, or the first round: read it from the beginning.
            state.account = Some(page.account.clone());
            if since != 0 {
                since = 0;
                continue;
            }
        }
        let mut entries = Vec::with_capacity(page.items.len());
        for item in &page.items {
            match open_item(&key, &page.account, item) {
                Some(entry) => entries.push(entry),
                None => report.unreadable += 1,
            }
        }
        report.pulled += store.apply_history(&page.account, &entries).map_err(HistorySyncError::Store)?;
        store.set_history_cursor(&page.account, page.cursor);
        since = page.cursor;
        if !page.more {
            break page.account;
        }
    };

    for _ in 0..MAX_PUSHES {
        let pending = store.pending_history(&account, PUSH_ITEMS);
        if pending.is_empty() {
            break;
        }
        let (batch, wire) = sealed_batch(&key, &account, &pending);
        match cloud.push_history(&wire).await {
            Ok(_) => {}
            Err(error) if error.kind == ErrorKind::QuotaExceeded => return Err(HistorySyncError::Full),
            Err(error) => return Err(error.into()),
        }
        store.mark_history_sent(batch);
        report.pushed += batch.len();
    }
    Ok(report)
}

fn open_item(key: &SyncKey, account: &str, item: &WireItem) -> Option<SyncedEntry> {
    let entry = match &item.blob {
        None => None,
        Some(blob) => {
            let plain = key.open_item(account, &item.id, item.key_version, blob).ok()?;
            Some(serde_json::from_slice::<WireEntry>(&plain).ok()?.into())
        }
    };
    Some(SyncedEntry { id: item.id.clone(), updated_at: item.updated_at, entry })
}

/// As many of `pending` as fit in one push, sealed.
fn sealed_batch<'a>(key: &SyncKey, account: &str, pending: &'a [SyncedEntry]) -> (&'a [SyncedEntry], Vec<WireItem>) {
    let mut wire = Vec::new();
    let mut bytes = 0usize;
    for item in pending {
        let blob = item.entry.as_ref().map(|entry| {
            let plain = serde_json::to_vec(&WireEntry::from(entry)).unwrap_or_default();
            key.seal_item(account, &item.id, KEY_VERSION, &plain)
        });
        let size = blob.as_ref().map_or(0, String::len) + 120;
        if !wire.is_empty() && bytes + size > PUSH_BYTES {
            break;
        }
        bytes += size;
        wire.push(WireItem { id: item.id.clone(), updated_at: item.updated_at, key_version: KEY_VERSION, blob });
    }
    (&pending[..wire.len()], wire)
}

/// How often the history goes round on its own. A screen that shows it asks for a round sooner.
const EVERY: std::time::Duration = std::time::Duration::from_secs(5 * 60);
/// After a nudge, for the next few changes to join the same round.
const SETTLE: std::time::Duration = std::time::Duration::from_secs(5);

/// Keeps the history in step in the background while the sync is on here, and runs the steps
/// the settings ask for one at a time, so a round never meets a key that is changing.
#[derive(Clone)]
pub struct HistorySyncRunner(std::sync::Arc<Runner>);

struct Runner {
    cloud: std::sync::Arc<Cloud>,
    store: std::sync::Arc<dyn HistoryStore>,
    nudge: tokio::sync::Notify,
    alone: tokio::sync::Mutex<()>,
    on_pulled: Box<dyn Fn() + Send + Sync>,
}

impl HistorySyncRunner {
    /// `on_pulled` runs after dictations came from another device, for the history to show them.
    pub fn start(
        runtime: &tokio::runtime::Handle,
        cloud: std::sync::Arc<Cloud>,
        store: std::sync::Arc<dyn HistoryStore>,
        on_pulled: impl Fn() + Send + Sync + 'static,
    ) -> Self {
        let runner = Self(std::sync::Arc::new(Runner {
            cloud,
            store,
            nudge: tokio::sync::Notify::new(),
            alone: tokio::sync::Mutex::new(()),
            on_pulled: Box::new(on_pulled),
        }));
        let looping = runner.0.clone();
        runtime.spawn(async move {
            loop {
                if let Err(error) = round(&looping).await {
                    log::warn!("history sync failed: {error}");
                }
                if tokio::time::timeout(EVERY, looping.nudge.notified()).await.is_ok() {
                    tokio::time::sleep(SETTLE).await;
                }
            }
        });
        runner
    }

    /// A new dictation, or the history screen opened: a round soon rather than in minutes.
    pub fn nudge(&self) {
        self.0.nudge.notify_one();
    }

    pub async fn status(&self) -> Result<HistorySync, HistorySyncError> {
        let _alone = self.0.alone.lock().await;
        history_status(&self.0.cloud, self.0.store.as_ref()).await
    }

    pub async fn turn_on(&self) -> Result<TurnedOn, HistorySyncError> {
        let turned = {
            let _alone = self.0.alone.lock().await;
            turn_on(&self.0.cloud, self.0.store.as_ref()).await?
        };
        self.nudge();
        Ok(turned)
    }

    pub async fn approve(&self, device: &WaitingDevice, code: &str) -> Result<(), HistorySyncError> {
        let _alone = self.0.alone.lock().await;
        approve(&self.0.cloud, self.0.store.as_ref(), device, code).await
    }

    pub async fn recover(&self, typed: &str) -> Result<(), HistorySyncError> {
        {
            let _alone = self.0.alone.lock().await;
            recover(&self.0.cloud, self.0.store.as_ref(), typed).await?;
        }
        self.nudge();
        Ok(())
    }

    pub async fn new_recovery_code(&self) -> Result<String, HistorySyncError> {
        let _alone = self.0.alone.lock().await;
        new_recovery_code(&self.0.cloud, self.0.store.as_ref()).await
    }

    pub async fn turn_off(&self) -> Result<(), HistorySyncError> {
        let _alone = self.0.alone.lock().await;
        turn_off(&self.0.cloud, self.0.store.as_ref()).await
    }

    pub async fn start_over(&self) -> Result<(), HistorySyncError> {
        let _alone = self.0.alone.lock().await;
        start_over(&self.0.cloud, self.0.store.as_ref()).await
    }

    /// One round now, for a screen that shows the result.
    pub async fn now(&self) -> Result<HistoryReport, HistorySyncError> {
        round(&self.0).await
    }
}

async fn round(runner: &Runner) -> Result<HistoryReport, HistorySyncError> {
    if !runner.cloud.is_signed_in() {
        return Ok(HistoryReport::default());
    }
    let _alone = runner.alone.lock().await;
    let report = match sync_history(&runner.cloud, runner.store.as_ref()).await {
        // Off here, or waiting to be approved: nothing to do, and nothing wrong.
        Err(HistorySyncError::NoKey | HistorySyncError::NotOnPlan) => return Ok(HistoryReport::default()),
        other => other?,
    };
    if report.pulled + report.pushed > 0 {
        log::info!("history in step: {} in, {} out", report.pulled, report.pushed);
    }
    if report.pulled > 0 {
        (runner.on_pulled)();
    }
    Ok(report)
}
