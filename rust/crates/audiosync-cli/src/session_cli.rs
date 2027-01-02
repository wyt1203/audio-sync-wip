//! `host serve` / `listener connect`: control-plane pairing + approval + session, then real Opus/UDP audio.
//! All machine-readable output uses stdout lines `event: <compact JSON>` (flushed); human logs go to stderr.

use std::collections::HashSet;
use std::fs;
use std::io::{self, BufRead, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener, UdpSocket};
use std::path::{Path, PathBuf};
use std::sync::{mpsc, Arc};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use base64::Engine as _;
use if_addrs::{get_if_addrs, IfAddr};
use serde_json::{json, Value};

use audiosync_audio::wasapi::DevicePlayer;
use audiosync_audio::wav::WavWriter;
use audiosync_control::{
    ConnectionFeatures, ControlClient, ControlError, ControlMessage, ControlMessageType,
    ControlServer, ControlServerOptions, DeviceCredentials, MdnsAdvertiser, PairingOffer,
    PairingQrPayload, PeerPolicy, TrustedDeviceStore,
};
use audiosync_crypto::MediaProtector;
use audiosync_media::MediaFanOutTarget;

use crate::audio_cmd::{self, AudioHostInput, AudioListenOutput, AudioListenReport, AudioReceiver};

const DEFAULT_CONTROL_PORT: u16 = 29161;
const DEFAULT_PAIRING_TTL_SECS: i64 = 180;
const DEFAULT_LISTENER_SECONDS: f64 = 3.0;
const HOST_DISPLAY_NAME: &str = "AudioSync Host";
const LISTENER_DISPLAY_NAME: &str = "AudioSync Listener";

#[derive(Debug, Clone)]
enum StdinEvent {
    Line(String),
    Eof,
}

pub(crate) fn emit_event(event: Value) -> Result<(), String> {
    let line = serde_json::to_string(&event).map_err(|err| err.to_string())?;
    let stdout = io::stdout();
    let mut lock = stdout.lock();
    lock.write_all(b"event: ")
        .and_then(|_| lock.write_all(line.as_bytes()))
        .and_then(|_| lock.write_all(b"\n"))
        .and_then(|_| lock.flush())
        .map_err(|err| format!("write stdout event: {err}"))
}

fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs() as i64)
        .unwrap_or(0)
}

fn random_id() -> String {
    format!("{:016x}", rand::random::<u64>())
}

fn parse_arg<T: std::str::FromStr>(text: &str, flag: &str) -> Result<T, String> {
    text.parse::<T>()
        .map_err(|_| format!("invalid value '{text}' for {flag}"))
}

fn parse_seconds(text: &str, flag: &str) -> Result<f64, String> {
    let value = text
        .parse::<f64>()
        .map_err(|_| format!("invalid value '{text}' for {flag}"))?;
    if !value.is_finite() || value <= 0.0 {
        return Err(format!("{flag} must be a positive finite number"));
    }
    Ok(value)
}

fn take_value<'a>(args: &'a [String], index: &mut usize, flag: &str) -> Result<&'a str, String> {
    *index += 1;
    args.get(*index)
        .map(|value| value.as_str())
        .ok_or_else(|| format!("missing value for {flag}"))
}

fn load_or_create_identity(
    identity_dir: Option<&Path>,
    display_name: &str,
) -> Result<DeviceCredentials, String> {
    match identity_dir {
        None => DeviceCredentials::generate(display_name).map_err(|err| err.to_string()),
        Some(dir) => {
            fs::create_dir_all(dir)
                .map_err(|err| format!("create identity dir '{}': {err}", dir.display()))?;
            let cert_path = dir.join("identity.crt");
            let key_path = dir.join("identity.key");
            if cert_path.exists() && key_path.exists() {
                let cert = fs::read_to_string(&cert_path)
                    .map_err(|err| format!("read '{}': {err}", cert_path.display()))?;
                let key = fs::read_to_string(&key_path)
                    .map_err(|err| format!("read '{}': {err}", key_path.display()))?;
                DeviceCredentials::load(&cert, &key, None, Some(display_name))
                    .map_err(|err| format!("load identity from '{}': {err}", dir.display()))
            } else {
                let credentials =
                    DeviceCredentials::generate(display_name).map_err(|err| err.to_string())?;
                fs::write(&cert_path, credentials.certificate_pem())
                    .map_err(|err| format!("write '{}': {err}", cert_path.display()))?;
                fs::write(&key_path, credentials.private_key_pem())
                    .map_err(|err| format!("write '{}': {err}", key_path.display()))?;
                Ok(credentials)
            }
        }
    }
}

fn control_message_error(message: &ControlMessage) -> String {
    match (&message.error, &message.message) {
        (Some(code), Some(text)) => format!("{code}: {text}"),
        (Some(code), None) => code.clone(),
        (None, Some(text)) => text.clone(),
        (None, None) => "control error".to_string(),
    }
}

fn is_virtual_interface_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    const VIRTUAL_MARKERS: &[&str] = &[
        "warp",
        "vpn",
        "radmin",
        "tailscale",
        "zerotier",
        "wireguard",
        "vethernet",
        "hyper-v",
        "vmware",
        "virtualbox",
        "virtual",
        "docker",
        "loopback",
        "teredo",
        "isatap",
        "bluetooth",
        "wsl",
        "clash",
        "mihomo",
        "v2ray",
        "sing-box",
        "proxy",
        "tun",
        "tap",
        "bridge",
        "蓝牙",
        "虚拟",
        "隧道",
    ];
    VIRTUAL_MARKERS.iter().any(|marker| lower.contains(marker))
}

