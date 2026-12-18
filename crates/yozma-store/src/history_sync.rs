//! The local side of the history sync (yozma-cloud's `history`): which dictations wait to go,
//! taking in those from the account's other devices, and the two keys, sealed with this
//! device's own text key. Nothing here moves while the sync is off: only the sync asks.

use crate::{Store, get_setting, now_ms};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD_NO_PAD;
use rusqlite::{Connection, OptionalExtension, Params, params};
use yozma_core::history_sync::{HistoryCursor, HistoryEntry, HistoryStore, SyncSecret, SyncedEntry};

const CURSOR_ACCOUNT: &str = "history_sync_account";
const CURSOR: &str = "history_sync_cursor";
/// What a dictation taken from another device says it went through.
const FROM_ELSEWHERE: &str = "synced";

fn secret_key(account: &str, which: SyncSecret) -> String {
    match which {
        SyncSecret::Device => format!("sync_device_key:{account}"),
        SyncSecret::History => format!("sync_history_key:{account}"),
    }
}

/// Before the sessions that `filter` picks are deleted: the synced ones are remembered as
/// deleted, so the account's other devices hear of it. `filter` reads the table as `s`.
pub(crate) fn bury<P: Params>(connection: &Connection, filter: &str, values: P) -> rusqlite::Result<()> {
    connection.execute(
        &format!(
            "INSERT INTO history_tombstone (sync_id, account, updated_at, sent)
             SELECT s.sync_id, COALESCE(s.account, ''), {now}, 0 FROM dictation_session s WHERE s.sync_id IS NOT NULL AND {filter}
             ON CONFLICT (sync_id) DO UPDATE SET updated_at = excluded.updated_at, sent = 0",
            now = now_ms()
        ),
        values,
    )?;
    Ok(())
}

impl HistoryStore for Store {
    fn history_cursor(&self) -> HistoryCursor {
        let reader = self.reader.lock().unwrap();
        HistoryCursor {
            account: get_setting(&reader, CURSOR_ACCOUNT).ok().flatten(),
            cursor: get_setting(&reader, CURSOR).ok().flatten().and_then(|value| value.parse().ok()).unwrap_or(0),
        }
    }

    fn set_history_cursor(&self, account: &str, cursor: u64) {
        let reader = self.reader.lock().unwrap();
        for (key, value) in [(CURSOR_ACCOUNT, account.to_string()), (CURSOR, cursor.to_string())] {
            if let Err(error) = reader
                .execute("INSERT INTO setting (key, value) VALUES (?1, ?2) ON CONFLICT (key) DO UPDATE SET value = ?2", params![key, value])
            {
                log::error!("could not keep where the history sync got to: {error}");
            }
        }
    }

