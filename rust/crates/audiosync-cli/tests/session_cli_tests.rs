use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::{Duration, Instant};

use audiosync_audio::wav::{read_wav, write_wav};
use audiosync_control::PairingQrPayload;
use serde_json::Value;

fn temp_file(case: &str, name: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"));
    std::fs::create_dir_all(&dir).expect("create target tmp dir");
    dir.join(format!("session-{}-{case}-{name}", std::process::id()))
}

fn write_sine_wav(path: &Path, frames: usize) {
    let mut samples = Vec::with_capacity(frames * 960);
    for n in 0..frames * 480 {
        let sample =
            ((2.0 * std::f64::consts::PI * 440.0 * n as f64 / 48_000.0).sin() * 0.25 * 32767.0)
                .round() as i16;
        samples.push(sample);
        samples.push(sample);
    }
    write_wav(path, &samples).expect("write input wav");
}

fn rms(samples: &[i16]) -> f64 {
    if samples.is_empty() {
        return 0.0;
    }
    let sum: f64 = samples.iter().map(|&s| (s as f64) * (s as f64)).sum();
    (sum / samples.len() as f64).sqrt()
}

fn spawn_event_reader(stdout: impl Read + Send + 'static) -> Receiver<String> {
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        for line in BufReader::new(stdout).lines() {
            match line {
                Ok(line) => {
                    if tx.send(line).is_err() {
                        return;
                    }
                }
                Err(_) => return,
            }
        }
    });
    rx
}

fn next_event(rx: &Receiver<String>, events: &mut Vec<Value>, timeout: Duration) -> Option<Value> {
    let deadline = Instant::now() + timeout;
    let remaining = deadline.checked_duration_since(Instant::now())?;
    match rx.recv_timeout(remaining) {
        Ok(line) => {
            let Some(rest) = line.strip_prefix("event: ") else {
                panic!("non-event line on stdout: {line}");
            };
            let value: Value = serde_json::from_str(rest)
                .unwrap_or_else(|err| panic!("bad event JSON: {err}: {line}"));
            events.push(value.clone());
            Some(value)
        }
        Err(_) => None,
    }
}

fn wait_for_type(
    rx: &Receiver<String>,
    events: &mut Vec<Value>,
    ty: &str,
    timeout: Duration,
) -> Value {
    let deadline = Instant::now() + timeout;
    loop {
        let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
            panic!("timeout waiting for event '{ty}'; events so far: {events:?}");
        };
        let Some(event) = next_event(rx, events, remaining) else {
            panic!("event stream ended while waiting for '{ty}'; events: {events:?}");
        };
        if event.get("type").and_then(Value::as_str) == Some(ty) {
            return event;
        }
    }
}

fn collect_events_from_output(stdout: &[u8]) -> Vec<Value> {
    let text = String::from_utf8_lossy(stdout);
    let mut events = Vec::new();
    for line in text.lines() {
        let Some(rest) = line.strip_prefix("event: ") else {
            panic!("non-event line on stdout: {line}");
        };
        events.push(
            serde_json::from_str::<Value>(rest)
                .unwrap_or_else(|err| panic!("bad event JSON: {err}: {line}")),
        );
    }
    events
}

fn find_event<'a>(events: &'a [Value], ty: &str) -> &'a Value {
    events
        .iter()
        .find(|event| event.get("type").and_then(Value::as_str) == Some(ty))
        .unwrap_or_else(|| panic!("missing event type '{ty}': {events:?}"))
}

fn wait_child_timeout(child: &mut Child, timeout: Duration) -> std::process::ExitStatus {
    let deadline = Instant::now() + timeout;
    loop {
        if let Some(status) = child.try_wait().expect("try_wait") {
            return status;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!("child process did not exit within {timeout:?}");
        }
        thread::sleep(Duration::from_millis(20));
    }
}

fn spawn_host(args: &[String], piped_stdin: bool) -> (Child, Option<ChildStdin>, Receiver<String>) {
    let mut command = Command::new(env!("CARGO_BIN_EXE_audiosync-rs"));
    command
        .args(args)
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit());
    if piped_stdin {
        command.stdin(Stdio::piped());
    } else {
        command.stdin(Stdio::null());
    }
    let mut child = command.spawn().expect("spawn host serve");
    let stdout = child.stdout.take().expect("host stdout");
    let rx = spawn_event_reader(stdout);
    let stdin = child.stdin.take();
    (child, stdin, rx)
}

