use std::process::Command;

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
    ] {
        assert!(stdout.contains(name), "missing bench line {name}: {stdout}");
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
