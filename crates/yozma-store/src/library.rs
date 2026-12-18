//! The words, snippets, notes and settings that follow the account. Each row says whether it
//! changed here since the backend last confirmed it (`dirty`), and a delete leaves a row behind so
//! that it can travel too. What comes from the backend is taken only when it is newer.
//!
//! Snippets and notes stay sealed on disk as before; they are opened only to be sent.

use crate::{MAX_TRANSFORM_NAME_CHARS, MAX_TRANSFORM_PROMPT_CHARS, NOTE_KIND, SNIPPET_KIND, Store, get_setting};
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use yozma_core::library::{LibraryCursor, LibraryData, LibraryItem, LibraryKind, LibraryStore, RemoteStat, StatKind, StatRow};
use yozma_core::transforms::{builtin_transforms, is_builtin, is_valid_digit};

pub(crate) const SNIPPET: &str = "snippet";
pub(crate) const NOTE: &str = "note";
pub(crate) const TRANSFORM: &str = "transform";

const ACCOUNT_KEY: &str = "library_account";
const CURSOR_KEY: &str = "library_cursor";
const STATS_DEVICE_KEY: &str = "stats_device";
/// The transform run on every dictation. Stays with the device, but may name an account's own one.
const TRANSFORM_AUTO_KEY: &str = "transform_auto";

/// Choices that belong to the person rather than to this machine. How long the history is kept,
/// audio, where the Bar sits, voice donation and the transform run on every dictation stay with
/// the device.
const SYNCED_SETTINGS: &[&str] = &[
    "script",
    "apostrophe",
    "russian_words",
    "language_hints",
    "locale",
    "style_personal",
    "style_work",
    "style_email",
    "style_other",
    "style_own",
    "cleanup",
    "transforms_enabled",
    "sounds",
];

pub(crate) fn is_synced_setting(key: &str) -> bool {
    SYNCED_SETTINGS.contains(&key)
}

pub(crate) fn touch_setting(connection: &Connection, key: &str, at: i64) -> rusqlite::Result<()> {
    connection.execute(
        "INSERT INTO setting_sync (key, updated_at, dirty) VALUES (?1, ?2, 1) ON CONFLICT (key) DO UPDATE SET updated_at = ?2, dirty = 1",
        params![key, at],
    )?;
    Ok(())
}

/// A delete made here, to be sent.
pub(crate) fn bury(transaction: &Transaction, kind: &str, id: &str, at: i64) -> rusqlite::Result<()> {
    transaction.execute(
        "INSERT INTO library_tombstone (kind, item_id, deleted_at, dirty) VALUES (?1, ?2, ?3, 1)
         ON CONFLICT (kind, item_id) DO UPDATE SET deleted_at = ?3, dirty = 1",
        params![kind, id, at],
    )?;
    Ok(())
}

/// The item is back, so its delete must not travel any more.
pub(crate) fn unbury(transaction: &Transaction, kind: &str, id: &str) -> rusqlite::Result<()> {
    transaction.execute("DELETE FROM library_tombstone WHERE kind = ?1 AND item_id = ?2", params![kind, id])?;
    Ok(())
}

/// Notes written before syncing existed get the id every device will know them by.
pub(crate) fn fill_note_uids(connection: &Connection) -> rusqlite::Result<()> {
    let missing: Vec<i64> = {
        let mut statement = connection.prepare("SELECT id FROM note WHERE uid IS NULL")?;
        statement.query_map([], |row| row.get(0))?.collect::<Result<_, _>>()?
    };
    for id in missing {
        connection.execute("UPDATE note SET uid = ?1 WHERE id = ?2", params![uuid::Uuid::new_v4().to_string(), id])?;
    }
    Ok(())
}

fn set_value(connection: &Connection, key: &str, value: &str) -> rusqlite::Result<()> {
    connection
        .execute("INSERT INTO setting (key, value) VALUES (?1, ?2) ON CONFLICT (key) DO UPDATE SET value = ?2", params![key, value])?;
    Ok(())
}

/// When the item last changed here, deletes included. `None` if this device never had it.
fn local_time(transaction: &Transaction, kind: LibraryKind, id: &str) -> rusqlite::Result<Option<i64>> {
    let row = match kind {
        // A word from the starting list nobody touched is not anyone's change: the account's wins.
        LibraryKind::Term => {
            "SELECT updated_at FROM dictionary_entry WHERE term_norm = ?1 AND (source IN ('user', 'learned') OR deleted_at IS NOT NULL)"
        }
        LibraryKind::Snippet => "SELECT updated_at FROM snippet WHERE trigger_norm = ?1",
        LibraryKind::Note => "SELECT updated_at FROM note WHERE uid = ?1",
        LibraryKind::Setting => "SELECT updated_at FROM setting_sync WHERE key = ?1",
        LibraryKind::Transform => "SELECT updated_at FROM transform WHERE key = ?1",
    };
    let alive: Option<i64> = transaction.query_row(row, params![id], |row| row.get(0)).optional()?;
    let buried: Option<i64> = transaction
        .query_row("SELECT deleted_at FROM library_tombstone WHERE kind = ?1 AND item_id = ?2", params![kind.as_str(), id], |row| {
            row.get(0)
        })
        .optional()?;
    Ok(alive.max(buried))
}

