//! egui/eframe front-end: Host and Connect pages backed by audiosync-rs subprocesses.

use std::path::PathBuf;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use eframe::egui::{self, Color32, RichText};

use crate::backend::{self, BackendMsg, BackendProcess, DEFAULT_CONTROL_PORT};
use crate::events::{
    self, ApprovalDecidedInfo, ApprovalPendingInfo, ApprovalRequestedInfo, ApprovedInfo,
    ConnectingInfo, DiscoveredHostInfo, ErrorInfo, Event, FinishedHost, FinishedListener,
    HostSessionEstablished, HostStreamStats, ListenerSessionEstablished, ListenerStreamStats,
    ListeningInfo,
};
use crate::qr::{qr_matrix, QrMatrix};

const ERR_COLOR: Color32 = Color32::from_rgb(255, 110, 110);
const OK_COLOR: Color32 = Color32::from_rgb(120, 220, 150);
const MUTED_COLOR: Color32 = Color32::from_rgb(160, 165, 175);
const ACCENT_COLOR: Color32 = Color32::from_rgb(100, 170, 255);

fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn expiry_text(expires_at: Option<u64>) -> String {
    match expires_at {
        None | Some(0) => "not provided".to_string(),
        Some(ts) => {
            let now = now_unix();
            if ts > now {
                format!("expires in {}s (unix {ts})", ts - now)
            } else {
                format!("expired (unix {ts})")
            }
        }
    }
}

fn format_features(features: Option<u64>) -> String {
    match features {
        None => "not provided".to_string(),
        Some(mask) => {
            let mut names = Vec::new();
            if mask & 1 != 0 {
                names.push("CanReceiveAudio");
            }
            if mask & 2 != 0 {
                names.push("CanSendAudio");
            }
            if names.is_empty() {
                format!("{mask}")
            } else {
                format!("{mask} ({})", names.join(", "))
            }
        }
    }
}

fn status_text(status: std::process::ExitStatus) -> String {
    match status.code() {
        Some(code) => format!("exit code {code}"),
        None => "terminated by signal".to_string(),
    }
}

fn draw_qr(ui: &mut egui::Ui, matrix: &QrMatrix, size: f32) {
    let quiet = 4usize;
    let total = (matrix.width + quiet * 2) as f32;
    let cell = (size / total).max(1.0);
    let actual = cell * total;
    let (rect, _) = ui.allocate_exact_size(egui::vec2(actual, actual), egui::Sense::hover());
    let painter = ui.painter_at(rect);
    let mut mesh = egui::Mesh::default();
    mesh.add_colored_rect(rect, Color32::WHITE);
    for y in 0..matrix.width {
        for x in 0..matrix.width {
            if matrix.is_dark(x, y) {
                let min = egui::pos2(
                    rect.min.x + (x + quiet) as f32 * cell,
                    rect.min.y + (y + quiet) as f32 * cell,
                );
                let module = egui::Rect::from_min_size(min, egui::vec2(cell + 0.4, cell + 0.4));
                mesh.add_colored_rect(module, Color32::BLACK);
            }
        }
    }
    painter.add(egui::Shape::mesh(mesh));
}

fn show_logs(ui: &mut egui::Ui, logs: &[String]) {
    egui::CollapsingHeader::new(format!("Logs ({})", logs.len()))
        .default_open(true)
        .show(ui, |ui| {
            egui::ScrollArea::vertical()
                .max_height(240.0)
                .stick_to_bottom(true)
                .show(ui, |ui| {
                    for line in logs {
                        ui.add(egui::Label::new(
                            RichText::new(line.as_str())
                                .monospace()
                                .size(12.0)
                                .color(MUTED_COLOR),
                        ));
                    }
                });
        });
}

struct PendingApproval {
    info: ApprovalRequestedInfo,
    decision_sent: bool,
}

struct HostState {
    loopback: bool,
    wav_path: String,
    control_port: String,
    identity_dir: String,
    display_name: String,
    mdns: bool,
    lan: bool,
    process: Option<BackendProcess>,
    listening: Option<ListeningInfo>,
    qr: Option<QrMatrix>,
    qr_error: Option<String>,
    pending: Vec<PendingApproval>,
    session: Option<HostSessionEstablished>,
    stats: Option<HostStreamStats>,
    finished: Option<String>,
    error: Option<String>,
    exit_text: Option<String>,
    last_event: Option<String>,
    logs: Vec<String>,
}

impl HostState {
    fn new() -> Self {
        Self {
            loopback: true,
            wav_path: String::new(),
            control_port: DEFAULT_CONTROL_PORT.to_string(),
            identity_dir: String::new(),
            display_name: "AudioSync Host".to_string(),
            mdns: false,
            lan: false,
            process: None,
            listening: None,
            qr: None,
            qr_error: None,
            pending: Vec::new(),
            session: None,
            stats: None,
            finished: None,
            error: None,
            exit_text: None,
            last_event: None,
            logs: Vec::new(),
        }
    }

    fn running(&self) -> bool {
        self.process.is_some()
    }

    fn push_log(&mut self, line: String) {
        self.logs.push(line);
        if self.logs.len() > 600 {
            self.logs.drain(..100);
        }
    }

