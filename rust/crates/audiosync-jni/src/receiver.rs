//! Host-testable native receiver core: UDP -> AES-256-GCM/replay -> jitter buffer -> frame queue.

use std::collections::VecDeque;
use std::io::ErrorKind;
use std::net::UdpSocket;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use audiosync_crypto::{MediaProtector, MIN_SECRET_LEN};
use audiosync_jitter::{JitterBuffer, JitterBufferOptions};
use audiosync_proto::{CodecId, FrameDuration, PacketType};

/// First byte of a polled frame carrying a raw Opus payload (0x00 || payload).
pub const FRAME_KIND_OPUS: u8 = 0x00;
/// The only byte of a polled PLC frame ([0x01]); the consumer asks its decoder for concealment.
pub const FRAME_KIND_PLC: u8 = 0x01;
/// Maximum number of frames buffered for the consumer; when full the oldest frame is dropped.
pub const MAX_QUEUED_FRAMES: usize = 256;
/// Maximum consecutive trailing PLC frames once the jitter buffer has no real audio left (100 ms).
pub const TRAILING_PLC_LIMIT: u32 = 10;
/// Playout cadence in milliseconds; matches the 10 ms Opus frame duration.
pub const FRAME_INTERVAL_MS: u64 = 10;

/// Indices of the counters returned by [ReceiverCore::stats].
pub mod stats_index {
    /// All UDP datagrams received (including malformed and unauthenticated ones).
    pub const DATAGRAMS: usize = 0;
    /// Datagrams that passed authentication and replay checks.
    pub const AUTHENTICATED: usize = 1;
    /// Datagrams rejected by authentication, replay, length or header checks.
    pub const AUTH_FAILED: usize = 2;
    /// Authenticated 10 ms Opus audio packets offered to the jitter buffer.
    pub const AUDIO_PACKETS: usize = 3;
    /// Frames produced by the playout stage into the output queue (Opus + PLC).
    pub const EMITTED: usize = 4;
    /// PLC frames produced by the playout stage (included in EMITTED).
    pub const PLC_FRAMES: usize = 5;
    /// Current number of real frames held by the jitter buffer.
    pub const BUFFERED: usize = 6;
    /// Current adaptive jitter target in 10 ms frames.
    pub const TARGET: usize = 7;
    /// Number of entries in the stats array.
    pub const COUNT: usize = 8;
}

/// UDP receive timeout used to notice the stop flag.
const RECV_POLL_TIMEOUT_MS: u64 = 10;
/// Stack buffer for one datagram (20-byte header + 1200-byte payload + 16-byte tag = 1236 max).
const DATAGRAM_BUF_LEN: usize = 2048;
/// Maximum plaintext payload accepted from the media header.
const MAX_PAYLOAD_LEN: usize = 1200;

/// One output frame already encoded for the Android MediaCodec boundary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    bytes: Vec<u8>,
}

impl Frame {
    /// Builds an Opus frame: 0x00 || payload.
    pub fn opus(payload: &[u8]) -> Self {
        let mut bytes = Vec::with_capacity(payload.len() + 1);
        bytes.push(FRAME_KIND_OPUS);
        bytes.extend_from_slice(payload);
        Self { bytes }
    }

    /// Builds a PLC frame: [0x01].
    pub fn plc() -> Self {
        Self {
            bytes: vec![FRAME_KIND_PLC],
        }
    }

    /// Kind byte: [FRAME_KIND_OPUS] or [FRAME_KIND_PLC].
    pub fn kind(&self) -> u8 {
        self.bytes.first().copied().unwrap_or(FRAME_KIND_PLC)
    }

    /// Frame bytes exactly as returned by [ReceiverCore::poll_frame].
    pub fn as_bytes(&self) -> &[u8] {
        &self.bytes
    }

    /// Consumes the frame, returning its bytes.
    pub fn into_bytes(self) -> Vec<u8> {
        self.bytes
    }
}