impl Store {
    fn apply_one(&self, transaction: &Transaction, item: &LibraryItem) -> rusqlite::Result<bool> {
        if local_time(transaction, item.kind, &item.id)?.is_some_and(|local| local >= item.updated_at) {
            return Ok(false);
        }
        let (id, at) = (item.id.as_str(), item.updated_at);
        match (item.kind, &item.data) {
            (LibraryKind::Term, Some(LibraryData::Term { term, sounds_like, learned })) => {
                transaction.execute(
                    "INSERT INTO dictionary_entry (term, term_norm, sounds_like, source, created_at, updated_at, dirty) VALUES (?1, ?2, ?3, ?4, ?5, ?5, 0)
                     ON CONFLICT (locale, term_norm) DO UPDATE SET term = ?1, sounds_like = ?3, source = ?4, updated_at = ?5, deleted_at = NULL, dirty = 0",
                    params![term, id, sounds_like.join("\n"), if *learned { "learned" } else { "user" }, at],
                )?;
            }
            (LibraryKind::Term, None) => {
                // A word this device never had still has to stay away, so it is kept as deleted.
                let placeholder: String = id.chars().take(64).collect();
                transaction.execute(
                    "INSERT INTO dictionary_entry (term, term_norm, created_at, updated_at, deleted_at, dirty) VALUES (?1, ?2, ?3, ?3, ?3, 0)
                     ON CONFLICT (locale, term_norm) DO UPDATE SET deleted_at = ?3, updated_at = ?3, dirty = 0",
                    params![placeholder, id, at],
                )?;
            }
            (LibraryKind::Snippet, Some(LibraryData::Snippet { trigger, body })) => {
                let Some(sealer) = self.sealer.as_deref() else {
                    return Ok(false);
                };
                transaction.execute(
                    "INSERT INTO snippet (trigger, trigger_norm, body, created_at, updated_at, dirty) VALUES (?1, ?2, ?3, ?4, ?4, 0)
                     ON CONFLICT (trigger_norm) DO UPDATE SET trigger = ?1, body = ?3, updated_at = ?4, dirty = 0",
                    params![trigger, id, sealer.seal(body, id, SNIPPET_KIND), at],
                )?;
                unbury(transaction, SNIPPET, id)?;
            }
            (LibraryKind::Note, Some(LibraryData::Note { body, created_at })) => {
                let Some(sealer) = self.sealer.as_deref() else {
                    return Ok(false);
                };
                let sealed = sealer.seal(body, &created_at.to_string(), NOTE_KIND);
                let changed = transaction.execute(
                    "UPDATE note SET body = ?1, created_at = ?2, updated_at = ?3, dirty = 0 WHERE uid = ?4",
                    params![sealed, created_at, at, id],
                )?;
                if changed == 0 {
                    transaction.execute(
                        "INSERT INTO note (body, created_at, updated_at, uid, dirty) VALUES (?1, ?2, ?3, ?4, 0)",
                        params![sealed, created_at, at, id],
                    )?;
                }
                unbury(transaction, NOTE, id)?;
            }
            (LibraryKind::Setting, Some(LibraryData::Setting { value })) if is_synced_setting(id) => {
                set_value(transaction, id, value)?;
                transaction.execute(
                    "INSERT INTO setting_sync (key, updated_at, dirty) VALUES (?1, ?2, 0) ON CONFLICT (key) DO UPDATE SET updated_at = ?2, dirty = 0",
                    params![id, at],
                )?;
                return Ok(true);
            }
            (LibraryKind::Transform, Some(LibraryData::Transform { name, digit, prompt })) => {
                let fits = !is_builtin(id)
                    && (1..=MAX_TRANSFORM_NAME_CHARS).contains(&name.chars().count())
                    && (1..=MAX_TRANSFORM_PROMPT_CHARS).contains(&prompt.chars().count());
                if !fits {
                    return Ok(false);
                }
                // A digit taken here by another transform stays with that one: this one comes without.
                let digit = digit.filter(|digit| {
                    is_valid_digit(*digit) && !builtin_transforms().iter().any(|transform| transform.digit == Some(*digit))
                });
                let taken = match digit {
                    Some(digit) => transaction
                        .query_row("SELECT 1 FROM transform WHERE digit = ?1 AND key != ?2", params![digit, id], |_| Ok(()))
                        .optional()?
                        .is_some(),
                    None => false,
                };
                let digit = if taken { None } else { digit };
                transaction.execute(
                    "INSERT INTO transform (key, name, digit, prompt, created_at, updated_at, dirty) VALUES (?1, ?2, ?3, ?4, ?5, ?5, 0)
                     ON CONFLICT (key) DO UPDATE SET name = ?2, digit = ?3, prompt = ?4, updated_at = ?5, dirty = 0",
                    params![id, name, digit, prompt, at],
                )?;
                unbury(transaction, TRANSFORM, id)?;
            }
            (LibraryKind::Transform, None) => {
                // Nothing may keep running under a name that is gone.
                transaction.execute("UPDATE setting SET value = '' WHERE key = 'transform_auto' AND value = ?1", params![id])?;
            }
            // A setting this version does not follow, or data that does not fit the kind.
            _ => {}
        }
        // A snippet, note or transform deleted elsewhere: gone here, and remembered as deleted.
        if item.data.is_none() && matches!(item.kind, LibraryKind::Snippet | LibraryKind::Note | LibraryKind::Transform) {
            let (table, column, kind) = match item.kind {
                LibraryKind::Snippet => ("snippet", "trigger_norm", SNIPPET),
                LibraryKind::Note => ("note", "uid", NOTE),
                _ => ("transform", "key", TRANSFORM),
            };
            transaction.execute(&format!("DELETE FROM {table} WHERE {column} = ?1"), params![id])?;
            transaction.execute(
                "INSERT INTO library_tombstone (kind, item_id, deleted_at, dirty) VALUES (?1, ?2, ?3, 0)
                 ON CONFLICT (kind, item_id) DO UPDATE SET deleted_at = ?3, dirty = 0",
                params![kind, id, at],
            )?;
        }
        Ok(false)
    }

