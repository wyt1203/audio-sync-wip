#![forbid(unsafe_code)]
//! Per-target media fan-out aligned with `AudioSync.Core.Net.MediaFanOut`.
//!
//! The caller encodes the payload once and supplies a header template plus a reusable datagram buffer.
//! For each target this crate seals the payload with that target's own MediaProtector (host -> receiver keys),
//! session id, pipeline id, stream id, independent sequence and timestamp = sequence * samples-per-frame.
//! Sealing happens directly into the caller's `&mut [u8]` buffer (`seal_into`); the hot path allocates nothing
//! on success. A send error is recorded for that target and never blocks the other targets.
//! Each target has its own mutex guarding sequence allocation, sealing, the send callback and its counters.

use std::fmt;
use std::io;
use std::net::SocketAddr;
use std::sync::Mutex;

use audiosync_crypto::{CryptoError, MediaProtector, MIN_SECRET_LEN, TAG_SIZE};
use audiosync_proto::{MediaHeader, HEADER_SIZE};

#[derive(Debug)]
pub enum MediaError {
    SecretTooShort { len: usize, minimum: usize },
    NoTargets,
    PayloadTooLarge(usize),
    DestinationTooSmall { required: usize, actual: usize },
    Crypto(CryptoError),
}

impl fmt::Display for MediaError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::SecretTooShort { len, minimum } => {
                write!(
                    f,
                    "session secret too short: {len} bytes, minimum {minimum}"
                )
            }
            Self::NoTargets => write!(f, "at least one fan-out target is required"),
            Self::PayloadTooLarge(len) => {
                write!(
                    f,
                    "payload {len} bytes exceeds the {}-byte media limit",
                    MediaHeader::MAX_PAYLOAD_LENGTH
                )
            }
            Self::DestinationTooSmall { required, actual } => {
                write!(
                    f,
                    "datagram buffer too small: need {required} bytes, got {actual}"
                )
            }
            Self::Crypto(err) => write!(f, "crypto error: {err}"),
        }
    }
}

impl std::error::Error for MediaError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Crypto(err) => Some(err),
            _ => None,
        }
    }
}

impl From<CryptoError> for MediaError {
    fn from(value: CryptoError) -> Self {
        Self::Crypto(value)
    }
}

/// Definition of one receiver target (secret and ids are copied at construction).
#[derive(Debug, Clone)]
pub struct MediaFanOutTarget {
    endpoint: SocketAddr,
    secret: Vec<u8>,
    session_id: u32,
    initial_sequence: u32,
    name: Option<String>,
    pipeline_id: u16,
    stream_id: u16,
}

impl MediaFanOutTarget {
    pub fn new(endpoint: SocketAddr, secret: &[u8], session_id: u32) -> Result<Self, MediaError> {
        if secret.len() < MIN_SECRET_LEN {
            return Err(MediaError::SecretTooShort {
                len: secret.len(),
                minimum: MIN_SECRET_LEN,
            });
        }
        Ok(Self {
            endpoint,
            secret: secret.to_vec(),
            session_id,
            initial_sequence: 0,
            name: None,
            pipeline_id: 1,
            stream_id: 1,
        })
    }

    pub fn with_initial_sequence(mut self, initial_sequence: u32) -> Self {
        self.initial_sequence = initial_sequence;
        self
    }

    pub fn with_name(mut self, name: impl Into<String>) -> Self {
        self.name = Some(name.into());
        self
    }

    pub fn with_pipeline_id(mut self, pipeline_id: u16) -> Self {
        self.pipeline_id = pipeline_id;
        self
    }

    pub fn with_stream_id(mut self, stream_id: u16) -> Self {
        self.stream_id = stream_id;
        self
    }