fn read_host_until_finished(
    rx: &Receiver<String>,
    events: &mut Vec<Value>,
    timeout: Duration,
) -> Value {
    let deadline = Instant::now() + timeout;
    loop {
        let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
            panic!("host did not emit finished; events: {events:?}");
        };
        let Some(event) = next_event(rx, events, remaining) else {
            panic!("host event stream ended before finished; events: {events:?}");
        };
        if event.get("type").and_then(Value::as_str) == Some("finished") {
            return event;
        }
    }
}

fn run_listener(qr: &str, out_wav: &Path, seconds: &str) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_audiosync-rs"))
        .args([
            "listener",
            "connect",
            "--qr",
            qr,
            "--out-wav",
            out_wav.to_str().expect("out wav utf8"),
            "--seconds",
            seconds,
        ])
        .stdin(Stdio::null())
        .output()
        .expect("run listener connect")
}

fn assert_listener_success(events: &[Value], out_wav: &Path) -> u32 {
    let connecting = find_event(events, "connecting");
    assert!(connecting.get("host").is_some());
    let pending = find_event(events, "approval_pending");
    assert!(pending.get("approvalId").and_then(Value::as_str).is_some());
    let approved = find_event(events, "approved");
    assert!(approved.get("approvalId").and_then(Value::as_str).is_some());
    let established = find_event(events, "session_established");
    let session_id = established["sessionId"].as_u64().expect("sessionId") as u32;
    let stats = find_event(events, "stream_stats");
    assert!(
        stats["authenticated"].as_u64().unwrap_or(0) >= 95,
        "listener authenticated: {stats}"
    );
    assert!(stats["authFailed"].as_u64().unwrap_or(1) == 0, "{stats}");
    assert!(
        stats["decodedFrames"].as_u64().unwrap_or(0) >= 95,
        "{stats}"
    );
    assert!(stats["outputFrames"].as_u64().unwrap_or(0) > 0, "{stats}");
    assert!(stats["rms"].as_f64().unwrap_or(0.0) > 1000.0, "{stats}");
    let finished = find_event(events, "finished");
    assert_eq!(finished["reason"].as_str(), Some("completed"));
    assert_eq!(
        finished["outputFrames"].as_u64(),
        stats["outputFrames"].as_u64()
    );
    assert!(
        !events.iter().any(|event| event["type"] == "error"),
        "unexpected error event: {events:?}"
    );
    let samples = read_wav(out_wav).expect("listener output WAV must be valid 48k/16bit/stereo");
    assert!(!samples.is_empty());
    assert!(samples.len() / 2 >= 4800, "too few output frames");
    assert!(rms(&samples) > 1000.0, "listener output RMS too low");
    session_id
}