    fn pending_now(&self, limit: usize) -> rusqlite::Result<Vec<LibraryItem>> {
        let reader = self.reader.lock().unwrap();
        let mut items = Vec::new();
        {
            let mut statement = reader.prepare(
                "SELECT term, term_norm, sounds_like, source, updated_at, deleted_at FROM dictionary_entry
                 WHERE dirty = 1 AND (source IN ('user', 'learned') OR deleted_at IS NOT NULL)",
            )?;
            let rows = statement.query_map([], |row| {
                let sounds_like: String = row.get(2)?;
                let source: String = row.get(3)?;
                let deleted: Option<i64> = row.get(5)?;
                Ok(LibraryItem {
                    kind: LibraryKind::Term,
                    id: row.get(1)?,
                    updated_at: row.get(4)?,
                    data: deleted.is_none().then(|| LibraryData::Term {
                        term: row.get(0).unwrap_or_default(),
                        sounds_like: sounds_like.split('\n').filter(|form| !form.is_empty()).map(String::from).collect(),
                        learned: source == "learned",
                    }),
                })
            })?;
            for row in rows {
                items.push(row?);
            }
        }
        if let Some(sealer) = self.sealer.as_deref() {
            let mut statement = reader.prepare("SELECT trigger, trigger_norm, body, updated_at FROM snippet WHERE dirty = 1")?;
            let rows = statement.query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?, row.get::<_, String>(2)?, row.get::<_, i64>(3)?))
            })?;
            for row in rows {
                let (trigger, norm, stored, updated_at) = row?;
                // One the key does not open stays here rather than travel empty.
                if let Some(body) = sealer.open(&stored, &norm, SNIPPET_KIND) {
                    items.push(LibraryItem {
                        kind: LibraryKind::Snippet,
                        id: norm,
                        updated_at,
                        data: Some(LibraryData::Snippet { trigger, body }),
                    });
                }
            }
            let mut statement = reader.prepare("SELECT uid, body, created_at, updated_at FROM note WHERE dirty = 1 AND uid IS NOT NULL")?;
            let rows = statement.query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?, row.get::<_, i64>(2)?, row.get::<_, i64>(3)?))
            })?;
            for row in rows {
                let (uid, stored, created_at, updated_at) = row?;
                if let Some(body) = sealer.open(&stored, &created_at.to_string(), NOTE_KIND) {
                    items.push(LibraryItem {
                        kind: LibraryKind::Note,
                        id: uid,
                        updated_at,
                        data: Some(LibraryData::Note { body, created_at }),
                    });
                }
            }
        }
        {
            let mut statement = reader.prepare("SELECT key, name, digit, prompt, updated_at FROM transform WHERE dirty = 1")?;
            let rows = statement.query_map([], |row| {
                Ok(LibraryItem {
                    kind: LibraryKind::Transform,
                    id: row.get(0)?,
                    updated_at: row.get(4)?,
                    data: Some(LibraryData::Transform { name: row.get(1)?, digit: row.get(2)?, prompt: row.get(3)? }),
                })
            })?;
            for row in rows {
                items.push(row?);
            }
        }
        {
            let mut statement = reader.prepare("SELECT kind, item_id, deleted_at FROM library_tombstone WHERE dirty = 1")?;
            let rows = statement.query_map([], |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?, row.get::<_, i64>(2)?)))?;
            for row in rows {
                let (kind, id, updated_at) = row?;
                if let Some(kind) = LibraryKind::parse(&kind) {
                    items.push(LibraryItem { kind, id, updated_at, data: None });
                }
            }
        }
        {
            let mut statement = reader
                .prepare("SELECT s.key, s.updated_at, v.value FROM setting_sync s JOIN setting v ON v.key = s.key WHERE s.dirty = 1")?;
            let rows = statement.query_map([], |row| Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?, row.get::<_, String>(2)?)))?;
            for row in rows {
                let (key, updated_at, value) = row?;
                if is_synced_setting(&key) {
                    items.push(LibraryItem { kind: LibraryKind::Setting, id: key, updated_at, data: Some(LibraryData::Setting { value }) });
                }
            }
        }
        items.sort_by_key(|item| item.updated_at);
        items.truncate(limit);
        Ok(items)
    }

    fn mark_sent_now(&self, items: &[LibraryItem]) -> rusqlite::Result<()> {
        let mut reader = self.reader.lock().unwrap();
        let transaction = reader.transaction()?;
        for item in items {
            let (id, at) = (item.id.as_str(), item.updated_at);
            // Only if it has not changed again since it was read for sending.
            let sql = match (item.kind, item.data.is_some()) {
                (LibraryKind::Term, _) => "UPDATE dictionary_entry SET dirty = 0 WHERE term_norm = ?1 AND updated_at = ?2",
                (LibraryKind::Snippet, true) => "UPDATE snippet SET dirty = 0 WHERE trigger_norm = ?1 AND updated_at = ?2",
                (LibraryKind::Note, true) => "UPDATE note SET dirty = 0 WHERE uid = ?1 AND updated_at = ?2",
                (LibraryKind::Setting, _) => "UPDATE setting_sync SET dirty = 0 WHERE key = ?1 AND updated_at = ?2",
                (LibraryKind::Transform, true) => "UPDATE transform SET dirty = 0 WHERE key = ?1 AND updated_at = ?2",
                (LibraryKind::Snippet | LibraryKind::Note | LibraryKind::Transform, false) => {
                    transaction.execute(
                        "UPDATE library_tombstone SET dirty = 0 WHERE kind = ?1 AND item_id = ?2 AND deleted_at = ?3",
                        params![item.kind.as_str(), id, at],
                    )?;
                    continue;
                }
            };
            transaction.execute(sql, params![id, at])?;
        }
        transaction.commit()
    }

    fn adopt_now(&self, account: &str) -> rusqlite::Result<()> {
        let mut reader = self.reader.lock().unwrap();
        let transaction = reader.transaction()?;
        match get_setting(&transaction, ACCOUNT_KEY)? {
            // The same account again: nothing changes hands.
            Some(previous) if previous == account => {}
            // Someone else was here: theirs is put aside, and this account's own comes back.
            Some(previous) => {
                put_aside(&transaction, &previous)?;
                bring_back(&transaction, account)?;
            }
            // The first account on this device takes everything already here, as before.
            None => join_first_account(&transaction, account)?,
        }
        set_value(&transaction, ACCOUNT_KEY, account)?;
        set_value(&transaction, CURSOR_KEY, "0")?;
        transaction.commit()
    }

    fn pending_stats_now(&self, limit: usize) -> rusqlite::Result<Vec<StatRow>> {
        let reader = self.reader.lock().unwrap();
        let mut rows = Vec::new();
        {
            let mut statement = reader.prepare(
                "SELECT hour, words, speaking_ms, fixes, dictionary_fixes FROM usage_hour WHERE dirty = 1 ORDER BY hour LIMIT ?1",
            )?;
            let hours = statement.query_map(params![limit as i64], |row| {
                Ok(StatRow {
                    kind: StatKind::Hour,
                    bucket: row.get::<_, i64>(0)?.to_string(),
                    words: count(row.get(1)?),
                    speaking_ms: count(row.get(2)?),
                    fixes: count(row.get(3)?),
                    dictionary_fixes: count(row.get(4)?),
                })
            })?;
            for row in hours {
                rows.push(row?);
            }
        }
        let left = limit.saturating_sub(rows.len());
        let mut statement = reader.prepare("SELECT category, words FROM usage_app WHERE dirty = 1 ORDER BY category LIMIT ?1")?;
        let apps = statement.query_map(params![left as i64], |row| {
            Ok(StatRow {
                kind: StatKind::App,
                bucket: row.get(0)?,
                words: count(row.get(1)?),
                speaking_ms: 0,
                fixes: 0,
                dictionary_fixes: 0,
            })
        })?;
        for row in apps {
            rows.push(row?);
        }
        Ok(rows)
    }

    fn mark_stats_sent_now(&self, rows: &[StatRow]) -> rusqlite::Result<()> {
        let mut reader = self.reader.lock().unwrap();
        let transaction = reader.transaction()?;
        for row in rows {
            // Only if nothing was counted since it was read for sending.
            match row.kind {
                StatKind::Hour => {
                    let Ok(hour) = row.bucket.parse::<i64>() else { continue };
                    transaction.execute(
                        "UPDATE usage_hour SET dirty = 0 WHERE hour = ?1 AND words = ?2 AND speaking_ms = ?3 AND fixes = ?4 AND dictionary_fixes = ?5",
                        params![hour, row.words as i64, row.speaking_ms as i64, row.fixes as i64, row.dictionary_fixes as i64],
                    )?;
                }
                StatKind::App => {
                    transaction.execute(
                        "UPDATE usage_app SET dirty = 0 WHERE category = ?1 AND words = ?2",
                        params![row.bucket, row.words as i64],
                    )?;
                }
            }
        }
        transaction.commit()
    }

    fn apply_stats_now(&self, account: &str, rows: &[RemoteStat], cursor: u64) -> rusqlite::Result<()> {
        let mut reader = self.reader.lock().unwrap();
        let transaction = reader.transaction()?;
        let own = get_setting(&transaction, STATS_DEVICE_KEY)?;
        for remote in rows {
            // This device's own rows are already here, counted as they happen.
            if own.as_deref() == Some(remote.device.as_str()) {
                continue;
            }
            let row = &remote.row;
            transaction.execute(
                "INSERT INTO usage_remote (account, device, kind, bucket, words, speaking_ms, fixes, dictionary_fixes) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
                 ON CONFLICT (account, device, kind, bucket) DO UPDATE SET words = ?5, speaking_ms = ?6, fixes = ?7, dictionary_fixes = ?8",
                params![
                    account,
                    remote.device,
                    row.kind.as_str(),
                    row.bucket,
                    row.words.min(i64::MAX as u64) as i64,
                    row.speaking_ms.min(i64::MAX as u64) as i64,
                    row.fixes.min(i64::MAX as u64) as i64,
                    row.dictionary_fixes.min(i64::MAX as u64) as i64
                ],
            )?;
        }
        transaction.execute(
            "INSERT INTO usage_remote_cursor (account, cursor) VALUES (?1, ?2) ON CONFLICT (account) DO UPDATE SET cursor = ?2",
            params![account, cursor.min(i64::MAX as u64) as i64],
        )?;
        transaction.commit()
    }
}