    fn clear_session(&mut self) {
        self.listening = None;
        self.qr = None;
        self.qr_error = None;
        self.pending.clear();
        self.session = None;
        self.stats = None;
        self.finished = None;
        self.error = None;
        self.exit_text = None;
        self.last_event = None;
        self.logs.clear();
    }

    fn start(&mut self, backend: Option<&std::path::Path>, ctx: &egui::Context) {
        if self.process.is_some() {
            self.error = Some("host backend is already running".to_string());
            return;
        }
        let Some(backend) = backend else {
            self.error = Some(
                "audiosync-rs backend not found; pass --backend <path> or set AUDIOSYNC_RS"
                    .to_string(),
            );
            return;
        };
        let args = match backend::build_host_args(
            self.loopback,
            &self.wav_path,
            &self.control_port,
            &self.identity_dir,
            &self.display_name,
            self.mdns,
            self.lan,
        ) {
            Ok(args) => args,
            Err(err) => {
                self.error = Some(err);
                return;
            }
        };
        match BackendProcess::spawn(backend, &args, ctx) {
            Ok(process) => {
                self.clear_session();
                self.push_log(format!("$ {} {}", backend.display(), args.join(" ")));
                self.process = Some(process);
            }
            Err(err) => self.error = Some(err),
        }
    }

    fn stop(&mut self) {
        if let Some(mut process) = self.process.take() {
            process.stop();
            self.exit_text = Some("stopped by user".to_string());
            self.push_log("stopped host backend by user".to_string());
        }
    }

    fn send_decision(&mut self, index: usize, approve: bool) {
        let Some(pending) = self.pending.get(index) else {
            return;
        };
        if pending.decision_sent {
            return;
        }
        let approval_id = pending.info.approval_id.clone();
        let multi = self.pending.len() > 1;
        let verb = if approve { "approve" } else { "deny" };
        let command = if multi {
            format!("{verb} {approval_id}\n")
        } else {
            format!("{verb}\n")
        };
        let result = match self.process.as_mut() {
            Some(process) => process.send_command(&command),
            None => Err("host backend is not running".to_string()),
        };
        match result {
            Ok(()) => {
                if let Some(pending) = self.pending.get_mut(index) {
                    pending.decision_sent = true;
                }
                self.push_log(format!("> {}", command.trim()));
                self.error = None;
            }
            Err(err) => self.error = Some(err),
        }
    }

    fn handle_stdout(&mut self, line: &str) {
        if let Some(event) = events::parse_event_line(line) {
            self.handle_event(event);
        } else if !line.trim().is_empty() {
            self.push_log(format!("stdout: {line}"));
        }
    }

    fn handle_stderr(&mut self, line: &str) {
        if !line.trim().is_empty() {
            self.push_log(format!("stderr: {line}"));
        }
    }

    fn handle_event(&mut self, event: Event) {
        self.last_event = Some(format!("{}: {}", event.name, event.compact_json()));
        match event.name.as_str() {
            "listening" => match event.typed::<ListeningInfo>() {
                Ok(info) => {
                    self.qr_error = None;
                    self.qr = match qr_matrix(&info.qr) {
                        Ok(matrix) => Some(matrix),
                        Err(err) => {
                            self.qr_error = Some(err);
                            None
                        }
                    };
                    self.push_log(format!(
                        "listening {} (deviceId={}, code={})",
                        info.address, info.device_id, info.code
                    ));
                    self.listening = Some(info);
                    self.error = None;
                }
                Err(err) => self.push_log(format!(
                    "listening event parse error: {err} ({})",
                    event.compact_json()
                )),
            },
            "approval_requested" => match event.typed::<ApprovalRequestedInfo>() {
                Ok(info) => {
                    self.push_log(format!(
                        "approval requested: {} ({}) id={}",
                        info.display_name, info.platform, info.approval_id
                    ));
                    if let Some(existing) = self
                        .pending
                        .iter_mut()
                        .find(|p| p.info.approval_id == info.approval_id)
                    {
                        existing.info = info;
                    } else {
                        self.pending.push(PendingApproval {
                            info,
                            decision_sent: false,
                        });
                    }
                }
                Err(err) => self.push_log(format!(
                    "approval_requested parse error: {err} ({})",
                    event.compact_json()
                )),
            },
            "approval_decided" => match event.typed::<ApprovalDecidedInfo>() {
                Ok(info) => {
                    self.pending
                        .retain(|p| p.info.approval_id != info.approval_id);
                    let verdict = if info.approved { "approved" } else { "denied" };
                    self.push_log(format!("approval {} {}", info.approval_id, verdict));
                }
                Err(err) => self.push_log(format!(
                    "approval_decided parse error: {err} ({})",
                    event.compact_json()
                )),
            },
            "session_established" => match event.typed::<HostSessionEstablished>() {
                Ok(info) => {
                    self.push_log(format!(
                        "session established: sessionId={} peer={} target={}",
                        info.session_id, info.peer_device_id, info.udp_target
                    ));
                    self.session = Some(info);
                }
                Err(err) => self.push_log(format!(
                    "session_established parse error: {err} ({})",
                    event.compact_json()
                )),
            },
            "stream_stats" => match event.typed::<HostStreamStats>() {
                Ok(info) => self.stats = Some(info),
                Err(err) => self.push_log(format!(
                    "stream_stats parse error: {err} ({})",
                    event.compact_json()
                )),
            },
            "finished" => match event.typed::<FinishedHost>() {
                Ok(info) => {
                    self.push_log(format!("finished: {}", info.reason));
                    self.finished = Some(info.reason);
                }
                Err(err) => self.push_log(format!(
                    "finished parse error: {err} ({})",
                    event.compact_json()
                )),
            },
            "error" => match event.typed::<ErrorInfo>() {
                Ok(info) => {
                    self.push_log(format!("backend error: {}", info.message));
                    self.error = Some(info.message);
                }
                Err(err) => self.push_log(format!(
                    "error event parse error: {err} ({})",
                    event.compact_json()
                )),
            },
            _ => self.push_log(format!("event {}: {}", event.name, event.compact_json())),
        }
    }

