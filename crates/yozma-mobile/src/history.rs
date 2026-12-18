//! The history sync on the phone, Plus and Pro: the same steps as the computer's settings
//! (yozma-cloud's `history`). Every call blocks; run them off the main thread.

use crate::Yozma;
use yozma_cloud::ErrorKind;
use yozma_cloud::history::{HistorySync, HistorySyncError, TurnedOn};

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Error)]
#[uniffi(flat_error)]
pub enum SyncError {
    /// The plan does not include it.
    Plan,
    /// The digits or the recovery code do not match.
    WrongCode,
    /// This phone does not have the key yet.
    NoKey,
    /// The account's synced history is as big as the plan allows.
    Full,
    Offline,
    SignedOut,
    Failed,
}

impl std::fmt::Display for SyncError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}

impl From<HistorySyncError> for SyncError {
    fn from(error: HistorySyncError) -> Self {
        match error {
            HistorySyncError::NotOnPlan => Self::Plan,
            HistorySyncError::WrongCode => Self::WrongCode,
            HistorySyncError::NoKey => Self::NoKey,
            HistorySyncError::Full => Self::Full,
            HistorySyncError::Cloud(error) if matches!(error.kind, ErrorKind::Offline | ErrorKind::Timeout) => Self::Offline,
            HistorySyncError::Cloud(error) if error.kind == ErrorKind::AuthExpired => Self::SignedOut,
            other => {
                log::warn!("history sync: {other}");
                Self::Failed
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct WaitingPhone {
    pub device_id: String,
    /// `windows`, `macos`, `android`.
    pub platform: String,
    pub registered_at: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct HistorySyncInfo {
    /// `not_on_plan`, `off`, `waiting` or `on`.
    pub state: String,
    /// While waiting: the six digits to match on a device that has the key.
    pub code: Option<String>,
    pub waiting: Vec<WaitingPhone>,
    pub recovery: bool,
    pub items: u64,
    pub limit_items: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct TurnedOnInfo {
    /// `first`, `joined` or `waiting`.
    pub kind: String,
    /// The account's first device only: shown once, never kept.
    pub recovery_code: Option<String>,
    pub code: Option<String>,
}

#[uniffi::export]
impl Yozma {
    pub fn history_sync(&self) -> Result<HistorySyncInfo, SyncError> {
        let empty = |state: &str| HistorySyncInfo {
            state: state.into(),
            code: None,
            waiting: Vec::new(),
            recovery: false,
            items: 0,
            limit_items: None,
        };
        self.history.nudge();
        Ok(match self.runtime.block_on(self.history.status())? {
            HistorySync::NotOnPlan => empty("not_on_plan"),
            HistorySync::Off => empty("off"),
            HistorySync::WaitingForApproval { code } => HistorySyncInfo { code: Some(code), ..empty("waiting") },
            HistorySync::On(details) => HistorySyncInfo {
                waiting: details
                    .waiting
                    .into_iter()
                    .map(|device| WaitingPhone {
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

    pub fn turn_on_history_sync(&self) -> Result<TurnedOnInfo, SyncError> {
        Ok(match self.runtime.block_on(self.history.turn_on())? {
            TurnedOn::First { recovery_code } => TurnedOnInfo { kind: "first".into(), recovery_code: Some(recovery_code), code: None },
            TurnedOn::Joined => TurnedOnInfo { kind: "joined".into(), recovery_code: None, code: None },
            TurnedOn::WaitingForApproval { code } => TurnedOnInfo { kind: "waiting".into(), recovery_code: None, code: Some(code) },
        })
    }

    /// `code` is what the person read on the waiting device.
    pub fn approve_history_device(&self, device_id: String, code: String) -> Result<(), SyncError> {
        self.runtime.block_on(async {
            let HistorySync::On(details) = self.history.status().await? else { return Err(HistorySyncError::NoKey) };
            let device = details.waiting.into_iter().find(|device| device.device_id == device_id).ok_or(HistorySyncError::WrongCode)?;
            self.history.approve(&device, &code).await
        })?;
        Ok(())
    }

    pub fn recover_history(&self, code: String) -> Result<(), SyncError> {
        Ok(self.runtime.block_on(self.history.recover(&code))?)
    }

    pub fn new_history_recovery_code(&self) -> Result<String, SyncError> {
        Ok(self.runtime.block_on(self.history.new_recovery_code())?)
    }

    pub fn turn_off_history_sync(&self) -> Result<(), SyncError> {
        Ok(self.runtime.block_on(self.history.turn_off())?)
    }

    pub fn start_history_over(&self) -> Result<(), SyncError> {
        Ok(self.runtime.block_on(self.history.start_over())?)
    }
}
