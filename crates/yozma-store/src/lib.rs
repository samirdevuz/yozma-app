//! Local SQLite storage. Text and dictionary stay on this machine; audio is never stored. Dictated
//! text is sealed before it is written, see `seal`.
//!
//! Writes go through a dedicated thread, because they happen between a transcript arriving
//! and its text being inserted, and a disk flush must not be felt there.

mod audio_files;
mod history_sync;
mod library;
mod seal;

pub use seal::TextKey;

use rusqlite::{Connection, OptionalExtension, Transaction, params};
use seal::{SEALED_PREFIX, Sealer};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{SystemTime, UNIX_EPOCH};
use yozma_core::Locale;
use yozma_core::ports::SessionStore;
use yozma_core::record::SessionRecord;
use yozma_core::settings::{BAR_X_MAX, BarPosition, Cleanup, Retention, Settings, SttMode};
use yozma_core::transforms::{Transform, builtin_transforms, is_builtin, is_valid_digit};
use yozma_text::{ApostropheStyle, DictionaryEntry, RussianWords, Script, Snippet, TermKind, TextStyle, normalize_term, seed_entries};

/// Whoever the lists here belong to now: the dictations shown are theirs. Before anyone signed
/// in, that is nobody, and the dictations of nobody are shown.
const OF_CURRENT_ACCOUNT: &str = "COALESCE(s.account, '') = COALESCE((SELECT value FROM setting WHERE key = 'library_account'), '')";

/// This device's hours and those the account's other devices reported, as one table.
const ALL_HOURS: &str = "WITH all_hours AS (
    SELECT hour, words, speaking_ms, fixes, dictionary_fixes FROM usage_hour
    UNION ALL
    SELECT CAST(bucket AS INTEGER), words, speaking_ms, fixes, dictionary_fixes FROM usage_remote
     WHERE kind = 'hour' AND account = (SELECT value FROM setting WHERE key = 'library_account'))";
/// The same for the categories of program.
const ALL_APPS: &str = "WITH all_apps AS (
    SELECT category, words FROM usage_app
    UNION ALL
    SELECT bucket, words FROM usage_remote WHERE kind = 'app' AND account = (SELECT value FROM setting WHERE key = 'library_account'))";

/// Long past any reasonable offline stretch; the server no longer remembers such ids anyway.
const USAGE_OUTBOX_KEEP_MS: u64 = 90 * 24 * 60 * 60 * 1_000;
/// Raised whenever the starting dictionary grows, so that existing installations get the new words.
const SEED_VERSION: &str = "1";
const MAX_SOUNDS_LIKE: usize = 20;
const MAX_IMPORTED_WORDS: usize = 5_000;
const MAX_SNIPPET_CHARS: usize = 4_000;
const MAX_TRANSFORM_NAME_CHARS: usize = 40;
const MAX_TRANSFORM_PROMPT_CHARS: usize = 1_000;
/// What sealing a snippet's body is bound to, beside its trigger.
const SNIPPET_KIND: &str = "snippet";
/// What sealing a note's text is bound to, beside the moment it was first written.
const NOTE_KIND: &str = "note";
const MAX_NOTE_CHARS: usize = 20_000;
/// The same speed the Hub compares against.
const TYPING_WORDS_PER_MINUTE: f64 = 40.0;
const MS_PER_HOUR: f64 = 3_600_000.0;
/// Words said before the voice profile opens. Fewer say too little about anyone.
pub const VOICE_PROFILE_WORDS: u64 = 2_000;
/// How many of the latest kept dictations the voice profile reads.
const PROFILE_DICTATIONS: u32 = 1_000;

const MIGRATIONS: &[&str] = &[
    r#"
    CREATE TABLE dictation_session (
        id TEXT PRIMARY KEY,
        state TEXT NOT NULL CHECK (state IN (
            'arming','recording','stopping','transcribing','processing','inserting',
            'done','copied','cancelled','failed')),
        trigger TEXT NOT NULL,
        locale_hint TEXT NOT NULL,
        detected_locales TEXT,
        started_at INTEGER NOT NULL,
        ended_at INTEGER,
        duration_ms INTEGER NOT NULL DEFAULT 0,
        word_count INTEGER NOT NULL DEFAULT 0,
        app_category TEXT NOT NULL,
        stt_provider TEXT NOT NULL,
        stt_model TEXT NOT NULL,
        error_code TEXT,
        mic_open_ms INTEGER,
        stt_ready_ms INTEGER,
        stt_final_ms INTEGER,
        release_to_text_ms INTEGER
    );
    CREATE INDEX dictation_session_started ON dictation_session (started_at DESC);

    CREATE TABLE transcript_draft (
        id INTEGER PRIMARY KEY,
        session_id TEXT NOT NULL REFERENCES dictation_session (id) ON DELETE CASCADE,
        kind TEXT NOT NULL CHECK (kind IN ('raw','normalized','final')),
        text TEXT NOT NULL,
        created_at INTEGER NOT NULL,
        UNIQUE (session_id, kind)
    );

    CREATE TABLE insertion_attempt (
        id TEXT PRIMARY KEY,
        session_id TEXT NOT NULL REFERENCES dictation_session (id) ON DELETE CASCADE,
        method TEXT,
        result TEXT NOT NULL CHECK (result IN ('ok','refused','failed')),
        error_code TEXT,
        at INTEGER NOT NULL
    );
    CREATE INDEX insertion_attempt_session ON insertion_attempt (session_id);

    CREATE TABLE dictionary_entry (
        id INTEGER PRIMARY KEY,
        locale TEXT NOT NULL DEFAULT 'uz',
        term TEXT NOT NULL CHECK (length(term) BETWEEN 1 AND 64),
        term_norm TEXT NOT NULL,
        sounds_like TEXT NOT NULL DEFAULT '',
        source TEXT NOT NULL DEFAULT 'user',
        use_count INTEGER NOT NULL DEFAULT 0,
        created_at INTEGER NOT NULL,
        updated_at INTEGER NOT NULL,
        deleted_at INTEGER,
        UNIQUE (locale, term_norm)
    );

    CREATE TABLE setting (
        key TEXT PRIMARY KEY,
        value TEXT NOT NULL
    );
"#,
    r#"
    -- Dictations the weekly limit has not heard about yet. Numbers only, and apart from the
    -- history, so clearing the history or keeping none does not lose them.
    CREATE TABLE usage_outbox (
        session_id TEXT PRIMARY KEY,
        seconds INTEGER NOT NULL,
        words INTEGER NOT NULL,
        created_at INTEGER NOT NULL
    );
"#,
    r#"
    CREATE TABLE snippet (
        id INTEGER PRIMARY KEY,
        trigger TEXT NOT NULL,
        trigger_norm TEXT NOT NULL UNIQUE,
        body TEXT NOT NULL,
        created_at INTEGER NOT NULL,
        updated_at INTEGER NOT NULL
    );

    -- Only the ones people write. The built-in ones live in the code.
    CREATE TABLE transform (
        key TEXT PRIMARY KEY,
        name TEXT NOT NULL,
        digit INTEGER UNIQUE,
        prompt TEXT NOT NULL,
        created_at INTEGER NOT NULL
    );

    -- Numbers only and apart from the history, so that neither clearing it nor keeping none
    -- takes the statistics with it.
    CREATE TABLE usage_hour (
        hour INTEGER PRIMARY KEY,
        words INTEGER NOT NULL DEFAULT 0,
        speaking_ms INTEGER NOT NULL DEFAULT 0,
        fixes INTEGER NOT NULL DEFAULT 0
    );
    CREATE TABLE usage_app (
        category TEXT PRIMARY KEY,
        words INTEGER NOT NULL DEFAULT 0
    );

    ALTER TABLE dictation_session ADD COLUMN counted INTEGER NOT NULL DEFAULT 0;
    UPDATE dictation_session SET counted = 1 WHERE word_count > 0 AND state IN ('done', 'copied');
    INSERT INTO usage_hour (hour, words, speaking_ms)
        SELECT started_at / 3600000, SUM(word_count), SUM(duration_ms) FROM dictation_session WHERE counted = 1 GROUP BY 1;
    INSERT INTO usage_app (category, words)
        SELECT app_category, SUM(word_count) FROM dictation_session WHERE counted = 1 GROUP BY 1;
"#,
    r#"
    -- Of the fixes, the ones the dictionary made. Nothing before this was told apart.
    ALTER TABLE usage_hour ADD COLUMN dictionary_fixes INTEGER NOT NULL DEFAULT 0;
"#,
    r#"
    -- What people write down for themselves in the Hub. Sealed like dictated text.
    CREATE TABLE note (
        id INTEGER PRIMARY KEY,
        body TEXT NOT NULL,
        created_at INTEGER NOT NULL,
        updated_at INTEGER NOT NULL
    );
"#,
    r#"
    -- What changed here and has not reached the account yet. The words, snippets, notes and
    -- settings follow the account; the history never does. See `library.rs`.
    ALTER TABLE dictionary_entry ADD COLUMN dirty INTEGER NOT NULL DEFAULT 0;
    ALTER TABLE snippet ADD COLUMN dirty INTEGER NOT NULL DEFAULT 0;
    -- Filled in on opening: a note needs an id that is the same on every device.
    ALTER TABLE note ADD COLUMN uid TEXT;
    ALTER TABLE note ADD COLUMN dirty INTEGER NOT NULL DEFAULT 0;
    CREATE UNIQUE INDEX note_uid ON note (uid);
    -- A deleted snippet or note, so that the delete reaches the other devices. Words keep theirs
    -- in `dictionary_entry.deleted_at`.
    CREATE TABLE library_tombstone (
        kind TEXT NOT NULL,
        item_id TEXT NOT NULL,
        deleted_at INTEGER NOT NULL,
        dirty INTEGER NOT NULL DEFAULT 1,
        PRIMARY KEY (kind, item_id)
    );
    -- When each setting that follows the account last changed here.
    CREATE TABLE setting_sync (
        key TEXT PRIMARY KEY,
        updated_at INTEGER NOT NULL,
        dirty INTEGER NOT NULL DEFAULT 1
    );
"#,
    r#"
    -- One's own transforms follow the account too.
    ALTER TABLE transform ADD COLUMN updated_at INTEGER NOT NULL DEFAULT 0;
    ALTER TABLE transform ADD COLUMN dirty INTEGER NOT NULL DEFAULT 0;
    UPDATE transform SET updated_at = created_at;
"#,
    r#"
    -- Each account keeps its own on this device. Nothing here is rebuilt or dropped: the new
    -- columns and tables only add to what was there. See `library.rs`.

    -- Whose each dictation is. What is already here belongs to whoever is signed in now; with
    -- nobody yet, to the first account that signs in.
    ALTER TABLE dictation_session ADD COLUMN account TEXT;
    UPDATE dictation_session SET account = (SELECT value FROM setting WHERE key = 'library_account');
    CREATE INDEX dictation_session_account ON dictation_session (account, started_at DESC);

    -- The statistics follow the account too, as numbers only. A row the account has not seen
    -- yet waits here; everything counted so far has not.
    ALTER TABLE usage_hour ADD COLUMN dirty INTEGER NOT NULL DEFAULT 1;
    ALTER TABLE usage_app ADD COLUMN dirty INTEGER NOT NULL DEFAULT 1;

    -- What the account's other devices counted, as each last said. Shown beside this device's own.
    CREATE TABLE usage_remote (
        account TEXT NOT NULL,
        device TEXT NOT NULL,
        kind TEXT NOT NULL,
        bucket TEXT NOT NULL,
        words INTEGER NOT NULL DEFAULT 0,
        speaking_ms INTEGER NOT NULL DEFAULT 0,
        fixes INTEGER NOT NULL DEFAULT 0,
        dictionary_fixes INTEGER NOT NULL DEFAULT 0,
        PRIMARY KEY (account, device, kind, bucket)
    );
    CREATE TABLE usage_remote_cursor (
        account TEXT PRIMARY KEY,
        cursor INTEGER NOT NULL
    );

    -- An account's own things, put aside while another account is signed in here, unsent changes
    -- included. They go back when that account signs in again. Snippets and notes stay sealed.
    CREATE TABLE stash_dictionary_entry (
        account TEXT NOT NULL,
        locale TEXT NOT NULL,
        term TEXT NOT NULL,
        term_norm TEXT NOT NULL,
        sounds_like TEXT NOT NULL,
        source TEXT NOT NULL,
        use_count INTEGER NOT NULL,
        created_at INTEGER NOT NULL,
        updated_at INTEGER NOT NULL,
        deleted_at INTEGER,
        dirty INTEGER NOT NULL,
        PRIMARY KEY (account, locale, term_norm)
    );
    CREATE TABLE stash_snippet (
        account TEXT NOT NULL,
        trigger TEXT NOT NULL,
        trigger_norm TEXT NOT NULL,
        body TEXT NOT NULL,
        created_at INTEGER NOT NULL,
        updated_at INTEGER NOT NULL,
        dirty INTEGER NOT NULL,
        PRIMARY KEY (account, trigger_norm)
    );
    CREATE TABLE stash_note (
        account TEXT NOT NULL,
        uid TEXT NOT NULL,
        body TEXT NOT NULL,
        created_at INTEGER NOT NULL,
        updated_at INTEGER NOT NULL,
        dirty INTEGER NOT NULL,
        PRIMARY KEY (account, uid)
    );
    CREATE TABLE stash_transform (
        account TEXT NOT NULL,
        key TEXT NOT NULL,
        name TEXT NOT NULL,
        digit INTEGER,
        prompt TEXT NOT NULL,
        created_at INTEGER NOT NULL,
        updated_at INTEGER NOT NULL,
        dirty INTEGER NOT NULL,
        PRIMARY KEY (account, key)
    );
    CREATE TABLE stash_tombstone (
        account TEXT NOT NULL,
        kind TEXT NOT NULL,
        item_id TEXT NOT NULL,
        deleted_at INTEGER NOT NULL,
        dirty INTEGER NOT NULL,
        PRIMARY KEY (account, kind, item_id)
    );
    -- A setting that follows the account: its value, if one was chosen, and where it stood with
    -- the account, if anywhere.
    CREATE TABLE stash_setting (
        account TEXT NOT NULL,
        key TEXT NOT NULL,
        value TEXT,
        updated_at INTEGER,
        dirty INTEGER,
        PRIMARY KEY (account, key)
    );
    CREATE TABLE stash_usage_hour (
        account TEXT NOT NULL,
        hour INTEGER NOT NULL,
        words INTEGER NOT NULL,
        speaking_ms INTEGER NOT NULL,
        fixes INTEGER NOT NULL,
        dictionary_fixes INTEGER NOT NULL,
        dirty INTEGER NOT NULL,
        PRIMARY KEY (account, hour)
    );
    CREATE TABLE stash_usage_app (
        account TEXT NOT NULL,
        category TEXT NOT NULL,
        words INTEGER NOT NULL,
        dirty INTEGER NOT NULL,
        PRIMARY KEY (account, category)
    );
"#,
    r#"
    -- The dictation history on the account's other devices, sealed there (history_sync.rs). Each
    -- dictation gets a sync id, a uuid apart from its local id, the first time it is sent. What
    -- is here already is sent too, once the person turns the sync on.
    ALTER TABLE dictation_session ADD COLUMN sync_id TEXT;
    ALTER TABLE dictation_session ADD COLUMN sync_updated INTEGER NOT NULL DEFAULT 0;
    ALTER TABLE dictation_session ADD COLUMN sync_sent INTEGER NOT NULL DEFAULT 0;
    CREATE UNIQUE INDEX dictation_session_sync ON dictation_session (sync_id) WHERE sync_id IS NOT NULL;

    -- A synced dictation the person deleted here, until the other devices hear of it. What the
    -- retention period removes stays on the other devices: that is this device's choice only.
    CREATE TABLE history_tombstone (
        sync_id TEXT PRIMARY KEY,
        account TEXT NOT NULL,
        updated_at INTEGER NOT NULL,
        sent INTEGER NOT NULL DEFAULT 0
    );
"#,
];

fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |elapsed| elapsed.as_millis() as u64)
}

fn migrate(connection: &mut Connection) -> rusqlite::Result<()> {
    // rusqlite 0.41+ reads and writes no usize: SQLite's integers are 64-bit on every platform.
    let version: i64 = connection.query_row("PRAGMA user_version", [], |row| row.get(0))?;
    for (index, migration) in MIGRATIONS.iter().enumerate().skip(usize::try_from(version).unwrap_or(0)) {
        let transaction = connection.transaction()?;
        transaction.execute_batch(migration)?;
        transaction.pragma_update(None, "user_version", i64::try_from(index + 1).unwrap_or(i64::MAX))?;
        transaction.commit()?;
    }
    Ok(())
}

fn configure(connection: &Connection) -> rusqlite::Result<()> {
    connection.pragma_update(None, "journal_mode", "WAL")?;
    connection.pragma_update(None, "synchronous", "NORMAL")?;
    connection.pragma_update(None, "foreign_keys", "ON")?;
    // Clearing the history has to mean it is gone from the file too.
    connection.pragma_update(None, "secure_delete", "ON")?;
    connection.busy_timeout(std::time::Duration::from_secs(2))
}

/// Text written before there was a key. Safe to run again after being stopped halfway, because
/// each row says whether it is done. Afterwards nothing of the old text may stay in the file.
fn seal_old_drafts(connection: &mut Connection, sealer: &Sealer) -> rusqlite::Result<usize> {
    let transaction = connection.transaction()?;
    let open: Vec<(i64, String, String, String)> = {
        let mut statement = transaction.prepare("SELECT id, session_id, kind, text FROM transcript_draft WHERE text NOT LIKE ?1")?;
        let rows =
            statement.query_map(params![format!("{SEALED_PREFIX}%")], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)))?;
        rows.collect::<Result<_, _>>()?
    };
    for (id, session_id, kind, text) in &open {
        transaction.execute("UPDATE transcript_draft SET text = ?1 WHERE id = ?2", params![sealer.seal(text, session_id, kind), id])?;
    }
    transaction.commit()?;
    if !open.is_empty() {
        connection.execute_batch("VACUUM")?;
        connection.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))?;
    }
    Ok(open.len())
}

/// The 2026 alphabet becomes the default. Someone who still has the 1995 `oʻ gʻ` spelling saved
/// (the old default, written whenever Settings was opened and changed) moves to it once; the
/// plain `o' g'` and Cyrillic choices were deliberate and stay. Everything can be changed back.
fn migrate_alphabet(connection: &Connection) -> rusqlite::Result<()> {
    if get_setting(connection, "alphabet_2026")?.is_some() {
        return Ok(());
    }
    if get_setting(connection, "apostrophe")?.as_deref() == Some("official") {
        connection.execute("DELETE FROM setting WHERE key = 'apostrophe'", [])?;
    }
    connection.execute("INSERT INTO setting (key, value) VALUES ('alphabet_2026', '1')", [])?;
    Ok(())
}

/// New words join; whatever someone deleted or wrote themselves stays as they left it.
fn seed_dictionary(connection: &mut Connection) -> rusqlite::Result<()> {
    if get_setting(connection, "dictionary_seed")?.as_deref() == Some(SEED_VERSION) {
        return Ok(());
    }
    let transaction = connection.transaction()?;
    insert_seed(&transaction)?;
    transaction.execute(
        "INSERT INTO setting (key, value) VALUES ('dictionary_seed', ?1) ON CONFLICT (key) DO UPDATE SET value = ?1",
        params![SEED_VERSION],
    )?;
    transaction.commit()
}

fn personal_word_count(connection: &Connection) -> rusqlite::Result<u32> {
    connection
        .query_row(&format!("SELECT count(*) FROM dictionary_entry WHERE {PERSONAL_WORDS}"), [], |row| row.get::<_, i64>(0))
        .map(count_u32)
}

fn is_personal_word(connection: &Connection, norm: &str) -> rusqlite::Result<bool> {
    let sql = format!("SELECT count(*) FROM dictionary_entry WHERE term_norm = ?1 AND {PERSONAL_WORDS}");
    Ok(connection.query_row(&sql, params![norm], |row| row.get::<_, i64>(0))? > 0)
}

fn count_u32(value: i64) -> u32 {
    u32::try_from(value.max(0)).unwrap_or(u32::MAX)
}

/// The starting dictionary, where its words are missing. Whatever is there already stays.
pub(crate) fn insert_seed(connection: &Connection) -> rusqlite::Result<()> {
    let now = now_ms() as i64;
    let mut insert = connection.prepare(
        "INSERT OR IGNORE INTO dictionary_entry (term, term_norm, sounds_like, source, created_at, updated_at) VALUES (?1, ?2, ?3, ?4, ?5, ?5)",
    )?;
    for (term, sounds_like, kind) in seed_entries() {
        let Ok((term, norm)) = normalize_term(term) else { continue };
        insert.execute(params![term, norm, sounds_like.join("\n"), kind.as_str(), now])?;
    }
    Ok(())
}

/// This installation's name for its own statistics, made once. Never leaves with a dictation.
fn ensure_stats_device(connection: &Connection) -> rusqlite::Result<()> {
    connection
        .execute("INSERT OR IGNORE INTO setting (key, value) VALUES ('stats_device', ?1)", params![uuid::Uuid::new_v4().to_string()])?;
    Ok(())
}

/// Once per dictation, however many times it is saved.
fn count_usage(transaction: &Transaction, record: &SessionRecord) -> rusqlite::Result<()> {
    let first_time =
        transaction.execute("UPDATE dictation_session SET counted = 1 WHERE id = ?1 AND counted = 0", params![record.id])? == 1;
    if first_time {
        transaction.execute(
            "INSERT INTO usage_hour (hour, words, speaking_ms, fixes, dictionary_fixes, dirty) VALUES (?1, ?2, ?3, ?4, ?5, 1)
             ON CONFLICT (hour) DO UPDATE SET words = words + ?2, speaking_ms = speaking_ms + ?3, fixes = fixes + ?4,
                 dictionary_fixes = dictionary_fixes + ?5, dirty = 1",
            params![
                (record.started_at_ms / 3_600_000) as i64,
                record.word_count,
                record.duration_ms as i64,
                record.fixes,
                record.dictionary_fixes
            ],
        )?;
        transaction.execute(
            "INSERT INTO usage_app (category, words, dirty) VALUES (?1, ?2, 1) ON CONFLICT (category) DO UPDATE SET words = words + ?2, dirty = 1",
            params![record.app_category, record.word_count],
        )?;
    }
    Ok(())
}

fn write_record(transaction: &Transaction, record: &SessionRecord, sealer: Option<&Sealer>) -> rusqlite::Result<()> {
    let latency = record.latency;
    // Until the text has been delivered, what is kept is only the text so far: a long dictation
    // is saved after every stretch in case the app dies. After that it never changes here; only
    // a retry or an undo from the history may replace it.
    let delivered: bool = transaction
        .query_row("SELECT state IN ('done', 'copied') FROM dictation_session WHERE id = ?1", params![record.id], |row| row.get(0))
        .optional()?
        .unwrap_or(false);
    transaction.execute(
        "INSERT INTO dictation_session (id, state, trigger, locale_hint, started_at, ended_at, duration_ms, word_count,
             app_category, stt_provider, stt_model, error_code, mic_open_ms, stt_ready_ms, stt_final_ms, release_to_text_ms, account)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16,
             (SELECT value FROM setting WHERE key = 'library_account'))
         ON CONFLICT (id) DO UPDATE SET state = ?2, ended_at = ?6, duration_ms = ?7, word_count = ?8, stt_provider = ?10,
             stt_model = ?11, error_code = ?12, mic_open_ms = ?13, stt_ready_ms = ?14, stt_final_ms = ?15,
             release_to_text_ms = ?16",
        params![
            record.id,
            record.state,
            record.trigger,
            record.locale_hint,
            record.started_at_ms as i64,
            record.ended_at_ms.map(|at| at as i64),
            record.duration_ms as i64,
            record.word_count,
            record.app_category,
            record.stt_provider,
            record.stt_model,
            record.error_code,
            latency.mic_open_ms.map(|ms| ms as i64),
            latency.stt_ready_ms.map(|ms| ms as i64),
            latency.stt_final_ms.map(|ms| ms as i64),
            latency.release_to_text_ms.map(|ms| ms as i64),
        ],
    )?;
    if let Some(sealer) = sealer {
        for (kind, text) in [("raw", &record.raw), ("normalized", &record.normalized), ("final", &record.final_text)] {
            match text {
                Some(text) if delivered => {
                    transaction.execute(
                        "INSERT OR IGNORE INTO transcript_draft (session_id, kind, text, created_at) VALUES (?1, ?2, ?3, ?4)",
                        params![record.id, kind, sealer.seal(text, &record.id, kind), now_ms() as i64],
                    )?;
                }
                Some(text) => {
                    transaction.execute(
                        "INSERT INTO transcript_draft (session_id, kind, text, created_at) VALUES (?1, ?2, ?3, ?4)
                         ON CONFLICT (session_id, kind) DO UPDATE SET text = excluded.text",
                        params![record.id, kind, sealer.seal(text, &record.id, kind), now_ms() as i64],
                    )?;
                }
                // Text so far that was dropped since, as from a password field, goes too.
                None if !delivered => {
                    transaction.execute("DELETE FROM transcript_draft WHERE session_id = ?1 AND kind = ?2", params![record.id, kind])?;
                }
                None => {}
            }
        }
    }
    for attempt in &record.attempts {
        transaction.execute(
            "INSERT OR IGNORE INTO insertion_attempt (id, session_id, method, result, error_code, at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                attempt.id,
                record.id,
                attempt.method.map(|method| method.as_str()),
                attempt.result,
                attempt.error_code,
                attempt.at_ms as i64,
            ],
        )?;
    }
    // Text the person received counts, whether it was inserted or only became ready to copy.
    if matches!(record.state.as_str(), "done" | "copied") && record.word_count > 0 {
        if record.stt_provider != ON_DEVICE {
            transaction.execute(
                "INSERT OR IGNORE INTO usage_outbox (session_id, seconds, words, created_at) VALUES (?1, ?2, ?3, ?4)",
                params![record.id, record.duration_ms.div_ceil(1_000) as i64, record.word_count, now_ms() as i64],
            )?;
        }
        count_usage(transaction, record)?;
    }
    Ok(())
}

fn purge(connection: &Connection, retention: Retention) -> rusqlite::Result<usize> {
    let Some(keep_ms) = retention.keep_ms() else { return Ok(0) };
    let cutoff = now_ms().saturating_sub(keep_ms) as i64;
    connection.execute("DELETE FROM dictation_session WHERE started_at < ?1", params![cutoff])
}

/// Dictations heard on this computer (test builds with on-device speech) cost the backend nothing,
/// so they are not reported to it and never count toward a plan's word limit. They still count in
/// the person's own statistics.
const ON_DEVICE: &str = "tinyasr";

fn purge_usage_outbox(connection: &Connection) -> rusqlite::Result<usize> {
    let cutoff = now_ms().saturating_sub(USAGE_OUTBOX_KEEP_MS) as i64;
    connection.execute("DELETE FROM usage_outbox WHERE created_at < ?1", params![cutoff])
}

fn get_setting(connection: &Connection, key: &str) -> rusqlite::Result<Option<String>> {
    connection.query_row("SELECT value FROM setting WHERE key = ?1", params![key], |row| row.get(0)).optional()
}

fn read_settings(connection: &Connection) -> rusqlite::Result<Settings> {
    let mut settings = Settings::default();
    if let Some(value) = get_setting(connection, "script")? {
        settings.script = if value == "cyrillic" { Script::Cyrillic } else { Script::Latin };
    }
    if let Some(value) = get_setting(connection, "apostrophe")? {
        settings.apostrophe = match value.as_str() {
            "ascii" => ApostropheStyle::Ascii,
            "official" => ApostropheStyle::Official,
            _ => ApostropheStyle::New,
        };
    }
    if let Some(value) = get_setting(connection, "russian_words")? {
        settings.russian_words = if value == "transliterate" { RussianWords::Transliterate } else { RussianWords::KeepCyrillic };
    }
    if let Some(value) = get_setting(connection, "language_hints")? {
        let hints: Vec<String> = value.split(',').map(str::trim).filter(|hint| !hint.is_empty()).map(String::from).collect();
        if !hints.is_empty() {
            settings.language_hints = hints;
        }
    }
    if let Some(mode) = get_setting(connection, "stt_mode")?.as_deref().and_then(SttMode::parse) {
        settings.stt_mode = mode;
    }
    if let Some(locale) = get_setting(connection, "locale")?.as_deref().and_then(Locale::parse) {
        settings.locale = locale;
    }
    if let Some(retention) = get_setting(connection, "retention")?.as_deref().and_then(Retention::parse) {
        settings.retention = retention;
    }
    if let Some(position) = get_setting(connection, "bar_position")?.as_deref().and_then(BarPosition::parse) {
        settings.bar_position = position;
    }
    if let Some(x) = get_setting(connection, "bar_x")?.and_then(|value| value.parse::<u16>().ok()) {
        settings.bar_x = x.min(BAR_X_MAX);
    }
    if let Some(value) = get_setting(connection, "sounds")? {
        settings.sounds = value != "off";
    }
    if let Some(value) = get_setting(connection, "save_audio")? {
        settings.save_audio = value != "off";
    }
    settings.donate_voice = get_setting(connection, "voice_donation")?.as_deref() == Some("on");
    for (key, style) in [
        ("style_personal", &mut settings.style_personal),
        ("style_work", &mut settings.style_work),
        ("style_email", &mut settings.style_email),
        ("style_other", &mut settings.style_other),
    ] {
        if let Some(chosen) = get_setting(connection, key)?.as_deref().and_then(TextStyle::parse) {
            *style = chosen;
        }
    }
    if let Some(value) = get_setting(connection, "style_own")? {
        settings.style_own = value;
    }
    if let Some(cleanup) = get_setting(connection, "cleanup")?.as_deref().and_then(Cleanup::parse) {
        settings.cleanup = cleanup;
    }
    if let Some(value) = get_setting(connection, "transforms_enabled")? {
        settings.transforms_enabled = value != "off";
    }
    if let Some(value) = get_setting(connection, "transform_auto")? {
        settings.transform_auto = value;
    }
    Ok(settings)
}

