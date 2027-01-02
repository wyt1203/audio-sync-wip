use std::io::{BufRead, BufReader, Read, Write};
use std::net::Ipv4Addr;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use audiosync_audio::wav::{read_wav, write_wav};
use audiosync_control::{
    ConnectionFeatures, DeviceCredentials, PairingQrPayload, TrustedDeviceStore,
};
use serde_json::Value;

fn temp_file(case: &str, name: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"));
    std::fs::create_dir_all(&dir).expect("create target tmp dir");
    dir.join(format!("session-{}-{case}-{name}", std::process::id()))
}

fn temp_subdir(case: &str, name: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("session-{}-{case}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    dir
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
#[test]
fn host_serve_trusted_reconnect_without_token_and_unknown_device_rejected() {
    let input = temp_file("trusted", "input.wav");
    let out1 = temp_file("trusted", "recv1.wav");
    let out2 = temp_file("trusted", "recv2.wav");
    let out_unknown = temp_file("trusted", "recv_unknown.wav");
    for path in [&out1, &out2, &out_unknown] {
        let _ = std::fs::remove_file(path);
    }
    let host_dir = temp_subdir("trusted", "host");
    let client_dir = temp_subdir("trusted", "client");
    let unknown_dir = temp_subdir("trusted", "unknown");
    write_sine_wav(&input, 100);

    // First pairing: manual approval via stdin, with identity persistence and default trusted store.
    let host1_args = vec![
        "host".to_string(),
        "serve".to_string(),
        "--wav".to_string(),
        input.to_string_lossy().to_string(),
        "--control-port".to_string(),
        "0".to_string(),
        "--identity-dir".to_string(),
        host_dir.to_string_lossy().to_string(),
    ];
    let (mut host1, mut stdin1, rx1) = spawn_host(&host1_args, true);
    let mut host1_events = Vec::new();
    let listening1 = wait_for_type(
        &rx1,
        &mut host1_events,
        "listening",
        Duration::from_secs(15),
    );
    let qr1 = listening1["qr"].as_str().expect("qr1").to_string();
    let host_id = listening1["deviceId"]
        .as_str()
        .expect("host deviceId")
        .to_string();
    let listener1 = Command::new(env!("CARGO_BIN_EXE_audiosync-rs"))
        .args([
            "listener",
            "connect",
            "--qr",
            &qr1,
            "--identity-dir",
            client_dir.to_str().expect("client dir utf8"),
            "--out-wav",
            out1.to_str().expect("out1 utf8"),
            "--seconds",
            "2.2",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn listener1");
    let requested1 = wait_for_type(
        &rx1,
        &mut host1_events,
        "approval_requested",
        Duration::from_secs(15),
    );
    let client1_id = requested1["deviceId"]
        .as_str()
        .expect("client1 deviceId")
        .to_string();
    stdin1
        .as_mut()
        .expect("host1 stdin")
        .write_all(b"approve\n")
        .expect("write approve");
    stdin1
        .as_mut()
        .expect("host1 stdin")
        .flush()
        .expect("flush approve");
    let finished1 = read_host_until_finished(&rx1, &mut host1_events, Duration::from_secs(15));
    assert_eq!(finished1["reason"].as_str(), Some("completed"));
    let host1_status = wait_child_timeout(&mut host1, Duration::from_secs(10));
    assert_eq!(host1_status.code(), Some(0));
    let listener1_output = listener1.wait_with_output().expect("wait listener1");
    assert!(
        listener1_output.status.success(),
        "listener1 stderr: {}",
        String::from_utf8_lossy(&listener1_output.stderr)
    );
    let listener1_events = collect_events_from_output(&listener1_output.stdout);
    let session1 = assert_listener_success(&listener1_events, &out1);
    assert_eq!(
        find_event(&host1_events, "session_established")["sessionId"].as_u64(),
        Some(session1 as u64)
    );
    assert_eq!(
        find_event(&host1_events, "session_established")["peerDeviceId"].as_str(),
        Some(client1_id.as_str())
    );
    // Default trusted store path: <identity-dir>/trusted.json, populated automatically on approval.
    let store_path = host_dir.join("trusted.json");
    let store_text = std::fs::read_to_string(&store_path)
        .expect("default trusted.json must exist after manual approval");
    assert!(
        store_text.contains(&client1_id),
        "trusted store should contain approved listener {client1_id}: {store_text}"
    );
    assert!(host_dir.join("identity.crt").exists() && host_dir.join("identity.key").exists());
    assert!(client_dir.join("identity.crt").exists());
    drop(stdin1);
    let _ = std::fs::remove_file(&out1);

    // Second host: same identity dir (same trusted store and host identity), new pairing offer.
    let host2_args = vec![
        "host".to_string(),
        "serve".to_string(),
        "--wav".to_string(),
        input.to_string_lossy().to_string(),
        "--control-port".to_string(),
        "0".to_string(),
        "--identity-dir".to_string(),
        host_dir.to_string_lossy().to_string(),
    ];
    let (mut host2, _stdin2, rx2) = spawn_host(&host2_args, true);
    let mut host2_events = Vec::new();
    let listening2 = wait_for_type(
        &rx2,
        &mut host2_events,
        "listening",
        Duration::from_secs(15),
    );
    assert_eq!(
        listening2["deviceId"].as_str(),
        Some(host_id.as_str()),
        "same host identity expected"
    );
    assert_eq!(listening2["mdns"].as_bool(), Some(false));
    let qr2 = listening2["qr"].as_str().expect("qr2").to_string();
    let port2 = PairingQrPayload::parse(&qr2).expect("parse qr2").port;
    let port2_arg = port2.to_string();

    // Unknown device without token must be rejected with invalid_pairing_token and no approval.
    let unknown_output = Command::new(env!("CARGO_BIN_EXE_audiosync-rs"))
        .args([
            "listener",
            "connect",
            "--host",
            "127.0.0.1",
            "--control-port",
            &port2_arg,
            "--host-id",
            &host_id,
            "--identity-dir",
            unknown_dir.to_str().expect("unknown dir utf8"),
            "--out-wav",
            out_unknown.to_str().expect("out unknown utf8"),
            "--seconds",
            "2.0",
        ])
        .stdin(Stdio::null())
        .output()
        .expect("run unknown listener");
    assert!(
        !unknown_output.status.success(),
        "unknown device without token must fail"
    );
    let unknown_events = collect_events_from_output(&unknown_output.stdout);
    let unknown_error = find_event(&unknown_events, "error");
    let unknown_message = unknown_error["message"].as_str().unwrap_or_default();
    assert!(
        unknown_message.contains("invalid_pairing_token"),
        "unknown device error: {unknown_message}"
    );
    assert!(!unknown_events
        .iter()
        .any(|event| event["type"] == "session_established"));
    assert!(!out_unknown.exists());
    assert!(
        next_event(&rx2, &mut host2_events, Duration::from_millis(250)).is_none(),
        "host2 emitted unexpected event after unknown attempt: {host2_events:?}"
    );
    assert!(!host2_events
        .iter()
        .any(|event| event["type"] == "approval_requested"));

    // Trusted listener reconnects with saved identity, explicit host info, and NO pairing token.
    let trusted2 = Command::new(env!("CARGO_BIN_EXE_audiosync-rs"))
        .args([
            "listener",
            "connect",
            "--host",
            "127.0.0.1",
            "--control-port",
            &port2_arg,
            "--host-id",
            &host_id,
            "--identity-dir",
            client_dir.to_str().expect("client dir utf8"),
            "--out-wav",
            out2.to_str().expect("out2 utf8"),
            "--seconds",
            "2.2",
        ])
        .stdin(Stdio::null())
        .output()
        .expect("run trusted listener2");
    assert!(
        trusted2.status.success(),
        "trusted listener2 stderr: {}",
        String::from_utf8_lossy(&trusted2.stderr)
    );
    let trusted2_stderr = String::from_utf8_lossy(&trusted2.stderr);
    assert!(
        trusted2_stderr.contains("trusted reconnect"),
        "expected trusted reconnect hint in stderr: {trusted2_stderr}"
    );
    let trusted2_events = collect_events_from_output(&trusted2.stdout);
    let session2 = assert_listener_success(&trusted2_events, &out2);
    assert!(
        find_event(&trusted2_events, "approval_pending")["approvalId"]
            .as_str()
            .is_some()
    );
    let finished2 = read_host_until_finished(&rx2, &mut host2_events, Duration::from_secs(15));
    assert_eq!(finished2["reason"].as_str(), Some("completed"));
    let host2_status = wait_child_timeout(&mut host2, Duration::from_secs(10));
    assert_eq!(host2_status.code(), Some(0));
    assert!(
        !host2_events
            .iter()
            .any(|event| event["type"] == "approval_requested"),
        "trusted reconnect must not produce approval_requested: {host2_events:?}"
    );
    assert!(!host2_events
        .iter()
        .any(|event| event["type"] == "approval_decided"));
    assert!(!host2_events.iter().any(|event| event["type"] == "error"));
    assert_eq!(
        find_event(&host2_events, "session_established")["sessionId"].as_u64(),
        Some(session2 as u64)
    );
    assert_eq!(
        find_event(&host2_events, "session_established")["peerDeviceId"].as_str(),
        Some(client1_id.as_str()),
        "trusted reconnect must report the real peer device id"
    );
    let host2_stats = find_event(&host2_events, "stream_stats");
    assert_eq!(host2_stats["sentFrames"].as_u64(), Some(100));
    assert_eq!(host2_stats["failedSends"].as_u64(), Some(0));
    let _ = std::fs::remove_file(&input);
    let _ = std::fs::remove_file(&out2);
    let _ = std::fs::remove_dir_all(&host_dir);
    let _ = std::fs::remove_dir_all(&client_dir);
    let _ = std::fs::remove_dir_all(&unknown_dir);
}

#[test]
fn host_serve_explicit_trusted_store_and_expired_qr_fallback() {
    let input = temp_file("expiredqr", "input.wav");
    let out = temp_file("expiredqr", "recv.wav");
    let _ = std::fs::remove_file(&out);
    let host_dir = temp_subdir("expiredqr", "host");
    let client_dir = temp_subdir("expiredqr", "client");
    let store_dir = temp_subdir("expiredqr", "store");
    let store_path = store_dir.join("trusted-devices.json");
    write_sine_wav(&input, 100);

    let client_creds =
        DeviceCredentials::generate("AudioSync Listener").expect("generate client credentials");
    let client_id = client_creds.device_id().to_string();
    std::fs::create_dir_all(&client_dir).expect("create client dir");
    std::fs::write(
        client_dir.join("identity.crt"),
        client_creds.certificate_pem(),
    )
    .expect("write client cert");
    std::fs::write(
        client_dir.join("identity.key"),
        client_creds.private_key_pem(),
    )
    .expect("write client key");
    let mut store = TrustedDeviceStore::new(store_path.as_path()).expect("new trusted store");
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs() as i64)
        .unwrap_or(0);
    store
        .add(
            &client_id,
            "AudioSync Listener",
            ConnectionFeatures::CAN_RECEIVE_AUDIO,
            now,
        )
        .expect("add trusted client");
    assert!(store_path.exists());

    // Explicit --trusted-store path whose parent directory does not exist yet.
    let host_args = vec![
        "host".to_string(),
        "serve".to_string(),
        "--wav".to_string(),
        input.to_string_lossy().to_string(),
        "--control-port".to_string(),
        "0".to_string(),
        "--identity-dir".to_string(),
        host_dir.to_string_lossy().to_string(),
        "--trusted-store".to_string(),
        store_path.to_string_lossy().to_string(),
        "--auto-approve".to_string(),
    ];
    let (mut host, _stdin, rx) = spawn_host(&host_args, false);
    let mut host_events = Vec::new();
    let listening = wait_for_type(&rx, &mut host_events, "listening", Duration::from_secs(15));
    let qr = listening["qr"].as_str().expect("qr").to_string();
    let mut payload = PairingQrPayload::parse(&qr).expect("parse qr");
    payload.expires_at_unix = now - 60;
    let expired_qr = payload.to_uri().expect("expired qr uri");

    let listener_output = Command::new(env!("CARGO_BIN_EXE_audiosync-rs"))
        .args([
            "listener",
            "connect",
            "--qr",
            &expired_qr,
            "--identity-dir",
            client_dir.to_str().expect("client dir utf8"),
            "--out-wav",
            out.to_str().expect("out utf8"),
            "--seconds",
            "2.2",
        ])
        .stdin(Stdio::null())
        .output()
        .expect("run listener with expired QR and persisted identity");
    assert!(
        listener_output.status.success(),
        "expired-QR listener stderr: {}",
        String::from_utf8_lossy(&listener_output.stderr)
    );
    let listener_stderr = String::from_utf8_lossy(&listener_output.stderr);
    assert!(
        listener_stderr.contains("expired"),
        "expected expired-QR warning in stderr: {listener_stderr}"
    );
    let listener_events = collect_events_from_output(&listener_output.stdout);
    let session = assert_listener_success(&listener_events, &out);
    let finished = read_host_until_finished(&rx, &mut host_events, Duration::from_secs(15));
    assert_eq!(finished["reason"].as_str(), Some("completed"));
    let status = wait_child_timeout(&mut host, Duration::from_secs(10));
    assert_eq!(status.code(), Some(0));
    assert_eq!(
        find_event(&host_events, "session_established")["sessionId"].as_u64(),
        Some(session as u64)
    );
    assert!(!host_events
        .iter()
        .any(|event| event["type"] == "approval_requested"));
    assert!(!host_events.iter().any(|event| event["type"] == "error"));
    let _ = std::fs::remove_file(&input);
    let _ = std::fs::remove_file(&out);
    let _ = std::fs::remove_dir_all(&host_dir);
    let _ = std::fs::remove_dir_all(&client_dir);
    let _ = std::fs::remove_dir_all(&store_dir);
}

#[test]
fn discover_command_reports_finished_event_and_table() {
    let output = Command::new(env!("CARGO_BIN_EXE_audiosync-rs"))
        .args(["discover", "--timeout", "300"])
        .stdin(Stdio::null())
        .output()
        .expect("run discover");
    assert!(
        output.status.success(),
        "discover stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let events = collect_events_from_output(&output.stdout);
    let finished = find_event(&events, "discover_finished");
    let host_count = events
        .iter()
        .filter(|event| event["type"] == "host")
        .count();
    assert_eq!(finished["count"].as_u64(), Some(host_count as u64));
    assert!(events
        .iter()
        .all(|event| event["type"] == "host" || event["type"] == "discover_finished"));
    for host in events.iter().filter(|event| event["type"] == "host") {
        assert!(host["name"].is_string());
        assert!(host["host"].is_string());
        assert!(host["addresses"].is_array());
        assert!(host["port"].is_u64());
        assert!(host["deviceId"].is_string());
        assert!(host["displayName"].is_string());
        assert!(host["udpPort"].is_u64());
    }
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("host(s) discovered") && stderr.contains("discover"),
        "stderr: {stderr}"
    );

    let bad = Command::new(env!("CARGO_BIN_EXE_audiosync-rs"))
        .args(["discover", "--timeout", "not-a-number"])
        .stdin(Stdio::null())
        .output()
        .expect("run discover with bad timeout");
    assert_eq!(bad.status.code(), Some(2));
    let bad_events = collect_events_from_output(&bad.stdout);
    let error = find_event(&bad_events, "error");
    assert!(error["message"]
        .as_str()
        .unwrap_or_default()
        .contains("--timeout"));
}

#[test]
fn host_serve_mdns_flag_sets_listening_event_and_keeps_running() {
    let input = temp_file("mdns", "input.wav");
    write_sine_wav(&input, 100);
    let host_args = vec![
        "host".to_string(),
        "serve".to_string(),
        "--wav".to_string(),
        input.to_string_lossy().to_string(),
        "--control-port".to_string(),
        "0".to_string(),
        "--auto-approve".to_string(),
        "--mdns".to_string(),
        "--seconds".to_string(),
        "0.6".to_string(),
    ];
    let (mut host, _stdin, rx) = spawn_host(&host_args, false);
    let mut events = Vec::new();
    let listening = wait_for_type(&rx, &mut events, "listening", Duration::from_secs(15));
    assert!(
        listening["mdns"].is_boolean(),
        "listening event must include boolean mdns: {listening}"
    );
    let finished = read_host_until_finished(&rx, &mut events, Duration::from_secs(10));
    assert_eq!(finished["reason"].as_str(), Some("completed"));
    let status = wait_child_timeout(&mut host, Duration::from_secs(10));
    assert_eq!(status.code(), Some(0));
    assert!(!events.iter().any(|event| event["type"] == "error"));
    let _ = std::fs::remove_file(&input);
}
#[test]
fn host_serve_lan_binds_all_interfaces_and_advertises_detected_lan_ip() {
    let input = temp_file("lan", "input.wav");
    write_sine_wav(&input, 100);
    let host_args = vec![
        "host".to_string(),
        "serve".to_string(),
        "--wav".to_string(),
        input.to_string_lossy().to_string(),
        "--control-port".to_string(),
        "0".to_string(),
        "--auto-approve".to_string(),
        "--lan".to_string(),
        "--seconds".to_string(),
        "0.4".to_string(),
    ];
    let (mut host, _stdin, rx) = spawn_host(&host_args, false);
    let mut events = Vec::new();
    let listening = wait_for_type(&rx, &mut events, "listening", Duration::from_secs(15));
    let address = listening["address"].as_str().expect("address");
    assert!(
        address.starts_with("0.0.0.0:"),
        "--lan must bind 0.0.0.0: {listening}"
    );
    let advertised = listening["advertiseHost"].as_str().expect("advertiseHost");
    let qr = listening["qr"].as_str().expect("qr");
    let payload = PairingQrPayload::parse(qr).expect("parse listening qr");
    assert_eq!(payload.host, advertised, "QR host must equal advertiseHost");
    assert_eq!(
        payload.port.to_string(),
        address.rsplit(':').next().expect("port")
    );
    let ip: Ipv4Addr = payload
        .host
        .parse()
        .expect("LAN advertise host must be an IPv4 address");
    assert!(
        !ip.is_unspecified() && !ip.is_multicast(),
        "bad advertise IPv4 {ip}"
    );
    assert!(
        ip == Ipv4Addr::LOCALHOST || !ip.is_loopback(),
        "only the documented 127.0.0.1 fallback may be loopback: {ip}"
    );
    let finished = read_host_until_finished(&rx, &mut events, Duration::from_secs(10));
    assert_eq!(finished["reason"].as_str(), Some("completed"));
    let status = wait_child_timeout(&mut host, Duration::from_secs(10));
    assert_eq!(status.code(), Some(0));
    assert!(!events.iter().any(|event| event["type"] == "error"));
    let _ = std::fs::remove_file(&input);
}

#[test]
fn host_serve_bind_advertise_host_override_and_default_compatibility() {
    let input = temp_file("bindopts", "input.wav");
    write_sine_wav(&input, 100);
    let explicit_args = vec![
        "host".to_string(),
        "serve".to_string(),
        "--wav".to_string(),
        input.to_string_lossy().to_string(),
        "--control-port".to_string(),
        "0".to_string(),
        "--bind".to_string(),
        "127.0.0.1".to_string(),
        "--advertise-host".to_string(),
        "myhost".to_string(),
        "--auto-approve".to_string(),
        "--seconds".to_string(),
        "0.4".to_string(),
    ];
    let (mut host, _stdin, rx) = spawn_host(&explicit_args, false);
    let mut events = Vec::new();
    let listening = wait_for_type(&rx, &mut events, "listening", Duration::from_secs(15));
    let address = listening["address"].as_str().expect("address");
    assert!(address.starts_with("127.0.0.1:"), "{listening}");
    assert_eq!(listening["advertiseHost"].as_str(), Some("myhost"));
    let payload = PairingQrPayload::parse(listening["qr"].as_str().expect("qr")).expect("parse qr");
    assert_eq!(payload.host, "myhost");
    assert_eq!(
        payload.port.to_string(),
        address.rsplit(':').next().expect("port")
    );
    let finished = read_host_until_finished(&rx, &mut events, Duration::from_secs(10));
    assert_eq!(finished["reason"].as_str(), Some("completed"));
    let status = wait_child_timeout(&mut host, Duration::from_secs(10));
    assert_eq!(status.code(), Some(0));

    let default_args = vec![
        "host".to_string(),
        "serve".to_string(),
        "--wav".to_string(),
        input.to_string_lossy().to_string(),
        "--control-port".to_string(),
        "0".to_string(),
        "--auto-approve".to_string(),
        "--seconds".to_string(),
        "0.3".to_string(),
    ];
    let (mut host, _stdin, rx) = spawn_host(&default_args, false);
    let mut events = Vec::new();
    let listening = wait_for_type(&rx, &mut events, "listening", Duration::from_secs(15));
    assert!(listening["address"]
        .as_str()
        .expect("address")
        .starts_with("127.0.0.1:"));
    assert_eq!(listening["advertiseHost"].as_str(), Some("127.0.0.1"));
    let payload = PairingQrPayload::parse(listening["qr"].as_str().expect("qr")).expect("parse qr");
    assert_eq!(payload.host, "127.0.0.1");
    let finished = read_host_until_finished(&rx, &mut events, Duration::from_secs(10));
    assert_eq!(finished["reason"].as_str(), Some("completed"));
    let status = wait_child_timeout(&mut host, Duration::from_secs(10));
    assert_eq!(status.code(), Some(0));

    let input_str = input.to_string_lossy().to_string();
    let conflict = Command::new(env!("CARGO_BIN_EXE_audiosync-rs"))
        .args([
            "host",
            "serve",
            "--wav",
            input_str.as_str(),
            "--lan",
            "--bind",
            "127.0.0.1",
        ])
        .stdin(Stdio::null())
        .output()
        .expect("run conflicting --lan/--bind args");
    assert_eq!(conflict.status.code(), Some(2));
    let conflict_events = collect_events_from_output(&conflict.stdout);
    let error = find_event(&conflict_events, "error");
    assert!(error["message"]
        .as_str()
        .unwrap_or_default()
        .contains("--lan"));
    let _ = std::fs::remove_file(&input);
}

#[test]
fn host_serve_lan_with_advertise_override_accepts_listener_and_streams_audio() {
    let input = temp_file("lane2e", "input.wav");
    let out = temp_file("lane2e", "recv.wav");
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
        "--lan".to_string(),
        "--advertise-host".to_string(),
        "127.0.0.1".to_string(),
    ];
    let (mut host, _stdin, rx) = spawn_host(&host_args, false);
    let mut events = Vec::new();
    let listening = wait_for_type(&rx, &mut events, "listening", Duration::from_secs(15));
    assert!(
        listening["address"]
            .as_str()
            .expect("address")
            .starts_with("0.0.0.0:"),
        "{listening}"
    );
    assert_eq!(listening["advertiseHost"].as_str(), Some("127.0.0.1"));
    let qr = listening["qr"].as_str().expect("qr").to_string();
    let payload = PairingQrPayload::parse(&qr).expect("parse qr");
    assert_eq!(payload.host, "127.0.0.1");
    let listener_output = run_listener(&qr, &out, "2.2");
    assert!(
        listener_output.status.success(),
        "listener stderr: {}",
        String::from_utf8_lossy(&listener_output.stderr)
    );
    let listener_events = collect_events_from_output(&listener_output.stdout);
    let session = assert_listener_success(&listener_events, &out);
    let finished = read_host_until_finished(&rx, &mut events, Duration::from_secs(15));
    assert_eq!(finished["reason"].as_str(), Some("completed"));
    let status = wait_child_timeout(&mut host, Duration::from_secs(10));
    assert_eq!(status.code(), Some(0));
    assert_eq!(
        find_event(&events, "session_established")["sessionId"].as_u64(),
        Some(session as u64)
    );
    assert_eq!(
        find_event(&events, "stream_stats")["sentFrames"].as_u64(),
        Some(100)
    );
    let _ = std::fs::remove_file(&input);
    let _ = std::fs::remove_file(&out);
}
