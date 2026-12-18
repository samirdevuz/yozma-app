//! The backend's side of the history sync: `/v1/sync/*` (contract §4.3).

use super::crypto::Kdf;
use crate::client::{Cloud, CloudError, ErrorKind, parse};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::time::Duration;

const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncState {
    /// `None` until the first device makes the sync key.
    pub key_version: Option<u32>,
    pub device: DeviceState,
    pub recovery: bool,
    /// Devices of this account waiting to be approved.
    pub pending: Vec<PendingDevice>,
    pub usage: HistoryUsage,
    /// The plan includes the history sync.
    pub allowed: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceState {
    pub registered: bool,
    pub has_envelope: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PendingDevice {
    pub device_id: String,
    pub public_key: String,
    /// `windows`, `macos`, `android` and so on, as the device said when it signed in.
    pub platform: String,
    pub registered_at: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HistoryUsage {
    pub items: u64,
    pub bytes: u64,
    pub limit_items: Option<u64>,
    pub limit_bytes: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WireItem {
    pub id: String,
    pub updated_at: u64,
    pub key_version: u32,
    /// `None`: deleted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blob: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct HistoryPage {
    pub account: String,
    pub cursor: u64,
    pub more: bool,
    pub items: Vec<WireItem>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Sealed {
    pub key_version: u32,
    pub envelope: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SealedRecovery {
    pub key_version: u32,
    pub envelope: String,
    pub kdf: Kdf,
}

impl Cloud {
    async fn sync_call(&self, method: reqwest::Method, path: &str, body: Option<String>) -> Result<Vec<u8>, CloudError> {
        let url = self.url(path);
        self.authorized(|http| {
            let builder = http.request(method.clone(), &url).timeout(REQUEST_TIMEOUT);
            match &body {
                Some(body) => builder.header("content-type", "application/json").body(body.clone()),
                None => builder,
            }
        })
        .await
    }

    pub async fn sync_state(&self) -> Result<SyncState, CloudError> {
        parse(&self.sync_call(reqwest::Method::GET, "/v1/sync/state", None).await?)
    }

    /// This device's public key. A new one makes its old envelopes useless, and the server drops them.
    pub async fn register_sync_device(&self, public_key: &str) -> Result<(), CloudError> {
        self.sync_call(reqwest::Method::PUT, "/v1/sync/device", Some(json!({ "publicKey": public_key }).to_string())).await?;
        Ok(())
    }

    /// The first device made the key. `Conflict` when another device was first.
    pub async fn create_sync_key(&self, envelope: &str, recovery: Option<(&str, &Kdf)>) -> Result<(), CloudError> {
        let mut body = json!({ "keyVersion": 1, "envelope": envelope });
        if let Some((sealed, kdf)) = recovery {
            body["recovery"] = json!({ "envelope": sealed, "kdf": kdf });
        }
        self.sync_call(reqwest::Method::POST, "/v1/sync/key", Some(body.to_string())).await?;
        Ok(())
    }

    /// Hands the key to another device of this account, after the person matched its digits.
    pub async fn approve_sync_device(&self, device_id: &str, key_version: u32, envelope: &str) -> Result<(), CloudError> {
        let path = format!("/v1/sync/envelopes/{}", url::form_urlencoded::byte_serialize(device_id.as_bytes()).collect::<String>());
        let body = json!({ "keyVersion": key_version, "envelope": envelope }).to_string();
        self.sync_call(reqwest::Method::PUT, &path, Some(body)).await?;
        Ok(())
    }

    /// This device's envelope, or `None` while no device has approved it.
    pub async fn sync_envelope(&self) -> Result<Option<Sealed>, CloudError> {
        absent_is_none(self.sync_call(reqwest::Method::GET, "/v1/sync/envelope", None).await)
    }

    pub async fn set_sync_recovery(&self, key_version: u32, envelope: &str, kdf: &Kdf) -> Result<(), CloudError> {
        let body = json!({ "keyVersion": key_version, "envelope": envelope, "kdf": kdf }).to_string();
        self.sync_call(reqwest::Method::PUT, "/v1/sync/recovery", Some(body)).await?;
        Ok(())
    }

    pub async fn sync_recovery(&self) -> Result<Option<SealedRecovery>, CloudError> {
        absent_is_none(self.sync_call(reqwest::Method::GET, "/v1/sync/recovery", None).await)
    }

    pub async fn pull_history(&self, since: u64) -> Result<HistoryPage, CloudError> {
        parse(&self.sync_call(reqwest::Method::GET, &format!("/v1/sync/history?since={since}"), None).await?)
    }

    /// Returns how many the backend took: an item older than what it has is not taken.
    pub async fn push_history(&self, items: &[WireItem]) -> Result<u64, CloudError> {
        #[derive(Deserialize)]
        struct Applied {
            applied: u64,
        }
        let bytes = self.sync_call(reqwest::Method::PUT, "/v1/sync/history", Some(json!({ "items": items }).to_string())).await?;
        Ok(parse::<Applied>(&bytes)?.applied)
    }

    /// Every device and the recovery code lost: the key, the devices and the history all go.
    pub async fn reset_sync(&self) -> Result<(), CloudError> {
        self.sync_call(reqwest::Method::DELETE, "/v1/sync", None).await?;
        Ok(())
    }
}

fn absent_is_none<T: for<'de> Deserialize<'de>>(answer: Result<Vec<u8>, CloudError>) -> Result<Option<T>, CloudError> {
    match answer {
        Ok(bytes) => parse(&bytes).map(Some),
        Err(error) if error.kind == ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}