    fn pending_history(&self, account: &str, limit: usize) -> Vec<SyncedEntry> {
        self.flush();
        let Some(sealer) = self.sealer.as_deref() else { return Vec::new() };
        let reader = self.reader.lock().unwrap();
        let pending = || -> rusqlite::Result<Vec<SyncedEntry>> {
            // A sync id and a time for those that have none yet, in one go.
            let now = now_ms() as i64;
            let mut fresh = reader.prepare(
                "SELECT id FROM dictation_session WHERE account = ?1 AND sync_id IS NULL AND state IN ('done', 'copied') LIMIT ?2",
            )?;
            let ids: Vec<String> = fresh.query_map(params![account, limit as i64], |row| row.get(0))?.collect::<Result<_, _>>()?;
            for id in ids {
                reader.execute(
                    "UPDATE dictation_session SET sync_id = ?2, sync_updated = MAX(sync_updated, ?3) WHERE id = ?1",
                    params![id, uuid::Uuid::new_v4().to_string(), now],
                )?;
            }
            let mut statement = reader.prepare(
                "SELECT s.id, s.sync_id, s.sync_updated, s.started_at, s.app_category, s.word_count, s.locale_hint, s.duration_ms,
                        (SELECT text FROM transcript_draft d WHERE d.session_id = s.id AND d.kind = 'final')
                 FROM dictation_session s
                 WHERE s.account = ?1 AND s.sync_id IS NOT NULL AND s.sync_sent = 0 AND s.state IN ('done', 'copied')
                 ORDER BY s.sync_updated LIMIT ?2",
            )?;
            let mut items: Vec<SyncedEntry> = statement
                .query_map(params![account, limit as i64], |row| {
                    let id: String = row.get(0)?;
                    let stored: Option<String> = row.get(8)?;
                    Ok((
                        id,
                        row.get::<_, String>(1)?,
                        row.get::<_, i64>(2)?,
                        row.get::<_, i64>(3)?,
                        row.get(4)?,
                        row.get(5)?,
                        row.get(6)?,
                        row.get::<_, i64>(7)?,
                        stored,
                    ))
                })?
                .filter_map(Result::ok)
                // A dictation with no text, or one that does not open, has nothing to send.
                .filter_map(|(id, sync_id, updated, started, app, words, language, duration, stored)| {
                    let text = sealer.open(&stored?, &id, "final")?;
                    Some(SyncedEntry {
                        id: sync_id,
                        updated_at: updated as u64,
                        entry: Some(HistoryEntry { text, created_at: started as u64, app, words, language, duration_ms: duration as u64 }),
                    })
                })
                .collect();
            let room = limit.saturating_sub(items.len());
            let mut buried = reader.prepare(
                "SELECT sync_id, updated_at FROM history_tombstone WHERE account = ?1 AND sent = 0 ORDER BY updated_at LIMIT ?2",
            )?;
            items.extend(
                buried
                    .query_map(params![account, room as i64], |row| {
                        Ok(SyncedEntry { id: row.get(0)?, updated_at: row.get::<_, i64>(1)? as u64, entry: None })
                    })?
                    .filter_map(Result::ok),
            );
            Ok(items)
        };
        pending().unwrap_or_else(|error| {
            log::error!("could not read the history waiting to sync: {error}");
            Vec::new()
        })
    }

    fn mark_history_sent(&self, items: &[SyncedEntry]) {
        let reader = self.reader.lock().unwrap();
        for item in items {
            let done = if item.entry.is_some() {
                reader.execute(
                    "UPDATE dictation_session SET sync_sent = 1 WHERE sync_id = ?1 AND sync_updated = ?2",
                    params![item.id, item.updated_at as i64],
                )
            } else {
                reader.execute(
                    "UPDATE history_tombstone SET sent = 1 WHERE sync_id = ?1 AND updated_at = ?2",
                    params![item.id, item.updated_at as i64],
                )
            };
            if let Err(error) = done {
                log::error!("could not note a synced dictation: {error}");
            }
        }
    }

