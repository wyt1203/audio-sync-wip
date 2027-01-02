//! Real audio CLI path: Opus + WAV + WASAPI host/listen and the in-process audio selftest.

use std::io;
use std::net::{SocketAddr, UdpSocket};
use std::path::PathBuf;
use std::thread;
use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};

use audiosync_audio::opus::{OpusDecoder, OpusEncoder};
use audiosync_audio::wasapi::{DevicePlayer, LoopbackCapture};
use audiosync_audio::wav::{encode_wav_bytes, read_wav, read_wav_bytes, WavWriter};
use audiosync_audio::{FRAME_INTERLEAVED_SAMPLES, FRAME_SAMPLES_PER_CHANNEL};
use audiosync_crypto::MediaProtector;
use audiosync_jitter::JitterBuffer;
use audiosync_media::{MediaFanOut, MediaFanOutTarget, MediaFanOutTargetStats};
use audiosync_proto::{CodecId, FrameDuration, MediaFlags, MediaHeader, PacketType};

pub const SESSION_ID: u32 = 0x4153_594E;
pub const DEFAULT_PASSPHRASE: &str = "audiosync-demo-passphrase";
pub const DEFAULT_BITRATE: i32 = 96_000;
pub const TRAILING_PLC_LIMIT: u32 = 10; // 100 ms of trailing concealment once the buffer is empty

pub fn derive_secret(passphrase: &str) -> [u8; 32] {
    let digest = Sha256::digest(passphrase.as_bytes());
    let mut secret = [0u8; 32];
    secret.copy_from_slice(&digest);
    secret
}

fn audio_header_template() -> MediaHeader {
    // MediaFanOut overrides payload_length/session/pipeline/stream/sequence/timestamp per target.
    MediaHeader::new(
        PacketType::Audio,
        MediaFlags::NONE,
        CodecId::Opus,
        FrameDuration::Ms10,
        0,
        0,
        0,
        0,
        0,
        0,
    )
}

/// Sleeps until `deadline`; sleeps for coarse waits and spins for the final 1.5 ms (10 ms pacing).
pub fn precise_wait_until(deadline: Instant) {
    loop {
        let now = Instant::now();
        if now >= deadline {
            return;
        }
        let remaining = deadline - now;
        if remaining > Duration::from_micros(1500) {
            thread::sleep(remaining - Duration::from_micros(1000));
        } else {
            std::hint::spin_loop();
        }
    }
}

#[derive(Debug, Clone)]
pub enum AudioHostInput {
    Wav(PathBuf),
    Loopback,
}

#[derive(Debug, Clone)]
pub struct AudioHostConfig {
    pub input: AudioHostInput,
    pub targets: Vec<SocketAddr>,
    pub passphrase: String,
    pub bitrate: i32,
    pub seconds: Option<f64>,
}