    fn poll(&mut self, ctx: &egui::Context) {
        let Some(mut process) = self.process.take() else {
            return;
        };
        for message in process.drain() {
            match message {
                BackendMsg::Stdout(line) => self.handle_stdout(&line),
                BackendMsg::Stderr(line) => self.handle_stderr(&line),
            }
        }
        match process.try_wait() {
            Ok(Some(status)) => {
                for message in process.drain() {
                    match message {
                        BackendMsg::Stdout(line) => self.handle_stdout(&line),
                        BackendMsg::Stderr(line) => self.handle_stderr(&line),
                    }
                }
                let text = status_text(status);
                self.push_log(format!("host backend exited: {text}"));
                self.exit_text = Some(text);
            }
            _ => self.process = Some(process),
        }
        if self.process.is_some() || self.listening.is_some() || !self.pending.is_empty() {
            ctx.request_repaint_after(Duration::from_millis(250));
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, backend: Option<&std::path::Path>) {
        ui.heading("Host");
        ui.label(
            RichText::new(
                "Capture system audio (or a WAV file) and serve an audiosync-rs host over TLS + UDP. Approve connecting devices below.",
            )
            .color(MUTED_COLOR),
        );
        ui.add_space(8.0);

        ui.group(|ui| {
            ui.set_width(ui.available_width());
            ui.label(RichText::new("Audio source & backend").strong());
            ui.radio_value(&mut self.loopback, true, "System audio (WASAPI loopback)");
            ui.radio_value(&mut self.loopback, false, "WAV file");
            if !self.loopback {
                ui.add(
                    egui::TextEdit::singleline(&mut self.wav_path)
                        .hint_text("path to 48 kHz stereo 16-bit WAV")
                        .desired_width(f32::INFINITY),
                );
            }
            egui::Grid::new("host_config_grid")
                .num_columns(2)
                .spacing(egui::vec2(12.0, 8.0))
                .show(ui, |ui| {
                    ui.label("Control port");
                    ui.add(egui::TextEdit::singleline(&mut self.control_port).desired_width(140.0));
                    ui.end_row();
                    ui.label("Identity directory (optional)");
                    ui.add(
                        egui::TextEdit::singleline(&mut self.identity_dir)
                            .hint_text("persists identity + trusted devices (trusted.json)")
                            .desired_width(420.0),
                    );
                    ui.end_row();
                    ui.label("Display name");
                    ui.add(egui::TextEdit::singleline(&mut self.display_name).desired_width(420.0));
                    ui.end_row();
                });
            ui.checkbox(&mut self.mdns, "Advertise via mDNS (_audiosync._tcp)");
            ui.checkbox(
                &mut self.lan,
                "LAN mode: bind 0.0.0.0 and advertise this machine's LAN IPv4 (for phones on the network)",
            );
            ui.label(
                RichText::new("With an identity directory, approved devices are saved and reconnect without a new pairing code or approval.")
                    .size(11.0)
                    .color(MUTED_COLOR),
            );

            let running = self.running();
            let backend_available = backend.is_some();
            ui.horizontal(|ui| {
                if ui
                    .add_enabled(
                        !running && backend_available,
                        egui::Button::new("Start host"),
                    )
                    .clicked()
                {
                    self.start(backend, ui.ctx());
                }
                if ui
                    .add_enabled(running, egui::Button::new("Stop host"))
                    .clicked()
                {
                    self.stop();
                }
                if let Some(path) = backend {
                    ui.label(
                        RichText::new(path.display().to_string())
                            .size(11.0)
                            .color(MUTED_COLOR),
                    );
                } else {
                    ui.colored_label(ERR_COLOR, "backend not found");
                }
            });
        });

        if let Some(err) = &self.error {
            ui.add_space(4.0);
            ui.colored_label(ERR_COLOR, err.as_str());
        }
        if let Some(exit) = &self.exit_text {
            ui.label(RichText::new(format!("backend: {exit}")).color(MUTED_COLOR));
        }
        if let Some(finished) = &self.finished {
            ui.colored_label(OK_COLOR, format!("finished: {finished}"));
        }

        if let Some(info) = &self.listening {
            ui.separator();
            ui.heading("Pairing");
            ui.horizontal(|ui| {
                if let Some(matrix) = &self.qr {
                    draw_qr(ui, matrix, 210.0);
                } else {
                    ui.colored_label(
                        ERR_COLOR,
                        self.qr_error
                            .as_deref()
                            .unwrap_or("QR matrix is unavailable"),
                    );
                }
                ui.vertical(|ui| {
                    ui.label(RichText::new("PAIRING CODE").size(12.0).color(MUTED_COLOR));
                    ui.label(
                        RichText::new(info.code.as_str())
                            .size(46.0)
                            .strong()
                            .monospace(),
                    );
                    ui.label(RichText::new(expiry_text(info.expires_at)).color(ACCENT_COLOR));
                    ui.add_space(6.0);
                    ui.monospace(format!("token: {}", info.token));
                    ui.monospace(format!("deviceId: {}", info.device_id));
                    ui.label(format!("address: {}", info.address));
                    ui.label(format!("displayName: {}", info.display_name));
                    ui.add_space(4.0);
                    ui.label(
                        RichText::new(
                            "Scan the QR with the receiver, or copy the token/host identity into the Connect page.",
                        )
                        .color(MUTED_COLOR),
                    );
                });
            });
        }

        if !self.pending.is_empty() {
            ui.separator();
            ui.heading(format!("Approval requests ({})", self.pending.len()));
            let mut decisions: Vec<(usize, bool)> = Vec::new();
            for (index, pending) in self.pending.iter().enumerate() {
                ui.group(|ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal(|ui| {
                        let name = if pending.info.display_name.is_empty() {
                            "(unknown device)"
                        } else {
                            pending.info.display_name.as_str()
                        };
                        ui.label(RichText::new(name).strong());
                        ui.label(
                            RichText::new(format!("platform: {}", pending.info.platform))
                                .color(MUTED_COLOR),
                        );
                    });
                    ui.monospace(format!("approvalId: {}", pending.info.approval_id));
                    ui.monospace(format!("deviceId: {}", pending.info.device_id));
                    ui.label(format!(
                        "requestedFeatures: {}",
                        format_features(pending.info.requested_features)
                    ));
                    ui.label(format!("expires: {}", expiry_text(pending.info.expires_at)));
                    if pending.decision_sent {
                        ui.colored_label(
                            ACCENT_COLOR,
                            "decision sent - waiting for approval_decided",
                        );
                    } else {
                        ui.horizontal(|ui| {
                            if ui.button("Approve").clicked() {
                                decisions.push((index, true));
                            }
                            if ui.button("Deny").clicked() {
                                decisions.push((index, false));
                            }
                        });
                    }
                });
            }
            for (index, approve) in decisions {
                self.send_decision(index, approve);
            }
        }

        if let Some(session) = &self.session {
            ui.separator();
            ui.heading("Session established");
            ui.monospace(format!("sessionId: {}", session.session_id));
            ui.monospace(format!("peerDeviceId: {}", session.peer_device_id));
            ui.monospace(format!("udpTarget: {}", session.udp_target));
            ui.monospace(format!(
                "frameMs: {}",
                session
                    .frame_ms
                    .map(|v| v.to_string())
                    .unwrap_or_else(|| "n/a".to_string())
            ));
        }

        if let Some(stats) = &self.stats {
            ui.separator();
            ui.heading("Stream stats");
            ui.horizontal_wrapped(|ui| {
                ui.monospace(format!("sentFrames={}", stats.sent_frames));
                ui.monospace(format!("sentDatagrams={}", stats.sent_datagrams));
                ui.monospace(format!("failedSends={}", stats.failed_sends));
                ui.monospace(format!("sentBytes={}", stats.sent_bytes));
                ui.monospace(format!("elapsedMs={:.1}", stats.elapsed_ms));
            });
        }

        if self.last_event.is_some() || !self.logs.is_empty() {
            ui.separator();
            if let Some(last) = &self.last_event {
                ui.label(
                    RichText::new(format!("last event: {last}"))
                        .size(11.0)
                        .color(MUTED_COLOR),
                );
            }
            show_logs(ui, &self.logs);
        }
    }
}