#[test]
fn host_serve_auto_approve_streams_real_opus_to_listener() {
    let input = temp_file("auto", "input.wav");
    let out = temp_file("auto", "recv.wav");
    let _ = std::fs::remove_file(&out);
    write_sine_wav(&input, 100);
    let host_args = vec![
        "host".to_string(),
        "serve".to_string(),
        "--wav".to_string(),
        input.to_string_lossy().to_string(),
        "--control-port".to_string(),
        "0".to_string(),
        "--auto-approve".to_string(),
    ];
    let (mut host, _stdin, rx) = spawn_host(&host_args, false);
    let mut host_events = Vec::new();
    let listening = wait_for_type(&rx, &mut host_events, "listening", Duration::from_secs(15));
    let qr = listening["qr"].as_str().expect("qr").to_string();
    let host_id = listening["deviceId"]
        .as_str()
        .expect("deviceId")
        .to_string();
    assert!(qr.starts_with("audiosync://pair?"));
    assert_eq!(listening["code"].as_str().map(str::len), Some(6));
    assert!(listening["token"]
        .as_str()
        .is_some_and(|token| !token.is_empty()));
    assert!(listening["expiresAt"].as_i64().is_some());

    let listener_output = run_listener(&qr, &out, "2.5");
    assert!(
        listener_output.status.success(),
        "listener stderr: {}",
        String::from_utf8_lossy(&listener_output.stderr)
    );
    let listener_events = collect_events_from_output(&listener_output.stdout);
    let listener_session = assert_listener_success(&listener_events, &out);

    let finished = read_host_until_finished(&rx, &mut host_events, Duration::from_secs(15));
    assert_eq!(finished["reason"].as_str(), Some("completed"));
    let host_status = wait_child_timeout(&mut host, Duration::from_secs(10));
    assert_eq!(host_status.code(), Some(0));
    let host_finished = find_event(&host_events, "finished");
    assert_eq!(host_finished["reason"].as_str(), Some("completed"));
    let host_requested = find_event(&host_events, "approval_requested");
    assert!(host_requested.get("approvalId").is_some());
    let host_decided = find_event(&host_events, "approval_decided");
    assert_eq!(host_decided["approved"].as_bool(), Some(true));
    let host_established = find_event(&host_events, "session_established");
    assert_eq!(
        host_established["sessionId"].as_u64(),
        Some(listener_session as u64)
    );
    assert!(host_established["peerDeviceId"].as_str().is_some());
    assert!(host_established["udpTarget"].as_str().is_some());
    assert_eq!(host_established["frameMs"].as_i64(), Some(10));
    let host_stats = find_event(&host_events, "stream_stats");
    assert_eq!(host_stats["sentFrames"].as_u64(), Some(100));
    assert_eq!(host_stats["sentDatagrams"].as_u64(), Some(100));
    assert_eq!(host_stats["failedSends"].as_u64(), Some(0));
    assert!(host_stats["sentBytes"].as_u64().unwrap_or(0) > 0);
    let listener_established = find_event(&listener_events, "session_established");
    assert_eq!(
        listener_established["hostDeviceId"].as_str(),
        Some(host_id.as_str())
    );
    assert!(listener_established["udpPort"].as_u64().unwrap_or(0) > 0);
    let _ = std::fs::remove_file(&input);
    let _ = std::fs::remove_file(&out);
}

