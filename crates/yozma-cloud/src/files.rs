//! Files and voice messages, Plus and Pro: one part of at most five minutes per request
//! (docs/api/plus-contract.md §3 in the server's repository).

use crate::client::{Cloud, CloudError, parse};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use serde::Deserialize;
use std::time::Duration;

/// A five-minute part can take the model a while; dictation's limit would cut it off.
const PART_TIMEOUT: Duration = Duration::from_secs(180);

/// The same for every part of one file.
#[derive(Debug, Clone, Default)]
pub struct FilePartRequest {
    /// A uuid made for this file. Sending a part again under it is not charged twice.
    pub job: String,
    pub parts: u32,
    pub language_hints: Vec<String>,
    /// Word for word, without cleaning up.
    pub verbatim: bool,
    /// The person's own words, as dictation sends them.
    pub vocabulary: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileUsage {
    pub used_seconds: u64,
    /// `None` is no limit.
    pub limit_seconds: Option<u64>,
    pub remaining_seconds: Option<u64>,
    pub resets_at: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct FilePart {
    pub text: String,
    pub usage: Option<FileUsage>,
}

impl Cloud {
    /// One part as 16 kHz mono WAV. A plan without files gets `PlanRequired`, a part past the
    /// limit `QuotaExceeded`, and neither is charged.
    pub async fn transcribe_file_part(&self, request: &FilePartRequest, part: u32, wav: Vec<u8>) -> Result<FilePart, CloudError> {
        let mut url = url::Url::parse(&self.url("/v1/files/transcribe")).expect("the base was checked");
        url.query_pairs_mut()
            .append_pair("job", &request.job)
            .append_pair("part", &part.to_string())
            .append_pair("parts", &request.parts.to_string())
            .append_pair("languages", &request.language_hints.join(","))
            .append_pair("mode", if request.verbatim { "VERBATIM" } else { "SMART" });
        let vocabulary =
            (!request.vocabulary.is_empty()).then(|| STANDARD.encode(serde_json::to_vec(&request.vocabulary).unwrap_or_default()));
        let bytes = self
            .authorized(|http| {
                let mut builder = http.post(url.clone()).header("content-type", "audio/wav").body(wav.clone()).timeout(PART_TIMEOUT);
                if let Some(terms) = &vocabulary {
                    builder = builder.header("x-yozma-vocabulary", terms);
                }
                builder
            })
            .await?;
        parse(&bytes)
    }
}
