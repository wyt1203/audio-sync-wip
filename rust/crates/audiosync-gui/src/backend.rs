//! Backend discovery and subprocess management for audiosync-rs.

use std::ffi::OsStr;
use std::io::{BufRead, BufReader, Write};
#[cfg(windows)]
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, ExitStatus, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::thread;

pub const DEFAULT_CONTROL_PORT: &str = "29161";

pub enum BackendMsg {
    Stdout(String),
    Stderr(String),
}

/// Running audiosync-rs child with piped stdin and reader threads feeding a channel.
pub struct BackendProcess {
    child: Child,
    stdin: Option<ChildStdin>,
    rx: Receiver<BackendMsg>,
}

impl BackendProcess {
    pub fn spawn(backend: &Path, args: &[String], ctx: &egui::Context) -> Result<Self, String> {
        let mut command = Command::new(backend);
        command
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        #[cfg(windows)]
        {
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            command.creation_flags(CREATE_NO_WINDOW);
        }
        let mut child = command
            .spawn()
            .map_err(|err| format!("failed to spawn {}: {err}", backend.display()))?;
        let stdin = child.stdin.take();
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| "backend stdout was not piped".to_string())?;
        let stderr = child
            .stderr
            .take()
            .ok_or_else(|| "backend stderr was not piped".to_string())?;
        let (tx, rx) = mpsc::channel::<BackendMsg>();

        let tx_out = tx.clone();
        let ctx_out = ctx.clone();
        let _ = thread::spawn(move || {
            let reader = BufReader::new(stdout);
            for line in reader.lines().map_while(Result::ok) {
                if tx_out.send(BackendMsg::Stdout(line)).is_err() {
                    break;
                }
                ctx_out.request_repaint();
            }
        });

        let tx_err = tx;
        let ctx_err = ctx.clone();
        let _ = thread::spawn(move || {
            let reader = BufReader::new(stderr);
            for line in reader.lines().map_while(Result::ok) {
                if tx_err.send(BackendMsg::Stderr(line)).is_err() {
                    break;
                }
                ctx_err.request_repaint();
            }
        });