struct ConnectState {
    qr_uri: String,
    host: String,
    control_port: String,
    token: String,
    host_id: String,
    use_device: bool,
    out_wav: String,
    seconds: String,
    identity_dir: String,
    display_name: String,
    discovered: Vec<DiscoveredHostInfo>,
    discover_process: Option<BackendProcess>,
    process: Option<BackendProcess>,
    connecting: Option<ConnectingInfo>,
    approval_pending: Option<ApprovalPendingInfo>,
    approved: Option<ApprovedInfo>,
    session: Option<ListenerSessionEstablished>,
    stats: Option<ListenerStreamStats>,
    finished: Option<String>,
    error: Option<String>,
    exit_text: Option<String>,
    last_event: Option<String>,
    logs: Vec<String>,
}

impl ConnectState {
    fn new() -> Self {
        Self {
            qr_uri: String::new(),
            host: "127.0.0.1".to_string(),
            control_port: DEFAULT_CONTROL_PORT.to_string(),
            token: String::new(),
            host_id: String::new(),
            use_device: false,
            out_wav: String::new(),
            seconds: "3".to_string(),
            identity_dir: String::new(),
            display_name: "AudioSync Listener".to_string(),
            discovered: Vec::new(),
            discover_process: None,
            process: None,
            connecting: None,
            approval_pending: None,
            approved: None,
            session: None,
            stats: None,
            finished: None,
            error: None,
            exit_text: None,
            last_event: None,
            logs: Vec::new(),
        }
    }

