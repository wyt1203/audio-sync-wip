use std::net::UdpSocket;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::Duration;

use audiosync_audio::wav::{read_wav, write_wav};
use audiosync_cli::demo::{run_demo, DemoConfig};

#[test]
fn demo_three_listeners_authenticates_plays_out_and_simulates_loss() {
    let config = DemoConfig {
        listeners: 3,
        frames: 60,
        loss_percent: 3,
        payload_bytes: 64,
    };
    let report = run_demo(config).expect("demo run");
    assert!(report.ok(), "demo should be OK");
    assert_eq!(report.host_sent_frames, 60);
    assert_eq!(report.host_sent_datagrams, 3 * 60);
    assert_eq!(report.host_failed, 0);
    assert_eq!(report.listeners.len(), 3);
    for listener in &report.listeners {
        assert_eq!(
            listener.delivered, 60,
            "all UDP datagrams delivered on loopback"
        );
        assert!(
            listener.lost > 0,
            "3% deterministic loss should drop some frames for listener {}",
            listener.index
        );
        assert_eq!(listener.auth_failed, 0);
        assert_eq!(listener.authenticated + listener.lost, listener.delivered);
        assert_eq!(listener.emitted, 60);
        assert_eq!(
            listener.plc_frames, listener.lost,
            "each simulated loss becomes one PLC frame"
        );
        assert_eq!(listener.decoded_frames, listener.authenticated);
        assert!(listener.target_frames >= 2 && listener.target_frames <= 12);
        assert!(listener.jitter_ms >= 0.0);
    }
    assert_eq!(report.total_auth_failed(), 0);
    assert_eq!(report.total_emitted(), 3 * 60);
}

#[test]
fn demo_single_listener_without_loss_emits_all_frames() {
    let report = run_demo(DemoConfig {
        listeners: 1,
        frames: 40,
        loss_percent: 0,
        payload_bytes: 32,
    })
    .expect("demo run");
    assert!(report.ok());
    let listener = &report.listeners[0];
    assert_eq!(listener.delivered, 40);
    assert_eq!(listener.lost, 0);
    assert_eq!(listener.authenticated, 40);
    assert_eq!(listener.emitted, 40);
    assert_eq!(listener.plc_frames, 0);
    assert_eq!(listener.decoded_frames, 40);
}

#[test]
fn invalid_demo_config_is_rejected() {
    assert!(run_demo(DemoConfig {
        listeners: 0,
        ..Default::default()
    })
    .is_err());
    assert!(run_demo(DemoConfig {
        frames: 0,
        ..Default::default()
    })
    .is_err());
    assert!(run_demo(DemoConfig {
        loss_percent: 101,
        ..Default::default()
    })
    .is_err());
    assert!(run_demo(DemoConfig {
        payload_bytes: 0,
        ..Default::default()
    })
    .is_err());
}

#[test]
fn binary_demo_command_succeeds() {
    let output = Command::new(env!("CARGO_BIN_EXE_audiosync-rs"))
        .args([
            "demo",
            "--listeners",
            "2",
            "--frames",
            "40",
            "--loss",
            "3",
            "--payload",
            "48",
        ])
        .output()
        .expect("run audiosync-rs demo");
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("demo: host sent_frames=40 sent_datagrams=80 failed=0"),
        "stdout: {stdout}"
    );
    assert!(
        stdout.contains("listener[0]") && stdout.contains("listener[1]"),
        "stdout: {stdout}"
    );
    assert!(
        stdout.matches("auth_failed=0").count() >= 2,
        "stdout: {stdout}"
    );
    assert!(stdout.contains("plc_frames="), "stdout: {stdout}");
    assert!(stdout.contains("result=OK"), "stdout: {stdout}");
}

