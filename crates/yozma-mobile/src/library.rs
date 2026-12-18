//! What the app's screens show and edit: the history, the dictionary, snippets, notes and the
//! numbers. All of it lives in the same local database as on the desktop, sealed with the
//! history key. The person's own words, snippets, notes and settings also follow the account
//! (see `yozma_cloud::LibrarySync`); the history and the numbers never leave the phone.

use crate::{MobileError, Yozma};
use std::time::{SystemTime, UNIX_EPOCH};
use yozma_core::ports::SessionStore;
use yozma_store::StoreError;
use yozma_text::TermKind;

const DAY_MS: i64 = 86_400_000;

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct HistoryItem {
    pub id: String,
    /// None when the text was not kept: the retention setting says never, or it has expired.
    pub text: Option<String>,
    pub started_at_ms: u64,
    pub word_count: u32,
    /// `done`, `copied`, `failed`, `cancelled` and the like.
    pub state: String,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct DictionaryTerm {
    pub term: String,
    pub sounds_like: Vec<String>,
    /// Written by the person rather than from the starting list.
    pub own: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct SnippetItem {
    pub id: i64,
    pub trigger: String,
    pub body: String,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct NoteItem {
    pub id: i64,
    pub body: String,
    pub updated_at_ms: i64,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct InsightSummary {
    pub words: u64,
    /// Words per minute of speaking.
    pub pace: u32,
    /// Against typing the same words.
    pub saved_minutes: u64,
    /// Days in a row with a dictation, ending today or yesterday.
    pub streak_days: u32,
}

fn input(error: StoreError) -> MobileError {
    log::warn!("refused: {error}");
    MobileError::Invalid
}

fn failure(error: StoreError) -> MobileError {
    log::error!("the database refused: {error}");
    MobileError::Server
}

fn now_ms() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|since| since.as_millis() as i64).unwrap_or(0)
}

/// Consecutive local days ending today, or yesterday if nothing has been said yet today.
pub(crate) fn streak(days_newest_first: &[i64], today: i64) -> u32 {
    let mut expected = match days_newest_first.first() {
        Some(&day) if day == today || day == today - 1 => day,
        _ => return 0,
    };
    let mut count = 0;
    for &day in days_newest_first {
        if day != expected {
            break;
        }
        count += 1;
        expected -= 1;
    }
    count
}

#[uniffi::export]
impl Yozma {
    pub fn history(&self, limit: u32) -> Result<Vec<HistoryItem>, MobileError> {
        let rows = self.store.history(limit).map_err(failure)?;
        Ok(rows
            .into_iter()
            .map(|row| HistoryItem {
                id: row.id,
                text: row.text,
                started_at_ms: row.started_at_ms,
                word_count: row.word_count,
                state: row.state,
            })
            .collect())
    }

    pub fn delete_history_item(&self, id: String) -> Result<(), MobileError> {
        self.store.delete_session(&id).map_err(failure)
    }

    pub fn clear_history(&self) -> Result<(), MobileError> {
        self.store.clear_history().map_err(failure)
    }

    /// How long dictated text is kept: `never`, `day`, `month` or `forever`.
    pub fn set_retention(&self, retention: String) -> Result<(), MobileError> {
        let retention = yozma_core::settings::Retention::parse(&retention).ok_or(MobileError::Invalid)?;
        self.set("retention", retention.as_str())?;
        self.store.purge_expired().map_err(failure)
    }

    pub fn retention(&self) -> String {
        SessionStore::settings(&self.store).retention.as_str().to_string()
    }

    pub fn dictionary(&self) -> Vec<DictionaryTerm> {
        let mut terms: Vec<DictionaryTerm> = SessionStore::dictionary(&self.store)
            .into_iter()
            .map(|entry| DictionaryTerm { own: entry.kind == TermKind::User, term: entry.term, sounds_like: entry.sounds_like })
            .collect();
        // The person's own words first; the starting list after.
        terms.sort_by(|a, b| b.own.cmp(&a.own).then_with(|| a.term.to_lowercase().cmp(&b.term.to_lowercase())));
        terms
    }

    pub fn add_term(&self, term: String, sounds_like: Vec<String>) -> Result<(), MobileError> {
        let heard: Vec<String> = sounds_like.into_iter().map(|said| said.trim().to_string()).filter(|said| !said.is_empty()).collect();
        self.store.add_term(term.trim(), &heard).map_err(|error| match error {
            StoreError::DictionaryFull(_) => MobileError::DictionaryFull,
            other => input(other),
        })
    }

    pub fn delete_term(&self, term: String) -> Result<(), MobileError> {
        self.store.delete_term(&term).map_err(failure)
    }

    pub fn snippets(&self) -> Result<Vec<SnippetItem>, MobileError> {
        let rows = self.store.snippet_rows().map_err(failure)?;
        Ok(rows.into_iter().map(|row| SnippetItem { id: row.id, trigger: row.trigger, body: row.body }).collect())
    }

    /// A new snippet when `id` is None.
    pub fn save_snippet(&self, id: Option<i64>, trigger: String, body: String) -> Result<(), MobileError> {
        self.store.save_snippet(id, trigger.trim(), &body).map_err(input)
    }

    pub fn delete_snippet(&self, id: i64) -> Result<(), MobileError> {
        self.store.delete_snippet(id).map_err(failure)
    }

    pub fn notes(&self) -> Result<Vec<NoteItem>, MobileError> {
        let rows = self.store.note_rows().map_err(failure)?;
        Ok(rows.into_iter().map(|row| NoteItem { id: row.id, body: row.body, updated_at_ms: row.updated_at }).collect())
    }

    /// Returns the note's id, new or kept. A new note when `id` is None.
    pub fn save_note(&self, id: Option<i64>, body: String) -> Result<i64, MobileError> {
        self.store.save_note(id, &body).map_err(input)
    }

    pub fn delete_note(&self, id: i64) -> Result<(), MobileError> {
        self.store.delete_note(id).map_err(failure)
    }

    /// `utc_offset_minutes` places days and the streak in the phone's own time zone.
    pub fn insights(&self, utc_offset_minutes: i32) -> Result<InsightSummary, MobileError> {
        let insights = self.store.insights(utc_offset_minutes).map_err(failure)?;
        let minutes = insights.speaking_ms as f64 / 60_000.0;
        let pace = if minutes >= 0.1 { (insights.words as f64 / minutes).round() as u32 } else { 0 };
        let days: Vec<i64> = insights.days.iter().map(|(day, _)| *day).collect();
        let today = (now_ms() + i64::from(utc_offset_minutes) * 60_000).div_euclid(DAY_MS);
        Ok(InsightSummary {
            words: insights.words,
            pace,
            saved_minutes: (insights.saved_hours() * 60.0).round() as u64,
            streak_days: streak(&days, today),
        })
    }

    /// Deletes the account on the server and signs out here; the local database goes too. Blocks.
    pub fn delete_account(&self) -> Result<(), MobileError> {
        self.runtime.block_on(self.cloud.delete_account())?;
        self.store.clear_history().map_err(failure)?;
        log::info!("account deleted");
        Ok(())
    }

    /// "This came out wrong": the text and what it should have been, for improving recognition.
    /// Sent only when the person presses the button. Blocks.
    pub fn report(&self, transcript: String, expected: String, app_version: String) -> Result<(), MobileError> {
        Ok(self.runtime.block_on(self.cloud.send_feedback(&transcript, &expected, &app_version))?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_streak_counts_days_in_a_row() {
        assert_eq!(streak(&[], 100), 0);
        assert_eq!(streak(&[100, 99, 98, 96], 100), 3);
        // Nothing yet today still keeps yesterday's run.
        assert_eq!(streak(&[99, 98], 100), 2);
        assert_eq!(streak(&[97, 96], 100), 0);
    }
}