/// Best-effort LAN IPv4 detection. Enumerates interfaces first and prefers a real
/// (non-loopback, non-link-local, routed /prefix) private IPv4 on a non-virtual
/// adapter, so a VPN/tunnel default route does not hijack the advertised address.
/// If interface enumeration itself fails, falls back to an unconnected UDP route
/// lookup (no packets are sent). Returns None when nothing usable is found.
fn detect_lan_ipv4() -> Option<(Ipv4Addr, String)> {
    match get_if_addrs() {
        Ok(interfaces) => {
            let mut private_candidate: Option<(Ipv4Addr, String)> = None;
            let mut other_candidate: Option<(Ipv4Addr, String)> = None;
            for interface in interfaces {
                if interface.is_loopback() || interface.is_link_local() || interface.is_p2p() {
                    continue;
                }
                if is_virtual_interface_name(&interface.name) {
                    continue;
                }
                let IfAddr::V4(v4) = &interface.addr else {
                    continue;
                };
                let ip = v4.ip;
                if ip.is_loopback()
                    || ip.is_unspecified()
                    || ip.is_multicast()
                    || ip.is_link_local()
                    || ip.is_broadcast()
                {
                    continue;
                }
                // /32 addresses are host routes (commonly VPN tunnels), not a LAN subnet.
                if v4.prefixlen == 0 || v4.prefixlen >= 32 {
                    continue;
                }
                if ip.is_private() {
                    if private_candidate.is_none() {
                        private_candidate = Some((ip, interface.name.clone()));
                    }
                } else if other_candidate.is_none() {
                    other_candidate = Some((ip, interface.name.clone()));
                }
            }
            private_candidate.or(other_candidate)
        }
        Err(_) => detect_lan_ipv4_via_route(),
    }
}

fn detect_lan_ipv4_via_route() -> Option<(Ipv4Addr, String)> {
    for target in ["8.8.8.8:80", "1.1.1.1:80"] {
        let Ok(socket) = UdpSocket::bind(("0.0.0.0", 0)) else {
            continue;
        };
        if socket.connect(target).is_err() {
            continue;
        }
        if let Ok(local) = socket.local_addr() {
            if let IpAddr::V4(ip) = local.ip() {
                if !ip.is_loopback() && !ip.is_unspecified() && !ip.is_multicast() {
                    return Some((ip, "udp-route".to_string()));
                }
            }
        }
    }
    None
}

// ============================== host serve ==============================

#[derive(Debug, Clone)]
struct HostServeConfig {
    input: AudioHostInput,
    control_port: u16,
    udp_port: u16,
    bind_ip: IpAddr,
    advertise_host: Option<String>,
    lan: bool,
    identity_dir: Option<PathBuf>,
    trusted_store: Option<PathBuf>,
    display_name: String,
    pairing_ttl: i64,
    auto_approve: bool,
    mdns: bool,
    seconds: Option<f64>,
}

fn print_host_serve_usage() {
    eprintln!("Usage: audiosync-rs host serve (--wav <in.wav> | --loopback) [--control-port 29161] [--udp-port 0] [--bind <ip>] [--advertise-host <host>] [--lan] [--identity-dir <dir>] [--trusted-store <file>] [--display-name <name>] [--pairing-ttl 180] [--auto-approve] [--mdns] [--seconds <s>]");
    eprintln!("  stdout: 'event: <JSON>' lines; human logs: stderr.");
    eprintln!("  Without --auto-approve, read stdin lines: 'approve [id]', 'deny [id]', 'quit'.");
    eprintln!("  --bind <ip> defaults 127.0.0.1; QR/advertise host defaults to the bind address (auto-detected LAN IPv4 for 0.0.0.0/::).");
    eprintln!("  --lan = --bind 0.0.0.0 + auto-detect LAN IPv4 (fallback 127.0.0.1 with stderr warning); --advertise-host overrides the QR host.");
    eprintln!("  --identity-dir <dir> defaults --trusted-store to <dir>/trusted.json.");
    eprintln!("  --mdns advertises _audiosync._tcp.local. (warning and continue if it fails).");
}