struct ReceiverState {
    protector: MediaProtector,
    jitter: JitterBuffer,
    consecutive_plc: u32,
}

struct Shared {
    stop: AtomicBool,
    started: Instant,
    state: Mutex<ReceiverState>,
    queue: Mutex<VecDeque<Frame>>,
    queue_cv: Condvar,
    wait_mutex: Mutex<()>,
    wait_cv: Condvar,
    datagrams: AtomicU64,
    authenticated: AtomicU64,
    auth_failed: AtomicU64,
    audio_packets: AtomicU64,
    emitted: AtomicU64,
    plc_frames: AtomicU64,
    dropped_frames: AtomicU64,
    last_error: Mutex<Option<String>>,
}

struct Threads {
    receiver: JoinHandle<()>,
    playout: JoinHandle<()>,
}

impl Shared {
    fn new(protector: MediaProtector) -> Self {
        Self {
            stop: AtomicBool::new(false),
            started: Instant::now(),
            state: Mutex::new(ReceiverState {
                protector,
                jitter: JitterBuffer::new(JitterBufferOptions::default()),
                consecutive_plc: 0,
            }),
            queue: Mutex::new(VecDeque::with_capacity(MAX_QUEUED_FRAMES)),
            queue_cv: Condvar::new(),
            wait_mutex: Mutex::new(()),
            wait_cv: Condvar::new(),
            datagrams: AtomicU64::new(0),
            authenticated: AtomicU64::new(0),
            auth_failed: AtomicU64::new(0),
            audio_packets: AtomicU64::new(0),
            emitted: AtomicU64::new(0),
            plc_frames: AtomicU64::new(0),
            dropped_frames: AtomicU64::new(0),
            last_error: Mutex::new(None),
        }
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Native receiver half of the Android app.
///
/// [ReceiverCore::start] binds 0.0.0.0:port, spawns a UDP receive thread and a 10 ms playout
/// thread, and exposes decrypted, jitter-ordered frames through [ReceiverCore::poll_frame]:
///
/// * [0x00, opus_payload...] for a real 10 ms Opus packet;
/// * [0x01] for a missing frame (PLC); the Android MediaCodec decoder performs concealment.
///
/// The receive key is derived as host -> receiver (the protector is created with
/// ("receiver", "host") because its receive key is the reverse of the supplied direction),
/// matching the host sender and the CLI/Android receivers.
///
/// Calling [ReceiverCore::stop] (or dropping the value) wakes and joins both threads; afterwards
/// [ReceiverCore::poll_frame] returns None immediately.
pub struct ReceiverCore {
    shared: Arc<Shared>,
    local_port: u16,
    threads: Mutex<Option<Threads>>,
}

impl ReceiverCore {
    /// Starts receiving on 0.0.0.0:port (port 0 picks an ephemeral port; see [Self::local_port]).
    ///
    /// secret is the session secret (at least 16 bytes, normally the 32-byte session key) and
    /// session_id is the session id granted by the control plane.
    pub fn start(secret: &[u8], session_id: u32, port: u16) -> Result<Self, String> {
        if secret.len() < MIN_SECRET_LEN {
            return Err(format!(
                "session secret must be at least {MIN_SECRET_LEN} bytes (got {})",
                secret.len()
            ));
        }
        // MediaProtector's receive key is derived as receiver_role -> sender_role; passing
        // ("receiver", "host") therefore yields the host -> receiver key used by the host.
        let protector =
            MediaProtector::create_from_session_secret(secret, session_id, "receiver", "host")
                .map_err(|err| format!("receiver MediaProtector: {err}"))?;
        let socket = UdpSocket::bind(("0.0.0.0", port))
            .map_err(|err| format!("bind UDP 0.0.0.0:{port}: {err}"))?;
        let local_port = socket
            .local_addr()
            .map_err(|err| format!("UDP local_addr: {err}"))?
            .port();
        socket
            .set_read_timeout(Some(Duration::from_millis(RECV_POLL_TIMEOUT_MS)))
            .map_err(|err| format!("set UDP read timeout: {err}"))?;

        let shared = Arc::new(Shared::new(protector));

        let receiver_shared = Arc::clone(&shared);
        let receiver = thread::Builder::new()
            .name("audiosync-udp".to_string())
            .spawn(move || receive_loop(socket, receiver_shared))
            .map_err(|err| format!("spawn UDP receiver thread: {err}"))?;

        let playout_shared = Arc::clone(&shared);
        let playout = match thread::Builder::new()
            .name("audiosync-playout".to_string())
            .spawn(move || playout_loop(playout_shared))
        {
            Ok(handle) => handle,
            Err(err) => {
                shared.stop.store(true, Ordering::SeqCst);
                {
                    let _guard = lock(&shared.wait_mutex);
                    shared.wait_cv.notify_all();
                }
                let _ = receiver.join();
                return Err(format!("spawn playout thread: {err}"));
            }
        };

        Ok(Self {
            shared,
            local_port,
            threads: Mutex::new(Some(Threads { receiver, playout })),
        })
    }

    /// Actual UDP port bound on 0.0.0.0 (useful when start was called with port 0).
    pub fn local_port(&self) -> u16 {
        self.local_port
    }

    /// Waits up to timeout for the next frame and returns its bytes (0x00 || Opus or [0x01]).
    ///
    /// Returns None when the timeout elapses, or immediately once [Self::stop] was called.
    pub fn poll_frame(&self, timeout: Duration) -> Option<Vec<u8>> {
        if self.shared.stop.load(Ordering::Acquire) {
            return None;
        }
        let mut queue = lock(&self.shared.queue);
        let deadline = Instant::now().checked_add(timeout);
        while queue.is_empty() {
            if self.shared.stop.load(Ordering::Acquire) {
                return None;
            }
            let wait = match deadline {
                Some(deadline) => {
                    let now = Instant::now();
                    if now >= deadline {
                        return None;
                    }
                    deadline - now
                }
                // Duration too large to represent as an Instant: wait in chunks.
                None => Duration::from_secs(3600),
            };
            let (next_queue, _) = self
                .shared
                .queue_cv
                .wait_timeout(queue, wait)
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            queue = next_queue;
        }
        if self.shared.stop.load(Ordering::Acquire) {
            return None;
        }
        queue.pop_front().map(Frame::into_bytes)
    }

    /// Snapshot of the fixed-order counters:
    /// [datagrams, authenticated, authFailed, audioPackets, emitted, plcFrames, buffered, target].
    pub fn stats(&self) -> [u64; 8] {
        let (buffered, target) = {
            let state = lock(&self.shared.state);
            let jitter = state.jitter.stats();
            (jitter.buffered_frames as u64, jitter.target_frames as u64)
        };
        [
            self.shared.datagrams.load(Ordering::Relaxed),
            self.shared.authenticated.load(Ordering::Relaxed),
            self.shared.auth_failed.load(Ordering::Relaxed),
            self.shared.audio_packets.load(Ordering::Relaxed),
            self.shared.emitted.load(Ordering::Relaxed),
            self.shared.plc_frames.load(Ordering::Relaxed),
            buffered,
            target,
        ]
    }

    /// Number of produced frames dropped because the consumer queue was full (oldest dropped first).
    pub fn dropped_frames(&self) -> u64 {
        self.shared.dropped_frames.load(Ordering::Relaxed)
    }

    /// Last fatal UDP receive error observed by the receive thread, if any.
    pub fn last_error(&self) -> Option<String> {
        lock(&self.shared.last_error).clone()
    }

    /// Stops both threads and joins them. Idempotent; also called from Drop.
    pub fn stop(&self) {
        self.shared.stop.store(true, Ordering::SeqCst);
        {
            let _guard = lock(&self.shared.wait_mutex);
            self.shared.wait_cv.notify_all();
        }
        {
            let _guard = lock(&self.shared.queue);
            self.shared.queue_cv.notify_all();
        }
        // Hold the threads mutex while joining so a concurrent second caller only returns after
        // the threads have actually exited.
        let mut threads = lock(&self.threads);
        if let Some(threads) = threads.take() {
            let _ = threads.receiver.join();
            let _ = threads.playout.join();
        }
    }
}

impl Drop for ReceiverCore {
    fn drop(&mut self) {
        self.stop();
    }
}

fn receive_loop(socket: UdpSocket, shared: Arc<Shared>) {
    let mut datagram = [0u8; DATAGRAM_BUF_LEN];
    let mut payload = [0u8; MAX_PAYLOAD_LEN];
    loop {
        if shared.stop.load(Ordering::Acquire) {
            break;
        }
        match socket.recv_from(&mut datagram) {
            Ok((len, _peer)) => {
                shared.datagrams.fetch_add(1, Ordering::Relaxed);
                let mut state = lock(&shared.state);
                let now_ms = shared.started.elapsed().as_secs_f64() * 1000.0;
                match state.protector.open_into(&datagram[..len], &mut payload) {
                    Ok(header) => {
                        shared.authenticated.fetch_add(1, Ordering::Relaxed);
                        if header.packet_type != PacketType::Audio
                            || header.codec != CodecId::Opus
                            || header.frame != FrameDuration::Ms10
                        {
                            continue;
                        }
                        let payload_len = header.payload_length as usize;
                        if payload_len > MAX_PAYLOAD_LEN {
                            continue;
                        }
                        shared.audio_packets.fetch_add(1, Ordering::Relaxed);
                        state.jitter.offer(
                            header.sequence,
                            header.timestamp,
                            header.flags.bits(),
                            &payload[..payload_len],
                            now_ms,
                        );
                    }
                    Err(_) => {
                        shared.auth_failed.fetch_add(1, Ordering::Relaxed);
                    }
                }
            }
            Err(err)
                if matches!(
                    err.kind(),
                    ErrorKind::WouldBlock | ErrorKind::TimedOut | ErrorKind::Interrupted
                ) =>
            {
                // Read timeout elapsed: loop around and re-check the stop flag.
            }
            Err(err) => {
                if shared.stop.load(Ordering::Acquire) {
                    break;
                }
                *lock(&shared.last_error) = Some(format!("UDP receive failed: {err}"));
                thread::sleep(Duration::from_millis(1));
            }
        }
    }
}

fn playout_loop(shared: Arc<Shared>) {
    let interval = Duration::from_millis(FRAME_INTERVAL_MS);
    let mut next_tick = Instant::now() + interval;
    loop {
        // Sleep until the next 10 ms tick, waking immediately when stop() is called.
        {
            let mut guard = lock(&shared.wait_mutex);
            loop {
                if shared.stop.load(Ordering::Acquire) {
                    return;
                }
                let now = Instant::now();
                if now >= next_tick {
                    break;
                }
                let (next_guard, _) = shared
                    .wait_cv
                    .wait_timeout(guard, next_tick - now)
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                guard = next_guard;
            }
        }
        if shared.stop.load(Ordering::Acquire) {
            return;
        }

        // Collect every frame whose playout deadline has been reached.
        let mut produced: Vec<Frame> = Vec::new();
        {
            let mut state = lock(&shared.state);
            let now_ms = shared.started.elapsed().as_secs_f64() * 1000.0;
            loop {
                if shared.stop.load(Ordering::Acquire) {
                    break;
                }
                // Trailing concealment: at most 10 PLC frames once no real audio is buffered.
                if state.consecutive_plc >= TRAILING_PLC_LIMIT
                    && state.jitter.stats().buffered_frames == 0
                {
                    break;
                }
                let (frame, is_plc) = {
                    let Some(popped) = state.jitter.try_pop(now_ms) else {
                        break;
                    };
                    if popped.is_plc {
                        (Frame::plc(), true)
                    } else {
                        (Frame::opus(popped.payload.unwrap_or(&[])), false)
                    }
                };
                if is_plc {
                    state.consecutive_plc = state.consecutive_plc.saturating_add(1);
                    shared.plc_frames.fetch_add(1, Ordering::Relaxed);
                } else {
                    state.consecutive_plc = 0;
                }
                shared.emitted.fetch_add(1, Ordering::Relaxed);
                produced.push(frame);
            }
        }

        enqueue_frames(&shared, produced);

        if shared.stop.load(Ordering::Acquire) {
            return;
        }

        // Advance to the next 10 ms tick. If the thread fell far behind, skip missed ticks instead
        // of bursting; due frames were already caught up by the try_pop loop above.
        next_tick += interval;
        let now = Instant::now();
        if next_tick + interval < now {
            next_tick = now + interval;
        }
    }
}

/// Pushes produced frames into the bounded consumer queue, dropping the oldest frame when full.
fn enqueue_frames(shared: &Shared, produced: Vec<Frame>) {
    if produced.is_empty() {
        return;
    }
    let mut queue = lock(&shared.queue);
    for frame in produced {
        if queue.len() >= MAX_QUEUED_FRAMES {
            queue.pop_front();
            shared.dropped_frames.fetch_add(1, Ordering::Relaxed);
        }
        queue.push_back(frame);
    }
    shared.queue_cv.notify_all();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_encoding_matches_poll_contract() {
        assert_eq!(
            Frame::opus(b"opus").into_bytes(),
            vec![0x00, b'o', b'p', b'u', b's']
        );
        assert_eq!(Frame::plc().into_bytes(), vec![0x01]);
        let empty = Frame::opus(&[]);
        assert_eq!(empty.kind(), FRAME_KIND_OPUS);
        assert_eq!(empty.as_bytes(), &[0x00]);
        assert_eq!(Frame::plc().kind(), FRAME_KIND_PLC);
        assert_eq!(Frame::plc().as_bytes().len(), 1);
    }

    #[test]
    fn stats_indices_cover_all_eight_counters() {
        assert_eq!(stats_index::COUNT, 8);
        assert_eq!(stats_index::TARGET + 1, stats_index::COUNT);
    }

    #[test]
    fn queue_is_bounded_and_drops_oldest_with_counter() {
        let protector =
            MediaProtector::create_from_session_secret(&[0x11; 32], 1, "receiver", "host")
                .expect("protector");
        let shared = Arc::new(Shared::new(protector));
        let core = ReceiverCore {
            shared: Arc::clone(&shared),
            local_port: 0,
            threads: Mutex::new(None),
        };
        let produced: Vec<Frame> = (0..300u32)
            .map(|index| Frame::opus(&[(index & 0xFF) as u8, (index >> 8) as u8]))
            .collect();
        enqueue_frames(&shared, produced);

        let dropped = 300 - MAX_QUEUED_FRAMES;
        assert_eq!(core.dropped_frames(), dropped as u64);
        let mut frames = Vec::new();
        while let Some(frame) = core.poll_frame(Duration::from_millis(0)) {
            frames.push(frame);
        }
        assert_eq!(frames.len(), MAX_QUEUED_FRAMES);
        for (offset, frame) in frames.iter().enumerate() {
            let expected_index = (dropped + offset) as u32;
            assert_eq!(
                frame,
                &Frame::opus(&[(expected_index & 0xFF) as u8, (expected_index >> 8) as u8])
                    .into_bytes()
            );
        }
        assert!(core.poll_frame(Duration::from_millis(0)).is_none());
        // Dropping the test core has no threads to join; stop() is a harmless no-op.
        core.stop();
    }
}