    fn apply_history(&self, account: &str, items: &[SyncedEntry]) -> Result<usize, String> {
        self.flush();
        let sealer = self.sealer.as_deref().ok_or("there is no key to keep the text with")?;
        let mut reader = self.reader.lock().unwrap();
        let transaction = reader.transaction().map_err(|error| error.to_string())?;
        let mut changed = 0;
        for item in items {
            let here: Option<(String, i64)> = transaction
                .query_row("SELECT id, sync_updated FROM dictation_session WHERE sync_id = ?1", params![item.id], |row| {
                    Ok((row.get(0)?, row.get(1)?))
                })
                .optional()
                .map_err(|error| error.to_string())?;
            let buried: Option<i64> = transaction
                .query_row("SELECT updated_at FROM history_tombstone WHERE sync_id = ?1", params![item.id], |row| row.get(0))
                .optional()
                .map_err(|error| error.to_string())?;
            let newest_here = here.as_ref().map(|(_, at)| *at).max(buried).unwrap_or(-1);
            if item.updated_at as i64 <= newest_here {
                continue;
            }
            match (&item.entry, here) {
                (None, Some((id, _))) => {
                    transaction.execute("DELETE FROM dictation_session WHERE id = ?1", params![id]).map_err(|error| error.to_string())?;
                    crate::audio_files::remove(&self.audio_dir, &id);
                }
                (None, None) => {}
                (Some(entry), Some((id, _))) => {
                    crate::upsert_draft(&transaction, sealer, &id, "final", &entry.text).map_err(|error| error.to_string())?;
                    transaction
                        .execute(
                            "UPDATE dictation_session SET word_count = ?2, sync_updated = ?3, sync_sent = 1 WHERE id = ?1",
                            params![id, entry.words, item.updated_at as i64],
                        )
                        .map_err(|error| error.to_string())?;
                }
                (Some(entry), None) => {
                    let id = uuid::Uuid::new_v4().to_string();
                    // Counted where it was said: here it is only a line of the history.
                    transaction
                        .execute(
                            "INSERT INTO dictation_session (id, state, trigger, locale_hint, started_at, ended_at, duration_ms, word_count,
                                 app_category, stt_provider, stt_model, account, counted, sync_id, sync_updated, sync_sent)
                             VALUES (?1, 'done', ?2, ?3, ?4, ?4, ?5, ?6, ?7, ?2, '', ?8, 1, ?9, ?10, 1)",
                            params![
                                id,
                                FROM_ELSEWHERE,
                                entry.language,
                                entry.created_at as i64,
                                entry.duration_ms as i64,
                                entry.words,
                                entry.app,
                                account,
                                item.id,
                                item.updated_at as i64
                            ],
                        )
                        .map_err(|error| error.to_string())?;
                    crate::upsert_draft(&transaction, sealer, &id, "final", &entry.text).map_err(|error| error.to_string())?;
                }
            }
            transaction.execute("DELETE FROM history_tombstone WHERE sync_id = ?1", params![item.id]).map_err(|error| error.to_string())?;
            changed += 1;
        }
        transaction.commit().map_err(|error| error.to_string())?;
        Ok(changed)
    }

    fn sync_secret(&self, account: &str, which: SyncSecret) -> Option<[u8; 32]> {
        let sealer = self.sealer.as_deref()?;
        let key = secret_key(account, which);
        let stored = get_setting(&self.reader.lock().unwrap(), &key).ok().flatten()?;
        let encoded = sealer.open(&stored, &key, "secret")?;
        <[u8; 32]>::try_from(STANDARD_NO_PAD.decode(encoded).ok()?.as_slice()).ok()
    }

    fn set_sync_secret(&self, account: &str, which: SyncSecret, value: Option<[u8; 32]>) {
        let key = secret_key(account, which);
        let reader = self.reader.lock().unwrap();
        let done = match (value, self.sealer.as_deref()) {
            (Some(value), Some(sealer)) => reader.execute(
                "INSERT INTO setting (key, value) VALUES (?1, ?2) ON CONFLICT (key) DO UPDATE SET value = ?2",
                params![key, sealer.seal(&STANDARD_NO_PAD.encode(value), &key, "secret")],
            ),
            (Some(_), None) => {
                log::error!("no key here to keep the sync key with");
                return;
            }
            (None, _) => reader.execute("DELETE FROM setting WHERE key = ?1", params![key]),
        };
        if let Err(error) = done {
            log::error!("could not keep a sync key: {error}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{TextKey, now_ms};
    use yozma_core::library::LibraryStore;
    use yozma_core::ports::SessionStore;
    use yozma_core::record::SessionRecord;

    struct Temp(std::path::PathBuf);

    impl Temp {
        fn new(name: &str) -> Self {
            let path = std::env::temp_dir().join(format!("yozma-history-sync-{name}-{}.db", std::process::id()));
            for suffix in ["", "-wal", "-shm"] {
                let _ = std::fs::remove_file(format!("{}{suffix}", path.display()));
            }
            Self(path)
        }
    }

    impl Drop for Temp {
        fn drop(&mut self) {
            for suffix in ["", "-wal", "-shm"] {
                let _ = std::fs::remove_file(format!("{}{suffix}", self.0.display()));
            }
        }
    }

    fn store(temp: &Temp) -> Store {
        let store = Store::open(&temp.0, Some(TextKey::from_bytes([7; 32]))).unwrap();
        store.adopt_account("acct");
        store
    }

    fn said(store: &Store, id: &str, text: &str) {
        store.save(SessionRecord {
            id: id.into(),
            state: "done".into(),
            trigger: "push_to_talk",
            locale_hint: "uz-UZ".into(),
            started_at_ms: now_ms(),
            app_category: "chat",
            stt_provider: "fake".into(),
            stt_model: "fake-1".into(),
            word_count: 2,
            final_text: Some(text.into()),
            ..SessionRecord::default()
        });
    }

    fn texts(store: &Store) -> Vec<String> {
        let mut texts: Vec<String> = store.history(100).unwrap().into_iter().filter_map(|row| row.text).collect();
        texts.sort();
        texts
    }

    #[test]
    fn dictations_wait_once_each_with_their_text_and_a_sync_id_of_their_own() {
        let temp = Temp::new("pending");
        let store = store(&temp);
        said(&store, "local-1", "Salom");
        said(&store, "local-2", "Xayr");
        let pending = store.pending_history("acct", 10);
        assert_eq!(pending.len(), 2);
        assert!(pending.iter().all(|item| item.id.len() == 36 && !item.id.starts_with("local")));
        assert_eq!(pending.iter().filter_map(|item| item.entry.as_ref()).map(|entry| entry.text.as_str()).collect::<Vec<_>>().len(), 2);
        // Another account's are not this one's to send.
        assert!(store.pending_history("someone-else", 10).is_empty());
        store.mark_history_sent(&pending);
        assert!(store.pending_history("acct", 10).is_empty());
        // The same ids every time.
        let again = store.pending_history("acct", 10);
        assert!(again.is_empty());
    }

    #[test]
    fn what_comes_from_another_device_shows_and_a_later_deletion_takes_it_away() {
        let temp = Temp::new("apply");
        let store = store(&temp);
        let entry = HistoryEntry {
            text: "Telefondan".into(),
            created_at: 1_000,
            app: "chat".into(),
            words: 1,
            language: "uz-UZ".into(),
            duration_ms: 500,
        };
        let id = "00000000-0000-4000-8000-000000000001".to_string();
        assert_eq!(store.apply_history("acct", &[SyncedEntry { id: id.clone(), updated_at: 10, entry: Some(entry.clone()) }]).unwrap(), 1);
        assert_eq!(texts(&store), ["Telefondan"]);
        // Taken in, it does not go back.
        assert!(store.pending_history("acct", 10).is_empty());
        // An older change is not taken.
        let older = HistoryEntry { text: "Eski".into(), ..entry };
        assert_eq!(store.apply_history("acct", &[SyncedEntry { id: id.clone(), updated_at: 5, entry: Some(older) }]).unwrap(), 0);
        assert_eq!(texts(&store), ["Telefondan"]);
        store.apply_history("acct", &[SyncedEntry { id, updated_at: 20, entry: None }]).unwrap();
        assert!(texts(&store).is_empty());
    }

    #[test]
    fn a_deletion_here_goes_to_the_other_devices() {
        let temp = Temp::new("delete");
        let store = store(&temp);
        said(&store, "local-1", "Öçiriladi");
        let sent = store.pending_history("acct", 10);
        store.mark_history_sent(&sent);
        store.delete_session("local-1").unwrap();
        let pending = store.pending_history("acct", 10);
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].id, sent[0].id);
        assert_eq!(pending[0].entry, None);
        store.mark_history_sent(&pending);
        assert!(store.pending_history("acct", 10).is_empty());
    }

    #[test]
    fn the_keys_open_only_for_their_account_and_forget_on_request() {
        let temp = Temp::new("secrets");
        let store = store(&temp);
        store.set_sync_secret("acct", SyncSecret::History, Some([9; 32]));
        assert_eq!(store.sync_secret("acct", SyncSecret::History), Some([9; 32]));
        assert_eq!(store.sync_secret("other", SyncSecret::History), None);
        assert_eq!(store.sync_secret("acct", SyncSecret::Device), None);
        let kept = get_setting(&store.reader.lock().unwrap(), "sync_history_key:acct").unwrap().unwrap();
        assert!(!kept.contains("CQkJ"), "kept sealed, not as plain base64");
        store.set_sync_secret("acct", SyncSecret::History, None);
        assert_eq!(store.sync_secret("acct", SyncSecret::History), None);
    }

    #[test]
    fn the_cursor_remembers_whose_history_it_read() {
        let temp = Temp::new("cursor");
        let store = store(&temp);
        assert_eq!(store.history_cursor(), HistoryCursor::default());
        store.set_history_cursor("acct", 42);
        assert_eq!(store.history_cursor(), HistoryCursor { account: Some("acct".into()), cursor: 42 });
    }
}