fn count(value: i64) -> u64 {
    value.max(0) as u64
}

/// Words that are someone's own: typed, learned, or a starting word they deleted.
const OWN_TERMS: &str = "source IN ('user', 'learned') OR deleted_at IS NOT NULL";

/// The settings put aside with an account: those that follow it, and the transform that runs on
/// every dictation, which may be one of that account's own.
fn stashed_settings() -> impl Iterator<Item = &'static str> {
    SYNCED_SETTINGS.iter().copied().chain(std::iter::once(TRANSFORM_AUTO_KEY))
}

/// The first account ever signed in here: everything already on this device goes to it.
fn join_first_account(transaction: &Transaction, account: &str) -> rusqlite::Result<()> {
    transaction.execute(&format!("UPDATE dictionary_entry SET dirty = 1 WHERE {OWN_TERMS}"), [])?;
    transaction.execute("UPDATE snippet SET dirty = 1", [])?;
    transaction.execute("UPDATE note SET dirty = 1", [])?;
    transaction.execute("UPDATE transform SET dirty = 1", [])?;
    transaction.execute("UPDATE library_tombstone SET dirty = 1", [])?;
    // A setting chosen before syncing existed has no time: any choice from the account beats it.
    for key in SYNCED_SETTINGS {
        if get_setting(transaction, key)?.is_some() {
            transaction.execute("INSERT OR IGNORE INTO setting_sync (key, updated_at, dirty) VALUES (?1, 1, 1)", params![key])?;
        }
    }
    transaction.execute("UPDATE setting_sync SET dirty = 1", [])?;
    transaction.execute("UPDATE usage_hour SET dirty = 1", [])?;
    transaction.execute("UPDATE usage_app SET dirty = 1", [])?;
    // Dictations made before anyone signed in are this account's too.
    transaction.execute("UPDATE dictation_session SET account = ?1 WHERE account IS NULL", params![account])?;
    Ok(())
}

/// Everything of `account`'s moves aside, unsent changes and all, and the lists are left as on a
/// new device: the starting dictionary, no snippets, notes or transforms, no statistics. The
/// settings keep their values but no longer count as anyone's change. Its dictations stay where
/// they are, marked as its own.
fn put_aside(transaction: &Transaction, account: &str) -> rusqlite::Result<()> {
    for table in ["dictionary_entry", "snippet", "note", "transform", "tombstone", "setting", "usage_hour", "usage_app"] {
        // Left from nothing that should happen; what is in the lists now is newer.
        transaction.execute(&format!("DELETE FROM stash_{table} WHERE account = ?1"), params![account])?;
    }
    // Every note needs the id it is put aside under.
    fill_note_uids(transaction)?;
    transaction.execute(
        &format!(
            "INSERT INTO stash_dictionary_entry (account, locale, term, term_norm, sounds_like, source, use_count, created_at, updated_at, deleted_at, dirty)
             SELECT ?1, locale, term, term_norm, sounds_like, source, use_count, created_at, updated_at, deleted_at, dirty FROM dictionary_entry WHERE {OWN_TERMS}"
        ),
        params![account],
    )?;
    transaction.execute(&format!("DELETE FROM dictionary_entry WHERE {OWN_TERMS}"), [])?;
    // A starting word someone changed or deleted is back as it starts.
    crate::insert_seed(transaction)?;
    transaction.execute(
        "INSERT INTO stash_snippet (account, trigger, trigger_norm, body, created_at, updated_at, dirty)
         SELECT ?1, trigger, trigger_norm, body, created_at, updated_at, dirty FROM snippet",
        params![account],
    )?;
    transaction.execute("DELETE FROM snippet", [])?;
    transaction.execute(
        "INSERT INTO stash_note (account, uid, body, created_at, updated_at, dirty)
         SELECT ?1, uid, body, created_at, updated_at, dirty FROM note",
        params![account],
    )?;
    transaction.execute("DELETE FROM note", [])?;
    transaction.execute(
        "INSERT INTO stash_transform (account, key, name, digit, prompt, created_at, updated_at, dirty)
         SELECT ?1, key, name, digit, prompt, created_at, updated_at, dirty FROM transform",
        params![account],
    )?;
    transaction.execute("DELETE FROM transform", [])?;
    transaction.execute(
        "INSERT INTO stash_tombstone (account, kind, item_id, deleted_at, dirty) SELECT ?1, kind, item_id, deleted_at, dirty FROM library_tombstone",
        params![account],
    )?;
    transaction.execute("DELETE FROM library_tombstone", [])?;
    for key in stashed_settings() {
        let value = get_setting(transaction, key)?;
        let sync: Option<(i64, i64)> = transaction
            .query_row("SELECT updated_at, dirty FROM setting_sync WHERE key = ?1", params![key], |row| Ok((row.get(0)?, row.get(1)?)))
            .optional()?;
        if value.is_some() || sync.is_some() {
            transaction.execute(
                "INSERT INTO stash_setting (account, key, value, updated_at, dirty) VALUES (?1, ?2, ?3, ?4, ?5)",
                params![account, key, value, sync.map(|(at, _)| at), sync.map(|(_, dirty)| dirty)],
            )?;
        }
    }
    transaction.execute("DELETE FROM setting_sync", [])?;
    // A transform of the account that left must not keep running for the next one.
    let auto = get_setting(transaction, TRANSFORM_AUTO_KEY)?.unwrap_or_default();
    if !auto.is_empty() && !is_builtin(&auto) {
        set_value(transaction, TRANSFORM_AUTO_KEY, "")?;
    }
    transaction.execute(
        "INSERT INTO stash_usage_hour (account, hour, words, speaking_ms, fixes, dictionary_fixes, dirty)
         SELECT ?1, hour, words, speaking_ms, fixes, dictionary_fixes, dirty FROM usage_hour",
        params![account],
    )?;
    transaction.execute("DELETE FROM usage_hour", [])?;
    transaction.execute(
        "INSERT INTO stash_usage_app (account, category, words, dirty) SELECT ?1, category, words, dirty FROM usage_app",
        params![account],
    )?;
    transaction.execute("DELETE FROM usage_app", [])?;
    Ok(())
}

