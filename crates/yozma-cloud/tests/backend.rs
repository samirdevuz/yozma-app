//! The client against a scripted local backend: no network, and full control over its answers.
//! The real backend answers the same way in `tools/dictation-test/cloud-probe.ps1`.

use base64::Engine as _;
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use yozma_cloud::{
    Cloud, CloudConfig, CredentialStore, ErrorKind, LoginCheck, LoginProblem, MemoryCredentials, Provider, SyncReport, UnsentEvent,
    UsageOutbox, flush_usage, sync_library,
};
use yozma_core::library::{LibraryCursor, LibraryData, LibraryItem, LibraryKind, LibraryStore, RemoteStat, StatKind, StatRow};
use yozma_core::ports::{SttFailure, SttRequest};
use yozma_core::settings::SttMode;
use yozma_core::{ErrorCode, Locale};
use yozma_stt::{FileRoute, SocketSource, TokenSource};

#[derive(Debug, Clone)]
struct Seen {
    line: String,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl Seen {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(key, _)| key == name).map(|(_, value)| value.as_str())
    }

    fn json(&self) -> serde_json::Value {
        serde_json::from_slice(&self.body).unwrap()
    }
}

type Script = Arc<Mutex<VecDeque<(u16, String)>>>;

/// Answers each request with the next scripted reply and remembers what it was asked.
async fn backend(replies: Vec<(u16, &str)>) -> (String, Arc<Mutex<Vec<Seen>>>, Script) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let script: Script = Arc::new(Mutex::new(replies.into_iter().map(|(status, body)| (status, body.to_string())).collect()));
    let (log, queue) = (seen.clone(), script.clone());
    tokio::spawn(async move {
        loop {
            let (mut stream, _) = listener.accept().await.unwrap();
            let (log, queue) = (log.clone(), queue.clone());
            tokio::spawn(async move {
                let mut buffer = Vec::new();
                let mut chunk = [0u8; 8192];
                loop {
                    let header_end = loop {
                        if let Some(at) = buffer.windows(4).position(|window| window == b"\r\n\r\n") {
                            break at;
                        }
                        let read = stream.read(&mut chunk).await.unwrap_or(0);
                        if read == 0 {
                            return;
                        }
                        buffer.extend_from_slice(&chunk[..read]);
                    };
                    let head = String::from_utf8_lossy(&buffer[..header_end]).to_string();
                    let mut lines = head.split("\r\n");
                    let line = lines.next().unwrap().to_string();
                    let headers: Vec<(String, String)> = lines
                        .filter_map(|line| line.split_once(": "))
                        .map(|(key, value)| (key.to_ascii_lowercase(), value.to_string()))
                        .collect();
                    let length: usize =
                        headers.iter().find(|(key, _)| key == "content-length").map_or(0, |(_, value)| value.parse().unwrap());
                    let start = header_end + 4;
                    while buffer.len() < start + length {
                        let read = stream.read(&mut chunk).await.unwrap_or(0);
                        if read == 0 {
                            return;
                        }
                        buffer.extend_from_slice(&chunk[..read]);
                    }
                    let body = buffer[start..start + length].to_vec();
                    buffer.drain(..start + length);
                    log.lock().unwrap().push(Seen { line, headers, body });
                    let (status, reply) = queue.lock().unwrap().pop_front().unwrap_or((500, r#"{"error":{"code":"INTERNAL"}}"#.into()));
                    let value: serde_json::Value = serde_json::from_str(&reply).unwrap_or_default();
                    let code = value["error"]["code"].as_str().map_or(String::new(), |code| format!("x-yozma-error: {code}\r\n"));
                    let response = format!(
                        "HTTP/1.1 {status} X\r\ncontent-type: application/json\r\n{code}content-length: {}\r\n\r\n{reply}",
                        reply.len()
                    );
                    if stream.write_all(response.as_bytes()).await.is_err() {
                        return;
                    }
                }
            });
        }
    });
    (format!("http://{address}"), seen, script)
}

fn pair(access: &str, refresh: &str) -> String {
    format!(r#"{{"accessToken":"{access}","accessExpiresInSeconds":900,"refreshToken":"{refresh}"}}"#)
}

const AUTH_EXPIRED: &str = r#"{"error":{"code":"AUTH_EXPIRED"}}"#;

fn client(url: &str, refresh_token: Option<&str>) -> (Arc<Cloud>, Arc<MemoryCredentials>) {
    let credentials = Arc::new(MemoryCredentials::default());
    if let Some(token) = refresh_token {
        credentials.save(token);
    }
    let cloud = Cloud::new(CloudConfig { base_url: url.to_string(), app_version: "0.1.0-test".into() }, credentials.clone()).unwrap();
    (cloud, credentials)
}

fn session_reply(token: &str, tier: &str) -> String {
    format!(
        r#"{{"token":"{token}","usableForSeconds":1500,"model":"m","access":{{"tier":"{tier}","allowed":true}},"quota":{{"limitWords":5000,"usedWords":0,"remainingWords":5000,"resetsAt":1}}}}"#
    )
}

fn stt_request(vocabulary: &[&str]) -> SttRequest {
    SttRequest {
        language_hints: vec!["uz-UZ".into(), "en-US".into()],
        vocabulary: vocabulary.iter().map(ToString::to_string).collect(),
        mode: SttMode::Verbatim,
        ..Default::default()
    }
}

/// The scripted backend never upgrades, so this can only end in a refusal, which is the point.
async fn connect_socket(cloud: &Arc<Cloud>) -> SttFailure {
    match yozma_cloud::CloudSocket(cloud.clone()).connect().await {
        Ok(_) => panic!("the script has no socket to offer"),
        Err(failure) => failure,
    }
}

#[tokio::test]
async fn the_socket_goes_to_the_realtime_route_with_the_login_in_a_header() {
    let (url, seen, _) = backend(vec![(200, &pair("access-1", "refresh-2")), (429, r#"{"error":{"code":"QUOTA_EXCEEDED"}}"#)]).await;
    let (cloud, _) = client(&url, Some("refresh-1"));

    let failure = connect_socket(&cloud).await;
    assert_eq!(failure.code, ErrorCode::QuotaExceeded, "{failure:?}");
    assert!(!failure.try_fallback, "the weekly limit is about the person, whichever route");

    let seen = seen.lock().unwrap();
    assert_eq!(seen[1].line, "GET /v1/stt/realtime HTTP/1.1");
    assert_eq!(seen[1].header("authorization"), Some("Bearer access-1"));
    assert_eq!(seen[1].header("upgrade"), Some("websocket"));
}

#[tokio::test]
async fn a_rejected_login_gets_one_fresh_token_before_it_counts() {
    let (url, seen, _) =
        backend(vec![(200, &pair("old", "refresh-2")), (401, AUTH_EXPIRED), (200, &pair("new", "refresh-3")), (401, AUTH_EXPIRED)]).await;
    let (cloud, _) = client(&url, Some("refresh-1"));

    let failure = connect_socket(&cloud).await;
    assert_eq!(failure.code, ErrorCode::AuthExpired, "{failure:?}");
    assert!(!failure.try_fallback);

    let seen = seen.lock().unwrap();
    assert_eq!(seen.len(), 4, "one retry, not a loop");
    assert_eq!(seen[1].header("authorization"), Some("Bearer old"));
    assert_eq!(seen[3].header("authorization"), Some("Bearer new"));
}

#[tokio::test]
async fn when_the_backend_cannot_reach_clarion_the_other_route_stays_open() {
    let (url, _, _) = backend(vec![(200, &pair("access", "refresh-2")), (502, r#"{"error":{"code":"STT_FAILED"}}"#)]).await;
    let (cloud, _) = client(&url, Some("refresh-1"));
    let failure = connect_socket(&cloud).await;
    assert_eq!(failure.code, ErrorCode::SttFailed);
    assert!(failure.try_fallback);
}

#[tokio::test]
async fn signed_out_there_is_no_socket_and_no_request() {
    let (url, seen, _) = backend(vec![]).await;
    let (cloud, _) = client(&url, None);
    let failure = connect_socket(&cloud).await;
    assert_eq!(failure.code, ErrorCode::AuthExpired);
    assert!(seen.lock().unwrap().is_empty());
}

async fn mint(cloud: &Arc<Cloud>) -> Result<String, SttFailure> {
    Ok(yozma_cloud::CloudTokens(cloud.clone()).mint().await?.value().to_string())
}

fn query_of(link: &str, name: &str) -> String {
    url::Url::parse(link).unwrap().query_pairs().find(|(key, _)| key == name).unwrap().1.into_owned()
}

fn s256(verifier: &str) -> String {
    use sha2::Digest;
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(sha2::Sha256::digest(verifier.as_bytes()))
}

// ---- Signing in -------------------------------------------------------------------------

#[tokio::test]
async fn a_login_finishes_with_the_verifier_that_matches_its_challenge() {
    let reply = pair("access-1", "refresh-1");
    let (url, seen, _) = backend(vec![(200, &reply)]).await;
    let (cloud, credentials) = client(&url, None);
    assert!(!cloud.is_signed_in());

    let start = cloud.begin_login(Provider::Telegram, Locale::Russian);
    assert!(start.starts_with(&format!("{url}/v1/auth/telegram/start?")));
    assert_eq!(query_of(&start, "code_challenge_method"), "S256");
    assert_eq!(query_of(&start, "locale"), "ru");

    let link = format!("yozma://auth/callback?code=the-code&state={}", query_of(&start, "state"));
    cloud.complete_login(&link).await.unwrap();

    let exchange = seen.lock().unwrap()[0].clone();
    assert!(exchange.line.starts_with("POST /v1/auth/exchange"));
    let body = exchange.json();
    assert_eq!(body["code"], "the-code");
    assert_eq!(body["appVersion"], "0.1.0-test");
    assert_eq!(s256(body["codeVerifier"].as_str().unwrap()), query_of(&start, "code_challenge"));
    assert_eq!(credentials.load().as_deref(), Some("refresh-1"));
    assert!(cloud.is_signed_in());
}

#[tokio::test]
async fn a_link_for_another_login_is_ignored_and_the_real_one_can_still_finish() {
    let reply = pair("access-1", "refresh-1");
    let (url, seen, _) = backend(vec![(200, &reply)]).await;
    let (cloud, _) = client(&url, None);
    let start = cloud.begin_login(Provider::Google, Locale::English);

    for stray in [
        "yozma://auth/callback?code=attacker&state=wrong",
        "yozma://auth/callback?code=attacker",
        "yozma://something/else?code=x&state=y",
        "https://example.com/?code=x",
    ] {
        assert_eq!(cloud.complete_login(stray).await, Err(LoginProblem::NotOurs), "{stray}");
    }
    assert!(seen.lock().unwrap().is_empty(), "nothing was sent for any of them");

    let link = format!("yozma://auth/callback?code=real&state={}", query_of(&start, "state"));
    cloud.complete_login(&link).await.unwrap();
    assert_eq!(seen.lock().unwrap()[0].json()["code"], "real");
}

#[tokio::test]
async fn a_link_works_once_and_a_link_with_no_login_started_does_nothing() {
    let reply = pair("access-1", "refresh-1");
    let (url, seen, _) = backend(vec![(200, &reply)]).await;
    let (cloud, _) = client(&url, None);
    assert_eq!(cloud.complete_login("yozma://auth/callback?code=x&state=y").await, Err(LoginProblem::NotOurs));

    let start = cloud.begin_login(Provider::Google, Locale::English);
    let link = format!("yozma://auth/callback?code=real&state={}", query_of(&start, "state"));
    cloud.complete_login(&link).await.unwrap();
    assert_eq!(cloud.complete_login(&link).await, Err(LoginProblem::NotOurs));
    assert_eq!(seen.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn only_the_latest_login_can_finish() {
    let (url, _, _) = backend(vec![]).await;
    let (cloud, _) = client(&url, None);
    let first = cloud.begin_login(Provider::Google, Locale::English);
    let _second = cloud.begin_login(Provider::Telegram, Locale::English);
    let link = format!("yozma://auth/callback?code=x&state={}", query_of(&first, "state"));
    assert_eq!(cloud.complete_login(&link).await, Err(LoginProblem::NotOurs));
}

#[tokio::test]
async fn cancelling_and_a_refused_exchange_are_told_apart() {
    let (url, _, _) = backend(vec![(401, AUTH_EXPIRED)]).await;
    let (cloud, credentials) = client(&url, None);

    let start = cloud.begin_login(Provider::Google, Locale::English);
    let cancelled = format!("yozma://auth/callback?error=cancelled&state={}", query_of(&start, "state"));
    assert_eq!(cloud.complete_login(&cancelled).await, Err(LoginProblem::Cancelled));

    let start = cloud.begin_login(Provider::Google, Locale::English);
    let refused = format!("yozma://auth/callback?code=x&state={}", query_of(&start, "state"));
    assert!(matches!(cloud.complete_login(&refused).await, Err(LoginProblem::Failed(_))));
    assert_eq!(credentials.load(), None);
}

// ---- Tokens -----------------------------------------------------------------------------

#[tokio::test]
async fn the_access_token_is_reused_until_it_runs_out() {
    let (refresh, a, b) = (pair("access-1", "refresh-2"), session_reply("auth_tokens/a", "paid"), session_reply("auth_tokens/b", "paid"));
    let (url, seen, _) = backend(vec![(200, &refresh), (200, &a), (200, &b)]).await;
    let (cloud, credentials) = client(&url, Some("refresh-1"));

    assert_eq!(mint(&cloud).await.unwrap(), "auth_tokens/a");
    assert_eq!(mint(&cloud).await.unwrap(), "auth_tokens/b");

    let seen = seen.lock().unwrap();
    assert_eq!(seen.len(), 3, "one refresh, two sessions");
    assert_eq!(seen[0].json()["refreshToken"], "refresh-1");
    assert_eq!(seen[1].header("authorization"), Some("Bearer access-1"));
    assert_eq!(seen[2].header("authorization"), Some("Bearer access-1"));
    assert_eq!(credentials.load().as_deref(), Some("refresh-2"), "the rotated one replaced the old one");
}

#[tokio::test]
async fn many_callers_at_once_spend_the_refresh_token_only_once() {
    let refresh = pair("access-1", "refresh-2");
    let session = session_reply("auth_tokens/a", "paid");
    let (url, seen, _) = backend(vec![(200, &refresh), (200, &session), (200, &session), (200, &session)]).await;
    let (cloud, _) = client(&url, Some("refresh-1"));
    let (a, b, c) = tokio::join!(mint(&cloud), mint(&cloud), mint(&cloud));
    assert!(a.is_ok() && b.is_ok() && c.is_ok());
    let refreshes = seen.lock().unwrap().iter().filter(|seen| seen.line.contains("/refresh")).count();
    assert_eq!(refreshes, 1);
}

#[tokio::test]
async fn a_rejected_access_token_is_replaced_and_the_request_tried_once_more() {
    let (first, second, session) = (pair("old", "refresh-2"), pair("new", "refresh-3"), session_reply("auth_tokens/a", "paid"));
    let (url, seen, _) = backend(vec![(200, &first), (401, AUTH_EXPIRED), (200, &second), (200, &session)]).await;
    let (cloud, credentials) = client(&url, Some("refresh-1"));
    assert_eq!(mint(&cloud).await.unwrap(), "auth_tokens/a");
    assert_eq!(seen.lock().unwrap()[3].header("authorization"), Some("Bearer new"));
    assert_eq!(credentials.load().as_deref(), Some("refresh-3"));
}

#[tokio::test]
async fn it_does_not_keep_trying_when_the_new_token_is_rejected_too() {
    let (first, second) = (pair("a", "r2"), pair("b", "r3"));
    let (url, seen, _) = backend(vec![(200, &first), (401, AUTH_EXPIRED), (200, &second), (401, AUTH_EXPIRED)]).await;
    let (cloud, _) = client(&url, Some("r1"));
    assert_eq!(mint(&cloud).await.unwrap_err().code, ErrorCode::AuthExpired);
    assert_eq!(seen.lock().unwrap().len(), 4);
}

#[tokio::test]
async fn only_the_backends_verdict_ends_a_login() {
    let (url, _, _) = backend(vec![(401, AUTH_EXPIRED)]).await;
    let (cloud, credentials) = client(&url, Some("refresh-1"));
    assert_eq!(mint(&cloud).await.unwrap_err().code, ErrorCode::AuthExpired);
    assert_eq!(credentials.load(), None, "the backend said so");

    let (url, _, _) = backend(vec![(500, r#"{"error":{"code":"INTERNAL"}}"#)]).await;
    let (cloud, credentials) = client(&url, Some("refresh-1"));
    assert_eq!(mint(&cloud).await.unwrap_err().code, ErrorCode::SttFailed);
    assert_eq!(credentials.load().as_deref(), Some("refresh-1"), "a server hiccup signs nobody out");

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    drop(listener);
    let (cloud, credentials) = client(&format!("http://{address}"), Some("refresh-1"));
    let failure = mint(&cloud).await.unwrap_err();
    assert_eq!(failure.code, ErrorCode::NetOffline);
    assert!(!failure.try_fallback, "the fallback goes through the same backend");
    assert_eq!(credentials.load().as_deref(), Some("refresh-1"), "neither does having no internet");
}

#[tokio::test]
async fn with_no_login_nothing_is_even_sent() {
    let (url, seen, _) = backend(vec![]).await;
    let (cloud, _) = client(&url, None);
    let failure = mint(&cloud).await.unwrap_err();
    assert_eq!(failure.code, ErrorCode::AuthExpired);
    assert!(!failure.try_fallback);
    assert!(seen.lock().unwrap().is_empty());
}

// ---- Speech -----------------------------------------------------------------------------

#[tokio::test]
async fn limits_and_access_stop_a_dictation_without_a_fallback() {
    let refresh = pair("a", "r2");
    for (body, expected) in [
        (r#"{"error":{"code":"QUOTA_EXCEEDED"}}"#, ErrorCode::QuotaExceeded),
        (r#"{"error":{"code":"ACCESS_RESTRICTED"}}"#, ErrorCode::AccessRestricted),
    ] {
        let (url, _, _) = backend(vec![(200, &refresh), (429, body)]).await;
        let (cloud, _) = client(&url, Some("r1"));
        let failure = mint(&cloud).await.unwrap_err();
        assert_eq!(failure.code, expected);
        assert!(!failure.try_fallback);
    }
}

#[tokio::test]
async fn the_tier_reaches_whoever_listens_for_it() {
    let (refresh, free, paid) = (pair("a", "r2"), session_reply("auth_tokens/a", "free"), session_reply("auth_tokens/b", "paid"));
    let (url, _, _) = backend(vec![(200, &refresh), (200, &free), (200, &paid)]).await;
    let (cloud, _) = client(&url, Some("r1"));
    let heard = Arc::new(Mutex::new(Vec::new()));
    let log = heard.clone();
    cloud.on_access(move |access| log.lock().unwrap().push(access.free_tier));
    mint(&cloud).await.unwrap();
    mint(&cloud).await.unwrap();
    assert_eq!(*heard.lock().unwrap(), [true, false]);
}

#[tokio::test]
async fn the_fallback_sends_the_audio_as_it_is_with_the_settings_beside_it() {
    let refresh = pair("a", "r2");
    let (url, seen, _) = backend(vec![(200, &refresh), (200, r#"{"text":"Salom dunyo"}"#)]).await;
    let (cloud, _) = client(&url, Some("r1"));
    let wav = vec![1u8, 2, 3, 4];
    let text = yozma_cloud::CloudFile(cloud).transcribe(wav.clone(), stt_request(&["Payme", "Тошкент"])).await.unwrap();
    assert_eq!(text, "Salom dunyo");

    let sent = seen.lock().unwrap()[1].clone();
    assert!(sent.line.starts_with("POST /v1/stt/transcribe?mode=VERBATIM&languages=uz-UZ%2Cen-US"), "{}", sent.line);
    assert_eq!(sent.header("content-type"), Some("audio/wav"));
    assert_eq!(sent.body, wav);
    let terms = base64::engine::general_purpose::STANDARD.decode(sent.header("x-yozma-vocabulary").unwrap()).unwrap();
    assert_eq!(serde_json::from_slice::<Vec<String>>(&terms).unwrap(), ["Payme", "Тошкент"]);
}

#[tokio::test]
async fn the_fallback_retries_with_a_new_token_and_the_same_audio() {
    let (first, second) = (pair("old", "r2"), pair("new", "r3"));
    let (url, seen, _) = backend(vec![(200, &first), (401, AUTH_EXPIRED), (200, &second), (200, r#"{"text":"ok"}"#)]).await;
    let (cloud, _) = client(&url, Some("r1"));
    let text = yozma_cloud::CloudFile(cloud).transcribe(vec![9, 9], stt_request(&[])).await.unwrap();
    assert_eq!(text, "ok");
    let seen = seen.lock().unwrap();
    assert_eq!(seen[3].body, [9, 9]);
    assert_eq!(seen[3].header("x-yozma-vocabulary"), None);
}

// ---- Usage ------------------------------------------------------------------------------

#[derive(Default)]
struct Outbox {
    rows: Mutex<Vec<UnsentEvent>>,
}

impl Outbox {
    fn with(count: usize) -> Self {
        let rows = (0..count).map(|index| UnsentEvent { id: format!("id-{index}"), seconds: 2, words: 5 }).collect();
        Self { rows: Mutex::new(rows) }
    }
}

impl UsageOutbox for Outbox {
    fn unsent(&self, limit: u32) -> Vec<UnsentEvent> {
        self.rows.lock().unwrap().iter().take(limit as usize).cloned().collect()
    }

    fn mark_sent(&self, ids: &[String]) {
        self.rows.lock().unwrap().retain(|row| !ids.contains(&row.id));
    }
}

#[tokio::test]
async fn usage_leaves_the_outbox_only_once_the_backend_has_confirmed_it() {
    let refresh = pair("a", "r2");
    let (url, seen, _) = backend(vec![
        (200, &refresh),
        (500, r#"{"error":{"code":"INTERNAL"}}"#),
        (200, r#"{"accepted":2,"duplicates":0,"quota":{"limitWords":5000,"usedWords":10,"remainingWords":4990,"resetsAt":1}}"#),
    ])
    .await;
    let (cloud, _) = client(&url, Some("r1"));
    let outbox = Outbox::with(2);

    let failed = flush_usage(&cloud, &outbox).await.unwrap_err();
    assert_eq!(failed.kind, ErrorKind::Server);
    assert_eq!(outbox.rows.lock().unwrap().len(), 2, "nothing is lost");

    assert_eq!(flush_usage(&cloud, &outbox).await.unwrap(), 2);
    assert!(outbox.rows.lock().unwrap().is_empty());
    let sent = seen.lock().unwrap().last().unwrap().json();
    assert_eq!(sent["events"][0]["id"], "id-0");
    assert_eq!(sent["events"][0]["words"], 5);
    assert!(sent["events"][0].get("text").is_none());
}

#[tokio::test]
async fn a_long_outbox_goes_out_in_batches_the_backend_accepts() {
    let refresh = pair("a", "r2");
    let accepted = r#"{"accepted":100}"#;
    let last = r#"{"accepted":50}"#;
    let (url, seen, _) = backend(vec![(200, &refresh), (200, accepted), (200, accepted), (200, last)]).await;
    let (cloud, _) = client(&url, Some("r1"));
    let outbox = Outbox::with(250);
    assert_eq!(flush_usage(&cloud, &outbox).await.unwrap(), 250);
    let seen = seen.lock().unwrap();
    assert_eq!(seen[1].json()["events"].as_array().unwrap().len(), 100);
    assert_eq!(seen[3].json()["events"].as_array().unwrap().len(), 50);
}

#[tokio::test]
async fn an_empty_outbox_sends_nothing() {
    let (url, seen, _) = backend(vec![]).await;
    let (cloud, _) = client(&url, Some("r1"));
    assert_eq!(flush_usage(&cloud, &Outbox::default()).await.unwrap(), 0);
    assert!(seen.lock().unwrap().is_empty());
}

// ---- Account ----------------------------------------------------------------------------

const ACCOUNT: &str = r#"{"id":"u1","displayName":"Sinov","email":null,"plan":"free","quota":{"limitWords":5000,"usedWords":120,"remainingWords":4880,"resetsAt":1700000000000},"access":{"tier":"free","allowed":false},"voiceDonationEnabled":false}"#;

#[tokio::test]
async fn the_profile_is_read_and_tells_the_tier() {
    let refresh = pair("a", "r2");
    let (url, _, _) = backend(vec![(200, &refresh), (200, ACCOUNT)]).await;
    let (cloud, _) = client(&url, Some("r1"));
    let heard = Arc::new(Mutex::new(Vec::new()));
    let log = heard.clone();
    cloud.on_access(move |access| log.lock().unwrap().push(access.allowed));
    let account = cloud.account().await.unwrap();
    assert_eq!(account.display_name.as_deref(), Some("Sinov"));
    assert_eq!(account.quota.used_words, 120);
    assert_eq!(account.quota.limit_words, Some(5000));
    assert!(account.access.free_tier);
    assert_eq!(*heard.lock().unwrap(), [false]);
    assert_eq!(account.plan_until, None, "a backend older than promo codes does not say");
    assert!(!account.runpay_enabled, "older servers do not offer RunPay");
}

#[tokio::test]
async fn the_dictionary_limit_comes_with_the_plan_and_every_listener_hears_it() {
    let refresh = pair("a", "r2");
    let mut profile: serde_json::Value = serde_json::from_str(ACCOUNT).unwrap();
    profile["entitlements"] = serde_json::json!({
        "plan": "free", "resetsAt": 0, "period": "week",
        "features": { "customStyles": false, "files": false, "librarySync": true, "historySync": false, "realtime": false },
        "limits": { "cloudWords": 1000, "maxDictationSeconds": 300, "dictionaryTerms": 50, "fileSeconds": 0, "kotibSeconds": null },
        "usage": { "cloudWords": 0 }, "defaults": ["dictionaryTerms"],
    });
    let profile = profile.to_string();
    let (url, _, _) = backend(vec![(200, &refresh), (200, &profile), (200, ACCOUNT)]).await;
    let (cloud, _) = client(&url, Some("r1"));
    let heard = Arc::new(Mutex::new(Vec::new()));
    for name in ["sync", "screen"] {
        let log = heard.clone();
        cloud.on_account(move |account| log.lock().unwrap().push((name, account.dictionary_limit())));
    }
    let account = cloud.account().await.unwrap();
    assert_eq!(account.dictionary_limit(), Some(50));
    let entitlements = account.entitlements.unwrap();
    assert!(entitlements.features.library_sync && !entitlements.features.custom_styles);
    assert_eq!(entitlements.limits.file_seconds, Some(0));
    assert_eq!(cloud.account().await.unwrap().dictionary_limit(), None, "an older backend sets no limit");
    assert_eq!(*heard.lock().unwrap(), [("sync", Some(50)), ("screen", Some(50)), ("sync", None), ("screen", None)]);
}

#[tokio::test]
async fn runpay_is_independent_of_legacy_payments_and_uses_the_order_endpoint() {
    let refresh = pair("a", "r2");
    let mut profile: serde_json::Value = serde_json::from_str(ACCOUNT).unwrap();
    profile["runpayEnabled"] = true.into();
    let profile = profile.to_string();
    let order = r#"{"url":"https://runpay.uz/o/abc123"}"#;
    let (url, seen, _) = backend(vec![(200, &refresh), (200, &profile), (200, order), (200, order)]).await;
    let (cloud, _) = client(&url, Some("r1"));
    let account = cloud.account().await.unwrap();
    assert!(account.runpay_enabled && !account.payments_enabled);
    assert!(cloud.payment_url("custom", "runpay").await.is_err());
    for (index, plan) in ["plus", "pro"].into_iter().enumerate() {
        assert_eq!(cloud.payment_url(plan, "runpay").await.unwrap(), "https://runpay.uz/o/abc123");
        let requests = seen.lock().unwrap();
        assert!(requests[index + 2].line.starts_with("POST /v1/pay/orders "));
        assert_eq!(requests[index + 2].json(), serde_json::json!({ "plan": plan, "provider": "runpay" }));
    }
}

#[tokio::test]
async fn a_promo_code_gives_back_the_account_with_its_plan() {
    const PRO: &str = r#"{"id":"u1","displayName":"Sinov","email":null,"plan":"pro","planUntil":1800000000000,"quota":{"limitWords":null,"usedWords":120,"remainingWords":null,"resetsAt":1700000000000},"access":{"tier":"paid","allowed":true},"voiceDonationEnabled":false}"#;
    let refresh = pair("a", "r2");
    let (url, seen, _) = backend(vec![(200, &refresh), (200, PRO)]).await;
    let (cloud, _) = client(&url, Some("r1"));
    let account = cloud.redeem_promo("YOZMA-AAAA-BBBB-CCCC-DDDD").await.unwrap();
    assert_eq!(account.plan, "pro");
    assert_eq!(account.plan_until, Some(1_800_000_000_000));
    assert_eq!(account.quota.limit_words, None);
    let requests = seen.lock().unwrap();
    assert!(requests[1].line.contains("/v1/me/promo"), "{}", requests[1].line);
    assert_eq!(requests[1].json()["code"], "YOZMA-AAAA-BBBB-CCCC-DDDD");
}

#[tokio::test]
async fn a_promo_code_that_cannot_be_used_says_so_and_the_login_stays() {
    let refresh = pair("a", "r2");
    let (url, _, _) = backend(vec![(200, &refresh), (404, r#"{"error":{"code":"PROMO_INVALID"}}"#)]).await;
    let (cloud, credentials) = client(&url, Some("r1"));
    let error = cloud.redeem_promo("YOZMA-XXXX").await.unwrap_err();
    assert_eq!(error.kind, ErrorKind::PromoInvalid);
    assert!(credentials.load().is_some());
}

const REFERRAL: &str = r#"{"enabled":true,"mode":"words","code":"ABCD2345","link":"https://yozma.app/?ref=ABCD2345","invited":2,"qualified":1,"rewardWords":300,"bonusWords":300,"trial":{"friends":3,"days":7,"words":3000,"granted":false},"canEnterCode":true,"invitedBy":false}"#;

#[tokio::test]
async fn the_invite_link_and_counts_come_from_the_backend() {
    let refresh = pair("a", "r2");
    let (url, seen, _) = backend(vec![(200, &refresh), (200, REFERRAL)]).await;
    let (cloud, _) = client(&url, Some("r1"));
    let referral = cloud.referral().await.unwrap();
    assert_eq!(referral.link, "https://yozma.app/?ref=ABCD2345");
    assert_eq!((referral.invited, referral.qualified, referral.reward_words), (2, 1, 300));
    assert_eq!(referral.trial.friends, 3);
    assert!(referral.can_enter_code);
    let requests = seen.lock().unwrap();
    assert!(requests[1].line.starts_with("GET /v1/me/referral "), "{}", requests[1].line);
}

#[tokio::test]
async fn a_friends_code_is_sent_and_a_refusal_says_so() {
    let refresh = pair("a", "r2");
    let (url, seen, _) = backend(vec![(200, &refresh), (200, REFERRAL), (400, r#"{"error":{"code":"REFERRAL_INVALID"}}"#)]).await;
    let (cloud, credentials) = client(&url, Some("r1"));
    cloud.enter_referral("WXYZ6789").await.unwrap();
    let error = cloud.enter_referral("NOPE").await.unwrap_err();
    assert_eq!(error.kind, ErrorKind::ReferralInvalid);
    assert!(credentials.load().is_some());
    let requests = seen.lock().unwrap();
    assert!(requests[1].line.starts_with("POST /v1/me/referral "), "{}", requests[1].line);
    assert_eq!(requests[1].json()["code"], "WXYZ6789");
}

#[tokio::test]
async fn a_good_login_is_confirmed_by_the_backend_with_the_name() {
    let refresh = pair("a", "r2");
    let (url, seen, _) = backend(vec![(200, &refresh), (200, ACCOUNT)]).await;
    let (cloud, credentials) = client(&url, Some("r1"));
    match cloud.check_login().await {
        LoginCheck::Verified(account) => assert_eq!(account.display_name.as_deref(), Some("Sinov")),
        other => panic!("{other:?}"),
    }
    assert_eq!(credentials.load().as_deref(), Some("r2"));
    assert!(seen.lock().unwrap()[1].line.starts_with("GET /v1/me"), "it asked, instead of trusting what Windows keeps");
}

#[tokio::test]
async fn a_token_the_backend_refuses_does_not_count_as_signed_in() {
    let (url, _, _) = backend(vec![(401, AUTH_EXPIRED)]).await;
    let (cloud, credentials) = client(&url, Some("r1"));
    assert!(cloud.is_signed_in(), "a kept token looks like a login until someone asks");
    assert_eq!(cloud.check_login().await, LoginCheck::NoLogin);
    assert_eq!(credentials.load(), None);
    assert!(!cloud.is_signed_in());
}

#[tokio::test]
async fn an_account_gone_from_the_backend_ends_the_login_too() {
    let refresh = pair("a", "r2");
    let (first, second) = (refresh.clone(), pair("b", "r3"));
    let (url, _, _) = backend(vec![(200, &first), (401, AUTH_EXPIRED), (200, &second), (401, AUTH_EXPIRED)]).await;
    let (cloud, credentials) = client(&url, Some("r1"));
    assert_eq!(cloud.check_login().await, LoginCheck::NoLogin);
    assert_eq!(credentials.load(), None);
}

#[tokio::test]
async fn with_nothing_kept_there_is_no_login_and_no_request() {
    let (url, seen, _) = backend(vec![]).await;
    let (cloud, _) = client(&url, None);
    assert_eq!(cloud.check_login().await, LoginCheck::NoLogin);
    assert!(seen.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_broken_backend_neither_lets_anyone_through_nor_signs_them_out() {
    let (url, _, _) = backend(vec![(500, r#"{"error":{"code":"INTERNAL"}}"#)]).await;
    let (cloud, credentials) = client(&url, Some("r1"));
    assert_eq!(cloud.check_login().await, LoginCheck::NoAnswer);
    assert_eq!(credentials.load().as_deref(), Some("r1"));
}

#[tokio::test]
async fn no_network_neither_lets_anyone_through_nor_signs_them_out() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    drop(listener);
    let (cloud, credentials) = client(&format!("http://{address}"), Some("r1"));
    assert_eq!(cloud.check_login().await, LoginCheck::NoAnswer);
    assert_eq!(credentials.load().as_deref(), Some("r1"));
}

#[tokio::test]
async fn signing_out_works_even_with_no_internet() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    drop(listener);
    let (cloud, credentials) = client(&format!("http://{address}"), Some("r1"));
    cloud.sign_out().await;
    assert_eq!(credentials.load(), None);
    assert!(!cloud.is_signed_in());
}

#[tokio::test]
async fn signing_out_tells_the_backend_which_login_ended() {
    let (url, seen, _) = backend(vec![(204, "")]).await;
    let (cloud, _) = client(&url, Some("r1"));
    cloud.sign_out().await;
    let sent = seen.lock().unwrap()[0].clone();
    assert!(sent.line.starts_with("POST /v1/auth/logout"));
    assert_eq!(sent.json()["refreshToken"], "r1");
}

#[tokio::test]
async fn deleting_the_account_only_signs_out_once_the_backend_has_done_it() {
    let refresh = pair("a", "r2");
    let (url, _, _) = backend(vec![(200, &refresh), (500, r#"{"error":{"code":"INTERNAL"}}"#), (204, "")]).await;
    let (cloud, credentials) = client(&url, Some("r1"));
    assert!(cloud.delete_account().await.is_err());
    assert!(credentials.load().is_some(), "nothing happened, so the person can try again");
    cloud.delete_account().await.unwrap();
    assert_eq!(credentials.load(), None);
}

#[tokio::test]
async fn no_token_shows_up_in_debug_output() {
    let refresh = pair("secret-access", "secret-refresh");
    let (url, _, _) = backend(vec![(200, &refresh), (401, AUTH_EXPIRED)]).await;
    let (cloud, _) = client(&url, Some("secret-old-refresh"));
    let _ = mint(&cloud).await;
    let debug = format!("{cloud:?}");
    assert!(!debug.contains("secret"), "{debug}");
}

#[test]
fn an_unencrypted_backend_is_refused() {
    let credentials = Arc::new(MemoryCredentials::default());
    let config = CloudConfig { base_url: "http://yozma.example".into(), app_version: "x".into() };
    assert!(Cloud::new(config, credentials).is_err());
}

/// A library kept in memory that remembers what was done to it.
#[derive(Default)]
struct Shelf {
    cursor: Mutex<LibraryCursor>,
    adopted: Mutex<Vec<String>>,
    pending: Mutex<Vec<LibraryItem>>,
    applied: Mutex<Vec<LibraryItem>>,
}

impl LibraryStore for Shelf {
    fn library_cursor(&self) -> LibraryCursor {
        self.cursor.lock().unwrap().clone()
    }
    fn set_library_cursor(&self, cursor: u64) {
        self.cursor.lock().unwrap().cursor = cursor;
    }
    fn adopt_account(&self, account: &str) {
        self.adopted.lock().unwrap().push(account.into());
        *self.cursor.lock().unwrap() = LibraryCursor { account: Some(account.into()), cursor: 0 };
    }
    fn pending(&self, limit: usize) -> Vec<LibraryItem> {
        self.pending.lock().unwrap().iter().take(limit).cloned().collect()
    }
    fn mark_sent(&self, items: &[LibraryItem]) {
        self.pending.lock().unwrap().retain(|item| !items.contains(item));
    }
    fn apply(&self, items: &[LibraryItem]) -> Result<bool, String> {
        self.applied.lock().unwrap().extend_from_slice(items);
        Ok(items.iter().any(|item| item.kind == LibraryKind::Setting))
    }
}

#[tokio::test]
async fn the_library_takes_in_first_then_sends_and_starts_over_for_another_account() {
    let first = r#"{"account":"u2","cursor":40,"more":false,"items":[]}"#;
    let from_start =
        r#"{"account":"u2","cursor":3,"more":false,"items":[{"kind":"setting","id":"script","updatedAt":9,"data":{"value":"cyrillic"}}]}"#;
    let (url, seen, _) =
        backend(vec![(200, &pair("access", "refresh-2")), (200, first), (200, from_start), (200, r#"{"applied":1}"#)]).await;
    let (cloud, _) = client(&url, Some("refresh-1"));
    let shelf = Shelf::default();
    *shelf.cursor.lock().unwrap() = LibraryCursor { account: Some("u1".into()), cursor: 40 };
    let word = LibraryItem {
        kind: LibraryKind::Term,
        id: "payme".into(),
        updated_at: 5,
        data: Some(LibraryData::Term { term: "Payme".into(), sounds_like: vec![], learned: false }),
    };
    shelf.pending.lock().unwrap().push(word);

    let report = sync_library(&cloud, &shelf).await.unwrap();
    assert_eq!(report, SyncReport { pulled: 1, pushed: 1, settings_changed: true, ..SyncReport::default() });
    assert_eq!(*shelf.adopted.lock().unwrap(), vec!["u2".to_string()], "someone else signed in: what is here joins their account");
    assert_eq!(shelf.library_cursor(), LibraryCursor { account: Some("u2".into()), cursor: 3 });
    assert!(shelf.pending.lock().unwrap().is_empty());

    let seen = seen.lock().unwrap();
    assert!(seen[1].line.starts_with("GET /v1/library?since=40 "));
    assert!(seen[2].line.starts_with("GET /v1/library?since=0 "), "the new account is read from its beginning");
    assert!(seen[3].line.starts_with("PUT /v1/library "));
    assert_eq!(
        seen[3].json()["items"][0],
        serde_json::json!({ "kind": "term", "id": "payme", "updatedAt": 5, "data": { "term": "Payme", "soundsLike": [], "learned": false } })
    );
}

#[tokio::test]
async fn a_long_library_is_read_page_by_page_and_a_failed_send_stays_pending() {
    let page = |cursor: u64, more: bool| format!(r#"{{"account":"u1","cursor":{cursor},"more":{more},"items":[]}}"#);
    let (one, two) = (page(500, true), page(600, false));
    let full = r#"{"error":{"code":"LIBRARY_FULL"}}"#;
    let (url, seen, _) = backend(vec![(200, &pair("access", "refresh-2")), (200, &one), (200, &two), (409, full)]).await;
    let (cloud, _) = client(&url, Some("refresh-1"));
    let shelf = Shelf::default();
    *shelf.cursor.lock().unwrap() = LibraryCursor { account: Some("u1".into()), cursor: 0 };
    let note = LibraryItem { kind: LibraryKind::Note, id: "n".into(), updated_at: 1, data: None };
    shelf.pending.lock().unwrap().push(note);

    assert!(sync_library(&cloud, &shelf).await.is_err());
    assert_eq!(shelf.library_cursor().cursor, 600, "what was read is kept, so it is not read again");
    assert_eq!(shelf.pending.lock().unwrap().len(), 1, "refused, so it waits for the next round");
    assert!(shelf.adopted.lock().unwrap().is_empty());
    assert!(seen.lock().unwrap()[2].line.starts_with("GET /v1/library?since=500 "));
}

/// A shelf that also counts: its own rows go up, the other devices' come down.
#[derive(Default)]
struct CountingShelf {
    shelf: Shelf,
    stats: Mutex<Vec<StatRow>>,
    remote: Mutex<Vec<RemoteStat>>,
    stats_cursor: Mutex<u64>,
}

impl LibraryStore for CountingShelf {
    fn library_cursor(&self) -> LibraryCursor {
        self.shelf.library_cursor()
    }
    fn set_library_cursor(&self, cursor: u64) {
        self.shelf.set_library_cursor(cursor)
    }
    fn adopt_account(&self, account: &str) {
        self.shelf.adopt_account(account)
    }
    fn pending(&self, limit: usize) -> Vec<LibraryItem> {
        self.shelf.pending(limit)
    }
    fn mark_sent(&self, items: &[LibraryItem]) {
        self.shelf.mark_sent(items)
    }
    fn apply(&self, items: &[LibraryItem]) -> Result<bool, String> {
        self.shelf.apply(items)
    }
    fn stats_device(&self) -> Option<String> {
        Some("d-1".into())
    }
    fn pending_stats(&self, limit: usize) -> Vec<StatRow> {
        self.stats.lock().unwrap().iter().take(limit).cloned().collect()
    }
    fn mark_stats_sent(&self, rows: &[StatRow]) {
        self.stats.lock().unwrap().retain(|row| !rows.contains(row));
    }
    fn stats_cursor(&self, account: &str) -> u64 {
        assert_eq!(account, "u1");
        *self.stats_cursor.lock().unwrap()
    }
    fn apply_stats(&self, account: &str, rows: &[RemoteStat], cursor: u64) -> Result<(), String> {
        assert_eq!(account, "u1");
        self.remote.lock().unwrap().extend_from_slice(rows);
        *self.stats_cursor.lock().unwrap() = cursor;
        Ok(())
    }
}

#[tokio::test]
async fn statistics_go_up_whole_and_the_other_devices_come_down() {
    let library = r#"{"account":"u1","cursor":4,"more":false,"items":[]}"#;
    let stats = r#"{"account":"u1","cursor":12,"more":false,"rows":[
        {"device":"phone","kind":"hour","bucket":"500000","words":7,"speakingMs":3000,"fixes":1,"dictionaryFixes":0},
        {"device":"phone","kind":"app","bucket":"chat","words":7},
        {"device":"d-1","kind":"hour","bucket":"500000","words":99},
        {"device":"phone","kind":"minute","bucket":"1","words":1}
    ]}"#;
    let (url, seen, _) = backend(vec![(200, &pair("access", "refresh-2")), (200, library), (200, r#"{"applied":1}"#), (200, stats)]).await;
    let (cloud, _) = client(&url, Some("refresh-1"));
    let shelf = CountingShelf::default();
    *shelf.shelf.cursor.lock().unwrap() = LibraryCursor { account: Some("u1".into()), cursor: 4 };
    *shelf.stats_cursor.lock().unwrap() = 10;
    let mine = StatRow { kind: StatKind::Hour, bucket: "500000".into(), words: 12, speaking_ms: 4_000, fixes: 2, dictionary_fixes: 1 };
    shelf.stats.lock().unwrap().push(mine);

    let report = sync_library(&cloud, &shelf).await.unwrap();
    assert_eq!((report.stats_pushed, report.stats_pulled), (1, 2));
    assert!(shelf.stats.lock().unwrap().is_empty());
    assert_eq!(*shelf.stats_cursor.lock().unwrap(), 12);
    let remote = shelf.remote.lock().unwrap();
    assert!(remote.iter().all(|row| row.device == "phone"), "never this device's own, nor a kind this version does not know");
    assert_eq!(remote[0].row.words, 7);

    let seen = seen.lock().unwrap();
    assert!(seen[2].line.starts_with("PUT /v1/stats "), "{}", seen[2].line);
    assert_eq!(
        seen[2].json(),
        serde_json::json!({ "device": "d-1", "rows": [{ "kind": "hour", "bucket": "500000", "words": 12, "speakingMs": 4000, "fixes": 2, "dictionaryFixes": 1 }] })
    );
    assert!(seen[3].line.starts_with("GET /v1/stats?since=10&device=d-1 "), "{}", seen[3].line);
}

#[tokio::test]
async fn a_backend_without_statistics_does_not_fail_the_round() {
    let library = r#"{"account":"u1","cursor":4,"more":false,"items":[]}"#;
    let missing = r#"{"error":{"code":"NOT_FOUND"}}"#;
    let (url, _, _) = backend(vec![(200, &pair("access", "refresh-2")), (200, library), (404, missing)]).await;
    let (cloud, _) = client(&url, Some("refresh-1"));
    let shelf = CountingShelf::default();
    *shelf.shelf.cursor.lock().unwrap() = LibraryCursor { account: Some("u1".into()), cursor: 4 };
    let mine = StatRow { kind: StatKind::App, bucket: "email".into(), words: 3, speaking_ms: 0, fixes: 0, dictionary_fixes: 0 };
    shelf.stats.lock().unwrap().push(mine);
    assert!(sync_library(&cloud, &shelf).await.is_ok());
    assert_eq!(shelf.stats.lock().unwrap().len(), 1, "kept for the next round");
}

#[tokio::test]
async fn the_account_says_where_it_was_set_up_and_finishing_is_told() {
    let mut profile: serde_json::Value = serde_json::from_str(ACCOUNT).unwrap();
    let older = cloud_account(&profile.to_string()).await;
    assert_eq!(older.onboarded, yozma_cloud::Onboarded::default(), "an older backend says nothing");
    profile["onboarded"] = serde_json::json!({ "desktop": true, "phone": false });
    let newer = cloud_account(&profile.to_string()).await;
    assert!(newer.onboarded.desktop && !newer.onboarded.phone);

    let (url, seen, _) = backend(vec![(200, &pair("a", "r2")), (204, "")]).await;
    let (cloud, _) = client(&url, Some("r1"));
    cloud.mark_onboarded(yozma_cloud::Surface::Phone).await.unwrap();
    let seen = seen.lock().unwrap();
    assert!(seen[1].line.starts_with("POST /v1/me/onboarded "));
    assert_eq!(seen[1].json(), serde_json::json!({ "surface": "phone" }));
}

async fn cloud_account(profile: &str) -> yozma_cloud::Account {
    let (url, _, _) = backend(vec![(200, &pair("a", "r2")), (200, profile)]).await;
    let (cloud, _) = client(&url, Some("r1"));
    cloud.account().await.unwrap()
}
