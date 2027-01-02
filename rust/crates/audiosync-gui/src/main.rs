#![forbid(unsafe_code)]
//! AudioSync native desktop GUI (egui/eframe).
//!
//! Host and Connect pages drive the audiosync-rs CLI as a child process:
//!   audiosync-rs host serve ...
//!   audiosync-rs listener connect ...
//! Machine events are stdout lines of the form: event: <JSON>
//! stderr and non-event stdout lines are human logs.

mod backend;
mod events;
mod qr;
mod ui;

use std::path::PathBuf;
use std::process::ExitCode;

#[derive(Debug, Default, PartialEq, Eq)]
struct CliOptions {
    backend: Option<PathBuf>,
    check: bool,
    help: bool,
    version: bool,
}

fn parse_args<I>(args: I) -> Result<CliOptions, String>
where
    I: IntoIterator<Item = String>,
{
    let args: Vec<String> = args.into_iter().collect();
    let mut options = CliOptions::default();
    let mut index = 0usize;
    while index < args.len() {
        let arg = args[index].as_str();
        match arg {
            "--check" => options.check = true,
            "-h" | "--help" => options.help = true,
            "-V" | "--version" => options.version = true,
            "--backend" => {
                index += 1;
                let value = args
                    .get(index)
                    .ok_or_else(|| "--backend requires a path".to_string())?;
                if value.is_empty() {
                    return Err("--backend path is empty".to_string());
                }
                options.backend = Some(PathBuf::from(value));
            }
            _ if arg.starts_with("--backend=") => {
                let value = &arg["--backend=".len()..];
                if value.is_empty() {
                    return Err("--backend path is empty".to_string());
                }
                options.backend = Some(PathBuf::from(value));
            }
            other => return Err(format!("unknown argument '{other}' (try --help)")),
        }
        index += 1;
    }
    Ok(options)
}

fn print_help() {
    println!("AudioSync GUI {}", env!("CARGO_PKG_VERSION"));
    println!();
    println!("Usage: audiosync-gui [--backend <path>] [--check] [--help] [--version]");
    println!();
    println!(
        "  --backend <path>   audiosync-rs executable (overrides AUDIOSYNC_RS and PATH lookup)"
    );
    println!("  --check            headless smoke check: resolve backend, print backend=<path> and version=<...>, exit 0");
    println!("  --help, -h         show this help");
    println!("  --version, -V      show GUI version");
    println!();
    println!("Backend lookup order: --backend -> AUDIOSYNC_RS -> directory of this GUI executable -> PATH.");
    println!("The GUI runs: audiosync-rs host serve ... / audiosync-rs listener connect ...");
    println!("It reads machine events from stdout lines 'event: <JSON>' and shows stderr in the Logs area.");
}

fn run_check(options: &CliOptions) -> Result<(), String> {
    let backend = backend::resolve_backend(options.backend.as_deref())?;
    println!("backend={}", backend.display());
    let version = backend::query_version(&backend)?;
    println!("version={version}");
    Ok(())
}

fn run_gui(options: &CliOptions) -> Result<(), String> {
    let (backend_path, backend_error) = match backend::resolve_backend(options.backend.as_deref()) {
        Ok(path) => (Some(path), None),
        Err(err) => (None, Some(err)),
    };
    let native_options = eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default()
            .with_inner_size(eframe::egui::vec2(1180.0, 900.0))
            .with_min_inner_size(eframe::egui::vec2(900.0, 620.0)),
        ..Default::default()
    };
    eframe::run_native(
        "AudioSync",
        native_options,
        Box::new(move |cc| {
            Ok(Box::new(ui::AudioSyncApp::new(
                cc,
                backend_path,
                backend_error,
            )))
        }),
    )
    .map_err(|err| format!("failed to run GUI: {err}"))
}

fn run() -> Result<(), String> {
    let options = parse_args(std::env::args().skip(1))?;
    if options.help {
        print_help();
        return Ok(());
    }
    if options.version {
        println!("audiosync-gui {}", env!("CARGO_PKG_VERSION"));
        return Ok(());
    }
    if options.check {
        return run_check(&options);
    }
    run_gui(&options)
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("error: {err}");
            ExitCode::from(2)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn strings(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| (*s).to_string()).collect()
    }

    #[test]
    fn parses_default_and_flags() {
        assert_eq!(parse_args(strings(&[])).unwrap(), CliOptions::default());
        let opts = parse_args(strings(&[
            "--check",
            "--backend",
            "C:\\bin\\audiosync-rs.exe",
        ]))
        .unwrap();
        assert!(opts.check);
        assert_eq!(
            opts.backend,
            Some(PathBuf::from("C:\\bin\\audiosync-rs.exe"))
        );
        let opts = parse_args(strings(&[
            "--backend=target/release/audiosync-rs",
            "--help",
        ]))
        .unwrap();
        assert_eq!(
            opts.backend,
            Some(PathBuf::from("target/release/audiosync-rs"))
        );
        assert!(opts.help);
        let opts = parse_args(strings(&["--version"])).unwrap();
        assert!(opts.version);
    }

    #[test]
    fn rejects_bad_arguments() {
        assert!(parse_args(strings(&["--backend"])).is_err());
        assert!(parse_args(strings(&["--backend="])).is_err());
        assert!(parse_args(strings(&["--backend", ""])).is_err());
        assert!(parse_args(strings(&["--unknown"])).is_err());
        assert!(parse_args(strings(&["positional"])).is_err());
    }
}
