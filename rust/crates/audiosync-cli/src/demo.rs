//! Real UDP loopback demo: 1 host -> N listeners, AES-256-GCM, synthetic clock and deterministic loss.

use std::io;
use std::net::{SocketAddr, UdpSocket};
use std::time::{Duration, Instant};

use audiosync_crypto::MediaProtector;
use audiosync_jitter::{JitterBuffer, JitterBufferOptions};
use audiosync_media::{MediaFanOut, MediaFanOutTarget};
use audiosync_proto::{CodecId, FrameDuration, MediaFlags, MediaHeader, PacketType};

pub const SESSION_BASE: u32 = 0x4153_594E;
pub const DEFAULT_LISTENERS: usize = 3;
pub const DEFAULT_FRAMES: usize = 120;
pub const DEFAULT_LOSS_PERCENT: u32 = 3;
pub const DEFAULT_PAYLOAD_BYTES: usize = 160;
pub const MAX_FRAMES: usize = 240;
pub const MAX_LISTENERS: usize = 16;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DemoConfig {
    pub listeners: usize,
    pub frames: usize,
    pub loss_percent: u32,
    pub payload_bytes: usize,
}

impl Default for DemoConfig {
    fn default() -> Self {
        Self {
            listeners: DEFAULT_LISTENERS,
            frames: DEFAULT_FRAMES,
            loss_percent: DEFAULT_LOSS_PERCENT,
            payload_bytes: DEFAULT_PAYLOAD_BYTES,
        }
    }
}