#[test]
fn binary_bench_command_succeeds_and_reports_allocations() {
    let output = Command::new(env!("CARGO_BIN_EXE_audiosync-rs"))
        .args(["bench", "--iters", "200", "--payload", "64"])
        .output()
        .expect("run audiosync-rs bench");
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    for name in [
        "seal_into",
        "seal_vec",
        "open_into",
        "open_vec",
        "jitter_offer",
        "jitter_pop",
        "aes_gcm_64k_seal_into",
        "aes_gcm_64k_open_into",
    ] {
        assert!(stdout.contains(name), "missing bench line {name}: {stdout}");
    }
    for name in ["aes_gcm_64k_seal_into", "aes_gcm_64k_open_into"] {
        let line = stdout
            .lines()
            .find(|line| line.contains(name))
            .unwrap_or_else(|| panic!("missing bench line {name}: {stdout}"));
        assert!(line.contains("ns/op="), "line: {line}");
        assert!(line.contains("MB/s="), "line: {line}");
        assert!(line.contains("allocs/op=0.00"), "line: {line}");
    }
    assert!(
        stdout.contains("ns/op=") && stdout.contains("MB/s="),
        "stdout: {stdout}"
    );
    assert!(
        stdout.matches("allocs/op=0.00").count() >= 4,
        "expected zero-alloc into/jitter lines: {stdout}"
    );
    assert!(
        stdout.contains("seal_vec") && stdout.contains("allocs/op=1.00"),
        "stdout: {stdout}"
    );
    assert!(
        stdout.contains("open_vec") && stdout.contains("allocs/op=1.00"),
        "stdout: {stdout}"
    );
}

fn audio_temp_file(name: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"));
    std::fs::create_dir_all(&dir).expect("create target tmp dir");
    dir.join(format!("audio-{}-{name}", std::process::id()))
}

fn audio_sine_frames(frames: usize) -> Vec<i16> {
    let mut samples = Vec::with_capacity(frames * 960);
    for n in 0..frames * 480 {
        let sample =
            ((2.0 * std::f64::consts::PI * 440.0 * n as f64 / 48_000.0).sin() * 0.25 * 32767.0)
                .round() as i16;
        samples.push(sample);
        samples.push(sample);
    }
    samples
}

fn audio_rms(samples: &[i16]) -> f64 {
    if samples.is_empty() {
        return 0.0;
    }
    let sum: f64 = samples.iter().map(|&s| (s as f64) * (s as f64)).sum();
    (sum / samples.len() as f64).sqrt()
}

fn free_udp_port() -> u16 {
    let socket = UdpSocket::bind(("127.0.0.1", 0)).expect("bind ephemeral UDP port");
    socket.local_addr().expect("local_addr").port()
}

fn audio_stat_u64(stdout: &str, prefix: &str, key: &str) -> Option<u64> {
    stdout
        .lines()
        .filter(|line| line.starts_with(prefix))
        .find_map(|line| {
            line.split_whitespace()
                .find_map(|token| token.strip_prefix(&format!("{key}="))?.parse::<u64>().ok())
        })
}

#[test]
fn binary_audio_selftest_succeeds() {
    let output = Command::new(env!("CARGO_BIN_EXE_audiosync-rs"))
        .args(["audio-selftest"])
        .output()
        .expect("run audiosync-rs audio-selftest");
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("audio-selftest: PASS"), "stdout: {stdout}");
    assert!(stdout.contains("auth_failed=0"), "stdout: {stdout}");
    assert_eq!(
        audio_stat_u64(&stdout, "audio-selftest:", "sent_frames"),
        Some(100)
    );
    assert_eq!(
        audio_stat_u64(&stdout, "audio-selftest:", "authenticated"),
        Some(100)
    );
    assert_eq!(
        audio_stat_u64(&stdout, "audio-selftest:", "audio_packets"),
        Some(100)
    );
    assert_eq!(
        audio_stat_u64(&stdout, "audio-selftest:", "emitted"),
        Some(100)
    );
    assert_eq!(
        audio_stat_u64(&stdout, "audio-selftest:", "output_frames"),
        Some(48000)
    );
    assert!(stdout.contains("rms="), "stdout: {stdout}");
    assert!(stdout.contains("wav_bytes="), "stdout: {stdout}");
}

