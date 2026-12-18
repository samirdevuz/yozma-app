//! The person's own words, snippets, notes and settings, which follow the account from device to
//! device. The dictation history never does. The local store keeps them and remembers what changed;
//! `yozma-cloud` carries the changes to and from the backend.

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LibraryKind {
    Term,
    Snippet,
    Note,
    Setting,
    Transform,
}

impl LibraryKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Term => "term",
            Self::Snippet => "snippet",
            Self::Note => "note",
            Self::Setting => "setting",
            Self::Transform => "transform",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        [Self::Term, Self::Snippet, Self::Note, Self::Setting, Self::Transform].into_iter().find(|kind| kind.as_str() == value)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LibraryData {
    /// `learned` when Yozma picked it up from a correction rather than the person typing it.
    Term {
        term: String,
        sounds_like: Vec<String>,
        learned: bool,
    },
    Snippet {
        trigger: String,
        body: String,
    },
    /// `created_at` in milliseconds since 1970.
    Note {
        body: String,
        created_at: i64,
    },
    Setting {
        value: String,
    },
    /// One of the person's own transforms; `digit` is the key in Win+Alt+digit.
    Transform {
        name: String,
        digit: Option<u8>,
        prompt: String,
    },
}

/// One item as it travels. The id is the word's or trigger's normal form, a note's uuid, or a
/// setting's name. `data` is `None` for a delete.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LibraryItem {
    pub kind: LibraryKind,
    pub id: String,
    /// Milliseconds since 1970, by the clock of the device that made the change. The later wins.
    pub updated_at: i64,
    pub data: Option<LibraryData>,
}

/// Where this device stands with the backend.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct LibraryCursor {
    /// The account the lists were last in step with. `None` before the first sync.
    pub account: Option<String>,
    /// The backend's position after the last change taken in.
    pub cursor: u64,
}

/// Which of the two kinds of statistics a row belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum StatKind {
    /// One hour, counted from 1970 in UTC; `bucket` is that number.
    Hour,
    /// One broad category of program, such as `email`; `bucket` is its name.
    App,
}

impl StatKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Hour => "hour",
            Self::App => "app",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        [Self::Hour, Self::App].into_iter().find(|kind| kind.as_str() == value)
    }
}

/// The numbers one device has counted in one bucket, ever: never text. Sent whole rather than as
/// a difference, so sending the same row twice changes nothing. For an app category only `words`
/// is counted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatRow {
    pub kind: StatKind,
    pub bucket: String,
    pub words: u64,
    pub speaking_ms: u64,
    pub fixes: u64,
    pub dictionary_fixes: u64,
}

/// A row counted on another device of the same account.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteStat {
    pub device: String,
    pub row: StatRow,
}

/// What the local store does for syncing. Every call is quick and local.
pub trait LibraryStore: Send + Sync {
    fn library_cursor(&self) -> LibraryCursor;
    fn set_library_cursor(&self, cursor: u64);
    /// Another account on this device. The first one ever takes everything already here. After
    /// that each account keeps its own: what belonged to the one before is put aside on this
    /// device, changes not sent yet included, and comes back when that account does. Nothing is
    /// deleted. Starts reading the new account from the beginning.
    fn adopt_account(&self, account: &str);
    /// Changes made here that the backend has not confirmed, oldest first.
    fn pending(&self, limit: usize) -> Vec<LibraryItem>;
    /// The backend has these. One changed again meanwhile stays pending.
    fn mark_sent(&self, items: &[LibraryItem]);
    /// Changes from the backend. Each is taken only if it is newer than what is here. Returns
    /// whether any setting changed, so whoever runs on them can read them again. All or nothing:
    /// after an error the same changes are asked for again.
    fn apply(&self, items: &[LibraryItem]) -> Result<bool, String>;

    /// This installation's own name for its statistics, the same for every account. `None` when
    /// the store keeps no statistics, and then none travel.
    fn stats_device(&self) -> Option<String> {
        None
    }
    /// Rows of the account signed in here that changed since the backend last confirmed them.
    fn pending_stats(&self, _limit: usize) -> Vec<StatRow> {
        Vec::new()
    }
    /// The backend has these. A row counted again meanwhile stays pending.
    fn mark_stats_sent(&self, _rows: &[StatRow]) {}
    /// Where reading the other devices' rows of `account` got to.
    fn stats_cursor(&self, _account: &str) -> u64 {
        0
    }
    /// Rows from the other devices of `account`, each replacing what was known of that device's
    /// bucket, and the position to ask from next time.
    fn apply_stats(&self, _account: &str, _rows: &[RemoteStat], _cursor: u64) -> Result<(), String> {
        Ok(())
    }
    /// How many words of their own the account's plan lets someone keep in the dictionary, as the
    /// backend says. `None` is no limit, which is also what a backend that says nothing means.
    fn set_dictionary_cap(&self, _cap: Option<u32>) {}
}