        Ok(Self { child, stdin, rx })
    }

    pub fn drain(&self) -> Vec<BackendMsg> {
        self.rx.try_iter().collect()
    }

    pub fn try_wait(&mut self) -> std::io::Result<Option<ExitStatus>> {
        self.child.try_wait()
    }

    pub fn send_command(&mut self, line: &str) -> Result<(), String> {
        let stdin = self
            .stdin
            .as_mut()
            .ok_or_else(|| "backend stdin is closed".to_string())?;
        stdin
            .write_all(line.as_bytes())
            .and_then(|_| stdin.flush())
            .map_err(|err| format!("failed to write to backend stdin: {err}"))
    }

    pub fn stop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Drop for BackendProcess {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn first_nonempty_line(bytes: &[u8]) -> Option<String> {
    let text = String::from_utf8_lossy(bytes);
    text.lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .map(str::to_string)
}

/// Returns version/help text for --check. Tries --version, then falls back to --help for older CLIs.
pub fn query_version(backend: &Path) -> Result<String, String> {
    if let Ok(output) = Command::new(backend).arg("--version").output() {
        if output.status.success() {
            if let Some(line) = first_nonempty_line(&output.stdout) {
                return Ok(line);
            }
        }
    }
    let help = Command::new(backend)
        .arg("--help")
        .output()
        .map_err(|err| format!("failed to execute {}: {err}", backend.display()))?;
    if let Some(line) =
        first_nonempty_line(&help.stdout).or_else(|| first_nonempty_line(&help.stderr))
    {
        return Ok(format!("{line} (from --help)"));
    }
    Err(format!(
        "backend {} returned neither --version nor --help output",
        backend.display()
    ))
}

/// Pure lookup used by resolve_backend and tests.
///
/// Order: explicit override (must exist) -> AUDIOSYNC_RS (if it exists) -> GUI exe directory ->
/// PATH entries. Candidate names: audiosync-rs.exe / audiosync-rs.
pub fn find_backend(
    override_path: Option<&Path>,
    env_value: Option<&OsStr>,
    exe_dir: Option<&Path>,
    path_var: Option<&OsStr>,
    windows: bool,
    exists: &dyn Fn(&Path) -> bool,
) -> Result<PathBuf, String> {
    if let Some(path) = override_path {
        if path.as_os_str().is_empty() {
            return Err("--backend path is empty".to_string());
        }
        if !exists(path) {
            return Err(format!(
                "backend specified by --backend does not exist: {}",
                path.display()
            ));
        }
        return Ok(path.to_path_buf());
    }
    if let Some(value) = env_value {
        if !value.is_empty() {
            let path = PathBuf::from(value);
            if exists(&path) {
                return Ok(path);
            }
        }
    }
    let names: &[&str] = if windows {
        &["audiosync-rs.exe", "audiosync-rs"]
    } else {
        &["audiosync-rs", "audiosync-rs.exe"]
    };
    if let Some(dir) = exe_dir {
        for name in names {
            let candidate = dir.join(name);
            if exists(&candidate) {
                return Ok(candidate);
            }
        }
    }
    if let Some(paths) = path_var {
        for dir in std::env::split_paths(paths) {
            if dir.as_os_str().is_empty() {
                continue;
            }
            for name in names {
                let candidate = dir.join(name);
                if exists(&candidate) {
                    return Ok(candidate);
                }
            }
        }
    }
    Err("audiosync-rs backend not found; pass --backend <path>, set AUDIOSYNC_RS, or put audiosync-rs on PATH".to_string())
}

/// Resolves the backend using the real environment and filesystem.
pub fn resolve_backend(override_path: Option<&Path>) -> Result<PathBuf, String> {
    let env_value = std::env::var_os("AUDIOSYNC_RS");
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf));
    let path_var = std::env::var_os("PATH");
    find_backend(
        override_path,
        env_value.as_deref(),
        exe_dir.as_deref(),
        path_var.as_deref(),
        cfg!(windows),
        &|p| p.is_file(),
    )
}

fn parse_port(text: &str) -> Result<u16, String> {
    let trimmed = text.trim();
    trimmed
        .parse::<u16>()
        .map_err(|_| format!("invalid control port '{text}' (expected 0..=65535)"))
}

pub fn build_host_args(
    loopback: bool,
    wav_path: &str,
    control_port: &str,
    identity_dir: &str,
    display_name: &str,
    mdns: bool,
    lan: bool,
) -> Result<Vec<String>, String> {
    let port = parse_port(control_port)?;
    let mut args = vec!["host".to_string(), "serve".to_string()];
    if loopback {
        args.push("--loopback".to_string());
    } else {
        let wav = wav_path.trim();
        if wav.is_empty() {
            return Err("WAV file path is required when WAV source is selected".to_string());
        }
        args.push("--wav".to_string());
        args.push(wav.to_string());
    }
    args.push("--control-port".to_string());
    args.push(port.to_string());
    if !identity_dir.trim().is_empty() {
        args.push("--identity-dir".to_string());
        args.push(identity_dir.trim().to_string());
    }
    if !display_name.trim().is_empty() {
        args.push("--display-name".to_string());
        args.push(display_name.trim().to_string());
    }
    if mdns {
        args.push("--mdns".to_string());
    }
    if lan {
        args.push("--lan".to_string());
    }
    Ok(args)
}

/// Arguments for `audiosync-rs discover --timeout <ms>`.
pub fn build_discover_args(timeout_ms: u32) -> Vec<String> {
    vec![
        "discover".to_string(),
        "--timeout".to_string(),
        timeout_ms.max(1).to_string(),
    ]
}

