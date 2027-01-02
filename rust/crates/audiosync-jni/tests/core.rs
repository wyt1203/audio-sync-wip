use audiosync_core::{
    stats_index, ReceiverCore, FRAME_KIND_OPUS, FRAME_KIND_PLC, TRAILING_PLC_LIMIT,
};
use audiosync_crypto::MediaProtector;
use audiosync_proto::{CodecId, FrameDuration, MediaFlags, MediaHeader, PacketType};
use std::net::{SocketAddr, UdpSocket};
use std::thread;
use std::time::{Duration, Instant};

const SESSION: u32 = 0x4153_594E;
const TEST_SECRET: [u8; 32] = [
    0x10, 0x21, 0x32, 0x43, 0x54, 0x65, 0x76, 0x87, 0x98, 0xA9, 0xBA, 0xCB, 0xDC, 0xED, 0xFE, 0x0F,
    0x1F, 0x2E, 0x3D, 0x4C, 0x5B, 0x6A, 0x79, 0x88, 0x97, 0xA6, 0xB5, 0xC4, 0xD3, 0xE2, 0xF1, 0x00,
];
const OTHER_SECRET: [u8; 32] = [0x77; 32];
const LOSSES: [u32; 3] = [10, 11, 50];
const FRAME_COUNT: u32 = 100;

fn host_sender(secret: &[u8], session: u32) -> MediaProtector {
    MediaProtector::create_from_session_secret(secret, session, "host", "receiver")
        .expect("host protector")
}

fn audio_header(sequence: u32, payload_len: usize, session: u32) -> MediaHeader {
    MediaHeader::new(
        PacketType::Audio,
        MediaFlags::NONE,
        CodecId::Opus,
        FrameDuration::Ms10,
        payload_len as u16,
        session,
        1,
        1,
        sequence,
        sequence.wrapping_mul(480),
    )
}

fn payload_for(sequence: u32) -> Vec<u8> {
    let len = 16 + (sequence as usize % 37);
    let mut payload = Vec::with_capacity(len);
    payload.push(0xF8);
    for index in 1..len {
        payload.push(((sequence as usize).wrapping_mul(31).wrapping_add(index) & 0xFF) as u8);
    }
    payload
}

fn send_datagram(socket: &UdpSocket, target: SocketAddr, datagram: &[u8]) {
    let sent = socket.send_to(datagram, target).expect("send datagram");
    assert_eq!(sent, datagram.len());
}

fn send_audio(
    socket: &UdpSocket,
    target: SocketAddr,
    protector: &MediaProtector,
    session: u32,
    sequence: u32,
) -> Vec<u8> {
    let payload = payload_for(sequence);
    let datagram = protector
        .seal(&audio_header(sequence, payload.len(), session), &payload)
        .expect("seal");
    send_datagram(socket, target, &datagram);
    datagram
}