/// What `put_aside` kept of `account`, back in the lists exactly as it was. Nothing if this
/// account was never signed in here.
fn bring_back(transaction: &Transaction, account: &str) -> rusqlite::Result<()> {
    transaction.execute(
        "DELETE FROM dictionary_entry WHERE EXISTS (SELECT 1 FROM stash_dictionary_entry s
           WHERE s.account = ?1 AND s.locale = dictionary_entry.locale AND s.term_norm = dictionary_entry.term_norm)",
        params![account],
    )?;
    transaction.execute(
        "INSERT INTO dictionary_entry (locale, term, term_norm, sounds_like, source, use_count, created_at, updated_at, deleted_at, dirty)
         SELECT locale, term, term_norm, sounds_like, source, use_count, created_at, updated_at, deleted_at, dirty FROM stash_dictionary_entry WHERE account = ?1",
        params![account],
    )?;
    transaction.execute(
        "INSERT INTO snippet (trigger, trigger_norm, body, created_at, updated_at, dirty)
         SELECT trigger, trigger_norm, body, created_at, updated_at, dirty FROM stash_snippet WHERE account = ?1",
        params![account],
    )?;
    transaction.execute(
        "INSERT INTO note (body, created_at, updated_at, uid, dirty)
         SELECT body, created_at, updated_at, uid, dirty FROM stash_note WHERE account = ?1 ORDER BY created_at",
        params![account],
    )?;
    transaction.execute(
        "INSERT INTO transform (key, name, digit, prompt, created_at, updated_at, dirty)
         SELECT key, name, digit, prompt, created_at, updated_at, dirty FROM stash_transform WHERE account = ?1",
        params![account],
    )?;
    transaction.execute(
        "INSERT INTO library_tombstone (kind, item_id, deleted_at, dirty) SELECT kind, item_id, deleted_at, dirty FROM stash_tombstone WHERE account = ?1",
        params![account],
    )?;
    let settings: Vec<StashedSetting> = {
        let mut statement = transaction.prepare("SELECT key, value, updated_at, dirty FROM stash_setting WHERE account = ?1")?;
        statement.query_map(params![account], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)))?.collect::<Result<_, _>>()?
    };
    // Only an account that was here before has its own choices to put back; a new one keeps what
    // this device has until its account says otherwise.
    if !settings.is_empty() {
        for key in stashed_settings() {
            transaction.execute("DELETE FROM setting WHERE key = ?1", params![key])?;
        }
    }
    for (key, value, updated_at, dirty) in settings {
        if let Some(value) = value {
            set_value(transaction, &key, &value)?;
        }
        if let (Some(updated_at), Some(dirty)) = (updated_at, dirty) {
            transaction
                .execute("INSERT INTO setting_sync (key, updated_at, dirty) VALUES (?1, ?2, ?3)", params![key, updated_at, dirty])?;
        }
    }
    transaction.execute(
        "INSERT INTO usage_hour (hour, words, speaking_ms, fixes, dictionary_fixes, dirty)
         SELECT hour, words, speaking_ms, fixes, dictionary_fixes, dirty FROM stash_usage_hour WHERE account = ?1",
        params![account],
    )?;
    transaction.execute(
        "INSERT INTO usage_app (category, words, dirty) SELECT category, words, dirty FROM stash_usage_app WHERE account = ?1",
        params![account],
    )?;
    for table in ["dictionary_entry", "snippet", "note", "transform", "tombstone", "setting", "usage_hour", "usage_app"] {
        transaction.execute(&format!("DELETE FROM stash_{table} WHERE account = ?1"), params![account])?;
    }
    Ok(())
}

/// A setting put aside: its key, its value if it had one, and its sync state if it had one.
type StashedSetting = (String, Option<String>, Option<i64>, Option<i64>);

impl LibraryStore for Store {
    fn library_cursor(&self) -> LibraryCursor {
        let reader = self.reader.lock().unwrap();
        LibraryCursor {
            account: get_setting(&reader, ACCOUNT_KEY).ok().flatten(),
            cursor: get_setting(&reader, CURSOR_KEY).ok().flatten().and_then(|value| value.parse().ok()).unwrap_or(0),
        }
    }

    fn set_library_cursor(&self, cursor: u64) {
        if let Err(error) = set_value(&self.reader.lock().unwrap(), CURSOR_KEY, &cursor.to_string()) {
            log::error!("could not keep the library cursor: {error}");
        }
    }

    fn adopt_account(&self, account: &str) {
        if let Err(error) = self.adopt_now(account) {
            log::error!("could not get the library ready for this account: {error}");
        }
    }

    fn pending(&self, limit: usize) -> Vec<LibraryItem> {
        self.pending_now(limit).unwrap_or_else(|error| {
            log::error!("could not read the library changes: {error}");
            Vec::new()
        })
    }

    fn mark_sent(&self, items: &[LibraryItem]) {
        if let Err(error) = self.mark_sent_now(items) {
            // Sent again next time, and the backend keeps the same change once.
            log::error!("could not note what the library sent: {error}");
        }
    }

    fn stats_device(&self) -> Option<String> {
        get_setting(&self.reader.lock().unwrap(), STATS_DEVICE_KEY).ok().flatten()
    }

    fn set_dictionary_cap(&self, cap: Option<u32>) {
        Store::set_dictionary_cap(self, cap);
    }

    fn pending_stats(&self, limit: usize) -> Vec<StatRow> {
        self.flush();
        self.pending_stats_now(limit).unwrap_or_else(|error| {
            log::error!("could not read the statistics to send: {error}");
            Vec::new()
        })
    }

    fn mark_stats_sent(&self, rows: &[StatRow]) {
        if let Err(error) = self.mark_stats_sent_now(rows) {
            // Sent again next time, and the backend takes the same numbers once.
            log::error!("could not note what the statistics sent: {error}");
        }
    }

    fn stats_cursor(&self, account: &str) -> u64 {
        let reader = self.reader.lock().unwrap();
        reader
            .query_row("SELECT cursor FROM usage_remote_cursor WHERE account = ?1", params![account], |row| row.get::<_, i64>(0))
            .optional()
            .ok()
            .flatten()
            .map_or(0, count)
    }

    fn apply_stats(&self, account: &str, rows: &[RemoteStat], cursor: u64) -> Result<(), String> {
        self.apply_stats_now(account, rows, cursor).map_err(|error| format!("could not take in the statistics: {error}"))
    }