fn read_dictionary(connection: &Connection) -> rusqlite::Result<Vec<DictionaryEntry>> {
    let mut statement =
        connection.prepare("SELECT term, sounds_like, source FROM dictionary_entry WHERE deleted_at IS NULL ORDER BY term")?;
    let entries = statement.query_map([], |row| {
        let sounds_like: String = row.get(1)?;
        let source: String = row.get(2)?;
        Ok(DictionaryEntry {
            term: row.get(0)?,
            sounds_like: sounds_like.split('\n').filter(|variant| !variant.is_empty()).map(String::from).collect(),
            kind: TermKind::parse(&source),
        })
    })?;
    entries.collect()
}

fn read_transforms(connection: &Connection) -> rusqlite::Result<Vec<Transform>> {
    let mut statement = connection.prepare("SELECT key, name, digit, prompt FROM transform ORDER BY created_at")?;
    let custom = statement.query_map([], |row| {
        Ok(Transform { key: row.get(0)?, name: row.get(1)?, digit: row.get(2)?, prompt: row.get(3)?, custom: true })
    })?;
    let mut all = builtin_transforms();
    for transform in custom {
        all.push(transform?);
    }
    Ok(all)
}

/// One row of the history screen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HistoryRow {
    pub id: String,
    pub state: String,
    /// The audio is on disk, so it can be played, saved to a file or transcribed again.
    pub has_audio: bool,
    /// The text before cleanup or a style changed it, when that differs from what was kept.
    pub original: Option<String>,
    pub started_at_ms: u64,
    pub word_count: u32,
    pub duration_ms: u64,
    pub app_category: String,
    pub error_code: Option<String>,
    pub release_to_text_ms: Option<u64>,
    pub text: Option<String>,
}

/// One dictation with its raw text, for scoring a voice test.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DraftRow {
    pub started_at_ms: u64,
    pub state: String,
    pub provider: String,
    pub error_code: Option<String>,
    pub release_to_text_ms: Option<u64>,
    pub raw: Option<String>,
}

/// Numbers only, for the Hub's home page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsageStats {
    pub words: u64,
    pub speaking_ms: u64,
    /// Local days with a dictation, counted from 1970, newest first.
    pub days: Vec<i64>,
}

/// Everything the statistics page shows. Numbers only.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Insights {
    pub words: u64,
    pub speaking_ms: u64,
    pub fixes: u64,
    /// Of `fixes`, the ones the dictionary made.
    pub dictionary_fixes: u64,
    /// Words said in each local hour of the day, midnight first.
    pub hours: [u64; 24],
    /// Local days counted from 1970 with the words said on them, newest first.
    pub days: Vec<(i64, u64)>,
    /// Broad categories of program with the words dictated into them, most first.
    pub apps: Vec<(String, u64)>,
}

/// What the voice profile reads from the history that is kept, worked out here and kept nowhere.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct VoiceProfile {
    pub text: yozma_text::TextProfile,
    /// The dictionary word put right most often, with the number of dictations.
    pub most_fixed: Option<(String, u32)>,
}

impl Insights {
    /// Against typing the same words, which is what someone would otherwise have done.
    pub fn saved_hours(&self) -> f64 {
        let typing_ms = self.words as f64 / TYPING_WORDS_PER_MINUTE * 60_000.0;
        (typing_ms - self.speaking_ms as f64).max(0.0) / MS_PER_HOUR
    }
}

/// One snippet, as the Hub edits it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnippetRow {
    pub id: i64,
    pub trigger: String,
    pub body: String,
}

/// One note, as the Hub shows it. Times are milliseconds since 1970.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NoteRow {
    pub id: i64,
    pub body: String,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct LatencySummary {
    pub count: u32,
    pub p50_ms: u64,
    pub p95_ms: u64,
}

/// One dictation still to be reported to the weekly limit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnsentUsage {
    pub session_id: String,
    pub seconds: u32,
    pub words: u32,
}

enum Command {
    Save(Box<SessionRecord>),
    Flush(Sender<()>),
    Stop,
}

#[derive(Debug)]
pub enum StoreError {
    Sqlite(rusqlite::Error),
    /// A dictionary term failed validation.
    InvalidTerm,
    /// What the Hub sent cannot be kept, and this says why.
    Invalid(&'static str),
    /// The plan lets this account keep only so many words of its own, and they are all taken.
    DictionaryFull(u32),
}

impl From<rusqlite::Error> for StoreError {
    fn from(error: rusqlite::Error) -> Self {
        Self::Sqlite(error)
    }
}

impl std::fmt::Display for StoreError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Sqlite(error) => write!(f, "database error: {error}"),
            Self::InvalidTerm => write!(f, "invalid dictionary term"),
            Self::Invalid(what) => write!(f, "cannot keep this: {what}"),
            Self::DictionaryFull(limit) => write!(f, "the dictionary holds {limit} words on this plan"),
        }
    }
}

impl std::error::Error for StoreError {}

/// Cheap to clone. The last clone to drop stops the writer thread.
#[derive(Clone)]
pub struct Store {
    writes: Sender<Command>,
    reader: Arc<Mutex<Connection>>,
    /// Without one, no text is kept at all and what is already sealed stays unread.
    sealer: Option<Arc<Sealer>>,
    /// Next to the database: one sealed file of audio per dictation.
    audio_dir: PathBuf,
    /// Told after a change to anything that follows the account, so it can be sent soon.
    library_listener: Arc<Mutex<Option<Listener>>>,
    /// How many words of their own the plan keeps, as the backend last said. `NO_CAP` when it set
    /// none. Only new words are counted against it: whatever is here already keeps working.
    dictionary_cap: Arc<AtomicU32>,
    _writer: Arc<WriterThread>,
}

const NO_CAP: u32 = u32::MAX;

/// Words the person wrote or Yozma learned for them, not the starting list.
const PERSONAL_WORDS: &str = "source IN ('user', 'learned') AND deleted_at IS NULL";

type Listener = Box<dyn Fn() + Send + Sync>;

struct WriterThread {
    writes: Sender<Command>,
    thread: Mutex<Option<JoinHandle<()>>>,
}

impl Drop for WriterThread {
    fn drop(&mut self) {
        let _ = self.writes.send(Command::Stop);
        if let Some(thread) = self.thread.lock().unwrap().take() {
            let _ = thread.join();
        }
    }
}

impl Store {
    /// `None` when the key has nowhere safe to live: dictation works, and nothing is written down.
    pub fn open(path: &Path, key: Option<TextKey>) -> Result<Self, StoreError> {
        let sealer = key.as_ref().map(|key| Arc::new(Sealer::new(key)));
        let mut writer = Connection::open(path)?;
        configure(&writer)?;
        migrate(&mut writer)?;
        seed_dictionary(&mut writer)?;
        migrate_alphabet(&writer)?;
        if let Some(sealer) = &sealer {
            let sealed = seal_old_drafts(&mut writer, sealer)?;
            if sealed > 0 {
                log::info!("sealed {sealed} texts written before there was a key");
            }
        }
        let settings = read_settings(&writer)?;
        let purged = purge(&writer, settings.retention)?;
        if purged > 0 {
            log::info!("removed {purged} sessions past the retention period");
        }
        let audio_dir = path.parent().map_or_else(|| PathBuf::from("audio"), |dir| dir.join("audio"));
        audio_files::sweep(&audio_dir, &writer);
        purge_usage_outbox(&writer)?;
        library::fill_note_uids(&writer)?;
        ensure_stats_device(&writer)?;
        let reader = Connection::open(path)?;
        configure(&reader)?;

        let (writes, commands) = mpsc::channel::<Command>();
        let writer_sealer = sealer.clone();
        let writer_audio_dir = audio_dir.clone();
        let thread = std::thread::Builder::new()
            .name("yozma-db".into())
            .spawn(move || {
                let mut connection = writer;
                while let Ok(command) = commands.recv() {
                    match command {
                        Command::Save(record) => {
                            if let Err(error) = save_now(&mut connection, &record, writer_sealer.as_deref()) {
                                log::error!("could not save session {}: {error}", record.id);
                            } else if let (Some(audio), Some(sealer)) = (&record.audio, writer_sealer.as_deref())
                                && read_settings(&connection)
                                    .is_ok_and(|settings| settings.save_audio && settings.retention != Retention::Never)
                                && let Err(error) = audio_files::write(&writer_audio_dir, sealer, &record.id, &audio.0)
                            {
                                log::warn!("could not keep the audio of session {}: {error}", record.id);
                            }
                            // The app runs for weeks, so opening the database is not enough. With
                            // "never" nothing was written: the row only counts this dictation.
                            if let Ok(settings) = read_settings(&connection)
                                && settings.retention != Retention::Never
                                && let Err(error) = purge(&connection, settings.retention)
                            {
                                log::warn!("could not remove old sessions: {error}");
                            }
                            audio_files::sweep(&writer_audio_dir, &connection);
                        }
                        Command::Flush(done) => {
                            let _ = done.send(());
                        }
                        Command::Stop => break,
                    }
                }
            })
            .expect("spawning the database thread");

        Ok(Self {
            writes: writes.clone(),
            reader: Arc::new(Mutex::new(reader)),
            sealer,
            audio_dir,
            library_listener: Arc::new(Mutex::new(None)),
            dictionary_cap: Arc::new(AtomicU32::new(NO_CAP)),
            _writer: Arc::new(WriterThread { writes, thread: Mutex::new(Some(thread)) }),
        })
    }

    /// Waits until everything sent so far is on disk.
    pub fn flush(&self) {
        let (done, wait) = mpsc::channel();
        if self.writes.send(Command::Flush(done)).is_ok() {
            let _ = wait.recv();
        }
    }

    pub fn set_setting(&self, key: &str, value: &str) -> Result<(), StoreError> {
        self.flush();
        self.reader
            .lock()
            .unwrap()
            .execute("INSERT INTO setting (key, value) VALUES (?1, ?2) ON CONFLICT (key) DO UPDATE SET value = ?2", params![key, value])?;
        if library::is_synced_setting(key) {
            library::touch_setting(&self.reader.lock().unwrap(), key, now_ms() as i64)?;
            self.library_changed();
        }
        // Turning it off means what was kept goes too, not only what comes next.
        if key == "save_audio" && value == "off" {
            audio_files::remove_all(&self.audio_dir);
        }
        Ok(())
    }

    /// A choice only the Hub cares about, such as the theme. The engine never reads these.
    pub fn hub_setting(&self, key: &str) -> Result<Option<String>, StoreError> {
        Ok(get_setting(&self.reader.lock().unwrap(), key)?)
    }

    /// Whoever types a word means that spelling, even of one from the starting list. Saying nothing
    /// about how it sounds leaves what is already known about that.
    pub fn add_term(&self, term: &str, sounds_like: &[String]) -> Result<(), StoreError> {
        let (term, norm) = normalize_term(term).map_err(|_| StoreError::InvalidTerm)?;
        let forms: Vec<&str> = sounds_like.iter().map(|form| form.trim()).filter(|form| !form.is_empty()).take(MAX_SOUNDS_LIKE).collect();
        let now = now_ms() as i64;
        let reader = self.reader.lock().unwrap();
        if let Some(limit) = self.dictionary_cap()
            && !is_personal_word(&reader, &norm)?
            && personal_word_count(&reader)? >= limit
        {
            return Err(StoreError::DictionaryFull(limit));
        }
        reader.execute(
            "INSERT INTO dictionary_entry (term, term_norm, sounds_like, created_at, updated_at, dirty) VALUES (?1, ?2, ?3, ?4, ?4, 1)
             ON CONFLICT (locale, term_norm) DO UPDATE SET term = ?1, source = 'user', updated_at = ?4, deleted_at = NULL, dirty = 1,
                 sounds_like = CASE WHEN ?3 = '' THEN sounds_like ELSE ?3 END",
            params![term, norm, forms.join("\n"), now],
        )?;
        drop(reader);
        self.library_changed();
        Ok(())
    }

    /// What the backend says this account's plan allows. Words already kept are never taken away.
    pub fn set_dictionary_cap(&self, cap: Option<u32>) {
        self.dictionary_cap.store(cap.unwrap_or(NO_CAP), Ordering::Relaxed);
    }

    pub fn dictionary_cap(&self) -> Option<u32> {
        Some(self.dictionary_cap.load(Ordering::Relaxed)).filter(|&cap| cap != NO_CAP)
    }

    /// Words the person wrote or Yozma learned, the ones a plan's limit counts.
    pub fn personal_word_count(&self) -> Result<u32, StoreError> {
        Ok(personal_word_count(&self.reader.lock().unwrap())?)
    }

    /// A word Yozma picked up from someone correcting a dictation, with what was heard instead.
    /// Never overrides a word the person wrote themselves, or one they deleted.
    pub fn learn_term(&self, term: &str, heard: &str) -> Result<bool, StoreError> {
        let (term, norm) = normalize_term(term).map_err(|_| StoreError::InvalidTerm)?;
        let now = now_ms() as i64;
        let reader = self.reader.lock().unwrap();
        // A full dictionary still learns how a word it has sounds, but takes in no new word.
        if let Some(limit) = self.dictionary_cap()
            && personal_word_count(&reader)? >= limit
            && !is_personal_word(&reader, &norm)?
        {
            return Ok(false);
        }
        let added = reader.execute(
            "INSERT INTO dictionary_entry (term, term_norm, sounds_like, source, created_at, updated_at, dirty) VALUES (?1, ?2, ?3, 'learned', ?4, ?4, 1)
             ON CONFLICT (locale, term_norm) DO UPDATE SET sounds_like = CASE WHEN sounds_like = '' THEN ?3 ELSE sounds_like || char(10) || ?3 END, updated_at = ?4, dirty = 1
             WHERE source = 'learned' AND deleted_at IS NULL AND instr(char(10) || sounds_like || char(10), char(10) || ?3 || char(10)) = 0",
            params![term, norm, heard.trim(), now],
        )?;
        drop(reader);
        if added > 0 {
            self.library_changed();
        }
        Ok(added > 0)
    }