fn wait_until(mut condition: impl FnMut() -> bool, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    loop {
        if condition() {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        thread::sleep(Duration::from_millis(2));
    }
}

fn expected_opus_frame(sequence: u32) -> Vec<u8> {
    let mut expected = vec![FRAME_KIND_OPUS];
    expected.extend_from_slice(&payload_for(sequence));
    expected
}

/// Polls until at least min_frames were collected and the queue then stays empty for two
/// consecutive 50 ms polls (trailing PLC drain finished), or until the deadline.
fn collect_until_drained(
    core: &ReceiverCore,
    min_frames: usize,
    deadline: Instant,
) -> Vec<Vec<u8>> {
    let mut frames = Vec::new();
    let mut idle_polls = 0usize;
    while Instant::now() < deadline {
        match core.poll_frame(Duration::from_millis(50)) {
            Some(frame) => {
                frames.push(frame);
                idle_polls = 0;
            }
            None => {
                if frames.len() >= min_frames {
                    idle_polls += 1;
                    if idle_polls >= 2 {
                        break;
                    }
                }
            }
        }
    }
    frames
}

#[test]
fn receives_opus_in_order_and_emits_plc_for_losses_with_trailing_cap() {
    let core = ReceiverCore::start(&TEST_SECRET, SESSION, 0).expect("start receiver");
    let port = core.local_port();
    assert_ne!(port, 0, "ephemeral port must be reported");
    let target = SocketAddr::from(([127, 0, 0, 1], port));
    let sender_socket = UdpSocket::bind("127.0.0.1:0").expect("bind sender");
    let sender = host_sender(&TEST_SECRET, SESSION);

    for sequence in 0..FRAME_COUNT {
        if LOSSES.contains(&sequence) {
            continue;
        }
        send_audio(&sender_socket, target, &sender, SESSION, sequence);
    }

    let deadline = Instant::now() + Duration::from_secs(10);
    let frames = collect_until_drained(&core, FRAME_COUNT as usize, deadline);

    // 97 real frames + 3 PLC frames for the missing sequences, followed by exactly 10 trailing PLC.
    let expected_total = FRAME_COUNT as usize + TRAILING_PLC_LIMIT as usize;
    assert_eq!(frames.len(), expected_total, "unexpected frame count");
    for sequence in 0..FRAME_COUNT {
        let frame = &frames[sequence as usize];
        if LOSSES.contains(&sequence) {
            assert_eq!(
                frame,
                &vec![FRAME_KIND_PLC],
                "sequence {sequence} must be PLC"
            );
        } else {
            assert_eq!(
                frame,
                &expected_opus_frame(sequence),
                "sequence {sequence} payload mismatch"
            );
        }
    }
    for (offset, frame) in frames[FRAME_COUNT as usize..].iter().enumerate() {
        assert_eq!(
            frame,
            &vec![FRAME_KIND_PLC],
            "trailing frame {offset} must be PLC"
        );
    }

    let stats = core.stats();
    assert_eq!(stats[stats_index::DATAGRAMS], 97);
    assert_eq!(stats[stats_index::AUTHENTICATED], 97);
    assert_eq!(stats[stats_index::AUTH_FAILED], 0);
    assert_eq!(stats[stats_index::AUDIO_PACKETS], 97);
    assert_eq!(stats[stats_index::EMITTED], expected_total as u64);
    assert_eq!(
        stats[stats_index::PLC_FRAMES],
        (LOSSES.len() + TRAILING_PLC_LIMIT as usize) as u64
    );
    assert_eq!(stats[stats_index::BUFFERED], 0);
    assert!(
        (2..=12).contains(&stats[stats_index::TARGET]),
        "jitter target out of range: {}",
        stats[stats_index::TARGET]
    );
    assert_eq!(core.dropped_frames(), 0);

    core.stop();
    assert!(core.poll_frame(Duration::from_millis(0)).is_none());
}

#[test]
fn stream_end_emits_exactly_ten_trailing_plc_frames() {
    let core = ReceiverCore::start(&TEST_SECRET, SESSION, 0).expect("start receiver");
    let target = SocketAddr::from(([127, 0, 0, 1], core.local_port()));
    let sender_socket = UdpSocket::bind("127.0.0.1:0").expect("bind sender");
    let sender = host_sender(&TEST_SECRET, SESSION);
    for sequence in 0..5u32 {
        send_audio(&sender_socket, target, &sender, SESSION, sequence);
    }

    let deadline = Instant::now() + Duration::from_secs(5);
    let frames = collect_until_drained(&core, 5, deadline);
    assert_eq!(frames.len(), 5 + TRAILING_PLC_LIMIT as usize);
    for sequence in 0..5u32 {
        assert_eq!(frames[sequence as usize], expected_opus_frame(sequence));
    }
    for frame in &frames[5..] {
        assert_eq!(frame, &vec![FRAME_KIND_PLC]);
    }

    // After the trailing drain the queue stays empty: no endless PLC generation.
    assert!(core.poll_frame(Duration::from_millis(120)).is_none());
    let stats = core.stats();
    assert_eq!(stats[stats_index::AUDIO_PACKETS], 5);
    assert_eq!(stats[stats_index::EMITTED], 5 + TRAILING_PLC_LIMIT as u64);
    assert_eq!(stats[stats_index::PLC_FRAMES], TRAILING_PLC_LIMIT as u64);
    core.stop();
}

#[test]
fn reordered_datagrams_are_played_in_sequence_order() {
    let core = ReceiverCore::start(&TEST_SECRET, SESSION, 0).expect("start receiver");
    let target = SocketAddr::from(([127, 0, 0, 1], core.local_port()));
    let sender_socket = UdpSocket::bind("127.0.0.1:0").expect("bind sender");
    let sender = host_sender(&TEST_SECRET, SESSION);
    for sequence in [0u32, 2, 1, 4, 5, 3] {
        send_audio(&sender_socket, target, &sender, SESSION, sequence);
    }

    let deadline = Instant::now() + Duration::from_secs(5);
    let frames = collect_until_drained(&core, 6, deadline);
    assert_eq!(frames.len(), 6 + TRAILING_PLC_LIMIT as usize);
    for sequence in 0..6u32 {
        assert_eq!(frames[sequence as usize], expected_opus_frame(sequence));
    }
    let stats = core.stats();
    assert_eq!(stats[stats_index::AUDIO_PACKETS], 6);
    assert_eq!(stats[stats_index::AUTH_FAILED], 0);
    assert_eq!(stats[stats_index::EMITTED], 6 + TRAILING_PLC_LIMIT as u64);
    core.stop();
}

#[test]
fn wrong_key_tampered_and_replayed_datagrams_are_rejected_without_frames() {
    let core = ReceiverCore::start(&TEST_SECRET, SESSION, 0).expect("start receiver");
    let target = SocketAddr::from(([127, 0, 0, 1], core.local_port()));
    let sender_socket = UdpSocket::bind("127.0.0.1:0").expect("bind sender");

    let wrong_key = host_sender(&OTHER_SECRET, SESSION);
    for sequence in 0..3u32 {
        send_audio(&sender_socket, target, &wrong_key, SESSION, sequence);
    }
    let wrong_session = host_sender(&TEST_SECRET, SESSION + 1);
    send_audio(&sender_socket, target, &wrong_session, SESSION + 1, 0);
    let sender = host_sender(&TEST_SECRET, SESSION);
    let payload = payload_for(0);
    let mut tampered = sender
        .seal(&audio_header(0, payload.len(), SESSION), &payload)
        .expect("seal");
    let last = tampered.len() - 1;
    tampered[last] ^= 0x01;
    send_datagram(&sender_socket, target, &tampered);
    send_datagram(&sender_socket, target, &[0u8; 8]);

    assert!(wait_until(
        || core.stats()[stats_index::AUTH_FAILED] == 6,
        Duration::from_secs(3)
    ));
    let stats = core.stats();
    assert_eq!(stats[stats_index::DATAGRAMS], 6);
    assert_eq!(stats[stats_index::AUTHENTICATED], 0);
    assert_eq!(stats[stats_index::AUTH_FAILED], 6);
    assert_eq!(stats[stats_index::AUDIO_PACKETS], 0);
    assert_eq!(stats[stats_index::EMITTED], 0);
    assert_eq!(stats[stats_index::PLC_FRAMES], 0);
    assert!(core.poll_frame(Duration::from_millis(150)).is_none());

    // A valid packet still gets through after the failures; its duplicate hits the replay window.
    let valid = send_audio(&sender_socket, target, &sender, SESSION, 0);
    send_datagram(&sender_socket, target, &valid);
    assert!(wait_until(
        || {
            let stats = core.stats();
            stats[stats_index::AUTHENTICATED] == 1 && stats[stats_index::AUTH_FAILED] == 7
        },
        Duration::from_secs(3)
    ));
    let stats = core.stats();
    assert_eq!(stats[stats_index::DATAGRAMS], 8);
    assert_eq!(stats[stats_index::AUTHENTICATED], 1);
    assert_eq!(stats[stats_index::AUTH_FAILED], 7);
    assert_eq!(stats[stats_index::AUDIO_PACKETS], 1);
    let deadline = Instant::now() + Duration::from_secs(3);
    let frame = loop {
        match core.poll_frame(Duration::from_millis(50)) {
            Some(frame) => break frame,
            None => assert!(Instant::now() < deadline, "valid packet produced no frame"),
        }
    };
    assert_eq!(frame, expected_opus_frame(0));
    core.stop();
}

#[test]
fn stop_is_idempotent_poll_returns_none_and_drop_releases_port() {
    let core = ReceiverCore::start(&TEST_SECRET, SESSION, 0).expect("start receiver");
    let port = core.local_port();
    assert_ne!(port, 0);
    assert!(core.poll_frame(Duration::from_millis(0)).is_none());
    core.stop();
    core.stop();
    let started = Instant::now();
    assert!(core.poll_frame(Duration::from_millis(200)).is_none());
    assert!(
        started.elapsed() < Duration::from_millis(150),
        "poll after stop must return promptly"
    );
    assert_eq!(core.local_port(), port);
    assert_eq!(core.stats(), [0, 0, 0, 0, 0, 0, 0, 3]);
    drop(core);

    // Drop joins the threads and closes the socket, so the same port can be bound again.
    let rebound = ReceiverCore::start(&TEST_SECRET, SESSION, port).expect("rebind released port");
    assert_eq!(rebound.local_port(), port);
    rebound.stop();
}

#[test]
fn invalid_secrets_and_busy_ports_are_rejected() {
    let empty = ReceiverCore::start(&[], SESSION, 0);
    assert!(empty.is_err(), "empty secret must be rejected");
    let short = ReceiverCore::start(&[0u8; 15], SESSION, 0);
    let message = short.err().expect("15-byte secret must be rejected");
    assert!(
        message.contains("at least 16"),
        "unexpected message: {message}"
    );

    let minimum = ReceiverCore::start(&[0x33u8; 16], SESSION, 0).expect("16-byte secret is valid");
    assert_ne!(minimum.local_port(), 0);
    minimum.stop();

    let blocker = UdpSocket::bind("0.0.0.0:0").expect("bind blocker");
    let busy_port = blocker.local_addr().expect("blocker addr").port();
    let busy = ReceiverCore::start(&TEST_SECRET, SESSION, busy_port);
    assert!(busy.is_err(), "binding an in-use UDP port must fail");
    drop(blocker);
}