fn parse_host_serve_args(args: &[String]) -> Result<Option<HostServeConfig>, String> {
    let mut wav: Option<PathBuf> = None;
    let mut loopback = false;
    let mut control_port = DEFAULT_CONTROL_PORT;
    let mut udp_port = 0u16;
    let mut bind_ip: Option<IpAddr> = None;
    let mut advertise_host: Option<String> = None;
    let mut lan = false;
    let mut identity_dir: Option<PathBuf> = None;
    let mut trusted_store: Option<PathBuf> = None;
    let mut display_name = HOST_DISPLAY_NAME.to_string();
    let mut pairing_ttl = DEFAULT_PAIRING_TTL_SECS;
    let mut auto_approve = false;
    let mut mdns = false;
    let mut seconds: Option<f64> = None;
    let mut index = 0usize;
    while index < args.len() {
        match args[index].as_str() {
            "--wav" => wav = Some(PathBuf::from(take_value(args, &mut index, "--wav")?)),
            "--loopback" => loopback = true,
            "--control-port" => {
                control_port = parse_arg(
                    take_value(args, &mut index, "--control-port")?,
                    "--control-port",
                )?;
            }
            "--udp-port" => {
                udp_port = parse_arg(take_value(args, &mut index, "--udp-port")?, "--udp-port")?;
            }
            "--bind" => {
                bind_ip = Some(parse_arg::<IpAddr>(
                    take_value(args, &mut index, "--bind")?,
                    "--bind",
                )?);
            }
            "--advertise-host" => {
                let value = take_value(args, &mut index, "--advertise-host")?
                    .trim()
                    .to_string();
                if value.is_empty() {
                    return Err("--advertise-host must not be empty".to_string());
                }
                advertise_host = Some(value);
            }
            "--lan" => lan = true,
            "--identity-dir" => {
                identity_dir = Some(PathBuf::from(take_value(
                    args,
                    &mut index,
                    "--identity-dir",
                )?));
            }
            "--trusted-store" => {
                trusted_store = Some(PathBuf::from(take_value(
                    args,
                    &mut index,
                    "--trusted-store",
                )?));
            }
            "--display-name" => {
                display_name = take_value(args, &mut index, "--display-name")?.to_string();
            }
            "--pairing-ttl" => {
                pairing_ttl = parse_arg(
                    take_value(args, &mut index, "--pairing-ttl")?,
                    "--pairing-ttl",
                )?;
            }
            "--auto-approve" => auto_approve = true,
            "--mdns" => mdns = true,
            "--seconds" => {
                seconds = Some(parse_seconds(
                    take_value(args, &mut index, "--seconds")?,
                    "--seconds",
                )?);
            }
            "-h" | "--help" => {
                print_host_serve_usage();
                return Ok(None);
            }
            other => return Err(format!("unknown host serve option '{other}'")),
        }
        index += 1;
    }
    if !(1..=3600).contains(&pairing_ttl) {
        return Err("--pairing-ttl must be between 1 and 3600 seconds".to_string());
    }
    let bind_ip = if lan {
        if let Some(explicit) = bind_ip {
            if !explicit.is_unspecified() {
                return Err("--lan cannot be combined with a non-unspecified --bind".to_string());
            }
        }
        IpAddr::V4(Ipv4Addr::UNSPECIFIED)
    } else {
        bind_ip.unwrap_or(IpAddr::V4(Ipv4Addr::LOCALHOST))
    };
    let input = match (wav, loopback) {
        (Some(_), true) => return Err("choose either --wav or --loopback, not both".to_string()),
        (None, false) => return Err("host serve requires --wav <in.wav> or --loopback".to_string()),
        (Some(path), false) => AudioHostInput::Wav(path),
        (None, true) => AudioHostInput::Loopback,
    };
    Ok(Some(HostServeConfig {
        input,
        control_port,
        udp_port,
        bind_ip,
        advertise_host,
        lan,
        identity_dir,
        trusted_store,
        display_name,
        pairing_ttl,
        auto_approve,
        mdns,
        seconds,
    }))
}

pub fn run_host_serve(args: &[String]) -> Result<u8, String> {
    let config = match parse_host_serve_args(args) {
        Ok(Some(config)) => config,
        Ok(None) => return Ok(0),
        Err(err) => {
            eprintln!("[host serve] error: {err}");
            let _ = emit_event(json!({"type": "error", "message": err}));
            let _ = emit_event(json!({"type": "finished", "reason": "error"}));
            return Ok(2);
        }
    };
    match host_serve_inner(config) {
        Ok(code) => Ok(code),
        Err(err) => {
            eprintln!("[host serve] error: {err}");
            let _ = emit_event(json!({"type": "error", "message": err}));
            let _ = emit_event(json!({"type": "finished", "reason": "error"}));
            Ok(2)
        }
    }
}