impl AudioHostConfig {
    pub fn validate(&self) -> Result<(), String> {
        if self.targets.is_empty() {
            return Err(
                "host requires at least one receiver (--to <host:port>[,<host:port>...])"
                    .to_string(),
            );
        }
        if let Some(seconds) = self.seconds {
            if !seconds.is_finite() || seconds <= 0.0 {
                return Err("--seconds must be a positive finite number".to_string());
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone)]
pub struct AudioHostReport {
    pub sent_frames: u64,
    pub sent_datagrams: u64,
    pub failed_sends: u64,
    pub sent_bytes: u64,
    pub elapsed_ms: f64,
    pub source: String,
    pub targets: Vec<MediaFanOutTargetStats>,
}

/// Reads WAV/loopback, encodes each 10 ms frame once and fans it out to every target via MediaFanOut.
pub fn run_audio_host(config: &AudioHostConfig) -> Result<AudioHostReport, String> {
    config.validate()?;
    let secret = derive_secret(&config.passphrase);
    let mut targets = Vec::with_capacity(config.targets.len());
    for (index, endpoint) in config.targets.iter().enumerate() {
        targets.push(
            MediaFanOutTarget::new(*endpoint, &secret, SESSION_ID)
                .map_err(|err| err.to_string())?
                .with_name(format!("receiver-{}", index + 1)),
        );
    }
    run_audio_host_with_targets(&config.input, targets, config.bitrate, config.seconds, 0)
}

/// Session-aware variant: sends with caller-supplied per-target secrets/session ids (e.g. control-plane SessionGrant).
#[allow(clippy::too_many_arguments)]
pub fn run_audio_host_with_targets(
    input: &AudioHostInput,
    targets: Vec<MediaFanOutTarget>,
    bitrate: i32,
    seconds: Option<f64>,
    local_udp_port: u16,
) -> Result<AudioHostReport, String> {
    if targets.is_empty() {
        return Err("host requires at least one receiver".to_string());
    }
    if let Some(seconds) = seconds {
        if !seconds.is_finite() || seconds <= 0.0 {
            return Err("--seconds must be a positive finite number".to_string());
        }
    }
    let socket4 = UdpSocket::bind(("0.0.0.0", local_udp_port))
        .map_err(|err| format!("bind host IPv4 UDP socket: {err}"))?;
    let has_ipv6 = targets.iter().any(|target| target.endpoint().is_ipv6());
    let socket6 = if has_ipv6 {
        Some(
            UdpSocket::bind(("::", 0))
                .map_err(|err| format!("bind host IPv6 UDP socket: {err}"))?,
        )
    } else {
        None
    };
    let fanout = MediaFanOut::new(targets, move |datagram: &[u8], endpoint: SocketAddr| {
        let result = if endpoint.is_ipv4() {
            socket4.send_to(datagram, endpoint)
        } else if let Some(socket) = &socket6 {
            socket.send_to(datagram, endpoint)
        } else {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "IPv6 target without a host socket",
            ));
        };
        result
            .map(|_| ())
            .map_err(|err| io::Error::new(err.kind(), err.to_string()))
    })
    .map_err(|err| err.to_string())?;

    let encoder = OpusEncoder::with_bitrate(bitrate).map_err(|err| err.to_string())?;
    let mut datagram_buf = vec![0u8; 20 + 1200 + 16];
    let mut sent_frames = 0u64;
    let mut sent_datagrams = 0u64;
    let mut failed_sends = 0u64;
    let mut sent_bytes = 0u64;
    let start = Instant::now();
    let source_description;

    match input {
        AudioHostInput::Wav(path) => {
            source_description = format!("wav:{}", path.display());
            let samples = read_wav(path).map_err(|err| err.to_string())?;
            if samples.is_empty() {
                return Err(format!(
                    "input WAV '{}' contains no audio frames",
                    path.display()
                ));
            }
            for chunk in samples.chunks(FRAME_INTERLEAVED_SAMPLES) {
                if let Some(seconds) = seconds {
                    if sent_frames as f64 * 0.010 >= seconds {
                        break;
                    }
                }
                let mut frame = [0i16; FRAME_INTERLEAVED_SAMPLES];
                frame[..chunk.len()].copy_from_slice(chunk);
                let payload = encoder.encode(&frame).map_err(|err| err.to_string())?;
                let result = fanout
                    .send_into(&audio_header_template(), &payload, &mut datagram_buf)
                    .map_err(|err| err.to_string())?;
                sent_frames += 1;
                sent_datagrams += result.succeeded as u64;
                failed_sends += result.failed as u64;
                sent_bytes += result.bytes;
                // Real-time 10 ms pacing for WAV input.
                precise_wait_until(start + Duration::from_secs_f64(sent_frames as f64 * 0.010));
            }
        }
        AudioHostInput::Loopback => {
            source_description = "wasapi-loopback".to_string();
            let mut capture = LoopbackCapture::new().map_err(|err| err.to_string())?;
            loop {
                if let Some(seconds) = seconds {
                    if start.elapsed().as_secs_f64() >= seconds {
                        break;
                    }
                }
                let frame = if let Some(seconds) = seconds {
                    let remaining = (seconds - start.elapsed().as_secs_f64()).max(0.001);
                    match capture
                        .read_frame_timeout(Duration::from_secs_f64(remaining.min(0.05)))
                        .map_err(|err| err.to_string())?
                    {
                        Some(frame) => frame,
                        None => continue,
                    }
                } else {
                    capture.read_frame().map_err(|err| err.to_string())?
                };
                let payload = encoder.encode(&frame).map_err(|err| err.to_string())?;
                let result = fanout
                    .send_into(&audio_header_template(), &payload, &mut datagram_buf)
                    .map_err(|err| err.to_string())?;
                sent_frames += 1;
                sent_datagrams += result.succeeded as u64;
                failed_sends += result.failed as u64;
                sent_bytes += result.bytes;
            }
        }
    }

