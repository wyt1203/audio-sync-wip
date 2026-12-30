use std::alloc::{GlobalAlloc, Layout, System};
use std::env;
use std::process::ExitCode;

use audiosync_cli::alloc_counter;
use audiosync_cli::bench::{self, BenchConfig};
use audiosync_cli::demo::{self, DemoConfig};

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
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("error: {err}");
            ExitCode::from(2)
        }
    }
}

fn run() -> Result<(), String> {
    let args: Vec<String> = env::args().skip(1).collect();
    let Some(command) = args.first() else {
        print_usage();
        return Ok(());
    };
    match command.as_str() {
        "-h" | "--help" | "help" => {
            print_usage();
            Ok(())
        }
        "demo" => run_demo_command(&args[1..]),
        "bench" => run_bench_command(&args[1..]),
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
        report.config.listeners, report.config.frames, report.config.loss_percent, report.config.payload_bytes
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
            "-h" | "--help" => {
                println!("Usage: audiosync-rs bench [--iters N] [--payload BYTES]");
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
            "bench: {:<14} iters={} ns/op={:.1} MB/s={:.1} allocs/op={:.2} allocs={}",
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
    println!("audiosync-rs — AudioSync Rust native core demo/bench CLI");
    println!();
    println!("Usage:");
    println!(
        "  audiosync-rs demo  [--listeners N] [--frames N] [--loss PERCENT] [--payload BYTES]"
    );
    println!("      Real UDP loopback + AES-256-GCM + synthetic clock; default 3 listeners, 120 frames, 3% loss, 160-byte payload.");
    println!("  audiosync-rs bench [--iters N] [--payload BYTES]");
    println!("      seal_into/seal_vec, open_into/open_vec and jitter offer/pop ns/op, MB/s and allocations (run with --release).");
    println!("  audiosync-rs --help");
}
