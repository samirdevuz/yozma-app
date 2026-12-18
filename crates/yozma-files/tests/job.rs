//! The send loop against a scripted local backend: no network, and full control over its answers.

use std::collections::VecDeque;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::runtime::Runtime;
use yozma_cloud::{Cloud, CloudConfig, CredentialStore, ErrorKind, MemoryCredentials};
use yozma_files::{AudioSource, Block, FileError, FileOptions, Flow, Progress, ReadError, transcribe};

#[derive(Debug, Clone)]
struct Seen {
    line: String,
    body_len: usize,
}

type Log = Arc<Mutex<Vec<Seen>>>;

/// Answers each request with the next scripted reply and remembers what it was asked.
fn backend(runtime: &Runtime, replies: Vec<(u16, String)>) -> (String, Log) {
    let listener = runtime.block_on(TcpListener::bind("127.0.0.1:0")).unwrap();
    let address = listener.local_addr().unwrap();
    let seen: Log = Arc::new(Mutex::new(Vec::new()));
    let script = Arc::new(Mutex::new(replies.into_iter().collect::<VecDeque<_>>()));
    let log = seen.clone();
    runtime.spawn(async move {
        loop {
            let (mut stream, _) = listener.accept().await.unwrap();
            let (log, script) = (log.clone(), script.clone());
            tokio::spawn(async move {
                let mut buffer = Vec::new();
                let mut chunk = vec![0u8; 65536];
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
                    let line = head.lines().next().unwrap_or_default().to_string();
                    let length: usize = head
                        .lines()
                        .filter_map(|line| line.split_once(": "))
                        .find(|(key, _)| key.eq_ignore_ascii_case("content-length"))
                        .map_or(0, |(_, value)| value.parse().unwrap());
                    let start = header_end + 4;
                    while buffer.len() < start + length {
                        let read = stream.read(&mut chunk).await.unwrap_or(0);
                        if read == 0 {
                            return;
                        }
                        buffer.extend_from_slice(&chunk[..read]);
                    }
                    buffer.drain(..start + length);
                    log.lock().unwrap().push(Seen { line, body_len: length });
                    let (status, reply) = script.lock().unwrap().pop_front().unwrap_or((500, r#"{"error":{"code":"INTERNAL"}}"#.into()));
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
    (format!("http://{address}"), seen)
}

fn login() -> (u16, String) {
    (200, r#"{"accessToken":"access","accessExpiresInSeconds":900,"refreshToken":"refresh-2"}"#.into())
}

fn part(text: &str, used: u64) -> (u16, String) {
    (
        200,
        format!(
            r#"{{"text":"{text}","job":"j","part":0,"usage":{{"usedSeconds":{used},"limitSeconds":18000,"remainingSeconds":{},"resetsAt":1}}}}"#,
            18000 - used
        ),
    )
}

fn cloud(url: &str) -> Arc<Cloud> {
    let credentials = Arc::new(MemoryCredentials::default());
    credentials.save("refresh-1");
    Cloud::new(CloudConfig { base_url: url.to_string(), app_version: "0.1.0-test".into() }, credentials).unwrap()
}

/// Speech-like sound with a second of silence every `gap` seconds, at 16 kHz mono.
struct Tone {
    seconds: usize,
    gap: usize,
}

impl AudioSource for Tone {
    fn read(&mut self, sink: &mut dyn FnMut(Block<'_>) -> Flow) -> Result<(), ReadError> {
        let mut second = vec![0f32; 16_000];
        for at in 0..self.seconds {
            let quiet = self.gap > 0 && at % self.gap == self.gap - 1;
            for (index, sample) in second.iter_mut().enumerate() {
                *sample = if quiet { 0.0 } else { 0.3 * ((index as f32) * 0.17).sin() };
            }
            if sink(Block { samples: &second, rate: 16_000, channels: 1 }) == Flow::Stop {
                break;
            }
        }
        Ok(())
    }
}

fn run(
    url: &str,
    runtime: &Runtime,
    source: &mut dyn AudioSource,
    options: &FileOptions,
) -> (Result<yozma_files::FileText, FileError>, Vec<Progress>) {
    let cloud = cloud(url);
    let told = Mutex::new(Vec::new());
    let result = transcribe(source, &cloud, runtime.handle(), options, &|step| told.lock().unwrap().push(step), &AtomicBool::new(false));
    (result, told.into_inner().unwrap())
}

#[test]
fn a_long_file_goes_in_parts_of_at_most_five_minutes_and_comes_back_in_order() {
    let runtime = Runtime::new().unwrap();
    let (url, seen) = backend(&runtime, vec![login(), part("birinchi", 290), part("ikkinchi", 580), part("uchinchi", 650)]);
    let (result, told) =
        run(&url, &runtime, &mut Tone { seconds: 650, gap: 50 }, &FileOptions { seconds_left: Some(18_000), ..Default::default() });

    let text = result.unwrap();
    assert_eq!(text.text, "birinchi ikkinchi uchinchi");
    assert_eq!(text.usage.unwrap().used_seconds, 650);
    let seen = seen.lock().unwrap();
    let parts: Vec<&Seen> = seen.iter().filter(|request| request.line.contains("/v1/files/transcribe")).collect();
    assert_eq!(parts.len(), 3);
    for (index, request) in parts.iter().enumerate() {
        assert!(request.line.contains(&format!("part={index}&parts=3")), "{}", request.line);
        // A WAV header and at most five minutes of 16-bit samples.
        assert!(request.body_len <= 44 + 300 * 16_000 * 2, "{}", request.body_len);
    }
    let job = |line: &str| line.split("job=").nth(1).unwrap().split('&').next().unwrap().to_string();
    assert!(parts.iter().all(|request| job(&request.line) == job(&parts[0].line)));
    assert!(
        told.contains(&Progress::Sending {
            part: 3,
            parts: 3,
            seconds: told
                .iter()
                .find_map(|step| match step {
                    Progress::Sending { part: 3, seconds, .. } => Some(*seconds),
                    _ => None,
                })
                .unwrap()
        })
    );
}

#[test]
fn a_file_longer_than_the_plan_has_left_is_not_sent_at_all() {
    let runtime = Runtime::new().unwrap();
    let (url, seen) = backend(&runtime, vec![]);
    let (result, _) =
        run(&url, &runtime, &mut Tone { seconds: 120, gap: 0 }, &FileOptions { seconds_left: Some(60), ..Default::default() });

    assert_eq!(result, Err(FileError::TooLong { seconds: 120, left: 60 }));
    assert!(seen.lock().unwrap().is_empty());
}

#[test]
fn a_plan_without_files_stops_at_the_first_part() {
    let runtime = Runtime::new().unwrap();
    let (url, seen) = backend(&runtime, vec![login(), (403, r#"{"error":{"code":"PLAN_REQUIRED"}}"#.into())]);
    let (result, _) = run(&url, &runtime, &mut Tone { seconds: 20, gap: 0 }, &FileOptions::default());

    assert_eq!(result, Err(FileError::Cloud { kind: ErrorKind::PlanRequired, text: String::new() }));
    assert_eq!(seen.lock().unwrap().iter().filter(|request| request.line.contains("/v1/files/")).count(), 1);
}

#[test]
fn a_part_the_backend_failed_is_sent_again_under_the_same_job() {
    let runtime = Runtime::new().unwrap();
    let (url, seen) = backend(&runtime, vec![login(), (503, r#"{"error":{"code":"INTERNAL"}}"#.into()), part("salom", 20)]);
    let (result, _) = run(&url, &runtime, &mut Tone { seconds: 20, gap: 0 }, &FileOptions::default());

    assert_eq!(result.unwrap().text, "salom");
    let seen = seen.lock().unwrap();
    let lines: Vec<&str> = seen.iter().filter(|request| request.line.contains("/v1/files/")).map(|request| request.line.as_str()).collect();
    assert_eq!(lines.len(), 2);
    assert_eq!(lines[0], lines[1]);
}

#[test]
fn silence_is_not_sent() {
    let runtime = Runtime::new().unwrap();
    let (url, seen) = backend(&runtime, vec![]);
    let (result, _) = run(&url, &runtime, &mut Tone { seconds: 0, gap: 0 }, &FileOptions::default());

    assert_eq!(result, Err(FileError::Empty));
    assert!(seen.lock().unwrap().is_empty());
}