fn host_serve_inner(config: HostServeConfig) -> Result<u8, String> {
    let identity = load_or_create_identity(config.identity_dir.as_deref(), &config.display_name)?;
    let device_id = identity.device_id().to_string();
    let display_name = identity.display_name().to_string();
    let advertise_host = match config.advertise_host.clone() {
        Some(host) => host,
        None if config.lan || config.bind_ip.is_unspecified() => match detect_lan_ipv4() {
            Some((ip, interface)) => {
                eprintln!(
                    "[host serve] auto-detected LAN IPv4 {ip} on interface '{interface}' for advertising"
                );
                ip.to_string()
            }
            None => {
                eprintln!(
                    "[host serve] warning: could not detect a LAN IPv4 address; falling back to advertising 127.0.0.1"
                );
                "127.0.0.1".to_string()
            }
        },
        None => config.bind_ip.to_string(),
    };
    let trusted_store_path = config.trusted_store.clone().or_else(|| {
        config
            .identity_dir
            .as_ref()
            .map(|dir| dir.join("trusted.json"))
    });
    let trusted_store = match &trusted_store_path {
        Some(path) => {
            if let Some(parent) = path.parent() {
                if !parent.as_os_str().is_empty() {
                    fs::create_dir_all(parent).map_err(|err| {
                        format!(
                            "create trusted store directory '{}': {err}",
                            parent.display()
                        )
                    })?;
                }
            }
            let store = TrustedDeviceStore::new(path)
                .map_err(|err| format!("load trusted store '{}': {err}", path.display()))?;
            if let Some(load_error) = store.last_load_error() {
                eprintln!(
                    "[host serve] warning: trusted store '{}' had load errors: {load_error}",
                    path.display()
                );
            }
            let count = store.len();
            Some((store, count))
        }
        None => None,
    };
    let listener = TcpListener::bind(SocketAddr::new(config.bind_ip, config.control_port))
        .map_err(|err| {
            format!(
                "bind control {}:{}: {err}",
                config.bind_ip, config.control_port
            )
        })?;
    let address = listener
        .local_addr()
        .map_err(|err| format!("control listener local_addr: {err}"))?;
    let control_port = address.port();
    let now = unix_now();
    let offer = PairingOffer::create(
        &device_id,
        &advertise_host,
        control_port,
        Some(config.pairing_ttl),
        now,
    )
    .map_err(|err| format!("create pairing offer: {err}"))?;
    let qr = offer
        .uri()
        .map_err(|err| format!("pairing offer URI: {err}"))?;
    let code = offer.code().to_string();
    let token = offer.token().to_string();
    let expires_at = offer.expires_at();
    let server = ControlServer::new(
        identity,
        PeerPolicy::accept_any(),
        ControlServerOptions::default(),
    )
    .map_err(|err| format!("create control server: {err}"))?;
    server.set_pairing_offer(Some(offer));
    if let (Some(path), Some((store, count))) = (&trusted_store_path, trusted_store) {
        server.set_trusted_store(Some(store));
        eprintln!(
            "[host serve] trusted store '{}' loaded ({count} trusted device(s))",
            path.display()
        );
    }
    let server = Arc::new(server);

    let mut mdns_advertiser: Option<MdnsAdvertiser> = None;
    if config.mdns {
        let short_id: String = device_id.chars().take(8).collect();
        let instance_name = format!("{}-{short_id}", display_name.trim());
        match MdnsAdvertiser::start(
            &instance_name,
            &device_id,
            &display_name,
            control_port,
            config.udp_port,
        ) {
            Ok(advertiser) => {
                eprintln!(
                    "[host serve] mDNS advertising '{}' as {}",
                    instance_name,
                    advertiser.fullname()
                );
                mdns_advertiser = Some(advertiser);
            }
            Err(err) => eprintln!(
                "[host serve] warning: mDNS advertising failed (continuing without mDNS): {err}"
            ),
        }
    }
    let mdns_active = mdns_advertiser.is_some();

    let accept_server = Arc::clone(&server);
    let _accept_thread = thread::Builder::new()
        .name("control-accept".to_string())
        .spawn(move || loop {
            match accept_server.accept_and_serve(&listener) {
                Ok(()) => {}
                Err(ControlError::Io(_)) => {}
                Err(err) => eprintln!("[host serve] connection attempt ended: {err}"),
            }
        })
        .map_err(|err| format!("spawn control accept thread: {err}"))?;

    emit_event(json!({
        "type": "listening",
        "address": address.to_string(),
        "deviceId": device_id,
        "displayName": display_name,
        "qr": qr,
        "advertiseHost": advertise_host,
        "code": code,
        "token": token,
        "expiresAt": expires_at,
        "mdns": mdns_active,
    }))?;
    eprintln!(
        "[host serve] listening on {address}, advertising {advertise_host}, control port {control_port}, pairing offer expires at {expires_at}, mdns={mdns_active}"
    );

    let stdin_rx: Option<mpsc::Receiver<StdinEvent>> = if config.auto_approve {
        None
    } else {
        let (tx, rx) = mpsc::channel();
        let _stdin_thread = thread::Builder::new()
            .name("stdin-commands".to_string())
            .spawn(move || {
                let stdin = io::stdin();
                for line in stdin.lock().lines() {
                    match line {
                        Ok(line) => {
                            if tx.send(StdinEvent::Line(line)).is_err() {
                                return;
                            }
                        }
                        Err(_) => break,
                    }
                }
                let _ = tx.send(StdinEvent::Eof);
            })
            .map_err(|err| format!("spawn stdin reader: {err}"))?;
        Some(rx)
    };

    let start = Instant::now();
    let deadline = config
        .seconds
        .map(|seconds| start + Duration::from_secs_f64(seconds));
    let mut seen_pending: HashSet<String> = HashSet::new();
    let mut denied_grace: Option<Instant> = None;
    let mut stdin_done = stdin_rx.is_none();

    loop {
        // 1. Detect new pending approvals and apply --auto-approve.
        let pending = server.pending_approvals();
        for request in &pending {
            if !seen_pending.insert(request.id.clone()) {
                continue;
            }
            emit_event(json!({
                "type": "approval_requested",
                "approvalId": request.id,
                "deviceId": request.device_id,
                "displayName": request.display_name,
                "platform": "cli",
                "requestedFeatures": request.requested_features.bits(),
                "expiresAt": request.expires_at,
            }))?;
            if config.auto_approve {
                match server.approve(&request.id, Some(request.requested_features)) {
                    Ok(true) => {
                        emit_event(json!({
                            "type": "approval_decided",
                            "approvalId": request.id,
                            "approved": true,
                        }))?;
                    }
                    Ok(false) => {
                        eprintln!("[host serve] auto-approve: approval is no longer pending")
                    }
                    Err(err) => eprintln!("[host serve] auto-approve failed: {err}"),
                }
            }
        }

        // 2. Process stdin commands ('approve [id]', 'deny [id]', 'quit'; EOF denies pending).
        if !stdin_done {
            if let Some(rx) = &stdin_rx {
                loop {
                    match rx.try_recv() {
                        Ok(StdinEvent::Line(line)) => {
                            let mut parts = line.split_whitespace();
                            let command = parts.next().unwrap_or("");
                            let requested_id = parts.next().map(|value| value.to_string());
                            match command {
                                "approve" | "deny" => {
                                    let current_pending = server.pending_approvals();
                                    let id = match requested_id {
                                        Some(id) => {
                                            if !current_pending
                                                .iter()
                                                .any(|request| request.id == id)
                                            {
                                                eprintln!(
                                                    "[host serve] no pending approval with id {id}"
                                                );
                                                continue;
                                            }
                                            id
                                        }
                                        None => {
                                            if current_pending.len() != 1 {
                                                eprintln!("[host serve] {} pending approvals; specify an id", current_pending.len());
                                                continue;
                                            }
                                            current_pending[0].id.clone()
                                        }
                                    };
                                    if command == "approve" {
                                        let features = current_pending
                                            .iter()
                                            .find(|request| request.id == id)
                                            .map(|request| request.requested_features);
                                        match server.approve(&id, features) {
                                            Ok(true) => {
                                                emit_event(json!({
                                                    "type": "approval_decided",
                                                    "approvalId": id,
                                                    "approved": true,
                                                }))?;
                                            }
                                            Ok(false) => eprintln!(
                                                "[host serve] approval {id} is no longer pending"
                                            ),
                                            Err(err) => {
                                                eprintln!("[host serve] approve {id} failed: {err}")
                                            }
                                        }
                                    } else if server.deny(&id) {
                                        emit_event(json!({
                                            "type": "approval_decided",
                                            "approvalId": id,
                                            "approved": false,
                                        }))?;
                                        if denied_grace.is_none() {
                                            denied_grace =
                                                Some(Instant::now() + Duration::from_millis(300));
                                        }
                                    } else {
                                        eprintln!(
                                            "[host serve] approval {id} is no longer pending"
                                        );
                                    }
                                }
                                "quit" => {
                                    for request in server.pending_approvals() {
                                        if server.deny(&request.id) {
                                            emit_event(json!({
                                                "type": "approval_decided",
                                                "approvalId": request.id,
                                                "approved": false,
                                            }))?;
                                        }
                                    }
                                    emit_event(json!({"type": "finished", "reason": "completed"}))?;
                                    return Ok(0);
                                }
                                "" => {}
                                other => eprintln!("[host serve] unknown stdin command '{other}'"),
                            }
                        }
                        Ok(StdinEvent::Eof) => {
                            stdin_done = true;
                            let pending_now = server.pending_approvals();
                            let mut any_denied = false;
                            for request in pending_now {
                                if server.deny(&request.id) {
                                    any_denied = true;
                                    emit_event(json!({
                                        "type": "approval_decided",
                                        "approvalId": request.id,
                                        "approved": false,
                                    }))?;
                                }
                            }
                            if any_denied {
                                // Let the client observe ApprovalEvent(denied) before exiting.
                                if denied_grace.is_none() {
                                    denied_grace =
                                        Some(Instant::now() + Duration::from_millis(300));
                                }
                            } else {
                                emit_event(json!({"type": "finished", "reason": "completed"}))?;
                                return Ok(0);
                            }
                            break;
                        }
                        Err(mpsc::TryRecvError::Empty) => break,
                        Err(mpsc::TryRecvError::Disconnected) => {
                            stdin_done = true;
                            break;
                        }
                    }
                }
            }
        }

        // 3. Wait for the session created by an approved connection.
        if let Some(grant) = server.sessions().into_iter().next() {
            if !grant.codec.eq_ignore_ascii_case("Opus") {
                return Err(format!("unsupported session codec '{}'", grant.codec));
            }
            if grant.frame_ms != 10 {
                return Err(format!(
                    "unsupported session frameMs {} (expected 10)",
                    grant.frame_ms
                ));
            }
            let peer_addr = grant
                .peer_addr
                .ok_or_else(|| "session grant is missing peer_addr".to_string())?;
            let udp_port = grant
                .udp_port
                .filter(|port| *port != 0)
                .ok_or_else(|| "session grant is missing udp_port".to_string())?;
            let target = SocketAddr::new(peer_addr.ip(), udp_port);
            let peer_device_id = grant.peer_device_id.clone();
            emit_event(json!({
                "type": "session_established",
                "sessionId": grant.session_id,
                "peerDeviceId": peer_device_id,
                "udpTarget": target.to_string(),
                "frameMs": grant.frame_ms,
            }))?;
            eprintln!(
                "[host serve] session {} established with {target}, sending Opus/UDP audio",
                grant.session_id
            );
            let audio_target =
                MediaFanOutTarget::new(target, &grant.session_secret, grant.session_id)
                    .map_err(|err| format!("create session audio target: {err}"))?
                    .with_name("receiver");
            let audio_seconds = config
                .seconds
                .map(|seconds| (seconds - start.elapsed().as_secs_f64()).max(0.05));
            let report = audio_cmd::run_audio_host_with_targets(
                &config.input,
                vec![audio_target],
                audio_cmd::DEFAULT_BITRATE,
                audio_seconds,
                config.udp_port,
            )
            .map_err(|err| format!("audio send failed: {err}"))?;
            emit_event(json!({
                "type": "stream_stats",
                "sentFrames": report.sent_frames,
                "sentDatagrams": report.sent_datagrams,
                "failedSends": report.failed_sends,
                "sentBytes": report.sent_bytes,
                "elapsedMs": report.elapsed_ms.round() as u64,
            }))?;
            emit_event(json!({"type": "finished", "reason": "completed"}))?;
            return Ok(0);
        }

        // 4. Denied grace period: let the client receive ApprovalEvent(denied) and disconnect.
        if let Some(grace) = denied_grace {
            if Instant::now() >= grace {
                emit_event(json!({"type": "finished", "reason": "denied"}))?;
                return Ok(3);
            }
        }

        // 5. Overall --seconds deadline (no session established): time-boxed normal exit.
        if let Some(deadline) = deadline {
            if Instant::now() >= deadline {
                emit_event(json!({"type": "finished", "reason": "completed"}))?;
                return Ok(0);
            }
        }

        // 6. Pairing offer expiry with nothing pending or established -> expired.
        if unix_now() >= expires_at && server.pending_approvals().is_empty() {
            emit_event(json!({"type": "finished", "reason": "expired"}))?;
            return Ok(4);
        }

        thread::sleep(Duration::from_millis(20));
    }
}