    pub fn endpoint(&self) -> SocketAddr {
        self.endpoint
    }
    pub fn session_id(&self) -> u32 {
        self.session_id
    }
    pub fn initial_sequence(&self) -> u32 {
        self.initial_sequence
    }
    pub fn name(&self) -> Option<&str> {
        self.name.as_deref()
    }
    pub fn pipeline_id(&self) -> u16 {
        self.pipeline_id
    }
    pub fn stream_id(&self) -> u16 {
        self.stream_id
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MediaFanOutTargetStats {
    pub name: Option<String>,
    pub endpoint: SocketAddr,
    pub session_id: u32,
    pub pipeline_id: u16,
    pub stream_id: u16,
    pub next_sequence: u32,
    pub sent: u64,
    pub failed: u64,
    pub bytes: u64,
    pub last_error: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct MediaFanOutSendResult {
    pub targets: usize,
    pub succeeded: usize,
    pub failed: usize,
    pub bytes: u64,
}

struct TargetState {
    name: Option<String>,
    endpoint: SocketAddr,
    session_id: u32,
    pipeline_id: u16,
    stream_id: u16,
    protector: MediaProtector,
    next_sequence: u32,
    sent: u64,
    failed: u64,
    bytes: u64,
    last_error: Option<String>,
}

/// Fan-out over N targets. `send` is invoked with a sealed datagram and the target endpoint.
/// Returning `Err` marks only that target as failed; remaining targets are still processed.
pub struct MediaFanOut<F>
where
    F: Fn(&[u8], SocketAddr) -> io::Result<()> + Send + Sync,
{
    targets: Vec<Mutex<TargetState>>,
    send: F,
}

impl<F> MediaFanOut<F>
where
    F: Fn(&[u8], SocketAddr) -> io::Result<()> + Send + Sync,
{
    /// Creates the fan-out and derives each target's host->receiver MediaProtector.
    pub fn new(targets: Vec<MediaFanOutTarget>, send: F) -> Result<Self, MediaError> {
        if targets.is_empty() {
            return Err(MediaError::NoTargets);
        }
        let mut states = Vec::with_capacity(targets.len());
        for target in targets {
            let protector = MediaProtector::create_from_session_secret(
                &target.secret,
                target.session_id,
                "host",
                "receiver",
            )?;
            states.push(Mutex::new(TargetState {
                name: target.name,
                endpoint: target.endpoint,
                session_id: target.session_id,
                pipeline_id: target.pipeline_id,
                stream_id: target.stream_id,
                protector,
                next_sequence: target.initial_sequence,
                sent: 0,
                failed: 0,
                bytes: 0,
                last_error: None,
            }));
        }
        Ok(Self {
            targets: states,
            send,
        })
    }

    pub fn target_count(&self) -> usize {
        self.targets.len()
    }

    /// Seals the same payload once per target into the caller's reusable buffer and sends it.
    ///
    /// Only the template's packet_type, flags, codec and frame are used; payload_length, session_id,
    /// pipeline_id, stream_id, sequence and timestamp are set per target. Sequence advances on every
    /// attempt, including failures (the receiver observes a gap). Zero allocation on the success path.
    pub fn send_into(
        &self,
        template: &MediaHeader,
        payload: &[u8],
        datagram_buf: &mut [u8],
    ) -> Result<MediaFanOutSendResult, MediaError> {
        let payload_len = payload.len();
        if payload_len > MediaHeader::MAX_PAYLOAD_LENGTH {
            return Err(MediaError::PayloadTooLarge(payload_len));
        }
        let required = HEADER_SIZE + payload_len + TAG_SIZE;
        if datagram_buf.len() < required {
            return Err(MediaError::DestinationTooSmall {
                required,
                actual: datagram_buf.len(),
            });
        }
        let samples_per_frame = (template.frame.to_milliseconds() * 48.0).round() as u32;
        let mut result = MediaFanOutSendResult {
            targets: self.targets.len(),
            ..Default::default()
        };
        for target in &self.targets {
            let mut state = target
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let sequence = state.next_sequence;
            state.next_sequence = sequence.wrapping_add(1);
            let timestamp = sequence.wrapping_mul(samples_per_frame);
            let header = MediaHeader::new(
                template.packet_type,
                template.flags,
                template.codec,
                template.frame,
                payload_len as u16,
                state.session_id,
                state.pipeline_id,
                state.stream_id,
                sequence,
                timestamp,
            );
            let written = match state.protector.seal_into(&header, payload, datagram_buf) {
                Ok(n) => n,
                Err(err) => {
                    state.failed += 1;
                    state.last_error = Some(format!("seal: {err}"));
                    result.failed += 1;
                    continue;
                }
            };
            match (self.send)(&datagram_buf[..written], state.endpoint) {
                Ok(()) => {
                    state.sent += 1;
                    state.bytes += written as u64;
                    state.last_error = None;
                    result.succeeded += 1;
                    result.bytes += written as u64;
                }
                Err(err) => {
                    state.failed += 1;
                    state.last_error = Some(format!("send: {err}"));
                    result.failed += 1;
                }
            }
        }
        Ok(result)
    }

    /// Convenience allocating wrapper: allocates one datagram buffer per call. Use `send_into` on hot paths.
    pub fn send(
        &self,
        template: &MediaHeader,
        payload: &[u8],
    ) -> Result<MediaFanOutSendResult, MediaError> {
        if payload.len() > MediaHeader::MAX_PAYLOAD_LENGTH {
            return Err(MediaError::PayloadTooLarge(payload.len()));
        }
        let mut buf = vec![0u8; HEADER_SIZE + payload.len() + TAG_SIZE];
        self.send_into(template, payload, &mut buf)
    }

    /// Thread-safe snapshot of per-target counters (allocates; diagnostics only).
    pub fn stats(&self) -> Vec<MediaFanOutTargetStats> {
        self.targets
            .iter()
            .map(|target| {
                let state = target
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                MediaFanOutTargetStats {
                    name: state.name.clone(),
                    endpoint: state.endpoint,
                    session_id: state.session_id,
                    pipeline_id: state.pipeline_id,
                    stream_id: state.stream_id,
                    next_sequence: state.next_sequence,
                    sent: state.sent,
                    failed: state.failed,
                    bytes: state.bytes,
                    last_error: state.last_error.clone(),
                }
            })
            .collect()
    }
}