    fn apply(&self, items: &[LibraryItem]) -> Result<bool, String> {
        let mut reader = self.reader.lock().unwrap();
        let mut settings_changed = false;
        let result = (|| {
            let transaction = reader.transaction()?;
            for item in items {
                settings_changed |= self.apply_one(&transaction, item)?;
            }
            transaction.commit()
        })();
        result.map_err(|error| format!("could not take in the library changes: {error}"))?;
        Ok(settings_changed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::TextKey;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};
    use yozma_core::ports::SessionStore;

    fn store() -> Store {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let dir = std::env::temp_dir().join(format!("yozma-library-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::SeqCst)));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Store::open(&dir.join("yozma.db"), Some(TextKey::from_bytes(*b"library-tests-only-not-a-secret!"))).unwrap()
    }

    fn ids(items: &[LibraryItem]) -> Vec<(LibraryKind, String, bool)> {
        let mut ids: Vec<_> = items.iter().map(|item| (item.kind, item.id.clone(), item.data.is_some())).collect();
        ids.sort_by(|a, b| a.1.cmp(&b.1));
        ids
    }

    fn word(id: &str, term: &str, at: i64) -> LibraryItem {
        let data = LibraryData::Term { term: term.into(), sounds_like: vec!["peymi".into()], learned: false };
        LibraryItem { kind: LibraryKind::Term, id: id.into(), updated_at: at, data: Some(data) }
    }

    fn snippet(id: &str, body: &str, at: i64) -> LibraryItem {
        LibraryItem {
            kind: LibraryKind::Snippet,
            id: id.into(),
            updated_at: at,
            data: Some(LibraryData::Snippet { trigger: id.into(), body: body.into() }),
        }
    }

    const NOTE_ID: &str = "8f14e45f-ceea-467a-9b36-111111111111";

    #[test]
    fn only_what_the_person_changed_waits_to_be_sent_and_the_starting_list_does_not() {
        let store = store();
        assert!(store.pending(1_000).is_empty(), "the starting dictionary is nobody's change");
        store.add_term("Payme", &["peymi".into()]).unwrap();
        store.save_snippet(None, "manzil", "Toshkent").unwrap();
        let note = store.save_note(None, "non olish").unwrap();
        store.set_setting("script", "cyrillic").unwrap();
        store.set_setting("bar_x", "40").unwrap();
        let pending = store.pending(1_000);
        // The Bar's place stays with this machine.
        assert_eq!(pending.len(), 4, "{:?}", ids(&pending));
        let sent_note = pending.iter().find(|item| item.kind == LibraryKind::Note).unwrap().clone();
        assert!(matches!(&sent_note.data, Some(LibraryData::Note { body, .. }) if body == "non olish"));

        store.mark_sent(&pending);
        assert!(store.pending(1_000).is_empty());
        store.delete_note(note).unwrap();
        assert_eq!(ids(&store.pending(1_000)), vec![(LibraryKind::Note, sent_note.id.clone(), false)]);
    }

    #[test]
    fn a_change_made_while_sending_is_sent_again() {
        let store = store();
        store.add_term("Payme", &[]).unwrap();
        let read = store.pending(10);
        std::thread::sleep(std::time::Duration::from_millis(3));
        store.add_term("Payme", &["peymi".into()]).unwrap();
        store.mark_sent(&read);
        assert_eq!(store.pending(10).len(), 1);
    }

    #[test]
    fn the_later_change_wins_on_both_sides() {
        let store = store();
        store.add_term("Payme", &["eski".into()]).unwrap();
        let local = store.pending(10)[0].updated_at;
        // Older than what is here: ignored, and what is here still goes out.
        store.apply(&[word("payme", "Payme", local - 1)]).unwrap();
        assert_eq!(store.pending(10).len(), 1);
        // Newer: taken, and nothing is left to send.
        store.apply(&[word("payme", "PAYME", local + 1)]).unwrap();
        assert!(store.pending(10).is_empty());
        let entry = SessionStore::dictionary(&store).into_iter().find(|entry| entry.term == "PAYME").unwrap();
        assert_eq!(entry.sounds_like, vec!["peymi".to_string()]);
    }

    #[test]
    fn a_word_from_the_account_beats_the_same_word_from_the_starting_list() {
        let store = store();
        let seeded = SessionStore::dictionary(&store)[0].term.clone();
        let (_, norm) = yozma_text::normalize_term(&seeded).unwrap();
        // Written long before this device was set up, yet nobody here chose the seeded one.
        store.apply(&[word(&norm, &seeded, 1)]).unwrap();
        let entry = SessionStore::dictionary(&store).into_iter().find(|entry| entry.term == seeded).unwrap();
        assert_eq!(entry.sounds_like, vec!["peymi".to_string()]);
    }

    #[test]
    fn deletes_travel_both_ways() {
        let store = store();
        let note = LibraryData::Note { body: "eslatma".into(), created_at: 5 };
        store
            .apply(&[
                snippet("manzil", "Chilonzor", 10),
                LibraryItem { kind: LibraryKind::Note, id: NOTE_ID.into(), updated_at: 10, data: Some(note) },
            ])
            .unwrap();
        assert_eq!(store.snippet_rows().unwrap()[0].body, "Chilonzor");
        assert_eq!(store.note_rows().unwrap()[0].body, "eslatma");
        store
            .apply(&[
                LibraryItem { kind: LibraryKind::Snippet, id: "manzil".into(), updated_at: 20, data: None },
                LibraryItem { kind: LibraryKind::Note, id: NOTE_ID.into(), updated_at: 20, data: None },
            ])
            .unwrap();
        assert!(store.snippet_rows().unwrap().is_empty());
        assert!(store.note_rows().unwrap().is_empty());
        assert!(store.pending(10).is_empty(), "a delete that came from elsewhere is not sent back");
        // A stale copy of what was deleted does not bring it back.
        store.apply(&[snippet("manzil", "x", 15)]).unwrap();
        assert!(store.snippet_rows().unwrap().is_empty());
        // A word deleted elsewhere goes here too, even one from the starting list.
        let seeded = SessionStore::dictionary(&store)[0].term.clone();
        let (_, norm) = yozma_text::normalize_term(&seeded).unwrap();
        store.apply(&[LibraryItem { kind: LibraryKind::Term, id: norm, updated_at: 1, data: None }]).unwrap();
        assert!(!SessionStore::dictionary(&store).iter().any(|entry| entry.term == seeded));
    }

    #[test]
    fn renaming_a_snippet_deletes_the_old_trigger_elsewhere() {
        let store = store();
        store.save_snippet(None, "manzil", "Toshkent").unwrap();
        store.mark_sent(&store.pending(10));
        let id = store.snippet_rows().unwrap()[0].id;
        store.save_snippet(Some(id), "uy", "Toshkent").unwrap();
        let expected = vec![(LibraryKind::Snippet, "manzil".to_string(), false), (LibraryKind::Snippet, "uy".to_string(), true)];
        assert_eq!(ids(&store.pending(10)), expected);
    }

    #[test]
    fn a_new_account_gets_everything_here_and_nothing_is_lost() {
        let store = store();
        store.add_term("Payme", &[]).unwrap();
        store.save_snippet(None, "manzil", "Toshkent").unwrap();
        store.set_setting("script", "cyrillic").unwrap();
        store.mark_sent(&store.pending(10));
        assert!(store.pending(10).is_empty());

        store.adopt_account("someone-else");
        assert_eq!(store.library_cursor(), LibraryCursor { account: Some("someone-else".into()), cursor: 0 });
        assert_eq!(store.pending(10).len(), 3);
        store.set_library_cursor(7);
        assert_eq!(store.library_cursor().cursor, 7);
    }

    #[test]
    fn a_setting_chosen_before_syncing_gives_way_to_the_account() {
        let store = store();
        let setting = |key: &str, value: &str, at| LibraryItem {
            kind: LibraryKind::Setting,
            id: key.into(),
            updated_at: at,
            data: Some(LibraryData::Setting { value: value.into() }),
        };
        store.reader.lock().unwrap().execute("INSERT INTO setting (key, value) VALUES ('script', 'latin')", []).unwrap();
        store.adopt_account("me");
        assert_eq!(store.apply(&[setting("script", "cyrillic", 5)]), Ok(true));
        assert_eq!(SessionStore::settings(&store).script, yozma_text::Script::Cyrillic);
        // One this device keeps for itself is never taken from elsewhere.
        assert_eq!(store.apply(&[setting("bar_x", "999", 5)]), Ok(false));
        assert_eq!(store.hub_setting("bar_x").unwrap(), None);
    }

    #[test]
    fn whoever_listens_hears_about_each_change() {
        let store = store();
        let heard = Arc::new(AtomicUsize::new(0));
        let counter = heard.clone();
        store.on_library_change(move || {
            counter.fetch_add(1, Ordering::SeqCst);
        });
        store.add_term("Payme", &[]).unwrap();
        store.delete_term("Payme").unwrap();
        store.set_setting("bar_x", "10").unwrap();
        store.set_setting("locale", "ru").unwrap();
        assert_eq!(heard.load(Ordering::SeqCst), 3);
    }

    fn transform(key: &str, digit: Option<u8>, at: i64) -> LibraryItem {
        let data = LibraryData::Transform { name: "Qisqa".into(), digit, prompt: "Qisqaroq qil".into() };
        LibraryItem { kind: LibraryKind::Transform, id: key.into(), updated_at: at, data: Some(data) }
    }

    fn own_transforms(store: &Store) -> Vec<(String, Option<u8>)> {
        SessionStore::transforms(store)
            .into_iter()
            .filter(|transform| transform.custom)
            .map(|transform| (transform.key, transform.digit))
            .collect()
    }

    #[test]
    fn own_transforms_travel_and_a_taken_digit_stays_with_the_one_here() {
        let store = store();
        store.save_transform(None, "Mening", Some(4), "Rasmiyroq").unwrap();
        let mine = own_transforms(&store)[0].0.clone();
        let pending = store.pending(10);
        assert_eq!(ids(&pending), vec![(LibraryKind::Transform, mine.clone(), true)]);
        store.mark_sent(&pending);

        // From another device, wanting the same digit: it arrives, without the digit.
        store.apply(&[transform("custom-9", Some(4), 5)]).unwrap();
        let mut transforms = own_transforms(&store);
        transforms.sort();
        assert_eq!(transforms, vec![(mine.clone(), Some(4)), ("custom-9".to_string(), None)]);
        assert!(store.pending(10).is_empty(), "what came from the account is not sent back");

        // A built-in key from elsewhere is never taken.
        store.apply(&[transform(yozma_core::transforms::builtin_transforms()[0].key.as_str(), None, 5)]).unwrap();
        assert_eq!(own_transforms(&store).len(), 2);
    }

    #[test]
    fn deleting_or_resetting_transforms_reaches_the_other_devices() {
        let store = store();
        store.save_transform(None, "Bir", None, "Birinchi").unwrap();
        std::thread::sleep(std::time::Duration::from_millis(2));
        store.save_transform(None, "Ikki", None, "Ikkinchi").unwrap();
        store.mark_sent(&store.pending(10));
        let keys: Vec<String> = own_transforms(&store).into_iter().map(|(key, _)| key).collect();
        store.set_setting("transform_auto", &keys[0]).unwrap();
        store.reset_transforms().unwrap();
        let mut expected: Vec<_> = keys.iter().map(|key| (LibraryKind::Transform, key.clone(), false)).collect();
        expected.sort_by(|a, b| a.1.cmp(&b.1));
        assert_eq!(ids(&store.pending(10)), expected);

        // A delete from elsewhere also stops it running on every dictation here.
        let other = store_with_auto();
        other.apply(&[LibraryItem { kind: LibraryKind::Transform, id: "custom-7".into(), updated_at: i64::MAX / 2, data: None }]).unwrap();
        assert!(own_transforms(&other).is_empty());
        assert_eq!(other.hub_setting("transform_auto").unwrap().as_deref(), Some(""));
    }

    fn store_with_auto() -> Store {
        let store = store();
        store.apply(&[transform("custom-7", Some(5), 5)]).unwrap();
        store.set_setting("transform_auto", "custom-7").unwrap();
        store
    }

    #[test]
    fn notes_from_before_syncing_get_an_id() {
        let store = store();
        let id = store.save_note(None, "bir").unwrap();
        let reader = store.reader.lock().unwrap();
        reader.execute("UPDATE note SET uid = NULL WHERE id = ?1", params![id]).unwrap();
        fill_note_uids(&reader).unwrap();
        let uid: String = reader.query_row("SELECT uid FROM note WHERE id = ?1", params![id], |row| row.get(0)).unwrap();
        assert_eq!(uid.len(), 36);
    }

    fn dictation(id: &str, words: u32, category: &'static str) -> yozma_core::record::SessionRecord {
        yozma_core::record::SessionRecord {
            id: id.into(),
            state: "done".into(),
            trigger: "push_to_talk",
            locale_hint: "uz-UZ".into(),
            started_at_ms: 1_800_000_000_000,
            duration_ms: 6_000,
            word_count: words,
            fixes: 2,
            dictionary_fixes: 1,
            app_category: category,
            stt_provider: "fake".into(),
            stt_model: "fake-1".into(),
            final_text: Some(format!("{id} matni")),
            ..Default::default()
        }
    }

    fn own_words(store: &Store) -> Vec<String> {
        let mut words: Vec<String> = SessionStore::dictionary(store)
            .into_iter()
            .filter(|entry| entry.kind == yozma_text::TermKind::User)
            .map(|entry| entry.term)
            .collect();
        words.sort();
        words
    }

    fn history_ids(store: &Store) -> Vec<String> {
        let mut ids: Vec<String> = store.history(100).unwrap().into_iter().map(|row| row.id).collect();
        ids.sort();
        ids
    }

    #[test]
    fn each_account_keeps_its_own_and_gets_it_back() {
        let store = store();
        store.adopt_account("a");
        store.add_term("Payme", &["peymi".into()]).unwrap();
        store.save_snippet(None, "manzil", "Toshkent").unwrap();
        store.save_note(None, "A eslatmasi").unwrap();
        store.save_transform(None, "Qisqa", Some(4), "Qisqaroq qil").unwrap();
        let a_transform = own_transforms(&store)[0].0.clone();
        store.set_setting("transform_auto", &a_transform).unwrap();
        store.set_setting("script", "cyrillic").unwrap();
        store.save(dictation("a-1", 40, "email"));
        store.flush();
        // Part of it reached the account, part did not: neither may be lost.
        let sent: Vec<_> = store.pending(100).into_iter().filter(|item| item.kind == LibraryKind::Term).collect();
        store.mark_sent(&sent);
        let unsent = ids(&store.pending(100));
        assert_eq!(store.insights(0).unwrap().words, 40);

        store.adopt_account("b");
        assert!(own_words(&store).is_empty(), "B sees none of A's words");
        assert!(store.snippet_rows().unwrap().is_empty());
        assert!(store.note_rows().unwrap().is_empty());
        assert!(own_transforms(&store).is_empty());
        assert_eq!(store.hub_setting("transform_auto").unwrap().as_deref(), Some(""), "A's transform no longer runs");
        assert!(store.pending(100).is_empty(), "nothing of A's goes to B");
        assert!(store.pending_stats(100).is_empty());
        let insights = store.insights(0).unwrap();
        assert_eq!((insights.words, insights.apps.len()), (0, 0), "B's statistics start at nothing");
        assert!(history_ids(&store).is_empty(), "A's dictations are not B's");
        assert!(SessionStore::dictionary(&store).len() > 200, "B still has the starting dictionary");
        // B's own work, while B is here.
        store.add_term("Click", &[]).unwrap();
        store.save_snippet(None, "manzil", "Samarqand").unwrap();
        store.save(dictation("b-1", 7, "chat"));
        store.flush();
        assert_eq!(history_ids(&store), vec!["b-1".to_string()]);

        store.adopt_account("a");
        assert_eq!(own_words(&store), vec!["Payme".to_string()]);
        assert_eq!(store.snippet_rows().unwrap()[0].body, "Toshkent");
        assert_eq!(store.note_rows().unwrap()[0].body, "A eslatmasi");
        assert_eq!(own_transforms(&store), vec![(a_transform.clone(), Some(4))]);
        assert_eq!(store.hub_setting("transform_auto").unwrap(), Some(a_transform));
        assert_eq!(SessionStore::settings(&store).script, yozma_text::Script::Cyrillic);
        assert_eq!(ids(&store.pending(100)), unsent, "what A had not sent yet is still waiting to go to A");
        let insights = store.insights(0).unwrap();
        assert_eq!((insights.words, insights.fixes), (40, 2));
        assert_eq!(insights.apps, vec![("email".to_string(), 40)]);
        assert_eq!(history_ids(&store), vec!["a-1".to_string()]);

        // And B's things are kept for B in the same way.
        store.adopt_account("b");
        assert_eq!(own_words(&store), vec!["Click".to_string()]);
        assert_eq!(store.snippet_rows().unwrap()[0].body, "Samarqand");
        assert_eq!(store.insights(0).unwrap().words, 7);
        assert_eq!(history_ids(&store), vec!["b-1".to_string()]);
    }

    #[test]
    fn a_new_account_keeps_the_choices_on_this_device_without_sending_them() {
        let store = store();
        store.adopt_account("a");
        store.set_setting("script", "cyrillic").unwrap();
        store.adopt_account("b");
        assert_eq!(SessionStore::settings(&store).script, yozma_text::Script::Cyrillic);
        assert!(store.pending(10).is_empty());
        // Anything B's account says wins.
        let script = LibraryItem {
            kind: LibraryKind::Setting,
            id: "script".into(),
            updated_at: 1,
            data: Some(LibraryData::Setting { value: "latin".into() }),
        };
        assert_eq!(store.apply(&[script]), Ok(true));
        assert_eq!(SessionStore::settings(&store).script, yozma_text::Script::Latin);
    }

    #[test]
    fn what_was_here_before_any_account_joins_the_first_one() {
        let store = store();
        store.save(dictation("before", 12, "notes"));
        store.flush();
        assert_eq!(history_ids(&store), vec!["before".to_string()]);
        store.adopt_account("first");
        assert_eq!(history_ids(&store), vec!["before".to_string()]);
        let stats = store.pending_stats(10);
        assert_eq!(stats.len(), 2, "{stats:?}");
        store.adopt_account("second");
        assert!(history_ids(&store).is_empty());
        assert!(store.has_dictated().unwrap(), "someone has dictated here, whoever it was");
    }

    #[test]
    fn statistics_go_whole_and_come_back_from_the_other_devices() {
        let store = store();
        store.adopt_account("a");
        store.save(dictation("one", 10, "email"));
        store.flush();
        let pending = store.pending_stats(10);
        let hour = (1_800_000_000_000_i64 / 3_600_000).to_string();
        assert_eq!(
            pending,
            vec![
                StatRow { kind: StatKind::Hour, bucket: hour.clone(), words: 10, speaking_ms: 6_000, fixes: 2, dictionary_fixes: 1 },
                StatRow { kind: StatKind::App, bucket: "email".into(), words: 10, speaking_ms: 0, fixes: 0, dictionary_fixes: 0 },
            ]
        );
        // Counted again while sending: the new total still goes.
        store.save(dictation("two", 5, "email"));
        store.flush();
        store.mark_stats_sent(&pending);
        let again = store.pending_stats(10);
        assert_eq!(again.iter().map(|row| row.words).collect::<Vec<_>>(), vec![15, 15]);
        store.mark_stats_sent(&again);
        assert!(store.pending_stats(10).is_empty());

        let own = store.stats_device().unwrap();
        let remote = |device: &str, kind: StatKind, bucket: &str, words: u64| RemoteStat {
            device: device.into(),
            row: StatRow { kind, bucket: bucket.into(), words, speaking_ms: 1_000, fixes: 0, dictionary_fixes: 0 },
        };
        store
            .apply_stats(
                "a",
                &[
                    remote("phone", StatKind::Hour, &hour, 3),
                    remote("phone", StatKind::App, "chat", 3),
                    remote(&own, StatKind::Hour, &hour, 999),
                ],
                9,
            )
            .unwrap();
        assert_eq!(store.stats_cursor("a"), 9);
        let insights = store.insights(0).unwrap();
        assert_eq!(insights.words, 18, "this device's 15 and the phone's 3, never this device twice");
        assert_eq!(insights.apps, vec![("email".to_string(), 15), ("chat".to_string(), 3)]);
        // A later report of the same bucket replaces the earlier one.
        store.apply_stats("a", &[remote("phone", StatKind::Hour, &hour, 4)], 10).unwrap();
        assert_eq!(store.insights(0).unwrap().words, 19);
        // Another account's devices are not this one's.
        store.apply_stats("b", &[remote("tablet", StatKind::Hour, &hour, 100)], 1).unwrap();
        assert_eq!(store.insights(0).unwrap().words, 19);
        store.adopt_account("b");
        assert_eq!(store.insights(0).unwrap().words, 100);
        assert_eq!(store.stats_cursor("a"), 10);
    }

    #[test]
    fn dictations_from_before_this_version_belong_to_whoever_was_signed_in() {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let dir = std::env::temp_dir().join(format!("yozma-library-old-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::SeqCst)));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("yozma.db");
        {
            let mut old = Connection::open(&path).unwrap();
            // Up to the one that gave each dictation its account, whatever came after it.
            let before = crate::MIGRATIONS.iter().position(|migration| migration.contains("ADD COLUMN account TEXT")).unwrap();
            for migration in &crate::MIGRATIONS[..before] {
                old.execute_batch(migration).unwrap();
            }
            old.pragma_update(None, "user_version", before as i64).unwrap();
            let transaction = old.transaction().unwrap();
            transaction.execute("INSERT INTO setting (key, value) VALUES ('library_account', 'a')", []).unwrap();
            transaction
                .execute(
                    "INSERT INTO dictation_session (id, state, trigger, locale_hint, started_at, word_count, app_category, stt_provider, stt_model, counted)
                     VALUES ('old', 'done', 'push_to_talk', 'uz', ?1, 3, 'notes', 'fake', 'fake', 1)",
                    params![crate::now_ms() as i64 - 3_600_000],
                )
                .unwrap();
            transaction.execute("INSERT INTO usage_hour (hour, words, speaking_ms, fixes) VALUES (0, 3, 100, 0)", []).unwrap();
            transaction.commit().unwrap();
        }
        let store = Store::open(&path, Some(TextKey::from_bytes(*b"library-tests-only-not-a-secret!"))).unwrap();
        assert_eq!(history_ids(&store), vec!["old".to_string()]);
        assert_eq!(store.pending_stats(10).len(), 1, "what was counted before goes to that account");
        store.adopt_account("b");
        assert!(history_ids(&store).is_empty());
        assert_eq!(store.insights(0).unwrap().words, 0);
        store.adopt_account("a");
        assert_eq!(history_ids(&store), vec!["old".to_string()]);
        assert_eq!(store.insights(0).unwrap().words, 3);
    }
}