// ============================== listener connect ==============================

#[derive(Debug, Clone)]
struct ListenerConnectConfig {
    host: String,
    port: u16,
    host_id: String,
    token: Option<String>,
    output: AudioListenOutput,
    udp_port: u16,
    seconds: f64,
    identity_dir: Option<PathBuf>,
    display_name: String,
}

fn print_listener_connect_usage() {
    eprintln!("Usage: audiosync-rs listener connect (--qr <uri> | --host <ip> --control-port <p> [--token <t>] --host-id <id>) (--out-wav <f> | --device) [--udp-port 0] [--seconds 3.0] [--identity-dir <dir>] [--display-name <name>]");
    eprintln!("  stdout: 'event: <JSON>' lines; human logs: stderr.");
    eprintln!("  Without a pairing token (or with an expired QR), attempts trusted reconnect using the saved device identity.");
}

fn parse_listener_connect_args(args: &[String]) -> Result<Option<ListenerConnectConfig>, String> {
    let mut qr: Option<String> = None;
    let mut host: Option<String> = None;
    let mut control_port: Option<u16> = None;
    let mut token: Option<String> = None;
    let mut host_id: Option<String> = None;
    let mut out_wav: Option<PathBuf> = None;
    let mut device = false;
    let mut udp_port = 0u16;
    let mut seconds = DEFAULT_LISTENER_SECONDS;
    let mut identity_dir: Option<PathBuf> = None;
    let mut display_name = LISTENER_DISPLAY_NAME.to_string();
    let mut index = 0usize;
    while index < args.len() {
        match args[index].as_str() {
            "--qr" => qr = Some(take_value(args, &mut index, "--qr")?.to_string()),
            "--host" => host = Some(take_value(args, &mut index, "--host")?.to_string()),
            "--control-port" => {
                control_port = Some(parse_arg(
                    take_value(args, &mut index, "--control-port")?,
                    "--control-port",
                )?);
            }
            "--token" => token = Some(take_value(args, &mut index, "--token")?.to_string()),
            "--host-id" => host_id = Some(take_value(args, &mut index, "--host-id")?.to_string()),
            "--out-wav" => {
                out_wav = Some(PathBuf::from(take_value(args, &mut index, "--out-wav")?))
            }
            "--device" => device = true,
            "--udp-port" => {
                udp_port = parse_arg(take_value(args, &mut index, "--udp-port")?, "--udp-port")?;
            }
            "--seconds" => {
                seconds = parse_seconds(take_value(args, &mut index, "--seconds")?, "--seconds")?;
            }
            "--identity-dir" => {
                identity_dir = Some(PathBuf::from(take_value(
                    args,
                    &mut index,
                    "--identity-dir",
                )?));
            }
            "--display-name" => {
                display_name = take_value(args, &mut index, "--display-name")?.to_string();
            }
            "-h" | "--help" => {
                print_listener_connect_usage();
                return Ok(None);
            }
            other => return Err(format!("unknown listener connect option '{other}'")),
        }
        index += 1;
    }
    let output = match (out_wav, device) {
        (Some(_), true) => return Err("choose either --out-wav or --device, not both".to_string()),
        (None, false) => {
            return Err("listener connect requires --out-wav <out.wav> or --device".to_string());
        }
        (Some(path), false) => AudioListenOutput::Wav(path),
        (None, true) => AudioListenOutput::Device,
    };
    let (host, port, host_id, token) = if let Some(qr_uri) = qr {
        if host.is_some() || control_port.is_some() || token.is_some() || host_id.is_some() {
            return Err(
                "use either --qr or --host/--control-port/--token/--host-id, not both".to_string(),
            );
        }
        let payload =
            PairingQrPayload::parse(&qr_uri).map_err(|err| format!("parse pairing QR: {err}"))?;
        let token = if payload.is_expired(unix_now()) {
            eprintln!(
                "[listener connect] warning: pairing QR has expired; attempting trusted reconnect without pairing token"
            );
            None
        } else {
            Some(payload.token)
        };
        (payload.host, payload.port, payload.device_id, token)
    } else {
        let host = host.ok_or_else(|| "listener connect requires --qr or --host".to_string())?;
        let port = control_port
            .ok_or_else(|| "listener connect requires --qr or --control-port".to_string())?;
        let host_id =
            host_id.ok_or_else(|| "listener connect requires --qr or --host-id".to_string())?;
        if token.is_none() {
            eprintln!(
                "[listener connect] no pairing token supplied; attempting trusted reconnect with host id {host_id}"
            );
        }
        (host, port, host_id, token)
    };
    Ok(Some(ListenerConnectConfig {
        host,
        port,
        host_id,
        token,
        output,
        udp_port,
        seconds,
        identity_dir,
        display_name,
    }))
}