#[test]
fn binary_audio_host_fans_out_wav_to_two_listeners_end_to_end() {
    let input_path = audio_temp_file("input.wav");
    let out1 = audio_temp_file("listen1.wav");
    let out2 = audio_temp_file("listen2.wav");
    for path in [&input_path, &out1, &out2] {
        let _ = std::fs::remove_file(path);
    }
    let input = audio_sine_frames(100); // 1.000 s stereo 48 kHz 16-bit
    assert_eq!(input.len(), 96_000);
    write_wav(&input_path, &input).expect("write test input wav");

    let port1 = free_udp_port();
    let mut port2 = free_udp_port();
    while port2 == port1 {
        port2 = free_udp_port();
    }
    let exe = env!("CARGO_BIN_EXE_audiosync-rs");
    let listener1 = Command::new(exe)
        .args([
            "listen",
            "--port",
            &port1.to_string(),
            "--passphrase",
            "audio-e2e-pass",
            "--out-wav",
            out1.to_str().expect("utf8 out1"),
            "--seconds",
            "2.4",
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn listen 1");
    let listener2 = Command::new(exe)
        .args([
            "listen",
            "--port",
            &port2.to_string(),
            "--passphrase",
            "audio-e2e-pass",
            "--out-wav",
            out2.to_str().expect("utf8 out2"),
            "--seconds",
            "2.4",
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn listen 2");
    // Give both listeners time to bind their UDP sockets before the host starts sending.
    std::thread::sleep(Duration::from_millis(700));

    let host_output = Command::new(exe)
        .args([
            "host",
            "--wav",
            input_path.to_str().expect("utf8 input"),
            "--to",
            &format!("127.0.0.1:{port1}"),
            "--to",
            &format!("127.0.0.1:{port2}"),
            "--passphrase",
            "audio-e2e-pass",
        ])
        .output()
        .expect("run host");
    assert!(
        host_output.status.success(),
        "host stderr: {}",
        String::from_utf8_lossy(&host_output.stderr)
    );
    let host_stdout = String::from_utf8_lossy(&host_output.stdout);
    assert_eq!(
        audio_stat_u64(&host_stdout, "host:", "sent_frames"),
        Some(100),
        "host: {host_stdout}"
    );
    assert_eq!(
        audio_stat_u64(&host_stdout, "host:", "sent_datagrams"),
        Some(200),
        "host: {host_stdout}"
    );
    assert_eq!(
        audio_stat_u64(&host_stdout, "host:", "failed_sends"),
        Some(0),
        "host: {host_stdout}"
    );

    let output1 = listener1.wait_with_output().expect("wait listen 1");
    let output2 = listener2.wait_with_output().expect("wait listen 2");
    for (label, output) in [("listener1", output1), ("listener2", output2)] {
        assert!(
            output.status.success(),
            "{label} stderr: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let stdout = String::from_utf8_lossy(&output.stdout);
        let authenticated = audio_stat_u64(&stdout, "listen:", "authenticated").unwrap_or(0);
        let packets = audio_stat_u64(&stdout, "listen:", "audio_packets").unwrap_or(0);
        let decoded = audio_stat_u64(&stdout, "listen:", "decoded_frames").unwrap_or(0);
        assert_eq!(
            audio_stat_u64(&stdout, "listen:", "auth_failed"),
            Some(0),
            "{label}: {stdout}"
        );
        assert!(
            authenticated >= 98,
            "{label} authenticated={authenticated}: {stdout}"
        );
        assert_eq!(packets, authenticated, "{label}: {stdout}");
        assert!(decoded >= 95, "{label} decoded={decoded}: {stdout}");
        assert!(stdout.contains("plc_frames="), "{label}: {stdout}");
    }

    for (label, path) in [("listener1", &out1), ("listener2", &out2)] {
        let samples = read_wav(path).unwrap_or_else(|err| panic!("{label} WAV invalid: {err}"));
        assert!(samples.len().is_multiple_of(2));
        let frames = samples.len() / 2;
        assert!(
            (95 * 480..=120 * 480).contains(&frames),
            "{label} decoded WAV has {frames} stereo frames ({} s); expected about 48000 frames",
            frames as f64 / 48_000.0
        );
        let level = audio_rms(&samples);
        assert!(level > 1000.0, "{label} WAV RMS {level} too low");
    }
    for path in [&input_path, &out1, &out2] {
        let _ = std::fs::remove_file(path);
    }
}