impl DemoConfig {
    pub fn validate(&self) -> Result<(), String> {
        if self.listeners == 0 || self.listeners > MAX_LISTENERS {
            return Err(format!("listeners must be 1..={MAX_LISTENERS}"));
        }
        if self.frames == 0 || self.frames > MAX_FRAMES {
            return Err(format!("frames must be 1..={MAX_FRAMES}"));
        }
        if self.loss_percent > 100 {
            return Err("loss must be 0..=100 percent".to_string());
        }
        if self.payload_bytes == 0 || self.payload_bytes > MediaHeader::MAX_PAYLOAD_LENGTH {
            return Err(format!(
                "payload must be 1..={} bytes",
                MediaHeader::MAX_PAYLOAD_LENGTH
            ));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ListenerDemoStats {
    pub index: usize,
    pub port: u16,
    pub delivered: u64,
    pub lost: u64,
    pub authenticated: u64,
    pub auth_failed: u64,
    pub emitted: u64,
    pub plc_frames: u64,
    pub decoded_frames: u64,
    pub target_frames: usize,
    pub jitter_ms: f64,
    pub buffered_frames: usize,
}

#[derive(Debug, Clone, PartialEq)]
pub struct DemoReport {
    pub config: DemoConfig,
    pub host_sent_frames: u64,
    pub host_sent_datagrams: u64,
    pub host_failed: u64,
    pub host_bytes: u64,
    pub listeners: Vec<ListenerDemoStats>,
}

impl DemoReport {
    pub fn ok(&self) -> bool {
        self.host_failed == 0
            && self.host_sent_frames == self.config.frames as u64
            && self
                .listeners
                .iter()
                .all(|l| l.auth_failed == 0 && l.emitted == self.config.frames as u64)
    }

    pub fn total_delivered(&self) -> u64 {
        self.listeners.iter().map(|l| l.delivered).sum()
    }
    pub fn total_lost(&self) -> u64 {
        self.listeners.iter().map(|l| l.lost).sum()
    }
    pub fn total_authenticated(&self) -> u64 {
        self.listeners.iter().map(|l| l.authenticated).sum()
    }
    pub fn total_auth_failed(&self) -> u64 {
        self.listeners.iter().map(|l| l.auth_failed).sum()
    }
    pub fn total_plc_frames(&self) -> u64 {
        self.listeners.iter().map(|l| l.plc_frames).sum()
    }
    pub fn total_emitted(&self) -> u64 {
        self.listeners.iter().map(|l| l.emitted).sum()
    }
}

fn listener_secret(index: usize) -> Vec<u8> {
    (0..32u32)
        .map(|b| (b.wrapping_mul(13).wrapping_add(index as u32 * 29 + 7) & 0xFF) as u8)
        .collect()
}

/// Deterministic simulated network loss: never drop the first three frames (so playout can start at
/// sequence 0) and drop roughly `loss_percent` of the remaining frames, independently per listener.
fn is_simulated_loss(sequence: u32, listener_index: usize, loss_percent: u32) -> bool {
    if loss_percent == 0 || sequence < 3 {
        return false;
    }
    ((sequence as u64 * 37 + listener_index as u64 * 17) % 100) < loss_percent as u64
}

pub fn run_demo(config: DemoConfig) -> Result<DemoReport, String> {
    config.validate()?;
    let frames = config.frames;
    let payload_bytes = config.payload_bytes;

    // Bind N real UDP loopback sockets and define one fan-out target per listener.
    let mut listener_sockets: Vec<UdpSocket> = Vec::with_capacity(config.listeners);
    let mut targets: Vec<MediaFanOutTarget> = Vec::with_capacity(config.listeners);
    let mut secrets: Vec<Vec<u8>> = Vec::with_capacity(config.listeners);
    let mut sessions: Vec<u32> = Vec::with_capacity(config.listeners);
    for index in 0..config.listeners {
        let socket = UdpSocket::bind(("127.0.0.1", 0))
            .map_err(|err| format!("bind listener {index}: {err}"))?;
        socket
            .set_nonblocking(true)
            .map_err(|err| format!("set_nonblocking listener {index}: {err}"))?;
        let endpoint: SocketAddr = socket
            .local_addr()
            .map_err(|err| format!("listener {index} local_addr: {err}"))?;
        let secret = listener_secret(index);
        let session_id = SESSION_BASE.wrapping_add(index as u32);
        let target = MediaFanOutTarget::new(endpoint, &secret, session_id)
            .map_err(|err| err.to_string())?
            .with_name(format!("listener-{index}"))
            .with_stream_id(1 + index as u16);
        targets.push(target);
        secrets.push(secret);
        sessions.push(session_id);
        listener_sockets.push(socket);
    }

    let host_socket =
        UdpSocket::bind(("127.0.0.1", 0)).map_err(|err| format!("bind host socket: {err}"))?;
    let fanout = MediaFanOut::new(targets, move |datagram, endpoint| {
        host_socket
            .send_to(datagram, endpoint)
            .map(|_| ())
            .map_err(|err| io::Error::new(err.kind(), err.to_string()))
    })
    .map_err(|err| err.to_string())?;

    let mut payload: Vec<u8> = vec![0u8; payload_bytes];
    let mut datagram_buf: Vec<u8> = vec![0u8; 20 + payload_bytes + 16 + 64];
    let template = MediaHeader::new(
        PacketType::Audio,
        MediaFlags::NONE,
        CodecId::Opus,
        FrameDuration::Ms10,
        payload_bytes as u16,
        0,
        0,
        0,
        0,
        0,
    );

    let mut host_sent_frames = 0u64;
    let mut host_sent_datagrams = 0u64;
    let mut host_failed = 0u64;
    let mut host_bytes = 0u64;
    for sequence in 0..frames {
        for (byte_index, byte) in payload.iter_mut().enumerate() {
            *byte = ((sequence * 31 + byte_index * 7 + 3) & 0xFF) as u8;
        }
        let result = fanout
            .send_into(&template, &payload, &mut datagram_buf)
            .map_err(|err| err.to_string())?;
        host_sent_frames += 1;
        host_sent_datagrams += result.succeeded as u64;
        host_failed += result.failed as u64;
        host_bytes += result.bytes;
    }

    let mut listener_reports = Vec::with_capacity(config.listeners);
    for index in 0..config.listeners {
        let socket = &listener_sockets[index];
        // Collect real UDP datagrams from loopback. 240 * ~200 B fits comfortably in the default socket buffer.
        let mut datagrams: Vec<Vec<u8>> = Vec::with_capacity(frames);
        let deadline = Instant::now() + Duration::from_secs(2);
        let mut recv_buf = [0u8; 2048];
        while datagrams.len() < frames && Instant::now() < deadline {
            match socket.recv_from(&mut recv_buf) {
                Ok((len, _source)) => datagrams.push(recv_buf[..len].to_vec()),
                Err(err) if err.kind() == io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(1));
                }
                Err(err) => return Err(format!("listener {index} recv: {err}")),
            }
        }

        let mut receiver = MediaProtector::create_from_session_secret(
            &secrets[index],
            sessions[index],
            "receiver",
            "host",
        )
        .map_err(|err| format!("listener {index} receiver protector: {err}"))?;
        let mut jitter = JitterBuffer::new(JitterBufferOptions::default());
        let mut plaintext = vec![0u8; payload_bytes];
        let mut delivered = 0u64;
        let mut lost = 0u64;
        let mut authenticated = 0u64;
        let mut auth_failed = 0u64;
        for datagram in datagrams {
            delivered += 1;
            let sequence_hint = MediaHeader::parse(&datagram[..datagram.len().min(20)])
                .ok()
                .map(|header| header.sequence);
            let simulated_drop = sequence_hint
                .map(|sequence| is_simulated_loss(sequence, index, config.loss_percent))
                .unwrap_or(false);
            if simulated_drop {
                lost += 1;
                continue;
            }
            match receiver.open_into(&datagram, &mut plaintext) {
                Ok(header) => {
                    authenticated += 1;
                    let sequence = header.sequence;
                    let arrival_ms = sequence as f64 * 10.0
                        + ((sequence as u64 * 7 + index as u64 * 5) % 5) as f64;
                    jitter.offer(
                        sequence,
                        header.timestamp,
                        header.flags.bits(),
                        &plaintext[..header.payload_length as usize],
                        arrival_ms,
                    );
                }
                Err(_) => auth_failed += 1,
            }
        }

        // Synthetic clock: advance 1 ms per step and play out until all `frames` sequence slots were emitted.
        let mut now_ms = 0.0f64;
        let max_now_ms = (frames as f64 + 10.0) * 10.0 + 200.0;
        let mut emitted = 0u64;
        let mut plc_frames = 0u64;
        let mut decoded_frames = 0u64;
        while emitted < frames as u64 && now_ms <= max_now_ms {
            while let Some(frame) = jitter.try_pop(now_ms) {
                if frame.is_plc {
                    plc_frames += 1;
                } else {
                    decoded_frames += 1;
                }
                emitted += 1;
                if emitted >= frames as u64 {
                    break;
                }
            }
            now_ms += 1.0;
        }
        let jitter_stats = jitter.stats();
        listener_reports.push(ListenerDemoStats {
            index,
            port: socket
                .local_addr()
                .map_err(|err| format!("listener {index} local_addr: {err}"))?
                .port(),
            delivered,
            lost,
            authenticated,
            auth_failed,
            emitted,
            plc_frames,
            decoded_frames,
            target_frames: jitter_stats.target_frames,
            jitter_ms: jitter_stats.jitter_ms,
            buffered_frames: jitter_stats.buffered_frames,
        });
    }

    Ok(DemoReport {
        config,
        host_sent_frames,
        host_sent_datagrams,
        host_failed,
        host_bytes,
        listeners: listener_reports,
    })
}