pub fn run_listener_connect(args: &[String]) -> Result<u8, String> {
    let config = match parse_listener_connect_args(args) {
        Ok(Some(config)) => config,
        Ok(None) => return Ok(0),
        Err(err) => {
            eprintln!("[listener connect] error: {err}");
            let _ = emit_event(json!({"type": "error", "message": err}));
            return Ok(2);
        }
    };
    match listener_connect_inner(config) {
        Ok(code) => Ok(code),
        Err(err) => {
            eprintln!("[listener connect] error: {err}");
            let _ = emit_event(json!({"type": "error", "message": err}));
            Ok(2)
        }
    }
}

fn receive_control(client: &mut ControlClient) -> Result<ControlMessage, String> {
    match client.receive() {
        Ok(Some(message)) => Ok(message),
        Ok(None) => Err("control connection closed by host".to_string()),
        Err(err) => Err(format!("control receive failed: {err}")),
    }
}

fn expect_control_error(message: ControlMessage) -> Result<ControlMessage, String> {
    if message.message_type == ControlMessageType::Error {
        Err(control_message_error(&message))
    } else {
        Ok(message)
    }
}

fn listener_connect_inner(config: ListenerConnectConfig) -> Result<u8, String> {
    let udp_socket = UdpSocket::bind(("0.0.0.0", config.udp_port))
        .map_err(|err| format!("bind UDP 0.0.0.0:{}: {err}", config.udp_port))?;
    let local_udp_port = udp_socket
        .local_addr()
        .map_err(|err| format!("UDP local_addr: {err}"))?
        .port();
    let identity = load_or_create_identity(config.identity_dir.as_deref(), &config.display_name)?;
    emit_event(json!({
        "type": "connecting",
        "host": config.host,
        "port": config.port,
        "hostDeviceId": config.host_id,
    }))?;
    let server_policy =
        PeerPolicy::pin(&config.host_id).map_err(|err| format!("invalid host device id: {err}"))?;
    let mut client = ControlClient::connect(
        (config.host.as_str(), config.port),
        &identity,
        server_policy,
    )
    .map_err(|err| {
        format!(
            "TLS connect to {}:{} failed: {err}",
            config.host, config.port
        )
    })?;

    // 1. RequestConnection (pairing token proves possession of the QR offer; omitted for trusted reconnect).
    let mut request = ControlMessage::new(ControlMessageType::RequestConnection);
    request.request_id = Some(random_id());
    request.device_id = Some(identity.device_id().to_string());
    request.display_name = Some(config.display_name.clone());
    request.platform = Some("cli".to_string());
    request.requested_features = Some(ConnectionFeatures::CAN_RECEIVE_AUDIO);
    request.pairing_token = config.token.clone();
    client
        .send(&request)
        .map_err(|err| format!("send RequestConnection: {err}"))?;
    let response = expect_control_error(receive_control(&mut client)?)?;
    if response.message_type != ControlMessageType::RequestConnectionResult {
        return Err(format!(
            "unexpected control message type {} after RequestConnection",
            response.message_type.as_u8()
        ));
    }
    let approval_id = response
        .approval_id
        .clone()
        .ok_or_else(|| "RequestConnectionResult is missing approvalId".to_string())?;
    emit_event(json!({
        "type": "approval_pending",
        "approvalId": approval_id,
    }))?;

    // 2. WatchApproval until approved / denied / expired.
    let mut watch = ControlMessage::new(ControlMessageType::WatchApproval);
    watch.request_id = Some(random_id());
    watch.approval_id = Some(approval_id.clone());
    client
        .send(&watch)
        .map_err(|err| format!("send WatchApproval: {err}"))?;
    let approved_features = loop {
        let message = expect_control_error(receive_control(&mut client)?)?;
        match message.message_type {
            ControlMessageType::ApprovalEvent => {
                let status = message.status.clone().unwrap_or_default();
                match status.as_str() {
                    "pending" => continue,
                    "approved" => {
                        let features = message
                            .features
                            .map(|features| features.bits())
                            .unwrap_or(0);
                        emit_event(json!({
                            "type": "approved",
                            "approvalId": approval_id,
                            "features": features,
                        }))?;
                        break features;
                    }
                    "denied" => return Err("approval denied".to_string()),
                    "expired" => return Err("approval expired".to_string()),
                    other => return Err(format!("unexpected approval status '{other}'")),
                }
            }
            other => {
                return Err(format!(
                    "unexpected control message type {} while watching approval",
                    other.as_u8()
                ));
            }
        }
    };
    if approved_features & ConnectionFeatures::CAN_RECEIVE_AUDIO.bits() == 0 {
        return Err("host did not grant CAN_RECEIVE_AUDIO".to_string());
    }

    // 3. CreateSession.
    let mut create = ControlMessage::new(ControlMessageType::CreateSession);
    create.request_id = Some(random_id());
    create.approval_id = Some(approval_id.clone());
    create.codec = Some("Opus".to_string());
    create.frame_ms = Some(10);
    create.pipelines = Some(vec![1, 2]);
    create.udp_port = Some(local_udp_port);
    client
        .send(&create)
        .map_err(|err| format!("send CreateSession: {err}"))?;
    let session_result = loop {
        let message = expect_control_error(receive_control(&mut client)?)?;
        match message.message_type {
            ControlMessageType::CreateSessionResult => break message,
            ControlMessageType::ApprovalEvent => continue,
            other => {
                return Err(format!(
                    "unexpected control message type {} after CreateSession",
                    other.as_u8()
                ));
            }
        }
    };
    let session_id = session_result
        .session_id
        .ok_or_else(|| "CreateSessionResult is missing sessionId".to_string())?;
    let secret_b64 = session_result
        .session_secret
        .clone()
        .ok_or_else(|| "CreateSessionResult is missing sessionSecret".to_string())?;
    let secret = base64::engine::general_purpose::STANDARD
        .decode(secret_b64.as_bytes())
        .map_err(|err| format!("decode sessionSecret base64: {err}"))?;
    if secret.len() != 32 {
        return Err(format!(
            "sessionSecret decoded to {} bytes (expected 32)",
            secret.len()
        ));
    }
    emit_event(json!({
        "type": "session_established",
        "sessionId": session_id,
        "hostDeviceId": config.host_id,
        "udpPort": local_udp_port,
    }))?;
    eprintln!(
        "[listener connect] session {session_id} established; receiving Opus/UDP audio on UDP port {local_udp_port}"
    );

    // 4. Receive host -> receiver audio, decode/PLC, write WAV or play on device.
    let protector =
        MediaProtector::create_from_session_secret(&secret, session_id, "receiver", "host")
            .map_err(|err| format!("receiver MediaProtector: {err}"))?;
    let mut receiver = AudioReceiver::from_bound_socket(udp_socket, protector)?;
    let start = Instant::now();
    let deadline = start + Duration::from_secs_f64(config.seconds);
    let mut rms_sum = 0.0f64;
    let mut rms_samples = 0u64;
    match &config.output {
        AudioListenOutput::Wav(path) => {
            let mut writer = WavWriter::create(path).map_err(|err| err.to_string())?;
            {
                let mut sink = |pcm: &[i16]| -> Result<(), String> {
                    for &sample in pcm {
                        let value = sample as f64;
                        rms_sum += value * value;
                    }
                    rms_samples += pcm.len() as u64;
                    writer.write_samples(pcm).map_err(|err| err.to_string())
                };
                receive_session_audio(&mut receiver, start, deadline, &mut sink)?;
            }
            writer.finish().map_err(|err| err.to_string())?;
        }
        AudioListenOutput::Device => {
            let mut player = DevicePlayer::new().map_err(|err| err.to_string())?;
            {
                let mut sink = |pcm: &[i16]| -> Result<(), String> {
                    for &sample in pcm {
                        let value = sample as f64;
                        rms_sum += value * value;
                    }
                    rms_samples += pcm.len() as u64;
                    player.write_frame(pcm).map_err(|err| err.to_string())
                };
                receive_session_audio(&mut receiver, start, deadline, &mut sink)?;
            }
        }
    }
    let report = receiver.report();
    let rms = if rms_samples == 0 {
        0.0
    } else {
        (rms_sum / rms_samples as f64).sqrt()
    };
    emit_stream_stats(&report, rms)?;
    emit_event(json!({
        "type": "finished",
        "reason": "completed",
        "outputFrames": report.output_frames,
    }))?;
    Ok(0)
}

