//! What the dictation history sync needs from the local database. The sealing and the backend
//! are yozma-cloud's; this keeps the core free of both.

/// One dictation as it travels between devices, sealed. Only the devices read it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HistoryEntry {
    pub text: String,
    /// Unix milliseconds, when the dictation started.
    pub created_at: u64,
    /// The kind of app it went to: `chat`, `email` and the like.
    pub app: String,
    pub words: u32,
    /// The language hint it was made with, such as `uz-UZ`.
    pub language: String,
    pub duration_ms: u64,
}

/// A history item by its sync id, a uuid that is not the local row's id. `entry` is `None` for a
/// deletion.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyncedEntry {
    pub id: String,
    pub updated_at: u64,
    pub entry: Option<HistoryEntry>,
}

/// Where reading the account's history got to, and whose it is.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HistoryCursor {
    pub account: Option<String>,
    pub cursor: u64,
}

/// The two keys of the sync, kept sealed on this device by whoever implements the store, for
/// each account apart: another account signed in here never reads the one before's.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SyncSecret {
    /// This device's X25519 secret half.
    Device,
    /// The account's key for its history, once this device has it.
    History,
}

pub trait HistoryStore: Send + Sync {
    fn history_cursor(&self) -> HistoryCursor;
    fn set_history_cursor(&self, account: &str, cursor: u64);
    /// Dictations of `account` this device has not sent yet, and deletions, oldest first. Each
    /// gets its sync id here the first time.
    fn pending_history(&self, account: &str, limit: usize) -> Vec<SyncedEntry>;
    /// The backend has these. One changed again meanwhile stays pending.
    fn mark_history_sent(&self, items: &[SyncedEntry]);
    /// From the account's other devices. Each is taken only if newer than what is here; a
    /// deletion removes the dictation. Returns how many changed anything.
    fn apply_history(&self, account: &str, items: &[SyncedEntry]) -> Result<usize, String>;
    fn sync_secret(&self, account: &str, which: SyncSecret) -> Option<[u8; 32]>;
    /// `None` forgets it.
    fn set_sync_secret(&self, account: &str, which: SyncSecret, value: Option<[u8; 32]>);
}