    fn running(&self) -> bool {
        self.process.is_some()
    }

    fn push_log(&mut self, line: String) {
        self.logs.push(line);
        if self.logs.len() > 600 {
            self.logs.drain(..100);
        }
    }

    fn clear_session(&mut self) {
        self.connecting = None;
        self.approval_pending = None;
        self.approved = None;
        self.session = None;
        self.stats = None;
        self.finished = None;
        self.error = None;
        self.exit_text = None;
        self.last_event = None;
        self.logs.clear();
    }

    fn start(&mut self, backend: Option<&std::path::Path>, ctx: &egui::Context) {
        if self.process.is_some() {
            self.error = Some("listener backend is already running".to_string());
            return;
        }
        let Some(backend) = backend else {
            self.error = Some(
                "audiosync-rs backend not found; pass --backend <path> or set AUDIOSYNC_RS"
                    .to_string(),
            );
            return;
        };
        let args = match backend::build_connect_args(
            &self.qr_uri,
            &self.host,
            &self.control_port,
            &self.token,
            &self.host_id,
            self.use_device,
            &self.out_wav,
            &self.seconds,
            &self.identity_dir,
            &self.display_name,
        ) {
            Ok(args) => args,
            Err(err) => {
                self.error = Some(err);
                return;
            }
        };
        match BackendProcess::spawn(backend, &args, ctx) {
            Ok(process) => {
                self.clear_session();
                self.push_log(format!("$ {} {}", backend.display(), args.join(" ")));
                self.process = Some(process);
            }
            Err(err) => self.error = Some(err),
        }
    }

    fn stop(&mut self) {
        if let Some(mut process) = self.process.take() {
            process.stop();
            self.exit_text = Some("stopped by user".to_string());
            self.push_log("stopped listener backend by user".to_string());
        }
    }

    fn discover(&mut self, backend: Option<&std::path::Path>, ctx: &egui::Context) {
        if self.discover_process.is_some() {
            return;
        }
        let Some(backend) = backend else {
            self.error = Some(
                "audiosync-rs backend not found; pass --backend <path> or set AUDIOSYNC_RS"
                    .to_string(),
            );
            return;
        };
        let args = backend::build_discover_args(1500);
        match BackendProcess::spawn(backend, &args, ctx) {
            Ok(process) => {
                self.error = None;
                self.push_log(format!("$ {} {}", backend.display(), args.join(" ")));
                self.discover_process = Some(process);
            }
            Err(err) => self.error = Some(err),
        }
    }

    fn stop_discover(&mut self) {
        if let Some(mut process) = self.discover_process.take() {
            process.stop();
            self.push_log("stopped discovery".to_string());
        }
    }

    fn handle_discover_stdout(&mut self, line: &str) {
        if let Some(event) = events::parse_event_line(line) {
            match event.name.as_str() {
                "host" => match event.typed::<DiscoveredHostInfo>() {
                    Ok(info) => {
                        if !self
                            .discovered
                            .iter()
                            .any(|h| h.device_id == info.device_id && h.port == info.port)
                        {
                            self.push_log(format!(
                                "discovered {} at {}:{}",
                                if info.display_name.is_empty() {
                                    &info.name
                                } else {
                                    &info.display_name
                                },
                                info.host,
                                info.port
                            ));
                            self.discovered.push(info);
                        }
                    }
                    Err(err) => self.push_log(format!("discover host parse error: {err}")),
                },
                "discover_finished" => {
                    let count = event.u64_field("count").unwrap_or(0);
                    self.push_log(format!("discover finished: {count} host(s)"));
                }
                "error" => {
                    if let Ok(err) = event.typed::<ErrorInfo>() {
                        self.error = Some(format!("discover: {}", err.message));
                    }
                }
                _ => {}
            }
        } else if !line.trim().is_empty() {
            self.push_log(format!("discover stdout: {line}"));
        }
    }

    fn poll_discover(&mut self, ctx: &egui::Context) {
        let Some(mut process) = self.discover_process.take() else {
            return;
        };
        for message in process.drain() {
            match message {
                BackendMsg::Stdout(line) => self.handle_discover_stdout(&line),
                BackendMsg::Stderr(line) => {
                    if !line.trim().is_empty() {
                        self.push_log(format!("discover stderr: {line}"));
                    }
                }
            }
        }
        match process.try_wait() {
            Ok(Some(status)) => {
                for message in process.drain() {
                    match message {
                        BackendMsg::Stdout(line) => self.handle_discover_stdout(&line),
                        BackendMsg::Stderr(line) => {
                            if !line.trim().is_empty() {
                                self.push_log(format!("discover stderr: {line}"));
                            }
                        }
                    }
                }
                self.push_log(format!("discover backend exited: {}", status_text(status)));
            }
            _ => self.discover_process = Some(process),
        }
        if self.discover_process.is_some() {
            ctx.request_repaint_after(Duration::from_millis(200));
        }
    }