    let elapsed_ms = start.elapsed().as_secs_f64() * 1000.0;
    let target_stats = fanout.stats();
    Ok(AudioHostReport {
        sent_frames,
        sent_datagrams,
        failed_sends,
        sent_bytes,
        elapsed_ms,
        source: source_description,
        targets: target_stats,
    })
}

#[derive(Debug, Clone)]
pub enum AudioListenOutput {
    Wav(PathBuf),
    Device,
}

#[derive(Debug, Clone)]
pub struct AudioListenConfig {
    pub port: u16,
    pub passphrase: String,
    pub output: AudioListenOutput,
    pub seconds: Option<f64>,
}

impl AudioListenConfig {
    pub fn validate(&self) -> Result<(), String> {
        if let Some(seconds) = self.seconds {
            if !seconds.is_finite() || seconds <= 0.0 {
                return Err("--seconds must be a positive finite number".to_string());
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct AudioListenReport {
    pub datagrams: u64,
    pub authenticated: u64,
    pub auth_failed: u64,
    pub ignored: u64,
    pub audio_packets: u64,
    pub emitted: u64,
    pub decoded_frames: u64,
    pub plc_frames: u64,
    pub output_frames: u64,
    pub target_frames: usize,
    pub jitter_ms: f64,
    pub buffered_frames: usize,
}

pub(crate) struct AudioReceiver {
    socket: UdpSocket,
    protector: MediaProtector,
    decoder: OpusDecoder,
    jitter: JitterBuffer,
    datagrams: u64,
    authenticated: u64,
    auth_failed: u64,
    ignored: u64,
    audio_packets: u64,
    emitted: u64,
    decoded_frames: u64,
    plc_frames: u64,
    output_frames: u64,
    consecutive_plc: u32,
}

impl AudioReceiver {
    fn bind(host: &str, port: u16, secret: &[u8; 32]) -> Result<Self, String> {
        let socket = UdpSocket::bind((host, port))
            .map_err(|err| format!("bind UDP {host}:{port}: {err}"))?;
        let protector =
            MediaProtector::create_from_session_secret(secret, SESSION_ID, "receiver", "host")
                .map_err(|err| format!("receiver MediaProtector: {err}"))?;
        Self::from_bound_socket(socket, protector)
    }

    /// Wraps a pre-bound UDP socket (used by listener connect, which must report its UDP port before session creation).
    pub(crate) fn from_bound_socket(
        socket: UdpSocket,
        protector: MediaProtector,
    ) -> Result<Self, String> {
        socket
            .set_nonblocking(true)
            .map_err(|err| format!("set UDP nonblocking: {err}"))?;
        let decoder = OpusDecoder::new().map_err(|err| err.to_string())?;
        let jitter = JitterBuffer::new(Default::default());
        Ok(Self {
            socket,
            protector,
            decoder,
            jitter,
            datagrams: 0,
            authenticated: 0,
            auth_failed: 0,
            ignored: 0,
            audio_packets: 0,
            emitted: 0,
            decoded_frames: 0,
            plc_frames: 0,
            output_frames: 0,
            consecutive_plc: 0,
        })
    }

    pub(crate) fn local_port(&self) -> u16 {
        self.socket
            .local_addr()
            .map(|addr| addr.port())
            .unwrap_or(0)
    }

    /// Drains queued UDP datagrams, opens them, offers audio to the jitter buffer and emits due PCM frames.
    /// Returns the number of PCM frames written to `sink`.
    pub(crate) fn poll_into(
        &mut self,
        now_ms: f64,
        sink: &mut dyn FnMut(&[i16]) -> Result<(), String>,
    ) -> Result<usize, String> {
        let mut recv_buf = [0u8; 2048];
        let mut payload_buf = [0u8; 1200];
        loop {
            match self.socket.recv_from(&mut recv_buf) {
                Ok((len, _source)) => {
                    self.datagrams += 1;
                    match self.protector.open_into(&recv_buf[..len], &mut payload_buf) {
                        Ok(header) => {
                            self.authenticated += 1;
                            if header.packet_type != PacketType::Audio
                                || header.codec != CodecId::Opus
                                || header.frame != FrameDuration::Ms10
                            {
                                self.ignored += 1;
                                continue;
                            }
                            let payload_len = header.payload_length as usize;
                            self.audio_packets += 1;
                            self.jitter.offer(
                                header.sequence,
                                header.timestamp,
                                header.flags.bits(),
                                &payload_buf[..payload_len],
                                now_ms,
                            );
                        }
                        Err(_) => self.auth_failed += 1,
                    }
                }
                Err(err) if err.kind() == io::ErrorKind::WouldBlock => break,
                Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                Err(err) => return Err(format!("UDP receive failed: {err}")),
            }
        }

        let mut written = 0usize;
        loop {
            if self.consecutive_plc >= TRAILING_PLC_LIMIT
                && self.jitter.stats().buffered_frames == 0
            {
                break;
            }
            let Some(frame) = self.jitter.try_pop(now_ms) else {
                break;
            };
            let is_plc = frame.is_plc;
            let pcm = if is_plc {
                self.decoder.decode(None)
            } else {
                self.decoder.decode(frame.payload)
            }
            .map_err(|err| format!("Opus decode failed: {err}"))?;
            if is_plc {
                self.plc_frames += 1;
                self.consecutive_plc += 1;
            } else {
                self.decoded_frames += 1;
                self.consecutive_plc = 0;
            }
            self.emitted += 1;
            sink(&pcm)?;
            self.output_frames += FRAME_SAMPLES_PER_CHANNEL as u64;
            written += 1;
        }
        Ok(written)
    }

    pub(crate) fn report(&self) -> AudioListenReport {
        let stats = self.jitter.stats();
        AudioListenReport {
            datagrams: self.datagrams,
            authenticated: self.authenticated,
            auth_failed: self.auth_failed,
            ignored: self.ignored,
            audio_packets: self.audio_packets,
            emitted: self.emitted,
            decoded_frames: self.decoded_frames,
            plc_frames: self.plc_frames,
            output_frames: self.output_frames,
            target_frames: stats.target_frames,
            jitter_ms: stats.jitter_ms,
            buffered_frames: stats.buffered_frames,
        }
    }

    pub(crate) fn audio_packet_count(&self) -> u64 {
        self.audio_packets
    }

    /// Appends `frames` Opus PLC frames (silence if the decoder has no history yet) to the sink.
    pub(crate) fn flush_plc(
        &mut self,
        frames: usize,
        sink: &mut dyn FnMut(&[i16]) -> Result<(), String>,
    ) -> Result<(), String> {
        for _ in 0..frames {
            let pcm = self
                .decoder
                .decode(None)
                .unwrap_or_else(|_| vec![0i16; FRAME_INTERLEAVED_SAMPLES]);
            self.plc_frames += 1;
            self.emitted += 1;
            self.consecutive_plc += 1;
            sink(&pcm)?;
            self.output_frames += FRAME_SAMPLES_PER_CHANNEL as u64;
        }
        Ok(())
    }
}

fn listen_loop<F>(
    receiver: &mut AudioReceiver,
    start: Instant,
    deadline: Option<Instant>,
    mut sink: F,
) -> Result<(), String>
where
    F: FnMut(&[i16]) -> Result<(), String>,
{
    loop {
        if let Some(deadline) = deadline {
            if Instant::now() >= deadline {
                break;
            }
        }
        let now_ms = start.elapsed().as_secs_f64() * 1000.0;
        let written = receiver.poll_into(now_ms, &mut sink)?;
        if written == 0 {
            thread::sleep(Duration::from_millis(1));
        }
    }
    Ok(())
}

/// UDP receiver: opens with receiver->host keys, jitter-buffers, Opus-decodes with PLC and writes WAV or plays on device.
pub fn run_audio_listen(config: &AudioListenConfig) -> Result<AudioListenReport, String> {
    config.validate()?;
    let secret = derive_secret(&config.passphrase);
    let mut receiver = AudioReceiver::bind("0.0.0.0", config.port, &secret)?;
    let start = Instant::now();
    let deadline = config
        .seconds
        .map(|seconds| start + Duration::from_secs_f64(seconds));
    match &config.output {
        AudioListenOutput::Wav(path) => {
            let mut writer = WavWriter::create(path).map_err(|err| err.to_string())?;
            listen_loop(&mut receiver, start, deadline, |pcm| {
                writer.write_samples(pcm).map_err(|err| err.to_string())
            })?;
            writer.finish().map_err(|err| err.to_string())?;
        }
        AudioListenOutput::Device => {
            let mut player = DevicePlayer::new().map_err(|err| err.to_string())?;
            listen_loop(&mut receiver, start, deadline, |pcm| {
                player.write_frame(pcm).map_err(|err| err.to_string())
            })?;
        }
    }
    Ok(receiver.report())
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct AudioSelfTestReport {
    pub sent_frames: u64,
    pub sent_datagrams: u64,
    pub failed_sends: u64,
    pub sent_bytes: u64,
    pub datagrams: u64,
    pub authenticated: u64,
    pub auth_failed: u64,
    pub audio_packets: u64,
    pub emitted: u64,
    pub decoded_frames: u64,
    pub plc_frames: u64,
    pub output_frames: u64,
    pub duration_s: f64,
    pub rms: f64,
    pub wav_bytes: usize,
    pub wav_roundtrip_samples: usize,
    pub target_frames: usize,
    pub jitter_ms: f64,
}

fn sine_frames(frames: usize) -> Vec<i16> {
    let mut pcm = Vec::with_capacity(frames * FRAME_INTERLEAVED_SAMPLES);
    for n in 0..frames * FRAME_SAMPLES_PER_CHANNEL {
        let sample =
            ((2.0 * std::f64::consts::PI * 440.0 * n as f64 / 48_000.0).sin() * 0.25 * 32767.0)
                .round() as i16;
        pcm.push(sample);
        pcm.push(sample);
    }
    pcm
}

fn rms(samples: &[i16]) -> f64 {
    if samples.is_empty() {
        return 0.0;
    }
    let sum: f64 = samples.iter().map(|&s| (s as f64) * (s as f64)).sum();
    (sum / samples.len() as f64).sqrt()
}

struct SelfTestSenderSummary {
    sent_frames: u64,
    sent_datagrams: u64,
    failed_sends: u64,
    sent_bytes: u64,
}

/// 1 s 440 Hz 48 kHz stereo sine -> Opus -> MediaFanOut/AES-GCM -> real UDP loopback -> JitterBuffer -> decode -> validation.
pub fn run_audio_selftest() -> Result<AudioSelfTestReport, String> {
    const FRAMES: u64 = 100;
    let secret = derive_secret(DEFAULT_PASSPHRASE);
    let mut receiver = AudioReceiver::bind("127.0.0.1", 0, &secret)?;
    let receiver_port = receiver.local_port();
    let endpoint = SocketAddr::from(([127, 0, 0, 1], receiver_port));
    let host_socket = UdpSocket::bind(("127.0.0.1", 0))
        .map_err(|err| format!("bind selftest host socket: {err}"))?;
    let target =
        MediaFanOutTarget::new(endpoint, &secret, SESSION_ID).map_err(|err| err.to_string())?;
    let fanout = MediaFanOut::new(
        vec![target],
        move |datagram: &[u8], endpoint: SocketAddr| {
            host_socket
                .send_to(datagram, endpoint)
                .map(|_| ())
                .map_err(|err| io::Error::new(err.kind(), err.to_string()))
        },
    )
    .map_err(|err| err.to_string())?;
    let encoder = OpusEncoder::new().map_err(|err| err.to_string())?;
    let input = sine_frames(FRAMES as usize);

    let sender = thread::spawn(move || -> Result<SelfTestSenderSummary, String> {
        let start = Instant::now();
        let mut datagram_buf = vec![0u8; 20 + 1200 + 16];
        let mut sent_frames = 0u64;
        let mut sent_datagrams = 0u64;
        let mut failed_sends = 0u64;
        let mut sent_bytes = 0u64;
        for frame in input.as_chunks::<FRAME_INTERLEAVED_SAMPLES>().0 {
            let payload = encoder.encode(frame).map_err(|err| err.to_string())?;
            let result = fanout
                .send_into(&audio_header_template(), &payload, &mut datagram_buf)
                .map_err(|err| err.to_string())?;
            sent_frames += 1;
            sent_datagrams += result.succeeded as u64;
            failed_sends += result.failed as u64;
            sent_bytes += result.bytes;
            precise_wait_until(start + Duration::from_secs_f64(sent_frames as f64 * 0.010));
        }
        Ok(SelfTestSenderSummary {
            sent_frames,
            sent_datagrams,
            failed_sends,
            sent_bytes,
        })
    });

    let start = Instant::now();
    let deadline = start + Duration::from_secs(5);
    let mut received = Vec::new();
    loop {
        if receiver.emitted >= FRAMES || Instant::now() >= deadline {
            break;
        }
        let now_ms = start.elapsed().as_secs_f64() * 1000.0;
        let written = receiver.poll_into(now_ms, &mut |pcm: &[i16]| {
            received.extend_from_slice(pcm);
            Ok(())
        })?;
        if written == 0 {
            thread::sleep(Duration::from_millis(1));
        }
    }
    let sender_summary = sender
        .join()
        .map_err(|_| "selftest sender thread panicked".to_string())??;
    let listen = receiver.report();
    let received_rms = rms(&received);
    let output_frames = listed_frames(&received);
    let duration_s = output_frames as f64 / 48_000.0;
    let wav = encode_wav_bytes(&received).map_err(|err| err.to_string())?;
    let wav_roundtrip_samples = read_wav_bytes(&wav).map_err(|err| err.to_string())?.len();

    let passed = sender_summary.sent_frames == FRAMES
        && sender_summary.sent_datagrams == FRAMES
        && sender_summary.failed_sends == 0
        && listen.auth_failed == 0
        && listen.authenticated == FRAMES
        && listen.audio_packets == FRAMES
        && listen.emitted == FRAMES
        && listen.decoded_frames >= 95
        && listen.plc_frames <= 5
        && output_frames == FRAMES * FRAME_SAMPLES_PER_CHANNEL as u64
        && (duration_s - 1.0).abs() <= 0.05
        && received_rms > 1000.0
        && wav_roundtrip_samples == received.len();
    if !passed {
        return Err(format!(
            "audio selftest validation failed: sent_frames={} sent_datagrams={} failed_sends={} authenticated={} auth_failed={} emitted={} decoded_frames={} plc_frames={} output_frames={} duration_s={:.3} rms={:.1} wav_roundtrip_samples={} received_samples={}",
            sender_summary.sent_frames, sender_summary.sent_datagrams, sender_summary.failed_sends, listen.authenticated, listen.auth_failed, listen.emitted, listen.decoded_frames, listen.plc_frames, output_frames, duration_s, received_rms, wav_roundtrip_samples, received.len()
        ));
    }
    Ok(AudioSelfTestReport {
        sent_frames: sender_summary.sent_frames,
        sent_datagrams: sender_summary.sent_datagrams,
        failed_sends: sender_summary.failed_sends,
        sent_bytes: sender_summary.sent_bytes,
        datagrams: listen.datagrams,
        authenticated: listen.authenticated,
        auth_failed: listen.auth_failed,
        audio_packets: listen.audio_packets,
        emitted: listen.emitted,
        decoded_frames: listen.decoded_frames,
        plc_frames: listen.plc_frames,
        output_frames,
        duration_s,
        rms: received_rms,
        wav_bytes: wav.len(),
        wav_roundtrip_samples,
        target_frames: listen.target_frames,
        jitter_ms: listen.jitter_ms,
    })
}

fn listed_frames(samples: &[i16]) -> u64 {
    (samples.len() / 2) as u64
}
