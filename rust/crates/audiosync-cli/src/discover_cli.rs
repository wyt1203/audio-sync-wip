//! `discover`: mDNS browse for AudioSync hosts, emitting `event: <JSON>` lines.

use std::time::Duration;

use audiosync_control::{browse, DiscoveredHost};
use serde_json::json;

use crate::session_cli::emit_event;

const DEFAULT_TIMEOUT_MS: u64 = 1500;

fn print_usage() {
    eprintln!("Usage: audiosync-rs discover [--timeout <ms>]");
    eprintln!("  Browse _audiosync._tcp.local. for up to --timeout milliseconds (default 1500).");
    eprintln!("  stdout: 'event: <JSON>' lines (host..., discover_finished); human-readable table: stderr.");
}

fn parse_args(args: &[String]) -> Result<Option<u64>, String> {
    let mut timeout_ms = DEFAULT_TIMEOUT_MS;
    let mut index = 0usize;
    while index < args.len() {
        match args[index].as_str() {
            "--timeout" => {
                index += 1;
                let raw = args
                    .get(index)
                    .ok_or_else(|| "missing value for --timeout".to_string())?;
                timeout_ms = raw
                    .parse::<u64>()
                    .map_err(|_| format!("invalid value '{raw}' for --timeout"))?;
            }
            "-h" | "--help" => {
                print_usage();
                return Ok(None);
            }
            other => return Err(format!("unknown discover option '{other}'")),
        }
        index += 1;
    }
    Ok(Some(timeout_ms))
}

fn print_table(hosts: &[DiscoveredHost], timeout_ms: u64) {
    eprintln!(
        "[discover] {} host(s) discovered in {timeout_ms} ms",
        hosts.len()
    );
    if hosts.is_empty() {
        return;
    }
    eprintln!(
        "  {:<24} {:<24} {:<6} {:<6} {:<16} {:<20} ADDRESSES",
        "NAME", "HOST", "PORT", "UDP", "DEVICE", "DISPLAY"
    );
    for host in hosts {
        let addresses = host
            .addresses
            .iter()
            .map(|address| address.to_string())
            .collect::<Vec<_>>()
            .join(",");
        let short_device: String = host.device_id.chars().take(16).collect();
        eprintln!(
            "  {:<24} {:<24} {:<6} {:<6} {:<16} {:<20} {}",
            host.name,
            host.host,
            host.port,
            host.udp_port,
            short_device,
            host.display_name,
            addresses
        );
    }
}

pub fn run_discover(args: &[String]) -> Result<u8, String> {
    let timeout_ms = match parse_args(args) {
        Ok(Some(timeout_ms)) => timeout_ms,
        Ok(None) => return Ok(0),
        Err(err) => {
            eprintln!("[discover] error: {err}");
            let _ = emit_event(json!({"type": "error", "message": err}));
            return Ok(2);
        }
    };
    match browse(Duration::from_millis(timeout_ms)) {
        Ok(hosts) => {
            print_table(&hosts, timeout_ms);
            let count = hosts.len();
            for host in hosts {
                let addresses: Vec<String> = host
                    .addresses
                    .iter()
                    .map(|address| address.to_string())
                    .collect();
                emit_event(json!({
                    "type": "host",
                    "name": host.name,
                    "host": host.host,
                    "addresses": addresses,
                    "port": host.port,
                    "deviceId": host.device_id,
                    "displayName": host.display_name,
                    "udpPort": host.udp_port,
                }))?;
            }
            emit_event(json!({"type": "discover_finished", "count": count}))?;
            Ok(0)
        }
        Err(err) => {
            let message = format!("mDNS browse failed: {err}");
            eprintln!("[discover] error: {message}");
            let _ = emit_event(json!({"type": "error", "message": message}));
            Ok(2)
        }
    }
}
