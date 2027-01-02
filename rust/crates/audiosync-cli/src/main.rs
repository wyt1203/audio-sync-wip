use std::alloc::{GlobalAlloc, Layout, System};
use std::env;
use std::net::{SocketAddr, ToSocketAddrs};
use std::path::PathBuf;
use std::process::ExitCode;

use audiosync_cli::alloc_counter;
use audiosync_cli::audio_cmd::{
    self, AudioHostConfig, AudioHostInput, AudioListenConfig, AudioListenOutput, DEFAULT_PASSPHRASE,
};
use audiosync_cli::bench::{self, BenchConfig};
use audiosync_cli::demo::{self, DemoConfig};
use audiosync_cli::discover_cli;
use audiosync_cli::session_cli;

struct CountingAlloc;

unsafe impl GlobalAlloc for CountingAlloc {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        alloc_counter::record_alloc();
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        alloc_counter::record_alloc();
        unsafe { System.alloc_zeroed(layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        alloc_counter::record_alloc();
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

#[global_allocator]
static GLOBAL: CountingAlloc = CountingAlloc;

fn main() -> ExitCode {
    match run() {
        Ok(code) => ExitCode::from(code),
        Err(err) => {
            eprintln!("error: {err}");
            ExitCode::from(2)
        }
    }
}

fn run() -> Result<u8, String> {
    let args: Vec<String> = env::args().skip(1).collect();
    let Some(command) = args.first() else {
        print_usage();
        return Ok(0);
    };
    match command.as_str() {
        "-h" | "--help" | "help" => {
            print_usage();
            Ok(0)
        }
        "demo" => run_demo_command(&args[1..]).map(|_| 0),
        "bench" => run_bench_command(&args[1..]).map(|_| 0),
        "host" => {
            if args.get(1).map(String::as_str) == Some("serve") {
                session_cli::run_host_serve(&args[2..])
            } else {
                run_audio_host_command(&args[1..]).map(|_| 0)
            }
        }
        "listen" => run_audio_listen_command(&args[1..]).map(|_| 0),
        "discover" => discover_cli::run_discover(&args[1..]),
        "listener" => {
            if args.get(1).map(String::as_str) == Some("connect") {
                session_cli::run_listener_connect(&args[2..])
            } else {
                Err("usage: audiosync-rs listener connect ... (try --help)".to_string())
            }
        }
        "audio-selftest" => run_audio_selftest_command(&args[1..]).map(|_| 0),
        other => Err(format!("unknown command '{other}' (try --help)")),
    }
}

fn next_value<'a>(args: &'a [String], index: &mut usize, flag: &str) -> Result<&'a str, String> {
    *index += 1;
    args.get(*index)
        .map(|s| s.as_str())
        .ok_or_else(|| format!("missing value for {flag}"))
}

fn parse_usize(text: &str, flag: &str) -> Result<usize, String> {
    text.parse::<usize>()
        .map_err(|_| format!("invalid value '{text}' for {flag}"))
}

fn parse_f64(text: &str, flag: &str) -> Result<f64, String> {
    text.parse::<f64>()
        .map_err(|_| format!("invalid value '{text}' for {flag}"))
}

fn resolve_target(spec: &str) -> Result<SocketAddr, String> {
    if let Ok(addr) = spec.parse::<SocketAddr>() {
        return Ok(addr);
    }
    let mut addresses: Vec<SocketAddr> = spec
        .to_socket_addrs()
        .map_err(|err| format!("resolve --to '{spec}': {err}"))?
        .collect();
    addresses.sort_by_key(|addr| if addr.is_ipv4() { 0 } else { 1 });
    addresses
        .into_iter()
        .next()
        .ok_or_else(|| format!("--to '{spec}' resolved to no address"))
}

fn run_audio_host_command(args: &[String]) -> Result<(), String> {
    let mut wav: Option<PathBuf> = None;
    let mut loopback = false;
    let mut target_specs: Vec<String> = Vec::new();
    let mut passphrase: Option<String> = None;
    let mut bitrate = audio_cmd::DEFAULT_BITRATE;
    let mut seconds: Option<f64> = None;
    let mut index = 0usize;
    while index < args.len() {
        match args[index].as_str() {
            "--wav" => wav = Some(PathBuf::from(next_value(args, &mut index, "--wav")?)),
            "--loopback" => loopback = true,
            "--to" => {
                let value = next_value(args, &mut index, "--to")?;
                target_specs.extend(
                    value
                        .split(',')
                        .map(|part| part.trim().to_string())
                        .filter(|part| !part.is_empty()),
                );
            }
            "--passphrase" => {
                passphrase = Some(next_value(args, &mut index, "--passphrase")?.to_string());
            }
            "--bitrate" => {
                let value = next_value(args, &mut index, "--bitrate")?;
                bitrate = value
                    .parse::<i32>()
                    .map_err(|_| format!("invalid value '{value}' for --bitrate"))?;
            }
            "--seconds" => {
                seconds = Some(parse_f64(
                    next_value(args, &mut index, "--seconds")?,
                    "--seconds",
                )?);
            }
            "-h" | "--help" => {
                println!("Usage: audiosync-rs host (--wav <in.wav> | --loopback) --to <host:port>[,<host:port>...] [--passphrase <p>] [--bitrate <bps>] [--seconds <s>]");
                println!("      --to may be repeated and each value may be a comma-separated list. Default passphrase: {DEFAULT_PASSPHRASE}; secret = SHA256(passphrase).");
                return Ok(());
            }
            other => return Err(format!("unknown host option '{other}'")),
        }
        index += 1;
    }
    if target_specs.is_empty() {
        return Err("host requires --to <host:port>[,<host:port>...]".to_string());
    }
    let input = match (wav, loopback) {
        (Some(_), true) => return Err("choose either --wav or --loopback, not both".to_string()),
        (None, false) => {
            return Err("host requires --wav <in.wav> or --loopback".to_string());
        }
        (Some(path), false) => AudioHostInput::Wav(path),
        (None, true) => AudioHostInput::Loopback,
    };
    let targets = target_specs
        .iter()
        .map(|spec| resolve_target(spec))
        .collect::<Result<Vec<_>, _>>()?;
    let passphrase = passphrase.unwrap_or_else(|| DEFAULT_PASSPHRASE.to_string());
    let config = AudioHostConfig {
        input,
        targets: targets.clone(),
        passphrase,
        bitrate,
        seconds,
    };
    let report = audio_cmd::run_audio_host(&config)?;
    println!(
        "host: source={} -> {} receiver(s) [{}] | Opus 10 ms 48 kHz stereo | session=0x{:08X} secret=SHA256(passphrase)",
        report.source,
        report.targets.len(),
        targets
            .iter()
            .map(|target| target.to_string())
            .collect::<Vec<_>>()
            .join(", "),
        audio_cmd::SESSION_ID
    );
    println!(
        "host: sent_frames={} sent_datagrams={} failed_sends={} sent_bytes={} elapsed_ms={:.1}",
        report.sent_frames,
        report.sent_datagrams,
        report.failed_sends,
        report.sent_bytes,
        report.elapsed_ms
    );
    for (index, stat) in report.targets.iter().enumerate() {
        println!(
            "host: target[{}] name={} endpoint={} session=0x{:08X} pipeline={} stream={} next_seq={} sent={} failed={} bytes={} last_error={}",
            index,
            stat.name.as_deref().unwrap_or("-"),
            stat.endpoint,
            stat.session_id,
            stat.pipeline_id,
            stat.stream_id,
            stat.next_sequence,
            stat.sent,
            stat.failed,
            stat.bytes,
            stat.last_error.as_deref().unwrap_or("-")
        );
    }
    Ok(())
}

fn run_audio_listen_command(args: &[String]) -> Result<(), String> {
    let mut port: Option<u16> = None;
    let mut passphrase: Option<String> = None;
    let mut out_wav: Option<PathBuf> = None;
    let mut device = false;
    let mut seconds: Option<f64> = None;
    let mut index = 0usize;
    while index < args.len() {
        match args[index].as_str() {
            "--port" => {
                let value = next_value(args, &mut index, "--port")?;
                port = Some(
                    value
                        .parse::<u16>()
                        .map_err(|_| format!("invalid value '{value}' for --port"))?,
                );
            }
            "--passphrase" => {
                passphrase = Some(next_value(args, &mut index, "--passphrase")?.to_string());
            }
            "--out-wav" => {
                out_wav = Some(PathBuf::from(next_value(args, &mut index, "--out-wav")?));
            }
            "--device" => device = true,
            "--seconds" => {
                seconds = Some(parse_f64(
                    next_value(args, &mut index, "--seconds")?,
                    "--seconds",
                )?);
            }
            "-h" | "--help" => {
                println!("Usage: audiosync-rs listen --port <p> (--out-wav <out.wav> | --device) [--passphrase <p>] [--seconds <s>]");
                println!("      --device uses Windows WASAPI; --seconds stops automatically (Ctrl+C stops otherwise). Default passphrase: {DEFAULT_PASSPHRASE}.");
                return Ok(());
            }
            other => return Err(format!("unknown listen option '{other}'")),
        }
        index += 1;
    }
    let port = port.ok_or_else(|| "listen requires --port <p>".to_string())?;
    let output = match (out_wav, device) {
        (Some(_), true) => return Err("choose either --out-wav or --device, not both".to_string()),
        (None, false) => {
            return Err("listen requires --out-wav <out.wav> or --device".to_string());
        }
        (Some(path), false) => AudioListenOutput::Wav(path),
        (None, true) => AudioListenOutput::Device,
    };
    let output_description = match &output {
        AudioListenOutput::Wav(path) => format!("wav:{}", path.display()),
        AudioListenOutput::Device => "wasapi-device".to_string(),
    };
    let config = AudioListenConfig {
        port,
        passphrase: passphrase.unwrap_or_else(|| DEFAULT_PASSPHRASE.to_string()),
        output,
        seconds,
    };
    let report = audio_cmd::run_audio_listen(&config)?;
    println!(
        "listen: port={} output={} | Opus 10 ms 48 kHz stereo | session=0x{:08X} secret=SHA256(passphrase)",
        port,
        output_description,
        audio_cmd::SESSION_ID
    );
    println!(
        "listen: datagrams={} authenticated={} auth_failed={} ignored={} audio_packets={} emitted={} decoded_frames={} plc_frames={} output_frames={} target={} jitter_ms={:.2} buffered={}",
        report.datagrams,
        report.authenticated,
        report.auth_failed,
        report.ignored,
        report.audio_packets,
        report.emitted,
        report.decoded_frames,
        report.plc_frames,
        report.output_frames,
        report.target_frames,
        report.jitter_ms,
        report.buffered_frames
    );
    Ok(())
}

fn run_audio_selftest_command(args: &[String]) -> Result<(), String> {
    if args.iter().any(|arg| arg == "-h" || arg == "--help") {
        println!("Usage: audiosync-rs audio-selftest");
        println!("      1 s 440 Hz 48 kHz stereo sine -> Opus -> MediaFanOut/AES-GCM -> real UDP loopback -> JitterBuffer -> decode/PLC -> WAV validation.");
        return Ok(());
    }
    if let Some(arg) = args.first() {
        return Err(format!("unknown audio-selftest option '{arg}'"));
    }
    let report = audio_cmd::run_audio_selftest()?;
    println!(
        "audio-selftest: sent_frames={} sent_datagrams={} failed_sends={} sent_bytes={} datagrams={} authenticated={} auth_failed={} audio_packets={} emitted={} decoded_frames={} plc_frames={} output_frames={} duration_s={:.3} rms={:.1} wav_bytes={} wav_roundtrip_samples={} target={} jitter_ms={:.2}",
        report.sent_frames,
        report.sent_datagrams,
        report.failed_sends,
        report.sent_bytes,
        report.datagrams,
        report.authenticated,
        report.auth_failed,
        report.audio_packets,
        report.emitted,
        report.decoded_frames,
        report.plc_frames,
        report.output_frames,
        report.duration_s,
        report.rms,
        report.wav_bytes,
        report.wav_roundtrip_samples,
        report.target_frames,
        report.jitter_ms
    );
    println!("audio-selftest: PASS");
    Ok(())
}

fn run_demo_command(args: &[String]) -> Result<(), String> {
    let mut config = DemoConfig::default();
    let mut index = 0usize;
    while index < args.len() {
        match args[index].as_str() {
            "--listeners" => {
                config.listeners =
                    parse_usize(next_value(args, &mut index, "--listeners")?, "--listeners")?;
            }
            "--frames" => {
                config.frames = parse_usize(next_value(args, &mut index, "--frames")?, "--frames")?;
            }
            "--loss" => {
                config.loss_percent =
                    parse_usize(next_value(args, &mut index, "--loss")?, "--loss")? as u32;
            }
            "--payload" => {
                config.payload_bytes =
                    parse_usize(next_value(args, &mut index, "--payload")?, "--payload")?;
            }
            "-h" | "--help" => {
                println!("Usage: audiosync-rs demo [--listeners N] [--frames N] [--loss PERCENT] [--payload BYTES]");
                return Ok(());
            }
            other => return Err(format!("unknown demo option '{other}'")),
        }
        index += 1;
    }
    let report = demo::run_demo(config)?;
    println!(
        "demo: targets={} frames={} loss={}% payload={}B synthetic_clock=ms udp=127.0.0.1 loopback aes=256-gcm",
        report.config.listeners,
        report.config.frames,
        report.config.loss_percent,
        report.config.payload_bytes
    );
    println!(
        "demo: host sent_frames={} sent_datagrams={} failed={} bytes={}",
        report.host_sent_frames, report.host_sent_datagrams, report.host_failed, report.host_bytes
    );
    for listener in &report.listeners {
        println!(
            "demo: listener[{}] port={} delivered={} lost={} authenticated={} auth_failed={} emitted={} plc_frames={} decoded_frames={} target={} jitter_ms={:.2} buffered={}",
            listener.index,
            listener.port,
            listener.delivered,
            listener.lost,
            listener.authenticated,
            listener.auth_failed,
            listener.emitted,
            listener.plc_frames,
            listener.decoded_frames,
            listener.target_frames,
            listener.jitter_ms,
            listener.buffered_frames
        );
    }
    println!(
        "demo: totals delivered={} lost={} authenticated={} auth_failed={} plc_frames={} emitted={} result={}",
        report.total_delivered(),
        report.total_lost(),
        report.total_authenticated(),
        report.total_auth_failed(),
        report.total_plc_frames(),
        report.total_emitted(),
        if report.ok() { "OK" } else { "FAILED" }
    );
    if report.ok() {
        Ok(())
    } else {
        Err("demo validation failed".to_string())
    }
}

fn run_bench_command(args: &[String]) -> Result<(), String> {
    let mut config = BenchConfig::default();
    let mut index = 0usize;
    while index < args.len() {
        match args[index].as_str() {
            "--iters" => {
                config.iters = parse_usize(next_value(args, &mut index, "--iters")?, "--iters")?;
            }
            "--payload" => {
                config.payload_bytes =
                    parse_usize(next_value(args, &mut index, "--payload")?, "--payload")?;
            }
            "--large-iters" => {
                config.large_iters = parse_usize(
                    next_value(args, &mut index, "--large-iters")?,
                    "--large-iters",
                )?;
            }
            "-h" | "--help" => {
                println!(
                    "Usage: audiosync-rs bench [--iters N] [--payload BYTES] [--large-iters N]"
                );
                return Ok(());
            }
            other => return Err(format!("unknown bench option '{other}'")),
        }
        index += 1;
    }
    let report = bench::run_bench(config)?;
    let profile = if cfg!(debug_assertions) {
        "debug"
    } else {
        "release"
    };
    println!(
        "bench: iters={} payload={}B profile={} allocator=counting-global",
        report.config.iters, report.config.payload_bytes, profile
    );
    for line in &report.lines {
        println!(
            "bench: {:<22} iters={} ns/op={:.1} MB/s={:.1} allocs/op={:.2} allocs={}",
            line.name,
            line.iters,
            line.ns_per_op(),
            line.mb_per_sec(),
            line.allocs_per_op(),
            line.allocations
        );
    }
    Ok(())
}

fn print_usage() {
    println!("audiosync-rs — AudioSync Rust native core CLI");
    println!();
    println!("Usage:");
    println!(
        "  audiosync-rs demo  [--listeners N] [--frames N] [--loss PERCENT] [--payload BYTES]"
    );
    println!("      Real UDP loopback + AES-256-GCM + synthetic clock; default 3 listeners, 120 frames, 3% loss, 160-byte payload.");
    println!("  audiosync-rs bench [--iters N] [--payload BYTES] [--large-iters N]");
    println!("      seal_into/seal_vec, open_into/open_vec, jitter offer/pop and raw AES-256-GCM 64 KiB seal_into/open_into (default --large-iters 2000) ns/op, MB/s and allocations (run with --release).");
    println!("  audiosync-rs host (--wav <in.wav> | --loopback) --to <host:port>[,<host:port>...] [--passphrase <p>] [--bitrate <bps>] [--seconds <s>]");
    println!("      Opus 10 ms 48 kHz stereo -> MediaFanOut/AES-GCM -> UDP; --to may be repeated; --loopback requires Windows WASAPI.");
    println!("  audiosync-rs listen --port <p> (--out-wav <out.wav> | --device) [--passphrase <p>] [--seconds <s>]");
    println!("      UDP -> MediaProtector/ReplayWindow -> JitterBuffer -> Opus decode/PLC -> WAV or Windows WASAPI; default passphrase: {DEFAULT_PASSPHRASE}.");
    println!("  audiosync-rs host serve (--wav <in.wav> | --loopback) [--control-port 29161] [--udp-port 0] [--bind <ip>] [--advertise-host <host>] [--lan] [--identity-dir <dir>] [--trusted-store <file>] [--display-name <name>] [--pairing-ttl 180] [--auto-approve] [--mdns] [--seconds <s>]");
    println!("      TLS control plane: QR pairing -> approval -> session grant -> Opus/UDP audio; stdout: 'event: <JSON>' lines. Stdin without --auto-approve: 'approve [id]' / 'deny [id]' / 'quit'. --bind defaults 127.0.0.1; --lan binds 0.0.0.0 and advertises auto-detected LAN IPv4; --advertise-host overrides the QR host; --trusted-store defaults to <identity-dir>/trusted.json; --mdns advertises _audiosync._tcp.local. best-effort.");
    println!("  audiosync-rs listener connect (--qr <uri> | --host <ip> --control-port <p> [--token <t>] --host-id <id>) (--out-wav <f> | --device) [--udp-port 0] [--seconds 3.0] [--identity-dir <dir>] [--display-name <name>]");
    println!("      TLS pair/approval/session -> Opus/UDP receive -> WAV/Windows WASAPI; stdout: 'event: <JSON>' lines. Without a token (or with an expired QR), attempts trusted reconnect using the saved identity.");
    println!("  audiosync-rs discover [--timeout 1500]");
    println!("      Browse mDNS _audiosync._tcp.local.; stdout: 'event: host' lines + 'event: discover_finished'; human table: stderr.");
    println!("  audiosync-rs audio-selftest");
    println!("      1 s 440 Hz sine -> Opus -> AES-GCM -> real UDP loopback -> decode -> RMS/duration/WAV validation (exit 0 on PASS).");
    println!("  audiosync-rs --help");
}
