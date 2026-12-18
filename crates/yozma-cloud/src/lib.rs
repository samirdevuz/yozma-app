//! The app's side of the backend. Nothing here holds a speech key: the backend keeps them. Clarion
//! has no short-lived tokens, so its socket passes through the backend, which never reads it.
//! For Gemini Live the backend hands out tokens and the audio goes straight to Google. The
//! fallback route passes audio through the backend as well, which forwards it and forgets it.

mod client;
mod credentials;
mod donate;
mod files;
pub mod history;
mod library;
mod login;
mod rewrite;
mod routes;
mod speech;
mod usage;

pub use client::{
    Access, Account, Announcement, Cloud, CloudConfig, CloudError, Entitlements, ErrorKind, Features, Identity, LoginCheck, Onboarded,
    PlanLimits, PlanUsage, Quota, Referral, ReferralTrial, Surface, WaitlistPlace,
};
pub use credentials::{CredentialStore, MemoryCredentials};
pub use donate::{Donor, SizeLimit, Wanted};
pub use files::{FilePart, FilePartRequest, FileUsage};
pub use library::{LibrarySync, SyncReport, sync_library};
pub use login::{LoginProblem, Provider};
pub use rewrite::CloudRewriter;
pub use routes::{BackendSpeech, backend_speech as backend_routes};
pub use speech::{CloudChunk, CloudFile, CloudSocket, CloudTokens};
pub use usage::{UnsentEvent, UsageOutbox, flush_usage, report_usage_forever};