#[test]
fn host_serve_stdin_approve_establishes_session_and_streams_audio() {
    let input = temp_file("approve", "input.wav");
    let out = temp_file("approve", "recv.wav");
    let _ = std::fs::remove_file(&out);
    write_sine_wav(&input, 100);
    let host_args = vec![
        "host".to_string(),
        "serve".to_string(),
        "--wav".to_string(),
        input.to_string_lossy().to_string(),
        "--control-port".to_string(),
        "0".to_string(),
    ];
    let (mut host, mut stdin, rx) = spawn_host(&host_args, true);
    let mut host_events = Vec::new();
    let listening = wait_for_type(&rx, &mut host_events, "listening", Duration::from_secs(15));
    let qr = listening["qr"].as_str().expect("qr").to_string();
    let listener = Command::new(env!("CARGO_BIN_EXE_audiosync-rs"))
        .args([
            "listener",
            "connect",
            "--qr",
            &qr,
            "--out-wav",
            out.to_str().expect("out wav utf8"),
            "--seconds",
            "2.5",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn listener connect");
    let requested = wait_for_type(
        &rx,
        &mut host_events,
        "approval_requested",
        Duration::from_secs(15),
    );
    assert!(requested.get("approvalId").is_some());
    stdin
        .as_mut()
        .expect("host stdin")
        .write_all(b"approve\n")
        .expect("write approve");
    stdin
        .as_mut()
        .expect("host stdin")
        .flush()
        .expect("flush approve");
    let finished = read_host_until_finished(&rx, &mut host_events, Duration::from_secs(15));
    assert_eq!(finished["reason"].as_str(), Some("completed"));
    let host_status = wait_child_timeout(&mut host, Duration::from_secs(10));
    assert_eq!(host_status.code(), Some(0));
    let decided = find_event(&host_events, "approval_decided");
    assert_eq!(decided["approved"].as_bool(), Some(true));
    let host_stats = find_event(&host_events, "stream_stats");
    assert_eq!(host_stats["sentFrames"].as_u64(), Some(100));
    assert_eq!(host_stats["failedSends"].as_u64(), Some(0));
    let listener_output = listener.wait_with_output().expect("wait listener");
    assert!(
        listener_output.status.success(),
        "listener stderr: {}",
        String::from_utf8_lossy(&listener_output.stderr)
    );
    let listener_events = collect_events_from_output(&listener_output.stdout);
    let session = assert_listener_success(&listener_events, &out);
    assert_eq!(
        find_event(&host_events, "session_established")["sessionId"].as_u64(),
        Some(session as u64)
    );
    let _ = std::fs::remove_file(&input);
    let _ = std::fs::remove_file(&out);
}

#[test]
fn host_serve_stdin_deny_denies_listener_and_exits_3() {
    let input = temp_file("deny", "input.wav");
    let out = temp_file("deny", "recv.wav");
    let _ = std::fs::remove_file(&out);
    write_sine_wav(&input, 100);
    let host_args = vec![
        "host".to_string(),
        "serve".to_string(),
        "--wav".to_string(),
        input.to_string_lossy().to_string(),
        "--control-port".to_string(),
        "0".to_string(),
    ];
    let (mut host, mut stdin, rx) = spawn_host(&host_args, true);
    let mut host_events = Vec::new();
    let listening = wait_for_type(&rx, &mut host_events, "listening", Duration::from_secs(15));
    let qr = listening["qr"].as_str().expect("qr").to_string();
    let listener = Command::new(env!("CARGO_BIN_EXE_audiosync-rs"))
        .args([
            "listener",
            "connect",
            "--qr",
            &qr,
            "--out-wav",
            out.to_str().expect("out wav utf8"),
            "--seconds",
            "2.0",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn listener connect");
    wait_for_type(
        &rx,
        &mut host_events,
        "approval_requested",
        Duration::from_secs(15),
    );
    stdin
        .as_mut()
        .expect("host stdin")
        .write_all(b"deny\n")
        .expect("write deny");
    stdin
        .as_mut()
        .expect("host stdin")
        .flush()
        .expect("flush deny");
    let finished = read_host_until_finished(&rx, &mut host_events, Duration::from_secs(10));
    assert_eq!(finished["reason"].as_str(), Some("denied"));
    let host_status = wait_child_timeout(&mut host, Duration::from_secs(10));
    assert_eq!(host_status.code(), Some(3));
    let decided = find_event(&host_events, "approval_decided");
    assert_eq!(decided["approved"].as_bool(), Some(false));
    assert!(!host_events
        .iter()
        .any(|event| event["type"] == "session_established"));
    let listener_output = listener.wait_with_output().expect("wait listener");
    assert!(
        !listener_output.status.success(),
        "denied listener must exit non-zero"
    );
    let listener_events = collect_events_from_output(&listener_output.stdout);
    let error = find_event(&listener_events, "error");
    let message = error["message"].as_str().unwrap_or_default();
    assert!(message.contains("denied"), "error message: {message}");
    assert!(!listener_events
        .iter()
        .any(|event| event["type"] == "session_established"));
    assert!(!out.exists());
    let _ = std::fs::remove_file(&input);
}

#[test]
fn listener_connect_with_bad_pairing_token_reports_error_and_host_stays_healthy() {
    let input = temp_file("badtoken", "input.wav");
    let out = temp_file("badtoken", "recv.wav");
    let _ = std::fs::remove_file(&out);
    write_sine_wav(&input, 100);
    let host_args = vec![
        "host".to_string(),
        "serve".to_string(),
        "--wav".to_string(),
        input.to_string_lossy().to_string(),
        "--control-port".to_string(),
        "0".to_string(),
        "--auto-approve".to_string(),
        "--seconds".to_string(),
        "2".to_string(),
    ];
    let (mut host, _stdin, rx) = spawn_host(&host_args, false);
    let mut host_events = Vec::new();
    let listening = wait_for_type(&rx, &mut host_events, "listening", Duration::from_secs(15));
    let qr = listening["qr"].as_str().expect("qr").to_string();
    let mut payload = PairingQrPayload::parse(&qr).expect("parse qr");
    payload.token = "A".repeat(payload.token.len());
    if payload.token == PairingQrPayload::parse(&qr).unwrap().token {
        payload.token = "B".repeat(payload.token.len());
    }
    let bad_qr = payload.to_uri().expect("bad qr uri");
    let listener_output = run_listener(&bad_qr, &out, "2.0");
    assert!(!listener_output.status.success(), "bad token must fail");
    let listener_events = collect_events_from_output(&listener_output.stdout);
    let error = find_event(&listener_events, "error");
    let message = error["message"].as_str().unwrap_or_default();
    assert!(
        message.contains("invalid_pairing_token"),
        "expected invalid_pairing_token, got: {message}"
    );
    assert!(!listener_events
        .iter()
        .any(|event| event["type"] == "session_established"));
    assert!(!listener_events
        .iter()
        .any(|event| event["type"] == "approved"));
    assert!(!out.exists());
    let finished = read_host_until_finished(&rx, &mut host_events, Duration::from_secs(15));
    assert_eq!(finished["reason"].as_str(), Some("completed"));
    let host_status = wait_child_timeout(&mut host, Duration::from_secs(10));
    assert_eq!(
        host_status.code(),
        Some(0),
        "host should exit cleanly after --seconds"
    );
    assert!(!host_events
        .iter()
        .any(|event| event["type"] == "approval_requested"));
    assert!(!host_events.iter().any(|event| event["type"] == "error"));
    let _ = std::fs::remove_file(&input);
}

#[test]
fn host_serve_stdin_eof_denies_pending_listener() {
    let input = temp_file("eofpending", "input.wav");
    let out = temp_file("eofpending", "recv.wav");
    let _ = std::fs::remove_file(&out);
    write_sine_wav(&input, 100);
    let host_args = vec![
        "host".to_string(),
        "serve".to_string(),
        "--wav".to_string(),
        input.to_string_lossy().to_string(),
        "--control-port".to_string(),
        "0".to_string(),
    ];
    let (mut host, stdin, rx) = spawn_host(&host_args, true);
    let mut host_events = Vec::new();
    let listening = wait_for_type(&rx, &mut host_events, "listening", Duration::from_secs(15));
    let qr = listening["qr"].as_str().expect("qr").to_string();
    let listener = Command::new(env!("CARGO_BIN_EXE_audiosync-rs"))
        .args([
            "listener",
            "connect",
            "--qr",
            &qr,
            "--out-wav",
            out.to_str().expect("out wav utf8"),
            "--seconds",
            "2.0",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn listener connect");
    wait_for_type(
        &rx,
        &mut host_events,
        "approval_requested",
        Duration::from_secs(15),
    );
    drop(stdin);
    let finished = read_host_until_finished(&rx, &mut host_events, Duration::from_secs(10));
    assert_eq!(finished["reason"].as_str(), Some("denied"));
    let host_status = wait_child_timeout(&mut host, Duration::from_secs(10));
    assert_eq!(host_status.code(), Some(3));
    let decided = find_event(&host_events, "approval_decided");
    assert_eq!(decided["approved"].as_bool(), Some(false));
    let listener_output = listener.wait_with_output().expect("wait listener");
    assert!(
        !listener_output.status.success(),
        "EOF-denied listener must exit non-zero"
    );
    let listener_events = collect_events_from_output(&listener_output.stdout);
    let error = find_event(&listener_events, "error");
    assert!(error["message"]
        .as_str()
        .unwrap_or_default()
        .contains("denied"));
    assert!(!listener_events
        .iter()
        .any(|event| event["type"] == "session_established"));
    assert!(!out.exists());
    let _ = std::fs::remove_file(&input);
}

#[test]
fn host_serve_stdin_eof_without_pending_exits_cleanly() {
    let input = temp_file("eofnone", "input.wav");
    write_sine_wav(&input, 100);
    let host_args = vec![
        "host".to_string(),
        "serve".to_string(),
        "--wav".to_string(),
        input.to_string_lossy().to_string(),
        "--control-port".to_string(),
        "0".to_string(),
    ];
    let (mut host, stdin, rx) = spawn_host(&host_args, true);
    let mut host_events = Vec::new();
    let _listening = wait_for_type(&rx, &mut host_events, "listening", Duration::from_secs(15));
    drop(stdin);
    let finished = read_host_until_finished(&rx, &mut host_events, Duration::from_secs(10));
    assert_eq!(finished["reason"].as_str(), Some("completed"));
    let host_status = wait_child_timeout(&mut host, Duration::from_secs(10));
    assert_eq!(host_status.code(), Some(0));
    assert!(!host_events.iter().any(|event| event["type"] == "error"));
    let _ = std::fs::remove_file(&input);
}