    /// The words that came from `learn_term` and are still as learned, for the ✨ in the Hub.
    pub fn learned_terms(&self) -> Result<Vec<String>, StoreError> {
        let reader = self.reader.lock().unwrap();
        let mut statement = reader.prepare("SELECT term FROM dictionary_entry WHERE source = 'learned' AND deleted_at IS NULL")?;
        let rows = statement.query_map([], |row| row.get(0))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Stays in the table as deleted, so that the starting list does not bring it back.
    pub fn delete_term(&self, term: &str) -> Result<(), StoreError> {
        let (_, norm) = normalize_term(term).map_err(|_| StoreError::InvalidTerm)?;
        let now = now_ms() as i64;
        self.reader
            .lock()
            .unwrap()
            .execute("UPDATE dictionary_entry SET deleted_at = ?1, updated_at = ?1, dirty = 1 WHERE term_norm = ?2", params![now, norm])?;
        self.library_changed();
        Ok(())
    }

    /// Returns how many were kept. A bad line in a list someone pasted is no reason to refuse the rest.
    pub fn import_terms(&self, words: &[(String, Vec<String>)]) -> u32 {
        let kept = words.iter().take(MAX_IMPORTED_WORDS).filter(|(term, sounds_like)| self.add_term(term, sounds_like).is_ok());
        kept.count() as u32
    }

    /// A snippet can hold an address or a card number, so its body is sealed like dictated text.
    /// One that the key does not open is left out rather than shown as nothing.
    pub fn snippet_rows(&self) -> Result<Vec<SnippetRow>, StoreError> {
        let Some(sealer) = self.sealer.as_deref() else { return Ok(Vec::new()) };
        let reader = self.reader.lock().unwrap();
        let mut statement = reader.prepare("SELECT id, trigger, trigger_norm, body FROM snippet ORDER BY trigger")?;
        let rows = statement.query_map([], |row| {
            let norm: String = row.get(2)?;
            let stored: String = row.get(3)?;
            Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?, sealer.open(&stored, &norm, SNIPPET_KIND)))
        })?;
        let mut snippets = Vec::new();
        for row in rows {
            let (id, trigger, body) = row?;
            if let Some(body) = body {
                snippets.push(SnippetRow { id, trigger, body });
            }
        }
        Ok(snippets)
    }

    pub fn save_snippet(&self, id: Option<i64>, trigger: &str, body: &str) -> Result<(), StoreError> {
        let (trigger, norm) = normalize_term(trigger).map_err(|_| StoreError::Invalid("the trigger"))?;
        if body.trim().is_empty() || body.chars().count() > MAX_SNIPPET_CHARS {
            return Err(StoreError::Invalid("the body"));
        }
        let sealer = self.sealer.as_deref().ok_or(StoreError::Invalid("there is no key to seal it with"))?;
        let sealed = sealer.seal(body, &norm, SNIPPET_KIND);
        let now = now_ms() as i64;
        {
            let mut reader = self.reader.lock().unwrap();
            let transaction = reader.transaction()?;
            match id {
                Some(id) => {
                    // A new trigger is a new item elsewhere: the old one has to go there too.
                    let old: Option<String> = transaction
                        .query_row("SELECT trigger_norm FROM snippet WHERE id = ?1", params![id], |row| row.get(0))
                        .optional()?;
                    transaction.execute(
                        "UPDATE snippet SET trigger = ?1, trigger_norm = ?2, body = ?3, updated_at = ?4, dirty = 1 WHERE id = ?5",
                        params![trigger, norm, sealed, now, id],
                    )?;
                    if let Some(old) = old.filter(|old| *old != norm) {
                        library::bury(&transaction, library::SNIPPET, &old, now)?;
                    }
                }
                None => {
                    transaction.execute(
                        "INSERT INTO snippet (trigger, trigger_norm, body, created_at, updated_at, dirty) VALUES (?1, ?2, ?3, ?4, ?4, 1)",
                        params![trigger, norm, sealed, now],
                    )?;
                }
            }
            library::unbury(&transaction, library::SNIPPET, &norm)?;
            transaction.commit()?;
        }
        self.library_changed();
        Ok(())
    }

    pub fn delete_snippet(&self, id: i64) -> Result<(), StoreError> {
        {
            let mut reader = self.reader.lock().unwrap();
            let transaction = reader.transaction()?;
            let norm: Option<String> =
                transaction.query_row("SELECT trigger_norm FROM snippet WHERE id = ?1", params![id], |row| row.get(0)).optional()?;
            transaction.execute("DELETE FROM snippet WHERE id = ?1", params![id])?;
            if let Some(norm) = norm {
                library::bury(&transaction, library::SNIPPET, &norm, now_ms() as i64)?;
            }
            transaction.commit()?;
        }
        self.library_changed();
        Ok(())
    }

    /// The latest changed first. A note the key does not open is left out rather than shown empty.
    pub fn note_rows(&self) -> Result<Vec<NoteRow>, StoreError> {
        let Some(sealer) = self.sealer.as_deref() else { return Ok(Vec::new()) };
        let reader = self.reader.lock().unwrap();
        let mut statement = reader.prepare("SELECT id, body, created_at, updated_at FROM note ORDER BY updated_at DESC, id DESC")?;
        let rows = statement.query_map([], |row| {
            let stored: String = row.get(1)?;
            let created_at: i64 = row.get(2)?;
            Ok((row.get::<_, i64>(0)?, sealer.open(&stored, &created_at.to_string(), NOTE_KIND), created_at, row.get::<_, i64>(3)?))
        })?;
        let mut notes = Vec::new();
        for row in rows {
            let (id, body, created_at, updated_at) = row?;
            if let Some(body) = body {
                notes.push(NoteRow { id, body, created_at, updated_at });
            }
        }
        Ok(notes)
    }

    /// `id` is `None` for a new note. Returns the note's id, so the Hub can keep editing the same one.
    pub fn save_note(&self, id: Option<i64>, body: &str) -> Result<i64, StoreError> {
        if body.trim().is_empty() || body.chars().count() > MAX_NOTE_CHARS {
            return Err(StoreError::Invalid("the note"));
        }
        let sealer = self.sealer.as_deref().ok_or(StoreError::Invalid("there is no key to seal it with"))?;
        let now = now_ms() as i64;
        let reader = self.reader.lock().unwrap();
        match id {
            Some(id) => {
                let created_at: i64 = reader
                    .query_row("SELECT created_at FROM note WHERE id = ?1", params![id], |row| row.get(0))
                    .map_err(|_| StoreError::Invalid("no such note"))?;
                let sealed = sealer.seal(body, &created_at.to_string(), NOTE_KIND);
                reader.execute("UPDATE note SET body = ?1, updated_at = ?2, dirty = 1 WHERE id = ?3", params![sealed, now, id])?;
                drop(reader);
                self.library_changed();
                Ok(id)
            }
            None => {
                let sealed = sealer.seal(body, &now.to_string(), NOTE_KIND);
                reader.execute(
                    "INSERT INTO note (body, created_at, updated_at, uid, dirty) VALUES (?1, ?2, ?2, ?3, 1)",
                    params![sealed, now, uuid::Uuid::new_v4().to_string()],
                )?;
                let id = reader.last_insert_rowid();
                drop(reader);
                self.library_changed();
                Ok(id)
            }
        }
    }

    pub fn delete_note(&self, id: i64) -> Result<(), StoreError> {
        {
            let mut reader = self.reader.lock().unwrap();
            let transaction = reader.transaction()?;
            let uid: Option<String> =
                transaction.query_row("SELECT uid FROM note WHERE id = ?1", params![id], |row| row.get(0)).optional()?.flatten();
            transaction.execute("DELETE FROM note WHERE id = ?1", params![id])?;
            if let Some(uid) = uid {
                library::bury(&transaction, library::NOTE, &uid, now_ms() as i64)?;
            }
            transaction.commit()?;
        }
        self.library_changed();
        Ok(())
    }

    /// Called after every change to the words, snippets, notes or account settings.
    pub fn on_library_change(&self, listener: impl Fn() + Send + Sync + 'static) {
        *self.library_listener.lock().unwrap() = Some(Box::new(listener));
    }

    fn library_changed(&self) {
        if let Some(listener) = self.library_listener.lock().unwrap().as_ref() {
            listener();
        }
    }

    /// `key` is `None` for a new one. Built-in transforms cannot be changed, and a digit has one job.
    pub fn save_transform(&self, key: Option<&str>, name: &str, digit: Option<u8>, prompt: &str) -> Result<(), StoreError> {
        let (name, prompt) = (name.trim(), prompt.trim());
        if name.is_empty() || name.chars().count() > MAX_TRANSFORM_NAME_CHARS {
            return Err(StoreError::Invalid("the name"));
        }
        if prompt.is_empty() || prompt.chars().count() > MAX_TRANSFORM_PROMPT_CHARS {
            return Err(StoreError::Invalid("the prompt"));
        }
        if key.is_some_and(is_builtin) {
            return Err(StoreError::Invalid("a built-in transform"));
        }
        if let Some(digit) = digit {
            let taken = builtin_transforms().iter().any(|transform| transform.digit == Some(digit));
            if taken || !is_valid_digit(digit) {
                return Err(StoreError::Invalid("the digit"));
            }
        }
        let now = now_ms() as i64;
        {
            let reader = self.reader.lock().unwrap();
            match key {
                Some(key) => reader.execute(
                    "UPDATE transform SET name = ?1, digit = ?2, prompt = ?3, updated_at = ?4, dirty = 1 WHERE key = ?5",
                    params![name, digit, prompt, now, key],
                )?,
                None => reader.execute(
                    "INSERT INTO transform (key, name, digit, prompt, created_at, updated_at, dirty) VALUES (?1, ?2, ?3, ?4, ?5, ?5, 1)",
                    params![format!("custom-{now}"), name, digit, prompt, now],
                )?,
            };
        }
        self.library_changed();
        Ok(())
    }

    pub fn delete_transform(&self, key: &str) -> Result<(), StoreError> {
        {
            let mut reader = self.reader.lock().unwrap();
            let transaction = reader.transaction()?;
            if transaction.execute("DELETE FROM transform WHERE key = ?1", params![key])? > 0 {
                library::bury(&transaction, library::TRANSFORM, key, now_ms() as i64)?;
            }
            // Nothing may keep running under a name that is gone.
            transaction.execute("UPDATE setting SET value = '' WHERE key = 'transform_auto' AND value = ?1", params![key])?;
            transaction.commit()?;
        }
        self.library_changed();
        Ok(())
    }

    /// Back to the built-in ones alone, here and on the person's other devices.
    pub fn reset_transforms(&self) -> Result<(), StoreError> {
        {
            let mut reader = self.reader.lock().unwrap();
            let transaction = reader.transaction()?;
            transaction
                .execute("UPDATE setting SET value = '' WHERE key = 'transform_auto' AND value IN (SELECT key FROM transform)", [])?;
            let keys: Vec<String> = {
                let mut statement = transaction.prepare("SELECT key FROM transform")?;
                statement.query_map([], |row| row.get(0))?.collect::<Result<_, _>>()?
            };
            let now = now_ms() as i64;
            for key in &keys {
                library::bury(&transaction, library::TRANSFORM, key, now)?;
            }
            transaction.execute("DELETE FROM transform", [])?;
            transaction.commit()?;
        }
        self.library_changed();
        Ok(())
    }

    /// The dictations of whoever is signed in, or of nobody yet. Another account's stay here unseen.
    pub fn history(&self, limit: u32) -> Result<Vec<HistoryRow>, StoreError> {
        self.flush();
        let reader = self.reader.lock().unwrap();
        let mut statement = reader.prepare(&format!(
            "SELECT s.id, s.state, s.started_at, s.word_count, s.app_category, s.error_code, s.release_to_text_ms,
                    (SELECT text FROM transcript_draft d WHERE d.session_id = s.id AND d.kind = 'final'), s.duration_ms,
                    (SELECT text FROM transcript_draft d WHERE d.session_id = s.id AND d.kind = 'normalized')
             FROM dictation_session s WHERE {OF_CURRENT_ACCOUNT} ORDER BY s.started_at DESC LIMIT ?1",
        ))?;
        let sealer = self.sealer.as_deref();
        let rows = statement.query_map(params![limit], |row| {
            let id: String = row.get(0)?;
            let stored: Option<String> = row.get(7)?;
            let text = stored.and_then(|stored| sealer?.open(&stored, &id, "final"));
            let normalized: Option<String> = row.get(9)?;
            let original = normalized
                .and_then(|stored| sealer?.open(&stored, &id, "normalized"))
                .filter(|original| Some(original.trim()) != text.as_deref().map(str::trim));
            Ok(HistoryRow {
                has_audio: audio_files::exists(&self.audio_dir, &id),
                original,
                id,
                state: row.get(1)?,
                started_at_ms: row.get::<_, i64>(2)? as u64,
                word_count: row.get(3)?,
                duration_ms: row.get::<_, i64>(8)? as u64,
                app_category: row.get(4)?,
                error_code: row.get(5)?,
                release_to_text_ms: row.get::<_, Option<i64>>(6)?.map(|ms| ms as u64),
                text,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// For scoring a voice test against the phrases that were read out.
    pub fn drafts_since(&self, since_ms: u64) -> Result<Vec<DraftRow>, StoreError> {
        self.flush();
        let reader = self.reader.lock().unwrap();
        let mut statement = reader.prepare(
            "SELECT s.id, s.started_at, s.state, s.stt_provider, s.error_code, s.release_to_text_ms,
                    (SELECT text FROM transcript_draft d WHERE d.session_id = s.id AND d.kind = 'raw')
             FROM dictation_session s WHERE s.started_at >= ?1 ORDER BY s.started_at",
        )?;
        let sealer = self.sealer.as_deref();
        let rows = statement.query_map(params![since_ms as i64], |row| {
            let id: String = row.get(0)?;
            let stored: Option<String> = row.get(6)?;
            Ok(DraftRow {
                started_at_ms: row.get::<_, i64>(1)? as u64,
                state: row.get(2)?,
                provider: row.get(3)?,
                error_code: row.get(4)?,
                release_to_text_ms: row.get::<_, Option<i64>>(5)?.map(|ms| ms as u64),
                raw: stored.and_then(|stored| sealer?.open(&stored, &id, "raw")),
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    pub fn latency_summary(&self, last: u32) -> Result<LatencySummary, StoreError> {
        self.flush();
        let reader = self.reader.lock().unwrap();
        let mut statement = reader.prepare(
            "SELECT release_to_text_ms FROM dictation_session WHERE release_to_text_ms IS NOT NULL
             ORDER BY started_at DESC LIMIT ?1",
        )?;
        let mut values: Vec<i64> = statement.query_map(params![last], |row| row.get(0))?.collect::<Result<_, _>>()?;
        values.sort_unstable();
        if values.is_empty() {
            return Ok(LatencySummary::default());
        }
        let at = |fraction: f64| values[((values.len() - 1) as f64 * fraction).round() as usize] as u64;
        Ok(LatencySummary { count: values.len() as u32, p50_ms: at(0.5), p95_ms: at(0.95) })
    }

    /// What the Hub shows beside the history. `utc_offset_minutes` is what a browser's
    /// `getTimezoneOffset` says, because a day ends at local midnight.
    pub fn usage_stats(&self, utc_offset_minutes: i32) -> Result<UsageStats, StoreError> {
        let insights = self.insights(utc_offset_minutes)?;
        let days = insights.days.iter().map(|(day, _)| *day).collect();
        Ok(UsageStats { words: insights.words, speaking_ms: insights.speaking_ms, days })
    }

    /// `utc_offset_minutes` as in `usage_stats`. Kept by the hour, so a day can only be off for
    /// someone whose clock is not a whole number of hours from UTC.
    pub fn insights(&self, utc_offset_minutes: i32) -> Result<Insights, StoreError> {
        self.flush();
        let reader = self.reader.lock().unwrap();
        let (words, speaking_ms, fixes, dictionary_fixes): (i64, i64, i64, i64) = reader.query_row(
            &format!(
                "{ALL_HOURS} SELECT COALESCE(SUM(words), 0), COALESCE(SUM(speaking_ms), 0), COALESCE(SUM(fixes), 0), COALESCE(SUM(dictionary_fixes), 0) FROM all_hours"
            ),
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )?;
        let mut hours = [0_u64; 24];
        let mut by_hour = reader.prepare(&format!(
            "{ALL_HOURS} SELECT ((hour - ?1 / 60) % 24 + 24) % 24 AS local, SUM(words) FROM all_hours WHERE words > 0 GROUP BY local",
        ))?;
        for row in by_hour.query_map(params![utc_offset_minutes], |row| Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?)))? {
            let (local, words) = row?;
            hours[local as usize] = words as u64;
        }
        let mut by_day = reader.prepare(&format!(
            "{ALL_HOURS} SELECT (hour * 3600000 - ?1 * 60000) / 86400000 AS day, SUM(words) FROM all_hours WHERE words > 0
             GROUP BY day ORDER BY day DESC LIMIT 400",
        ))?;
        let days = by_day
            .query_map(params![utc_offset_minutes], |row| Ok((row.get(0)?, row.get::<_, i64>(1)? as u64)))?
            .collect::<Result<_, _>>()?;
        let mut by_app = reader.prepare(&format!(
            "{ALL_APPS} SELECT category, SUM(words) AS words FROM all_apps GROUP BY category HAVING SUM(words) > 0 ORDER BY words DESC, category"
        ))?;
        let apps = by_app.query_map([], |row| Ok((row.get(0)?, row.get::<_, i64>(1)? as u64)))?.collect::<Result<_, _>>()?;
        Ok(Insights {
            words: words as u64,
            speaking_ms: speaking_ms as u64,
            fixes: fixes as u64,
            dictionary_fixes: dictionary_fixes as u64,
            hours,
            days,
            apps,
        })
    }

    /// From the latest dictations still in the history, so it is only as long as the history is.
    /// A dictionary word counts as put right where the kept text has it and what was heard did not.
    pub fn voice_profile(&self) -> Result<VoiceProfile, StoreError> {
        self.flush();
        let Some(sealer) = self.sealer.as_deref() else { return Ok(VoiceProfile::default()) };
        let pairs: Vec<(String, Option<String>)> = {
            let reader = self.reader.lock().unwrap();
            let mut statement = reader.prepare(&format!(
                "SELECT s.id, f.text, n.text FROM dictation_session s
                 JOIN transcript_draft f ON f.session_id = s.id AND f.kind = 'final'
                 LEFT JOIN transcript_draft n ON n.session_id = s.id AND n.kind = 'normalized'
                 WHERE s.state IN ('done', 'copied') AND {OF_CURRENT_ACCOUNT} ORDER BY s.started_at DESC LIMIT ?1",
            ))?;
            let rows = statement.query_map(params![PROFILE_DICTATIONS], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?, row.get::<_, Option<String>>(2)?))
            })?;
            let mut pairs = Vec::new();
            for row in rows {
                let (id, sealed_final, sealed_normalized) = row?;
                let Some(text) = sealer.open(&sealed_final, &id, "final") else { continue };
                pairs.push((text, sealed_normalized.and_then(|stored| sealer.open(&stored, &id, "normalized"))));
            }
            pairs
        };
        let terms: Vec<(String, String)> = self.dictionary().into_iter().map(|entry| (entry.term.to_lowercase(), entry.term)).collect();
        let mut fixed: std::collections::HashMap<&str, u32> = std::collections::HashMap::new();
        for (text, heard) in &pairs {
            let Some(heard) = heard else { continue };
            let (text, heard) = (text.to_lowercase(), heard.to_lowercase());
            for (lower, term) in &terms {
                if text.contains(lower.as_str()) && !heard.contains(lower.as_str()) {
                    *fixed.entry(term).or_default() += 1;
                }
            }
        }
        let most_fixed = fixed.into_iter().max_by(|(a, x), (b, y)| x.cmp(y).then(b.cmp(a))).map(|(term, count)| (term.to_string(), count));
        Ok(VoiceProfile { text: yozma_text::text_profile(pairs.iter().map(|(text, _)| text.as_str())), most_fixed })
    }

    /// True once, the first time this is asked after enough words have been said.
    pub fn voice_profile_newly_ready(&self) -> Result<bool, StoreError> {
        self.flush();
        let reader = self.reader.lock().unwrap();
        if get_setting(&reader, "voice_profile_told")?.is_some() {
            return Ok(false);
        }
        let words: i64 = reader.query_row(&format!("{ALL_HOURS} SELECT COALESCE(SUM(words), 0) FROM all_hours"), [], |row| row.get(0))?;
        if (words as u64) < VOICE_PROFILE_WORDS {
            return Ok(false);
        }
        reader.execute("INSERT INTO setting (key, value) VALUES ('voice_profile_told', '1') ON CONFLICT (key) DO NOTHING", [])?;
        Ok(true)
    }

    /// What is past the retention period goes now: when the choice changes, and before showing history.
    pub fn purge_expired(&self) -> Result<(), StoreError> {
        self.flush();
        let reader = self.reader.lock().unwrap();
        let retention = read_settings(&reader)?.retention;
        purge(&reader, retention)?;
        audio_files::sweep(&self.audio_dir, &reader);
        Ok(())
    }

    /// Only the dictations shown: another account's are not this person's to clear.
    pub fn clear_history(&self) -> Result<(), StoreError> {
        self.flush();
        let reader = self.reader.lock().unwrap();
        history_sync::bury(&reader, OF_CURRENT_ACCOUNT, [])?;
        reader.execute(&format!("DELETE FROM dictation_session AS s WHERE {OF_CURRENT_ACCOUNT}"), [])?;
        audio_files::sweep(&self.audio_dir, &reader);
        Ok(())
    }

    /// Whether anyone has dictated on this device, whichever account it was.
    pub fn has_dictated(&self) -> Result<bool, StoreError> {
        self.flush();
        let reader = self.reader.lock().unwrap();
        Ok(reader.query_row("SELECT EXISTS (SELECT 1 FROM dictation_session)", [], |row| row.get(0))?)
    }

    /// A dictation's audio, 16 kHz mono, or `None` when none was kept or it does not open.
    pub fn session_audio(&self, session_id: &str) -> Option<Vec<i16>> {
        self.flush();
        let compressed = audio_files::read(&self.audio_dir, self.sealer.as_deref()?, session_id)?;
        yozma_core::adpcm::decode(&compressed)
    }

    /// One dictation, its text and its audio. The statistics keep its words: they were said.
    pub fn delete_session(&self, session_id: &str) -> Result<(), StoreError> {
        self.flush();
        let reader = self.reader.lock().unwrap();
        history_sync::bury(&reader, "s.id = ?1", params![session_id])?;
        reader.execute("DELETE FROM dictation_session WHERE id = ?1", params![session_id])?;
        drop(reader);
        audio_files::remove(&self.audio_dir, session_id);
        Ok(())
    }

    /// Puts the text from before cleanup or a style back as the text kept. `None` if there is none.
    pub fn restore_original(&self, session_id: &str) -> Result<Option<String>, StoreError> {
        self.flush();
        let Some(sealer) = self.sealer.as_deref() else { return Ok(None) };
        let reader = self.reader.lock().unwrap();
        let stored: Option<String> = reader
            .query_row("SELECT text FROM transcript_draft WHERE session_id = ?1 AND kind = 'normalized'", params![session_id], |row| {
                row.get(0)
            })
            .optional()?;
        let Some(original) = stored.and_then(|stored| sealer.open(&stored, session_id, "normalized")) else { return Ok(None) };
        upsert_draft(&reader, sealer, session_id, "final", &original)?;
        reader.execute(
            "UPDATE dictation_session SET word_count = ?2, sync_sent = 0, sync_updated = ?3 WHERE id = ?1",
            params![session_id, yozma_core::pipeline::word_count(&original), now_ms() as i64],
        )?;
        Ok(Some(original))
    }

    /// After transcribing a kept dictation again. Its words are counted once, ever: a dictation
    /// that already counted is not counted twice, and one that had failed counts now.
    pub fn replace_text(&self, session_id: &str, raw: &str, normalized: &str, final_text: &str) -> Result<(), StoreError> {
        self.flush();
        let Some(sealer) = self.sealer.as_deref() else { return Ok(()) };
        let mut reader = self.reader.lock().unwrap();
        let transaction = reader.transaction()?;
        for (kind, text) in [("raw", raw), ("normalized", normalized), ("final", final_text)] {
            upsert_draft(&transaction, sealer, session_id, kind, text)?;
        }
        let words = yozma_core::pipeline::word_count(final_text);
        transaction.execute(
            "UPDATE dictation_session SET word_count = ?2, state = CASE WHEN state = 'failed' THEN 'copied' ELSE state END, error_code = NULL,
                 sync_sent = 0, sync_updated = ?3 WHERE id = ?1",
            params![session_id, words, now_ms() as i64],
        )?;
        let first_time = transaction
            .execute("UPDATE dictation_session SET counted = 1 WHERE id = ?1 AND counted = 0 AND ?2 > 0", params![session_id, words])?
            == 1;
        if first_time {
            let (started, duration, category, provider): (i64, i64, String, String) = transaction.query_row(
                "SELECT started_at, duration_ms, app_category, stt_provider FROM dictation_session WHERE id = ?1",
                params![session_id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )?;
            if provider != ON_DEVICE {
                transaction.execute(
                    "INSERT OR IGNORE INTO usage_outbox (session_id, seconds, words, created_at) VALUES (?1, ?2, ?3, ?4)",
                    params![session_id, (duration as u64).div_ceil(1_000) as i64, words, now_ms() as i64],
                )?;
            }
            transaction.execute(
                "INSERT INTO usage_hour (hour, words, speaking_ms, fixes, dirty) VALUES (?1, ?2, ?3, 0, 1)
                 ON CONFLICT (hour) DO UPDATE SET words = words + ?2, speaking_ms = speaking_ms + ?3, dirty = 1",
                params![started / 3_600_000, words, duration],
            )?;
            transaction.execute(
                "INSERT INTO usage_app (category, words, dirty) VALUES (?1, ?2, 1) ON CONFLICT (category) DO UPDATE SET words = words + ?2, dirty = 1",
                params![category, words],
            )?;
        }
        transaction.commit()?;
        Ok(())
    }

    pub fn unsent_usage(&self, limit: u32) -> Result<Vec<UnsentUsage>, StoreError> {
        self.flush();
        let reader = self.reader.lock().unwrap();
        let mut statement = reader.prepare("SELECT session_id, seconds, words FROM usage_outbox ORDER BY created_at LIMIT ?1")?;
        let rows = statement
            .query_map(params![limit], |row| Ok(UnsentUsage { session_id: row.get(0)?, seconds: row.get(1)?, words: row.get(2)? }))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    pub fn mark_usage_sent(&self, session_ids: &[String]) -> Result<(), StoreError> {
        self.flush();
        let reader = self.reader.lock().unwrap();
        for id in session_ids {
            reader.execute("DELETE FROM usage_outbox WHERE session_id = ?1", params![id])?;
        }
        Ok(())
    }

    /// On signing out: what was not sent belonged to that account, not to whoever signs in next.
    pub fn forget_unsent_usage(&self) -> Result<(), StoreError> {
        self.flush();
        self.reader.lock().unwrap().execute("DELETE FROM usage_outbox", [])?;
        Ok(())
    }
}

fn upsert_draft(connection: &Connection, sealer: &Sealer, session_id: &str, kind: &str, text: &str) -> rusqlite::Result<()> {
    connection.execute(
        "INSERT INTO transcript_draft (session_id, kind, text, created_at) VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT (session_id, kind) DO UPDATE SET text = excluded.text",
        params![session_id, kind, sealer.seal(text, session_id, kind), now_ms() as i64],
    )?;
    Ok(())
}

fn save_now(connection: &mut Connection, record: &SessionRecord, sealer: Option<&Sealer>) -> rusqlite::Result<()> {
    let keep_text = read_settings(connection)?.retention != Retention::Never;
    let transaction = connection.transaction()?;
    write_record(&transaction, record, sealer.filter(|_| keep_text))?;
    transaction.commit()
}

impl SessionStore for Store {
    fn save(&self, record: SessionRecord) {
        let _ = self.writes.send(Command::Save(Box::new(record)));
    }

    fn dictionary(&self) -> Vec<DictionaryEntry> {
        read_dictionary(&self.reader.lock().unwrap()).unwrap_or_else(|error| {
            log::error!("could not read the dictionary: {error}");
            Vec::new()
        })
    }

    fn settings(&self) -> Settings {
        read_settings(&self.reader.lock().unwrap()).unwrap_or_else(|error| {
            log::error!("could not read settings: {error}");
            Settings::default()
        })
    }

    fn snippets(&self) -> Vec<Snippet> {
        match self.snippet_rows() {
            Ok(rows) => rows.into_iter().map(|row| Snippet { trigger: row.trigger, body: row.body }).collect(),
            Err(error) => {
                log::error!("could not read the snippets: {error}");
                Vec::new()
            }
        }
    }

    fn transforms(&self) -> Vec<Transform> {
        read_transforms(&self.reader.lock().unwrap()).unwrap_or_else(|error| {
            log::error!("could not read the transforms: {error}");
            builtin_transforms()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use yozma_core::record::{InsertMethod, InsertionAttempt};

    /// The same key every time, as Windows would hand back.
    fn test_key() -> TextKey {
        TextKey::from_encoded("AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8").unwrap()
    }

    fn open_store(path: &Path) -> Store {
        Store::open(path, Some(test_key())).unwrap()
    }

    struct Temp(std::path::PathBuf);

    impl Temp {
        fn new(name: &str) -> Self {
            let path = std::env::temp_dir().join(format!("yozma-store-{name}-{}.db", std::process::id()));
            let temp = Self(path);
            temp.clean();
            temp
        }

        fn clean(&self) {
            for suffix in ["", "-wal", "-shm"] {
                let _ = std::fs::remove_file(format!("{}{suffix}", self.0.display()));
            }
        }
    }

    impl Drop for Temp {
        fn drop(&mut self) {
            self.clean();
        }
    }

    fn record(id: &str, state: &str) -> SessionRecord {
        SessionRecord {
            id: id.into(),
            state: state.into(),
            trigger: "push_to_talk",
            locale_hint: "uz-UZ,en-US".into(),
            started_at_ms: now_ms(),
            app_category: "notes",
            stt_provider: "fake".into(),
            stt_model: "fake-1".into(),
            ..SessionRecord::default()
        }
    }

    #[test]
    fn a_session_is_saved_and_updated_in_place() {
        let temp = Temp::new("update");
        let store = open_store(&temp.0);

        let mut session = record("a", "inserting");
        session.final_text = Some("salom".into());
        session.raw = Some("Салом".into());
        store.save(session.clone());

        session.state = "done".into();
        session.ended_at_ms = Some(now_ms());
        session.latency.release_to_text_ms = Some(800);
        session.attempts.push(InsertionAttempt {
            id: "x".into(),
            method: Some(InsertMethod::Paste),
            result: "ok",
            error_code: None,
            at_ms: now_ms(),
        });
        store.save(session);

        let history = store.history(10).unwrap();
        assert_eq!(history.len(), 1);
        assert_eq!(history[0].state, "done");
        assert_eq!(history[0].text.as_deref(), Some("salom"));
        assert_eq!(history[0].release_to_text_ms, Some(800));
    }

    #[test]
    fn a_long_dictation_keeps_its_whole_text_not_the_first_stretch() {
        let temp = Temp::new("stretches");
        let store = open_store(&temp.0);
        let mut session = record("a", "recording");
        session.final_text = Some("Birinchi gap.".into());
        store.save(session.clone());
        session.final_text = Some("Birinchi gap. Ikkinchi gap.".into());
        store.save(session.clone());
        session.state = "done".into();
        session.raw = Some("birinchi gap ikkinchi gap uchinchi gap".into());
        session.final_text = Some("Birinchi gap. Ikkinchi gap. Uchinchi gap.".into());
        store.save(session);
        store.flush();

        assert_eq!(store.history(1).unwrap()[0].text.as_deref(), Some("Birinchi gap. Ikkinchi gap. Uchinchi gap."));
    }

    #[test]
    fn text_so_far_that_was_dropped_does_not_stay_in_the_history() {
        let temp = Temp::new("dropped");
        let store = open_store(&temp.0);
        let mut session = record("a", "recording");
        session.final_text = Some("maxfiy".into());
        store.save(session.clone());
        session.state = "done".into();
        session.final_text = None;
        store.save(session);
        store.flush();

        assert_eq!(store.history(1).unwrap()[0].text, None);
    }

    #[test]
    fn drafts_are_immutable_and_attempts_are_append_only() {
        let temp = Temp::new("immutable");
        let store = open_store(&temp.0);
        let mut session = record("a", "done");
        session.final_text = Some("birinchi".into());
        session.attempts.push(InsertionAttempt {
            id: "x".into(),
            method: None,
            result: "refused",
            error_code: Some("TARGET_PASSWORD"),
            at_ms: now_ms(),
        });
        store.save(session.clone());
        session.final_text = Some("ikkinchi".into());
        store.save(session);
        store.flush();

        assert_eq!(store.history(1).unwrap()[0].text.as_deref(), Some("birinchi"));
        let reader = store.reader.lock().unwrap();
        let attempts: i64 = reader.query_row("SELECT count(*) FROM insertion_attempt", [], |row| row.get(0)).unwrap();
        assert_eq!(attempts, 1);
    }

    #[test]
    fn an_unknown_state_is_rejected_by_the_database() {
        let temp = Temp::new("check");
        let store = open_store(&temp.0);
        store.save(record("a", "nonsense"));
        assert!(store.history(10).unwrap().is_empty());
    }

    #[test]
    fn text_is_not_written_when_the_user_chose_no_history() {
        let temp = Temp::new("never");
        let store = open_store(&temp.0);
        store.set_setting("retention", "never").unwrap();
        let mut session = record("a", "done");
        session.final_text = Some("maxfiy".into());
        session.word_count = 1;
        store.save(session);
        let history = store.history(10).unwrap();
        assert_eq!(history[0].word_count, 1);
        assert_eq!(history[0].text, None);
    }

    #[test]
    fn old_sessions_are_purged_on_open() {
        let temp = Temp::new("purge");
        {
            let store = open_store(&temp.0);
            let mut old = record("old", "done");
            old.started_at_ms = now_ms() - 31 * 24 * 60 * 60 * 1_000;
            old.final_text = Some("eski".into());
            store.save(old);
            store.save(record("new", "done"));
            store.flush();
        }
        let store = open_store(&temp.0);
        let history = store.history(10).unwrap();
        assert_eq!(history.len(), 1);
        assert_eq!(history[0].id, "new");
        let reader = store.reader.lock().unwrap();
        let drafts: i64 = reader.query_row("SELECT count(*) FROM transcript_draft", [], |row| row.get(0)).unwrap();
        assert_eq!(drafts, 0, "the text goes with the session");
    }

    #[test]
    fn dictionary_terms_are_keyed_across_scripts() {
        let temp = Temp::new("dictionary");
        let store = open_store(&temp.0);
        store.add_term("Aziz", &[]).unwrap();
        store.add_term("Азиз", &["aziiz".into()]).unwrap();
        let entries = store.dictionary();
        let same: Vec<_> = entries.iter().filter(|entry| entry.term == "Aziz" || entry.term == "Азиз").collect();
        assert_eq!(same.len(), 1, "the same word in two scripts is one entry");
        assert_eq!(same[0].sounds_like, ["aziiz"]);
        assert!(store.add_term("   ", &[]).is_err());
    }

    fn entry(store: &Store, term: &str) -> Option<DictionaryEntry> {
        store.dictionary().into_iter().find(|entry| entry.term == term)
    }

    #[test]
    fn everyone_starts_with_the_starting_dictionary_and_only_once() {
        let temp = Temp::new("seed");
        let count = {
            let store = open_store(&temp.0);
            let entries = store.dictionary();
            assert!(entries.len() > 200, "{} terms", entries.len());
            let payme = entry(&store, "Payme").unwrap();
            assert_eq!(payme.kind, TermKind::Brand);
            assert!(payme.sounds_like.contains(&"peymi".to_string()));
            assert_eq!(entry(&store, "Samarqand").unwrap().kind, TermKind::Word);
            entries.len()
        };
        assert_eq!(open_store(&temp.0).dictionary().len(), count);
    }

    #[test]
    fn a_deleted_word_from_the_starting_list_stays_deleted() {
        let temp = Temp::new("seed-deleted");
        {
            let store = open_store(&temp.0);
            store.delete_term("Payme").unwrap();
            assert!(entry(&store, "Payme").is_none());
        }
        let store = open_store(&temp.0);
        store.set_setting("dictionary_seed", "0").unwrap();
        drop(store);
        assert!(entry(&open_store(&temp.0), "Payme").is_none(), "not even when the list grows");
    }

    #[test]
    fn typing_a_word_from_the_starting_list_makes_it_ones_own() {
        let temp = Temp::new("seed-own");
        let store = open_store(&temp.0);
        store.add_term("Payme", &[]).unwrap();
        let payme = entry(&store, "Payme").unwrap();
        assert_eq!(payme.kind, TermKind::User);
        assert!(payme.sounds_like.contains(&"peymi".to_string()), "saying nothing about its sound keeps what was known");
        store.delete_term("Payme").unwrap();
        store.add_term("Payme", &["payme uz".into()]).unwrap();
        assert_eq!(entry(&store, "Payme").unwrap().sounds_like, ["payme uz"], "and it can come back");
    }

    #[test]
    fn a_bad_line_in_an_imported_list_costs_only_that_line() {
        let temp = Temp::new("import");
        let store = open_store(&temp.0);
        let words = [("Aziz".to_string(), vec![]), ("   ".to_string(), vec![]), ("Nodira".to_string(), vec!["nadira".to_string()])];
        assert_eq!(store.import_terms(&words), 2);
        assert_eq!(entry(&store, "Nodira").unwrap().sounds_like, ["nadira"]);
    }

    #[test]
    fn a_plans_dictionary_limit_stops_new_words_and_keeps_the_rest() {
        let temp = Temp::new("dictionary-cap");
        let store = open_store(&temp.0);
        store.add_term("Aziz", &[]).unwrap();
        store.add_term("Nodira", &[]).unwrap();
        store.set_dictionary_cap(Some(2));
        assert_eq!(store.personal_word_count().unwrap(), 2);
        assert!(matches!(store.add_term("Dilshod", &[]), Err(StoreError::DictionaryFull(2))));
        store.add_term("Aziz", &["aziiz".into()]).expect("a word already kept can still be edited");
        assert_eq!(store.import_terms(&[("Dilshod".into(), vec![]), ("Nodira".into(), vec![])]), 1, "only the word already there");
        assert!(!store.learn_term("Clarion", "klarion").unwrap(), "no new word is learned when full");
        assert!(entry(&store, "Payme").is_some(), "the starting list is not counted and keeps working");

        store.delete_term("Nodira").unwrap();
        store.add_term("Dilshod", &[]).expect("a free place can be taken again");

        store.set_dictionary_cap(Some(1));
        assert!(entry(&store, "Aziz").is_some() && entry(&store, "Dilshod").is_some(), "a smaller plan takes nothing away");

        store.set_dictionary_cap(None);
        store.add_term("Nodira", &[]).expect("no limit");
        assert!(store.learn_term("Clarion", "klarion").unwrap());
    }

    #[test]
    fn snippets_are_kept_and_edited_and_their_bodies_are_sealed() {
        let temp = Temp::new("snippets");
        let store = open_store(&temp.0);
        store.save_snippet(None, "manzilim", "MAXFIYMANZIL 12\nToshkent").unwrap();
        let rows = store.snippet_rows().unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].body, "MAXFIYMANZIL 12\nToshkent", "line breaks included");
        assert_eq!(store.snippets()[0].trigger, "manzilim");
        store.reader.lock().unwrap().query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(())).unwrap();
        assert!(!file_contains(&temp, "MAXFIYMANZIL"));

        store.save_snippet(Some(rows[0].id), "uyim", "Yangi manzil").unwrap();
        let rows = store.snippet_rows().unwrap();
        assert_eq!((rows[0].trigger.as_str(), rows[0].body.as_str()), ("uyim", "Yangi manzil"));

        assert!(store.save_snippet(None, "UYIM", "boshqasi").is_err(), "one trigger, one snippet");
        assert!(store.save_snippet(None, "", "x").is_err());
        assert!(store.save_snippet(None, "x", "  ").is_err());
        assert!(store.save_snippet(None, "x", &"y".repeat(4_001)).is_err());

        store.delete_snippet(rows[0].id).unwrap();
        assert!(store.snippet_rows().unwrap().is_empty());
    }

    #[test]
    fn notes_are_kept_edited_and_sealed() {
        let temp = Temp::new("notes");
        let store = open_store(&temp.0);
        let id = store.save_note(None, "MAXFIYESLATMA\nikkinchi qator").unwrap();
        let rows = store.note_rows().unwrap();
        assert_eq!((rows.len(), rows[0].id, rows[0].body.as_str()), (1, id, "MAXFIYESLATMA\nikkinchi qator"));
        store.reader.lock().unwrap().query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(())).unwrap();
        assert!(!file_contains(&temp, "MAXFIYESLATMA"));

        assert_eq!(store.save_note(Some(id), "Yangilangan").unwrap(), id);
        let second = store.save_note(None, "Ikkinchisi").unwrap();
        let rows = store.note_rows().unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].id, second, "the latest changed comes first");
        assert_eq!(rows[1].body, "Yangilangan");

        assert!(store.save_note(None, "   ").is_err());
        assert!(store.save_note(None, &"y".repeat(20_001)).is_err());
        assert!(store.save_note(Some(9_999), "x").is_err());

        store.delete_note(id).unwrap();
        store.delete_note(second).unwrap();
        assert!(store.note_rows().unwrap().is_empty());
    }

    #[test]
    fn a_snippet_can_only_be_kept_with_a_key_and_read_with_the_right_one() {
        let temp = Temp::new("snippets-key");
        {
            let store = open_store(&temp.0);
            store.save_snippet(None, "manzilim", "Navoiy 12").unwrap();
        }
        {
            let store = Store::open(&temp.0, None).unwrap();
            assert!(store.snippet_rows().unwrap().is_empty());
            assert!(store.save_snippet(None, "boshqa", "x").is_err());
        }
        let store = Store::open(&temp.0, Some(TextKey::generate())).unwrap();
        assert!(store.snippet_rows().unwrap().is_empty(), "the wrong key reads nothing");
    }

    #[test]
    fn transforms_are_the_built_in_ones_and_ones_own() {
        let temp = Temp::new("transforms");
        let store = open_store(&temp.0);
        assert_eq!(store.transforms(), builtin_transforms());

        store.save_transform(None, "Qisqa", Some(4), "Qisqartir").unwrap();
        let mine = store.transforms().into_iter().find(|transform| transform.custom).unwrap();
        assert_eq!((mine.name.as_str(), mine.digit, mine.prompt.as_str()), ("Qisqa", Some(4), "Qisqartir"));

        store.save_transform(Some(&mine.key), "Qisqaroq", None, "Yanada qisqartir").unwrap();
        let edited = store.transforms().into_iter().find(|transform| transform.custom).unwrap();
        assert_eq!((edited.name.as_str(), edited.digit), ("Qisqaroq", None));
        assert_eq!(edited.key, mine.key);
    }

    #[test]
    fn a_transform_needs_a_name_a_prompt_and_a_free_digit() {
        let temp = Temp::new("transforms-valid");
        let store = open_store(&temp.0);
        assert!(store.save_transform(None, "  ", None, "x").is_err());
        assert!(store.save_transform(None, "x", None, "  ").is_err());
        assert!(store.save_transform(None, &"x".repeat(41), None, "x").is_err());
        assert!(store.save_transform(None, "x", Some(1), "y").is_err(), "a built-in one has it");
        assert!(store.save_transform(None, "x", Some(10), "y").is_err());
        assert!(store.save_transform(Some("polish"), "x", None, "y").is_err(), "built-in ones stay as they are");
        store.save_transform(None, "x", Some(5), "y").unwrap();
        std::thread::sleep(std::time::Duration::from_millis(2));
        assert!(store.save_transform(None, "z", Some(5), "y").is_err(), "a digit has one job");
    }

    #[test]
    fn deleting_a_transform_also_stops_it_running_on_every_dictation() {
        let temp = Temp::new("transforms-delete");
        let store = open_store(&temp.0);
        store.save_transform(None, "Qisqa", None, "Qisqartir").unwrap();
        let key = store.transforms().into_iter().find(|transform| transform.custom).unwrap().key;
        store.set_setting("transform_auto", &key).unwrap();
        assert_eq!(store.settings().transform_auto, key);
        store.delete_transform(&key).unwrap();
        assert_eq!(store.settings().transform_auto, "");
        assert_eq!(store.transforms(), builtin_transforms());
    }

    #[test]
    fn resetting_leaves_the_built_in_transforms_and_a_built_in_choice() {
        let temp = Temp::new("transforms-reset");
        let store = open_store(&temp.0);
        store.save_transform(None, "Qisqa", None, "Qisqartir").unwrap();
        let key = store.transforms().into_iter().find(|transform| transform.custom).unwrap().key;
        store.set_setting("transform_auto", &key).unwrap();
        store.reset_transforms().unwrap();
        assert_eq!(store.transforms(), builtin_transforms());
        assert_eq!(store.settings().transform_auto, "");
        store.set_setting("transform_auto", "polish").unwrap();
        store.reset_transforms().unwrap();
        assert_eq!(store.settings().transform_auto, "polish");
    }

    #[test]
    fn the_newer_settings_round_trip_too() {
        let temp = Temp::new("settings-new");
        let store = open_store(&temp.0);
        assert_eq!(store.settings().cleanup, Cleanup::Light);
        assert!(store.settings().transforms_enabled);
        store.set_setting("style_personal", "very_casual").unwrap();
        store.set_setting("style_email", "official").unwrap();
        store.set_setting("cleanup", "medium").unwrap();
        store.set_setting("transforms_enabled", "off").unwrap();
        let settings = store.settings();
        assert_eq!(settings.style_personal, TextStyle::VeryCasual);
        assert_eq!(settings.style_email, TextStyle::Official);
        assert_eq!(settings.style_work, TextStyle::Formal);
        assert_eq!(settings.cleanup, Cleanup::Medium);
        assert!(!settings.transforms_enabled);
    }

    #[test]
    fn statistics_outlive_the_history_and_count_each_dictation_once() {
        let temp = Temp::new("insights");
        let store = open_store(&temp.0);
        let mut first = spoken("a", "done", 120, 60_000);
        first.fixes = 3;
        first.app_category = "chat";
        store.save(first.clone());
        store.save(first);
        let mut second = spoken("b", "copied", 40, 30_000);
        second.fixes = 1;
        second.app_category = "browser";
        store.save(second);
        store.save(spoken("failed", "failed", 500, 1_000));

        let check = |store: &Store| {
            let insights = store.insights(0).unwrap();
            assert_eq!((insights.words, insights.speaking_ms, insights.fixes), (160, 90_000, 4));
            assert_eq!(insights.apps, [("chat".to_string(), 120), ("browser".to_string(), 40)]);
            assert_eq!(insights.days.len(), 1);
            assert_eq!(insights.days[0].1, 160);
        };
        check(&store);
        store.clear_history().unwrap();
        check(&store);
        store.set_setting("retention", "never").unwrap();
        drop(store);
        check(&open_store(&temp.0));
    }

    #[test]
    fn saved_time_is_what_typing_would_have_cost_beyond_speaking() {
        let insights = Insights { words: 2_400, speaking_ms: 1_800_000, ..Insights::default() };
        assert!((insights.saved_hours() - 0.5).abs() < 1e-9, "an hour of typing, half an hour of talking");
        let slow = Insights { words: 10, speaking_ms: 3_600_000, ..Insights::default() };
        assert_eq!(slow.saved_hours(), 0.0, "never below nothing");
    }

    #[test]
    fn numbers_from_before_the_statistics_existed_are_counted_once_on_upgrading() {
        let temp = Temp::new("backfill");
        {
            // The database as the previous version left it.
            let mut old = Connection::open(&temp.0).unwrap();
            configure(&old).unwrap();
            for migration in &MIGRATIONS[..2] {
                old.execute_batch(migration).unwrap();
            }
            old.pragma_update(None, "user_version", 2).unwrap();
            let transaction = old.transaction().unwrap();
            for (id, state, words) in [("a", "done", 30), ("b", "copied", 10), ("c", "failed", 99), ("d", "done", 0)] {
                transaction
                    .execute(
                        "INSERT INTO dictation_session (id, state, trigger, locale_hint, started_at, duration_ms, word_count, app_category, stt_provider, stt_model)
                         VALUES (?1, ?2, 'push_to_talk', 'uz-UZ', ?3, 1000, ?4, 'notes', 'fake', 'fake-1')",
                        params![id, state, now_ms() as i64, words],
                    )
                    .unwrap();
            }
            transaction.commit().unwrap();
        }
        let store = open_store(&temp.0);
        assert_eq!(store.insights(0).unwrap().words, 40);
        store.save(spoken("a", "done", 30, 1_000));
        assert_eq!(store.insights(0).unwrap().words, 40, "already counted");
    }

    #[test]
    fn the_new_alphabet_is_the_default_and_the_old_default_moves_once() {
        let temp = Temp::new("alphabet");
        {
            let store = open_store(&temp.0);
            assert_eq!(store.settings().apostrophe, ApostropheStyle::New);
            store.set_setting("apostrophe", "official").unwrap();
        }
        {
            // Another start: the marker is there, so a later choice of the 1995 spelling is kept.
            let store = open_store(&temp.0);
            assert_eq!(store.settings().apostrophe, ApostropheStyle::Official);
        }
        // An installation from before the reform has the 1995 spelling saved and no marker yet.
        Connection::open(&temp.0).unwrap().execute("DELETE FROM setting WHERE key = 'alphabet_2026'", []).unwrap();
        let store = open_store(&temp.0);
        assert_eq!(store.settings().apostrophe, ApostropheStyle::New);
        drop(store);
        // Plain apostrophes were a deliberate choice and stay.
        let temp = Temp::new("alphabet-ascii");
        {
            let store = open_store(&temp.0);
            store.set_setting("apostrophe", "ascii").unwrap();
        }
        Connection::open(&temp.0).unwrap().execute("DELETE FROM setting WHERE key = 'alphabet_2026'", []).unwrap();
        assert_eq!(open_store(&temp.0).settings().apostrophe, ApostropheStyle::Ascii);
    }

    #[test]
    fn settings_round_trip_and_defaults_apply() {
        let temp = Temp::new("settings");
        let store = open_store(&temp.0);
        assert_eq!(store.settings(), Settings::default());
        store.set_setting("script", "cyrillic").unwrap();
        store.set_setting("apostrophe", "ascii").unwrap();
        store.set_setting("locale", "ru").unwrap();
        let settings = store.settings();
        assert_eq!(settings.script, Script::Cyrillic);
        assert_eq!(settings.apostrophe, ApostropheStyle::Ascii);
        assert_eq!(settings.locale, Locale::Russian);
        assert_eq!(settings.language_hints, ["uz-UZ", "en-US"]);
        assert_eq!(settings.stt_mode, SttMode::Verbatim);
        assert_eq!(store.hub_setting("theme").unwrap(), None);
        store.set_setting("theme", "dark").unwrap();
        assert_eq!(store.hub_setting("theme").unwrap().as_deref(), Some("dark"));
        store.set_setting("language_hints", "ru-RU,en-US").unwrap();
        assert_eq!(store.settings().language_hints, ["ru-RU", "en-US"]);
        store.set_setting("language_hints", "uz-UZ,en-US").unwrap();
        assert_eq!(store.settings().bar_position, BarPosition::Bottom);
        assert!(store.settings().sounds);
        store.set_setting("bar_position", "top").unwrap();
        store.set_setting("sounds", "off").unwrap();
        assert_eq!(store.settings().bar_position, BarPosition::Top);
        assert!(!store.settings().sounds);
        assert_eq!(store.settings().bar_x, yozma_core::settings::BAR_X_MIDDLE);
        store.set_setting("bar_x", "120").unwrap();
        assert_eq!(store.settings().bar_x, 120);
        store.set_setting("bar_x", "70000").unwrap();
        assert_eq!(store.settings().bar_x, yozma_core::settings::BAR_X_MIDDLE, "not a place, so ignored");
        store.set_setting("bar_x", "4000").unwrap();
        assert_eq!(store.settings().bar_x, BAR_X_MAX, "still on the screen");
        store.set_setting("stt_mode", "SMART").unwrap();
        assert_eq!(store.settings().stt_mode, SttMode::Smart);
    }

    /// A folder of its own, so the audio files of parallel tests never meet.
    fn store_in_own_dir(name: &str) -> (Store, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(format!("yozma-store-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        (open_store(&dir.join("yozma.db")), dir)
    }

    fn with_audio(id: &str, samples: &[i16]) -> SessionRecord {
        let mut encoder = yozma_core::adpcm::Encoder::default();
        encoder.push(samples);
        let audio = Some(yozma_core::record::RecordedAudio(Arc::new(encoder.finish())));
        SessionRecord {
            word_count: 2,
            duration_ms: 1_000,
            raw: Some("salom dunyo".into()),
            normalized: Some("salom dunyo".into()),
            final_text: Some("Salom, dunyo.".into()),
            audio,
            ..record(id, "done")
        }
    }

    #[test]
    fn audio_is_kept_sealed_and_goes_with_its_row() {
        let (store, dir) = store_in_own_dir("audio");
        let samples: Vec<i16> = (0..16_000).map(|i| ((i as f32 * 0.05).sin() * 8000.0) as i16).collect();
        store.save(with_audio("a1", &samples));
        store.save(with_audio("a2", &samples));
        store.flush();
        let file = std::fs::read(dir.join("audio/a1.yza")).unwrap();
        assert!(file.len() < samples.len(), "compressed: {} bytes", file.len());
        assert_eq!(store.session_audio("a1").map(|audio| audio.len()), Some(samples.len()));
        let rows = store.history(10).unwrap();
        assert!(rows.iter().all(|row| row.has_audio));
        assert_eq!(rows[0].original.as_deref(), Some("salom dunyo"), "cleanup changed it, so the original is offered");

        std::fs::write(dir.join("audio/notes.txt"), "not ours").unwrap();
        store.delete_session("a1").unwrap();
        assert!(!dir.join("audio/a1.yza").exists());
        assert!(store.session_audio("a1").is_none());
        store.clear_history().unwrap();
        assert!(!dir.join("audio/a2.yza").exists());
        assert!(dir.join("audio/notes.txt").exists(), "files that are not ours are left alone");
    }

    #[test]
    fn switching_audio_off_removes_what_was_kept_and_keeps_nothing_new() {
        let (store, dir) = store_in_own_dir("audio-off");
        store.save(with_audio("b1", &[100; 4000]));
        store.flush();
        assert!(dir.join("audio/b1.yza").exists());
        store.set_setting("save_audio", "off").unwrap();
        assert!(!dir.join("audio/b1.yza").exists());
        store.save(with_audio("b2", &[100; 4000]));
        store.flush();
        assert!(!dir.join("audio/b2.yza").exists());

        let (store, dir) = store_in_own_dir("audio-never");
        store.set_setting("retention", "never").unwrap();
        store.save(with_audio("c1", &[100; 4000]));
        store.flush();
        assert!(!dir.join("audio/c1.yza").exists(), "no history means no audio either");
    }

    #[test]
    fn dictation_heard_on_the_device_is_not_reported_but_still_counts_here() {
        let (store, _dir) = store_in_own_dir("on-device");
        let before = store.usage_stats(0).unwrap();
        store.save(SessionRecord { stt_provider: ON_DEVICE.into(), ..with_audio("e1", &[100; 4000]) });
        store.flush();
        assert!(store.unsent_usage(10).unwrap().iter().all(|usage| usage.session_id != "e1"));
        assert_ne!(store.usage_stats(0).unwrap(), before);
        store.save(with_audio("e2", &[100; 4000]));
        store.flush();
        assert!(store.unsent_usage(10).unwrap().iter().any(|usage| usage.session_id == "e2"));
    }

    #[test]
    fn trying_again_counts_the_words_once_and_undo_puts_the_original_back() {
        let (store, _dir) = store_in_own_dir("retry");
        store.save(with_audio("d1", &[100; 4000]));
        store.flush();
        let before = store.unsent_usage(10).unwrap().len();
        store.replace_text("d1", "yangi matn bu", "yangi matn bu", "Yangi matn bu.").unwrap();
        assert_eq!(store.unsent_usage(10).unwrap().len(), before, "it had counted already");
        assert_eq!(store.history(1).unwrap()[0].text.as_deref(), Some("Yangi matn bu."));
        assert_eq!(store.restore_original("d1").unwrap().as_deref(), Some("yangi matn bu"));
        let row = &store.history(1).unwrap()[0];
        assert_eq!(row.text.as_deref(), Some("yangi matn bu"));
        assert_eq!(row.original, None);

        let failed = SessionRecord {
            state: "failed".into(),
            error_code: Some("STT_FAILED"),
            word_count: 0,
            raw: None,
            normalized: None,
            final_text: None,
            ..with_audio("d2", &[100; 4000])
        };
        store.save(failed);
        store.flush();
        store.replace_text("d2", "endi chiqdi", "endi chiqdi", "Endi chiqdi.").unwrap();
        assert!(
            store.unsent_usage(10).unwrap().iter().any(|usage| usage.session_id == "d2" && usage.words == 2),
            "a failed one counts the first time it has text"
        );
        store.replace_text("d2", "yana", "yana", "Yana bir bor.").unwrap();
        assert_eq!(store.unsent_usage(10).unwrap().iter().filter(|usage| usage.session_id == "d2").count(), 1);
    }

    #[test]
    fn a_learned_word_is_marked_and_never_overrides_the_persons_own() {
        let (store, _dir) = store_in_own_dir("learn");
        assert!(store.learn_term("Clarion", "klarion").unwrap());
        assert!(store.learn_term("Clarion", "klarian").unwrap(), "another mishearing joins it");
        assert!(!store.learn_term("Clarion", "klarion").unwrap(), "the same one twice adds nothing");
        assert_eq!(store.learned_terms().unwrap(), vec!["Clarion".to_string()]);
        let entry = store.dictionary().into_iter().find(|entry| entry.term == "Clarion").unwrap();
        assert_eq!(entry.sounds_like, vec!["klarion".to_string(), "klarian".to_string()]);

        store.add_term("Payme", &["peymi".to_string()]).unwrap();
        assert!(!store.learn_term("Payme", "paymi").unwrap(), "a word the person wrote stays theirs");
        store.delete_term("Yozma").ok();
        store.add_term("Yozma", &[]).unwrap();
        store.delete_term("Yozma").unwrap();
        assert!(!store.learn_term("Yozma", "yozmo").unwrap(), "a word they deleted is not brought back");
        assert!(store.learned_terms().unwrap().iter().all(|term| term != "Payme" && term != "Yozma"));
    }

    #[test]
    fn statistics_tell_dictionary_fixes_apart_and_keep_the_local_hour() {
        let temp = Temp::new("insights-hours");
        let store = open_store(&temp.0);
        // 2026-11-07 09:30 UTC, which is 14:30 in Tashkent.
        let mut morning = spoken("a", "done", 30, 10_000);
        morning.started_at_ms = 1_794_043_800_000;
        morning.fixes = 5;
        morning.dictionary_fixes = 2;
        store.save(morning);
        let insights = store.insights(-300).unwrap();
        assert_eq!((insights.fixes, insights.dictionary_fixes), (5, 2));
        assert_eq!(insights.hours[14], 30);
        assert_eq!(insights.hours.iter().sum::<u64>(), 30);
        assert_eq!(store.insights(0).unwrap().hours[9], 30);
    }

    #[test]
    fn the_voice_profile_reads_the_kept_history_and_what_the_dictionary_fixed() {
        let temp = Temp::new("voice-profile");
        let store = open_store(&temp.0);
        store.add_term("Payme", &["peymi".into()]).unwrap();
        for (index, (heard, kept)) in [
            ("peymi orqali toʻladim", "Payme orqali toʻladim."),
            ("xullas loyiha tayyor", "Xullas, loyiha tayyor."),
            ("peymi ishlamayapti loyiha", "Payme ishlamayapti, loyiha."),
            ("loyiha haqida peymi", "Loyiha haqida Payme."),
        ]
        .into_iter()
        .enumerate()
        {
            let mut session = record(&format!("s{index}"), "done");
            session.normalized = Some(heard.into());
            session.final_text = Some(kept.into());
            store.save(session);
        }
        let mut failed = record("f", "failed");
        failed.final_text = Some("loyiha loyiha".into());
        store.save(failed);

        let profile = store.voice_profile().unwrap();
        assert_eq!(profile.most_fixed, Some(("Payme".into(), 3)));
        assert_eq!(profile.text.dictations, 4, "a failed dictation says nothing about the person");
        assert_eq!(profile.text.top_word, Some(("loyiha".into(), 3)));
        store.clear_history().unwrap();
        assert_eq!(store.voice_profile().unwrap(), VoiceProfile::default(), "only as long as the history");
    }

    #[test]
    fn the_voice_profile_is_announced_once_after_enough_words() {
        let temp = Temp::new("voice-ready");
        let store = open_store(&temp.0);
        store.save(spoken("a", "done", 1_999, 600_000));
        assert!(!store.voice_profile_newly_ready().unwrap());
        store.save(spoken("b", "done", 1, 1_000));
        assert!(store.voice_profile_newly_ready().unwrap());
        assert!(!store.voice_profile_newly_ready().unwrap());
        drop(store);
        assert!(!open_store(&temp.0).voice_profile_newly_ready().unwrap(), "not again after a restart");
    }

    fn spoken(id: &str, state: &str, words: u32, duration_ms: u64) -> SessionRecord {
        SessionRecord { word_count: words, duration_ms, ..record(id, state) }
    }

    #[test]
    fn only_dictations_that_gave_text_wait_to_be_reported() {
        let temp = Temp::new("usage");
        let store = open_store(&temp.0);
        store.save(spoken("inserting", "inserting", 5, 1_000));
        store.save(spoken("failed", "failed", 5, 1_000));
        store.save(spoken("cancelled", "cancelled", 5, 1_000));
        store.save(spoken("silent", "done", 0, 1_000));
        store.save(spoken("done", "done", 7, 1_001));
        store.save(spoken("copied", "copied", 3, 2_000));
        let unsent = store.unsent_usage(10).unwrap();
        assert_eq!(unsent.len(), 2);
        assert_eq!(unsent[0], UnsentUsage { session_id: "done".into(), seconds: 2, words: 7 }, "seconds round up");
        assert_eq!(unsent[1].session_id, "copied");
    }

    #[test]
    fn saving_a_session_again_does_not_report_it_twice() {
        let temp = Temp::new("usage-twice");
        let store = open_store(&temp.0);
        store.save(spoken("a", "done", 7, 1_000));
        store.save(spoken("a", "done", 7, 1_000));
        assert_eq!(store.unsent_usage(10).unwrap().len(), 1);
    }

    #[test]
    fn sent_usage_goes_away_and_the_rest_stays() {
        let temp = Temp::new("usage-sent");
        let store = open_store(&temp.0);
        store.save(spoken("a", "done", 1, 1_000));
        store.save(spoken("b", "done", 2, 1_000));
        store.mark_usage_sent(&["a".to_string()]).unwrap();
        let unsent = store.unsent_usage(10).unwrap();
        assert_eq!(unsent.len(), 1);
        assert_eq!(unsent[0].session_id, "b");
    }

    #[test]
    fn usage_survives_clearing_the_history_and_a_no_history_setting() {
        let temp = Temp::new("usage-history");
        let store = open_store(&temp.0);
        store.set_setting("retention", "never").unwrap();
        store.save(spoken("a", "done", 4, 1_000));
        store.flush();
        store.clear_history().unwrap();
        assert_eq!(store.unsent_usage(10).unwrap().len(), 1);
        let reader = store.reader.lock().unwrap();
        let columns: i64 = reader
            .query_row("SELECT count(*) FROM pragma_table_info('usage_outbox') WHERE name LIKE '%text%'", [], |row| row.get(0))
            .unwrap();
        assert_eq!(columns, 0, "numbers only");
    }

    #[test]
    fn signing_out_forgets_what_was_not_sent() {
        let temp = Temp::new("usage-forget");
        let store = open_store(&temp.0);
        store.save(spoken("a", "done", 4, 1_000));
        store.forget_unsent_usage().unwrap();
        assert!(store.unsent_usage(10).unwrap().is_empty());
    }

    #[test]
    fn latency_summary_reports_percentiles() {
        let temp = Temp::new("latency");
        let store = open_store(&temp.0);
        for (index, ms) in [100, 200, 300, 400, 1_000].into_iter().enumerate() {
            let mut session = record(&format!("s{index}"), "done");
            session.latency.release_to_text_ms = Some(ms);
            store.save(session);
        }
        let summary = store.latency_summary(100).unwrap();
        assert_eq!(summary, LatencySummary { count: 5, p50_ms: 300, p95_ms: 1_000 });
    }

    #[test]
    fn usage_counts_only_what_was_really_said_and_days_follow_the_local_clock() {
        let temp = Temp::new("stats");
        let store = open_store(&temp.0);
        const DAY_MS: u64 = 86_400_000;
        let today = now_ms() / DAY_MS * DAY_MS;
        let said = |id: &str, started_at_ms: u64, words: u32, duration_ms: u64| {
            let mut session = record(id, "done");
            session.started_at_ms = started_at_ms;
            session.word_count = words;
            session.duration_ms = duration_ms;
            store.save(session);
        };
        said("a", today + 1_000, 10, 4_000);
        said("b", today - DAY_MS + 1_000, 5, 2_000);
        said("empty", today - 5 * DAY_MS, 0, 3_000);

        let utc = store.usage_stats(0).unwrap();
        assert_eq!((utc.words, utc.speaking_ms), (15, 6_000), "a silent dictation counts for nothing");
        let today_number = (today / DAY_MS) as i64;
        assert_eq!(utc.days, [today_number, today_number - 1]);

        // Five hours ahead of UTC, as in Tashkent: 19:00 UTC is already tomorrow there.
        let late = today + 19 * 60 * 60 * 1_000;
        let mut session = record("c", "done");
        session.started_at_ms = late;
        session.word_count = 1;
        store.save(session);
        assert_eq!(store.usage_stats(-300).unwrap().days[0], today_number + 1);
    }

    fn file_contains(temp: &Temp, needle: &str) -> bool {
        ["", "-wal"].iter().any(|suffix| {
            std::fs::read(format!("{}{suffix}", temp.0.display()))
                .is_ok_and(|bytes| bytes.windows(needle.len()).any(|window| window == needle.as_bytes()))
        })
    }

    #[test]
    fn dictated_text_never_reaches_the_disk_in_the_clear() {
        let temp = Temp::new("sealed");
        let store = open_store(&temp.0);
        let mut session = record("s1", "done");
        session.raw = Some("MAXFIYXOMSOZ".into());
        session.normalized = Some("MAXFIYNORMAL".into());
        session.final_text = Some("MAXFIYYAKUNIY".into());
        store.save(session);
        store.flush();
        assert_eq!(store.history(1).unwrap()[0].text.as_deref(), Some("MAXFIYYAKUNIY"), "yet it reads back");
        for text in ["MAXFIYXOMSOZ", "MAXFIYNORMAL", "MAXFIYYAKUNIY"] {
            assert!(!file_contains(&temp, text), "{text} is on disk");
        }
    }

    #[test]
    fn text_written_before_there_was_a_key_gets_sealed_and_leaves_no_trace() {
        let temp = Temp::new("migrate");
        {
            // The database as the previous version left it.
            let mut plain = Connection::open(&temp.0).unwrap();
            configure(&plain).unwrap();
            migrate(&mut plain).unwrap();
            let transaction = plain.transaction().unwrap();
            let mut old = record("old", "done");
            old.word_count = 2;
            write_record(&transaction, &old, None).unwrap();
            for (kind, text) in [("raw", "ESKIXOMMATN"), ("final", "ESKIYAKUNIY")] {
                transaction
                    .execute(
                        "INSERT INTO transcript_draft (session_id, kind, text, created_at) VALUES ('old', ?1, ?2, 0)",
                        params![kind, text],
                    )
                    .unwrap();
            }
            transaction.commit().unwrap();
            plain.pragma_update(None, "wal_checkpoint", "TRUNCATE").unwrap();
        }
        assert!(file_contains(&temp, "ESKIYAKUNIY"), "the test must start from text in the clear");

        let store = open_store(&temp.0);
        assert_eq!(store.history(1).unwrap()[0].text.as_deref(), Some("ESKIYAKUNIY"));
        assert_eq!(store.drafts_since(0).unwrap()[0].raw.as_deref(), Some("ESKIXOMMATN"));
        store.flush();
        for text in ["ESKIXOMMATN", "ESKIYAKUNIY"] {
            assert!(!file_contains(&temp, text), "{text} stayed in the file");
        }
    }

    #[test]
    fn sealing_again_finds_nothing_left_to_do() {
        let temp = Temp::new("again");
        {
            let store = open_store(&temp.0);
            let mut session = record("s1", "done");
            session.final_text = Some("birinchi".into());
            store.save(session);
            store.flush();
        }
        let mut connection = Connection::open(&temp.0).unwrap();
        assert_eq!(seal_old_drafts(&mut connection, &Sealer::new(&test_key())).unwrap(), 0);
        drop(connection);
        assert_eq!(open_store(&temp.0).history(1).unwrap()[0].text.as_deref(), Some("birinchi"));
    }

    #[test]
    fn with_no_key_nothing_is_written_down_and_nothing_is_lost() {
        let temp = Temp::new("nokey");
        {
            let store = open_store(&temp.0);
            let mut session = record("s1", "done");
            session.final_text = Some("birinchi".into());
            store.save(session);
            store.flush();
        }
        {
            let store = Store::open(&temp.0, None).unwrap();
            assert_eq!(store.history(1).unwrap()[0].text, None, "sealed text stays unread");
            let mut session = record("s2", "done");
            session.word_count = 3;
            session.final_text = Some("YOZILMASIN".into());
            store.save(session);
            store.flush();
            assert_eq!(store.usage_stats(0).unwrap().words, 3, "the numbers are still kept");
            assert!(!file_contains(&temp, "YOZILMASIN"));
        }
        let store = open_store(&temp.0);
        let rows = store.history(10).unwrap();
        assert_eq!(rows.iter().find(|row| row.id == "s1").unwrap().text.as_deref(), Some("birinchi"), "the key opens it again");
    }

    #[test]
    fn the_wrong_key_reads_nothing_and_breaks_nothing() {
        let temp = Temp::new("wrongkey");
        {
            let store = open_store(&temp.0);
            let mut session = record("s1", "done");
            session.final_text = Some("birinchi".into());
            store.save(session);
            store.flush();
        }
        let store = Store::open(&temp.0, Some(TextKey::generate())).unwrap();
        let rows = store.history(1).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].text, None);
    }

    #[test]
    fn clearing_the_history_leaves_no_text_in_the_file() {
        let temp = Temp::new("clear");
        let store = open_store(&temp.0);
        let mut session = record("s1", "done");
        session.final_text = Some("maxfiy".into());
        store.save(session);
        store.flush();
        let sealed: String = store.reader.lock().unwrap().query_row("SELECT text FROM transcript_draft", [], |row| row.get(0)).unwrap();
        store.clear_history().unwrap();
        store.reader.lock().unwrap().query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(())).unwrap();
        assert!(!file_contains(&temp, &sealed));
    }

    #[test]
    fn reopening_keeps_data_and_does_not_rerun_migrations() {
        let temp = Temp::new("reopen");
        {
            let store = open_store(&temp.0);
            store.save(record("a", "done"));
            store.flush();
        }
        let store = open_store(&temp.0);
        assert_eq!(store.history(10).unwrap().len(), 1);
    }
}