    fn handle_stdout(&mut self, line: &str) {
        if let Some(event) = events::parse_event_line(line) {
            self.handle_event(event);
        } else if !line.trim().is_empty() {
            self.push_log(format!("stdout: {line}"));
        }
    }

    fn handle_stderr(&mut self, line: &str) {
        if !line.trim().is_empty() {
            self.push_log(format!("stderr: {line}"));
        }
    }

    fn handle_event(&mut self, event: Event) {
        self.last_event = Some(format!("{}: {}", event.name, event.compact_json()));
        match event.name.as_str() {
            "connecting" => match event.typed::<ConnectingInfo>() {
                Ok(info) => {
                    self.push_log(format!(
                        "connecting to {}:{} (hostDeviceId={})",
                        info.host, info.port, info.host_device_id
                    ));
                    self.connecting = Some(info);
                }
                Err(err) => self.push_log(format!(
                    "connecting parse error: {err} ({})",
                    event.compact_json()
                )),
            },
            "approval_pending" => match event.typed::<ApprovalPendingInfo>() {
                Ok(info) => {
                    self.push_log(format!("approval pending: {}", info.approval_id));
                    self.approval_pending = Some(info);
                }
                Err(err) => self.push_log(format!(
                    "approval_pending parse error: {err} ({})",
                    event.compact_json()
                )),
            },
            "approved" => match event.typed::<ApprovedInfo>() {
                Ok(info) => {
                    self.push_log(format!(
                        "approved: {} features={}",
                        info.approval_id,
                        format_features(info.features)
                    ));
                    self.approval_pending = None;
                    self.approved = Some(info);
                }
                Err(err) => self.push_log(format!(
                    "approved parse error: {err} ({})",
                    event.compact_json()
                )),
            },
            "session_established" => match event.typed::<ListenerSessionEstablished>() {
                Ok(info) => {
                    self.push_log(format!(
                        "session established: sessionId={} host={} udpPort={}",
                        info.session_id, info.host_device_id, info.udp_port
                    ));
                    self.session = Some(info);
                }
                Err(err) => self.push_log(format!(
                    "session_established parse error: {err} ({})",
                    event.compact_json()
                )),
            },
            "stream_stats" => match event.typed::<ListenerStreamStats>() {
                Ok(info) => self.stats = Some(info),
                Err(err) => self.push_log(format!(
                    "stream_stats parse error: {err} ({})",
                    event.compact_json()
                )),
            },
            "finished" => match event.typed::<FinishedListener>() {
                Ok(info) => {
                    let text = match info.output_frames {
                        Some(frames) => format!("{} (outputFrames={frames})", info.reason),
                        None => info.reason.clone(),
                    };
                    self.push_log(format!("finished: {text}"));
                    self.finished = Some(text);
                }
                Err(err) => self.push_log(format!(
                    "finished parse error: {err} ({})",
                    event.compact_json()
                )),
            },
            "error" => match event.typed::<ErrorInfo>() {
                Ok(info) => {
                    self.push_log(format!("backend error: {}", info.message));
                    self.error = Some(info.message);
                }
                Err(err) => self.push_log(format!(
                    "error event parse error: {err} ({})",
                    event.compact_json()
                )),
            },
            _ => self.push_log(format!("event {}: {}", event.name, event.compact_json())),
        }
    }