fn receive_session_audio<F>(
    receiver: &mut AudioReceiver,
    start: Instant,
    deadline: Instant,
    sink: &mut F,
) -> Result<(), String>
where
    F: FnMut(&[i16]) -> Result<(), String>,
{
    let mut last_audio: Option<Instant> = None;
    loop {
        let now = Instant::now();
        if now >= deadline {
            break;
        }
        if let Some(last) = last_audio {
            if now.duration_since(last) >= Duration::from_millis(1500) {
                break;
            }
        }
        let now_ms = start.elapsed().as_secs_f64() * 1000.0;
        let packets_before = receiver.audio_packet_count();
        let written = receiver.poll_into(now_ms, sink)?;
        if receiver.audio_packet_count() > packets_before {
            last_audio = Some(Instant::now());
        }
        if written == 0 {
            thread::sleep(Duration::from_millis(1));
        }
    }
    receiver.flush_plc(10, sink)?;
    Ok(())
}

fn emit_stream_stats(report: &AudioListenReport, rms: f64) -> Result<(), String> {
    emit_event(json!({
        "type": "stream_stats",
        "datagrams": report.datagrams,
        "authenticated": report.authenticated,
        "authFailed": report.auth_failed,
        "audioPackets": report.audio_packets,
        "emitted": report.emitted,
        "decodedFrames": report.decoded_frames,
        "plcFrames": report.plc_frames,
        "outputFrames": report.output_frames,
        "rms": rms,
    }))
}