#[allow(clippy::too_many_arguments)]
pub fn build_connect_args(
    qr_uri: &str,
    host: &str,
    control_port: &str,
    token: &str,
    host_id: &str,
    use_device: bool,
    out_wav: &str,
    seconds: &str,
    identity_dir: &str,
    display_name: &str,
) -> Result<Vec<String>, String> {
    let qr = qr_uri.trim();
    let mut args = vec!["listener".to_string(), "connect".to_string()];
    if !qr.is_empty() {
        args.push("--qr".to_string());
        args.push(qr.to_string());
    } else {
        let host = host.trim();
        let token = token.trim();
        let host_id = host_id.trim();
        if host.is_empty() || host_id.is_empty() {
            return Err(
                "either a QR URI or host + control port + host id are required (token is optional for trusted reconnect)".to_string(),
            );
        }
        let port = parse_port(control_port)?;
        args.push("--host".to_string());
        args.push(host.to_string());
        args.push("--control-port".to_string());
        args.push(port.to_string());
        if !token.is_empty() {
            args.push("--token".to_string());
            args.push(token.to_string());
        }
        args.push("--host-id".to_string());
        args.push(host_id.to_string());
    }
    if use_device {
        args.push("--device".to_string());
    } else {
        let out_wav = out_wav.trim();
        if out_wav.is_empty() {
            return Err("output WAV path is required unless --device is selected".to_string());
        }
        args.push("--out-wav".to_string());
        args.push(out_wav.to_string());
    }
    let seconds_trimmed = seconds.trim();
    let seconds_value: f64 = seconds_trimmed
        .parse()
        .map_err(|_| format!("invalid seconds '{seconds}' (expected a positive number)"))?;
    if !seconds_value.is_finite() || seconds_value <= 0.0 {
        return Err("seconds must be a positive finite number".to_string());
    }
    args.push("--seconds".to_string());
    args.push(seconds_value.to_string());
    if !identity_dir.trim().is_empty() {
        args.push("--identity-dir".to_string());
        args.push(identity_dir.trim().to_string());
    }
    if !display_name.trim().is_empty() {
        args.push("--display-name".to_string());
        args.push(display_name.trim().to_string());
    }
    Ok(args)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsString;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    static NEXT_ID: AtomicU64 = AtomicU64::new(0);

    fn test_dir(tag: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "audiosync-gui-test-{tag}-{}-{nanos}-{id}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn touch(path: &Path) {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(path, b"stub").unwrap();
    }

    #[test]
    fn override_wins_and_must_exist() {
        let dir = test_dir("override");
        let override_bin = dir.join("custom-bin");
        touch(&override_bin);
        let env_bin = dir.join("env-bin");
        touch(&env_bin);
        let env = env_bin.as_os_str().to_os_string();
        let resolved = find_backend(
            Some(&override_bin),
            Some(&env),
            Some(&dir),
            None,
            false,
            &|p| p.is_file(),
        )
        .unwrap();
        assert_eq!(resolved, override_bin);

        let missing = dir.join("does-not-exist");
        let err = find_backend(Some(&missing), Some(&env), Some(&dir), None, false, &|p| {
            p.is_file()
        })
        .unwrap_err();
        assert!(err.contains("--backend"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn env_then_exe_dir_then_path_lookup_order() {
        let dir = test_dir("order");
        let env_bin = dir.join("env-bin");
        let exe_dir = dir.join("exe");
        let path_dir = dir.join("pathdir");
        touch(&env_bin);
        touch(&exe_dir.join("audiosync-rs"));
        touch(&path_dir.join("audiosync-rs"));

        let env_os: OsString = env_bin.as_os_str().to_os_string();
        let path_os: OsString = path_dir.as_os_str().to_os_string();

        // env wins over exe dir and PATH
        let resolved = find_backend(
            None,
            Some(&env_os),
            Some(&exe_dir),
            Some(&path_os),
            false,
            &|p| p.is_file(),
        )
        .unwrap();
        assert_eq!(resolved, env_bin);

        // missing env falls through to exe dir
        let resolved = find_backend(
            None,
            Some(OsStr::new("")),
            Some(&exe_dir),
            Some(&path_os),
            false,
            &|p| p.is_file(),
        )
        .unwrap();
        assert_eq!(resolved, exe_dir.join("audiosync-rs"));

        // missing exe dir falls through to PATH
        let empty_dir = dir.join("empty");
        std::fs::create_dir_all(&empty_dir).unwrap();
        let resolved = find_backend(None, None, Some(&empty_dir), Some(&path_os), false, &|p| {
            p.is_file()
        })
        .unwrap();
        assert_eq!(resolved, path_dir.join("audiosync-rs"));

        // nothing found -> descriptive error
        let err = find_backend(
            None,
            None,
            Some(&empty_dir),
            Some(OsStr::new("")),
            false,
            &|p| p.is_file(),
        )
        .unwrap_err();
        assert!(err.contains("AUDIOSYNC_RS"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn windows_candidate_names_prefer_exe() {
        let dir = test_dir("windows");
        let exe_dir = dir.join("exe");
        let plain = exe_dir.join("audiosync-rs");
        let win_exe = exe_dir.join("audiosync-rs.exe");
        touch(&plain);
        touch(&win_exe);
        let resolved =
            find_backend(None, None, Some(&exe_dir), None, true, &|p| p.is_file()).unwrap();
        assert_eq!(resolved, win_exe);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn host_args_follow_cli_contract() {
        let args = build_host_args(true, "", "29161", "", "AudioSync Host", false, false).unwrap();
        assert_eq!(
            args,
            vec![
                "host",
                "serve",
                "--loopback",
                "--control-port",
                "29161",
                "--display-name",
                "AudioSync Host"
            ]
        );
        let args = build_host_args(false, "in.wav", "0", "identity", "", true, true).unwrap();
        assert_eq!(
            args,
            vec![
                "host",
                "serve",
                "--wav",
                "in.wav",
                "--control-port",
                "0",
                "--identity-dir",
                "identity",
                "--mdns",
                "--lan"
            ]
        );
        assert!(build_host_args(false, "  ", "29161", "", "", false, false).is_err());
        assert!(build_host_args(true, "", "70000", "", "", false, false).is_err());
        assert!(build_host_args(true, "", "abc", "", "", false, false).is_err());
        assert_eq!(
            build_discover_args(1500),
            vec!["discover", "--timeout", "1500"]
        );
    }

    #[test]
    fn connect_args_follow_cli_contract() {
        let args = build_connect_args(
            "",
            "127.0.0.1",
            "29161",
            "tok",
            "devhost",
            false,
            "out.wav",
            "3",
            "",
            "AudioSync Listener",
        )
        .unwrap();
        assert_eq!(
            args,
            vec![
                "listener",
                "connect",
                "--host",
                "127.0.0.1",
                "--control-port",
                "29161",
                "--token",
                "tok",
                "--host-id",
                "devhost",
                "--out-wav",
                "out.wav",
                "--seconds",
                "3",
                "--display-name",
                "AudioSync Listener"
            ]
        );

        let args = build_connect_args(
            "audiosync://pair?host=127.0.0.1&port=29161&id=h&t=t&exp=1",
            "",
            "29161",
            "",
            "",
            true,
            "",
            "2.5",
            "id-dir",
            "",
        )
        .unwrap();
        assert_eq!(
            args,
            vec![
                "listener",
                "connect",
                "--qr",
                "audiosync://pair?host=127.0.0.1&port=29161&id=h&t=t&exp=1",
                "--device",
                "--seconds",
                "2.5",
                "--identity-dir",
                "id-dir"
            ]
        );

        assert!(
            build_connect_args("", "127.0.0.1", "29161", "", "h", true, "", "3", "", "").is_ok()
        );
        let trusted =
            build_connect_args("", "127.0.0.1", "29161", "", "h", true, "", "3", "", "").unwrap();
        assert!(!trusted.iter().any(|a| a == "--token"));
        assert!(
            build_connect_args("", "127.0.0.1", "29161", "", "", true, "", "3", "", "").is_err()
        );
        assert!(
            build_connect_args("", "127.0.0.1", "29161", "t", "h", false, "", "3", "", "").is_err()
        );
        assert!(
            build_connect_args("", "127.0.0.1", "29161", "t", "h", true, "", "0", "", "").is_err()
        );
        assert!(
            build_connect_args("", "127.0.0.1", "29161", "t", "h", true, "", "nan", "", "")
                .is_err()
        );
    }
}