    fn poll(&mut self, ctx: &egui::Context) {
        self.poll_discover(ctx);
        let Some(mut process) = self.process.take() else {
            return;
        };
        for message in process.drain() {
            match message {
                BackendMsg::Stdout(line) => self.handle_stdout(&line),
                BackendMsg::Stderr(line) => self.handle_stderr(&line),
            }
        }
        match process.try_wait() {
            Ok(Some(status)) => {
                for message in process.drain() {
                    match message {
                        BackendMsg::Stdout(line) => self.handle_stdout(&line),
                        BackendMsg::Stderr(line) => self.handle_stderr(&line),
                    }
                }
                let text = status_text(status);
                self.push_log(format!("listener backend exited: {text}"));
                self.exit_text = Some(text);
            }
            _ => self.process = Some(process),
        }
        if self.process.is_some() || self.approval_pending.is_some() {
            ctx.request_repaint_after(Duration::from_millis(250));
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, backend: Option<&std::path::Path>) {
        ui.heading("Connect");
        ui.label(
            RichText::new(
                "Connect to a host via a pairing QR URI, discover it on the LAN, or enter host + host id manually (token optional for trusted devices). Output goes to a WAV file or (Windows) an audio device.",
            )
            .color(MUTED_COLOR),
        );
        ui.add_space(8.0);

        ui.group(|ui| {
            ui.set_width(ui.available_width());
            ui.label(RichText::new("Pairing & connection").strong());
            ui.label("QR URI");
            ui.add(
                egui::TextEdit::singleline(&mut self.qr_uri)
                    .hint_text("audiosync://pair?host=...&port=...&id=...&t=...&exp=...")
                    .desired_width(f32::INFINITY),
            );
            ui.label(
                RichText::new("If QR URI is non-empty it takes precedence; otherwise the manual fields are used.")
                    .size(11.0)
                    .color(MUTED_COLOR),
            );
            ui.separator();
            ui.horizontal(|ui| {
                if ui
                    .add_enabled(
                        backend.is_some() && self.discover_process.is_none(),
                        egui::Button::new("Discover hosts (mDNS)"),
                    )
                    .clicked()
                {
                    self.discover(backend, ui.ctx());
                }
                if self.discover_process.is_some() {
                    if ui.button("Stop discovery").clicked() {
                        self.stop_discover();
                    }
                    ui.spinner();
                    ui.label(RichText::new("searching _audiosync._tcp ...").color(MUTED_COLOR));
                }
            });
            if !self.discovered.is_empty() {
                ui.label(
                    RichText::new("Discovered hosts (click to fill host / control port / host id):")
                        .size(11.0)
                        .color(MUTED_COLOR),
                );
                let mut chosen: Option<DiscoveredHostInfo> = None;
                for info in &self.discovered {
                    let label = format!(
                        "{} — {}:{} (id {}…)",
                        if info.display_name.is_empty() {
                            &info.name
                        } else {
                            &info.display_name
                        },
                        info.host,
                        info.port,
                        &info.device_id[..info.device_id.len().min(12)]
                    );
                    if ui.button(label).clicked() {
                        chosen = Some(info.clone());
                    }
                }
                if let Some(info) = chosen {
                    self.host = info.host.clone();
                    self.control_port = info.port.to_string();
                    self.host_id = info.device_id.clone();
                    self.qr_uri.clear();
                    self.token.clear();
                    self.error = None;
                    self.push_log(format!("selected discovered host {}:{}", info.host, info.port));
                }
                if ui.button("Clear discovered").clicked() {
                    self.discovered.clear();
                }
            }
            ui.separator();
            egui::Grid::new("connect_config_grid")
                .num_columns(2)
                .spacing(egui::vec2(12.0, 8.0))
                .show(ui, |ui| {
                    ui.label("Host");
                    ui.add(
                        egui::TextEdit::singleline(&mut self.host)
                            .hint_text("127.0.0.1")
                            .desired_width(420.0),
                    );
                    ui.end_row();
                    ui.label("Control port");
                    ui.add(
                        egui::TextEdit::singleline(&mut self.control_port).desired_width(140.0),
                    );
                    ui.end_row();
                    ui.label("Token");
                    ui.add(
                        egui::TextEdit::singleline(&mut self.token)
                            .hint_text("optional for trusted devices (leave empty with a saved identity dir)")
                            .desired_width(420.0),
                    );
                    ui.end_row();
                    ui.label("Host id");
                    ui.add(
                        egui::TextEdit::singleline(&mut self.host_id).desired_width(420.0),
                    );
                    ui.end_row();
                });

            ui.separator();
            ui.label(RichText::new("Output").strong());
            ui.checkbox(&mut self.use_device, "Play to Windows audio device (--device)");
            if !self.use_device {
                ui.add(
                    egui::TextEdit::singleline(&mut self.out_wav)
                        .hint_text("output WAV path (48 kHz stereo 16-bit)")
                        .desired_width(f32::INFINITY),
                );
            }
            egui::Grid::new("connect_output_grid")
                .num_columns(2)
                .spacing(egui::vec2(12.0, 8.0))
                .show(ui, |ui| {
                    ui.label("Seconds");
                    ui.add(
                        egui::TextEdit::singleline(&mut self.seconds).desired_width(100.0),
                    );
                    ui.end_row();
                    ui.label("Identity directory (optional)");
                    ui.add(
                        egui::TextEdit::singleline(&mut self.identity_dir)
                            .hint_text("persists identity; enables trusted reconnect")
                            .desired_width(420.0),
                    );
                    ui.end_row();
                    ui.label("Display name");
                    ui.add(
                        egui::TextEdit::singleline(&mut self.display_name).desired_width(420.0),
                    );
                    ui.end_row();
                });

            let running = self.running();
            let backend_available = backend.is_some();
            ui.horizontal(|ui| {
                if ui
                    .add_enabled(
                        !running && backend_available,
                        egui::Button::new("Connect"),
                    )
                    .clicked()
                {
                    self.start(backend, ui.ctx());
                }
                if ui
                    .add_enabled(running, egui::Button::new("Stop"))
                    .clicked()
                {
                    self.stop();
                }
                if let Some(path) = backend {
                    ui.label(RichText::new(path.display().to_string()).size(11.0).color(MUTED_COLOR));
                } else {
                    ui.colored_label(ERR_COLOR, "backend not found");
                }
            });
        });

        if let Some(err) = &self.error {
            ui.add_space(4.0);
            ui.colored_label(ERR_COLOR, err.as_str());
        }
        if let Some(exit) = &self.exit_text {
            ui.label(RichText::new(format!("backend: {exit}")).color(MUTED_COLOR));
        }
        if let Some(finished) = &self.finished {
            ui.colored_label(OK_COLOR, format!("finished: {finished}"));
        }

        if let Some(connecting) = &self.connecting {
            ui.separator();
            ui.heading("Connecting");
            ui.monospace(format!(
                "host: {}:{} | hostDeviceId: {}",
                connecting.host, connecting.port, connecting.host_device_id
            ));
        }
        if let Some(pending) = &self.approval_pending {
            ui.separator();
            ui.heading("Waiting for host approval");
            ui.colored_label(ACCENT_COLOR, "Approve the device on the Windows host.");
            ui.monospace(format!("approvalId: {}", pending.approval_id));
        }
        if let Some(approved) = &self.approved {
            ui.label(
                RichText::new(format!(
                    "approved: {} (features: {})",
                    approved.approval_id,
                    format_features(approved.features)
                ))
                .color(OK_COLOR),
            );
        }
        if let Some(session) = &self.session {
            ui.separator();
            ui.heading("Session established");
            ui.monospace(format!("sessionId: {}", session.session_id));
            ui.monospace(format!("hostDeviceId: {}", session.host_device_id));
            ui.monospace(format!("udpPort: {}", session.udp_port));
        }
        if let Some(stats) = &self.stats {
            ui.separator();
            ui.heading("Stream stats");
            ui.horizontal_wrapped(|ui| {
                ui.monospace(format!("datagrams={}", stats.datagrams));
                ui.monospace(format!("authenticated={}", stats.authenticated));
                ui.monospace(format!("authFailed={}", stats.auth_failed));
                ui.monospace(format!("audioPackets={}", stats.audio_packets));
                ui.monospace(format!("emitted={}", stats.emitted));
                ui.monospace(format!("decodedFrames={}", stats.decoded_frames));
                ui.monospace(format!("plcFrames={}", stats.plc_frames));
                ui.monospace(format!("outputFrames={}", stats.output_frames));
                ui.monospace(format!("rms={:.4}", stats.rms));
            });
        }

        if self.last_event.is_some() || !self.logs.is_empty() {
            ui.separator();
            if let Some(last) = &self.last_event {
                ui.label(
                    RichText::new(format!("last event: {last}"))
                        .size(11.0)
                        .color(MUTED_COLOR),
                );
            }
            show_logs(ui, &self.logs);
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tab {
    Host,
    Connect,
}

pub struct AudioSyncApp {
    backend: Option<PathBuf>,
    backend_error: Option<String>,
    tab: Tab,
    host: HostState,
    connect: ConnectState,
}

impl AudioSyncApp {
    pub fn new(
        cc: &eframe::CreationContext<'_>,
        backend: Option<PathBuf>,
        backend_error: Option<String>,
    ) -> Self {
        cc.egui_ctx.set_visuals(egui::Visuals::dark());
        cc.egui_ctx.style_mut(|style| {
            style.spacing.item_spacing = egui::vec2(8.0, 8.0);
            style.spacing.button_padding = egui::vec2(12.0, 6.0);
        });
        Self {
            backend,
            backend_error,
            tab: Tab::Host,
            host: HostState::new(),
            connect: ConnectState::new(),
        }
    }
}

impl eframe::App for AudioSyncApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.host.poll(ctx);
        self.connect.poll(ctx);

        egui::TopBottomPanel::top("top_panel").show(ctx, |ui| {
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.label(RichText::new("AudioSync").size(23.0).strong());
                ui.label(
                    RichText::new("native desktop")
                        .size(12.0)
                        .color(MUTED_COLOR),
                );
                ui.separator();
                ui.selectable_value(&mut self.tab, Tab::Host, "Host");
                ui.selectable_value(&mut self.tab, Tab::Connect, "Connect");
            });
            ui.add_space(6.0);
        });

        egui::TopBottomPanel::bottom("bottom_panel").show(ctx, |ui| {
            ui.horizontal(|ui| {
                match &self.backend {
                    Some(path) => {
                        ui.label(
                            RichText::new(format!("backend: {}", path.display()))
                                .size(11.0)
                                .color(MUTED_COLOR),
                        );
                    }
                    None => {
                        ui.colored_label(
                            ERR_COLOR,
                            "audiosync-rs backend not found (use --backend <path> or AUDIOSYNC_RS)",
                        );
                    }
                }
            });
            if let Some(err) = &self.backend_error {
                ui.colored_label(ERR_COLOR, err.as_str());
            }
            ui.label(
                RichText::new("CLI stdout events: event: <JSON>; stderr is shown in Logs. Subprocesses are killed when a session stops or the window closes.")
                    .size(11.0)
                    .color(MUTED_COLOR),
            );
        });

        let backend = self.backend.clone();
        egui::CentralPanel::default().show(ctx, |ui| {
            egui::ScrollArea::vertical().show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.add_space(4.0);
                match self.tab {
                    Tab::Host => self.host.ui(ui, backend.as_deref()),
                    Tab::Connect => self.connect.ui(ui, backend.as_deref()),
                }
                ui.add_space(12.0);
            });
        });
    }
}
