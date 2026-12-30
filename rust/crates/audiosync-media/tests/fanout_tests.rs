use std::io;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use audiosync_crypto::MediaProtector;
use audiosync_media::{MediaError, MediaFanOut, MediaFanOutTarget};
use audiosync_proto::{CodecId, FrameDuration, MediaFlags, MediaHeader, PacketType};

type Captured = Arc<Mutex<Vec<(SocketAddr, Vec<u8>)>>>;

fn addr(port: u16) -> SocketAddr {
    SocketAddr::from(([127, 0, 0, 1], port))
}

fn secret(seed: u8) -> Vec<u8> {
    (0..32).map(|i| seed.wrapping_add(i as u8)).collect()
}

fn payload() -> Vec<u8> {
    (0..24).map(|i| i as u8).collect()
}

fn template(frame: FrameDuration) -> MediaHeader {
    MediaHeader::new(
        PacketType::Audio,
        MediaFlags::FEC,
        CodecId::Opus,
        frame,
        0,
        0,
        0,
        0,
        0,
        0,
    )
}

#[test]
fn three_targets_use_independent_keys_sessions_streams_and_sequences() {
    let secrets = [secret(1), secret(40), secret(80)];
    let sessions = [0x1111_1111u32, 0x2222_2222, 0x3333_3333];
    let initials = [5u32, 100, 1000];
    let pipelines = [1u16, 2, 3];
    let streams = [10u16, 20, 30];
    let targets = vec![
        MediaFanOutTarget::new(addr(10001), &secrets[0], sessions[0])
            .unwrap()
            .with_initial_sequence(initials[0])
            .with_name("a")
            .with_pipeline_id(pipelines[0])
            .with_stream_id(streams[0]),
        MediaFanOutTarget::new(addr(10002), &secrets[1], sessions[1])
            .unwrap()
            .with_initial_sequence(initials[1])
            .with_name("b")
            .with_pipeline_id(pipelines[1])
            .with_stream_id(streams[1]),
        MediaFanOutTarget::new(addr(10003), &secrets[2], sessions[2])
            .unwrap()
            .with_initial_sequence(initials[2])
            .with_name("c")
            .with_pipeline_id(pipelines[2])
            .with_stream_id(streams[2]),
    ];
    let captured: Captured = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&captured);
    let fanout = MediaFanOut::new(targets, move |datagram, endpoint| {
        sink.lock().unwrap().push((endpoint, datagram.to_vec()));
        Ok(())
    })
    .unwrap();
    let payload = payload();
    let mut buf = [0u8; 2048];
    let first = fanout
        .send_into(&template(FrameDuration::Ms10), &payload, &mut buf)
        .unwrap();
    let second = fanout
        .send_into(&template(FrameDuration::Ms10), &payload, &mut buf)
        .unwrap();
    assert_eq!((first.targets, first.succeeded, first.failed), (3, 3, 0));
    assert_eq!(second.succeeded, 3);
    assert_eq!(first.bytes, second.bytes);

    let stats = fanout.stats();
    assert_eq!(stats.len(), 3);
    let captured = captured.lock().unwrap();
    for i in 0..3 {
        let datagrams: Vec<&Vec<u8>> = captured
            .iter()
            .filter(|(e, _)| *e == addr(10001 + i as u16))
            .map(|(_, d)| d)
            .collect();
        assert_eq!(datagrams.len(), 2);
        assert_eq!(stats[i].name.as_deref(), Some(["a", "b", "c"][i]));
        assert_eq!(stats[i].session_id, sessions[i]);
        assert_eq!(stats[i].pipeline_id, pipelines[i]);
        assert_eq!(stats[i].stream_id, streams[i]);
        assert_eq!(stats[i].sent, 2);
        assert_eq!(stats[i].failed, 0);
        assert_eq!(stats[i].next_sequence, initials[i] + 2);
        assert_eq!(
            stats[i].bytes,
            datagrams.iter().map(|d| d.len() as u64).sum::<u64>()
        );

        let mut receiver = MediaProtector::create_from_session_secret(
            &secrets[i],
            sessions[i],
            "receiver",
            "host",
        )
        .unwrap();
        let mut wrong_secret = MediaProtector::create_from_session_secret(
            &secret(200 + i as u8),
            sessions[i],
            "receiver",
            "host",
        )
        .unwrap();
        let mut wrong_role = MediaProtector::create_from_session_secret(
            &secrets[i],
            sessions[i],
            "host",
            "receiver",
        )
        .unwrap();
        for (frame, datagram) in datagrams.iter().enumerate() {
            assert!(wrong_secret.open_into(datagram, &mut [0u8; 256]).is_err());
            assert!(wrong_role.open_into(datagram, &mut [0u8; 256]).is_err());
            let mut plain = [0u8; 256];
            let header = receiver
                .open_into(datagram, &mut plain)
                .expect("decrypt with receiver keys");
            assert_eq!(&plain[..header.payload_length as usize], payload.as_slice());
            assert_eq!(header.packet_type, PacketType::Audio);
            assert_eq!(header.flags, MediaFlags::FEC);
            assert_eq!(header.codec, CodecId::Opus);
            assert_eq!(header.frame, FrameDuration::Ms10);
            assert_eq!(header.payload_length as usize, payload.len());
            assert_eq!(header.session_id, sessions[i]);
            assert_eq!(header.pipeline_id, pipelines[i]);
            assert_eq!(header.stream_id, streams[i]);
            let seq = initials[i] + frame as u32;
            assert_eq!(header.sequence, seq);
            assert_eq!(header.timestamp, seq * 480);
        }
    }
}

#[test]
fn failed_target_does_not_block_others_and_sequence_continues() {
    let targets = vec![
        MediaFanOutTarget::new(addr(10011), &secret(1), 0xAAAA_0001)
            .unwrap()
            .with_name("a"),
        MediaFanOutTarget::new(addr(10012), &secret(2), 0xAAAA_0002)
            .unwrap()
            .with_name("b"),
        MediaFanOutTarget::new(addr(10013), &secret(3), 0xAAAA_0003)
            .unwrap()
            .with_name("c"),
    ];
    let fail_b = Arc::new(AtomicBool::new(true));
    let captured: Captured = Arc::new(Mutex::new(Vec::new()));
    let flag = Arc::clone(&fail_b);
    let sink = Arc::clone(&captured);
    let fanout = MediaFanOut::new(targets, move |datagram, endpoint| {
        if endpoint == addr(10012) && flag.load(Ordering::SeqCst) {
            return Err(io::Error::other("boom"));
        }
        sink.lock().unwrap().push((endpoint, datagram.to_vec()));
        Ok(())
    })
    .unwrap();
    let payload = payload();
    let mut buf = [0u8; 2048];
    let first = fanout
        .send_into(&template(FrameDuration::Ms10), &payload, &mut buf)
        .unwrap();
    assert_eq!((first.succeeded, first.failed), (2, 1));
    let stats = fanout.stats();
    assert_eq!(stats[0].sent, 1);
    assert_eq!(stats[1].sent, 0);
    assert_eq!(stats[1].failed, 1);
    assert_eq!(stats[1].bytes, 0);
    assert_eq!(stats[1].next_sequence, 1);
    assert!(stats[1]
        .last_error
        .as_deref()
        .unwrap_or("")
        .contains("boom"));
    assert_eq!(stats[2].sent, 1);
    {
        let captured = captured.lock().unwrap();
        assert_eq!(captured.len(), 2);
        assert!(!captured.iter().any(|(e, _)| *e == addr(10012)));
    }

    fail_b.store(false, Ordering::SeqCst);
    let second = fanout
        .send_into(&template(FrameDuration::Ms10), &payload, &mut buf)
        .unwrap();
    assert_eq!((second.succeeded, second.failed), (3, 0));
    let stats = fanout.stats();
    assert_eq!(stats[1].sent, 1);
    assert_eq!(stats[1].failed, 1);
    assert_eq!(stats[1].next_sequence, 2);
    assert!(stats[1].last_error.is_none());
    let captured = captured.lock().unwrap();
    let datagram_b = captured.iter().find(|(e, _)| *e == addr(10012)).unwrap();
    let header = MediaHeader::parse(&datagram_b.1[..20]).unwrap();
    assert_eq!(header.sequence, 1);
    assert_eq!(header.timestamp, 480);
    let mut receiver =
        MediaProtector::create_from_session_secret(&secret(2), 0xAAAA_0002, "receiver", "host")
            .unwrap();
    let mut plain = [0u8; 256];
    let opened = receiver.open_into(&datagram_b.1, &mut plain).unwrap();
    assert_eq!(opened.sequence, 1);
    assert_eq!(&plain[..opened.payload_length as usize], payload.as_slice());
}

#[test]
fn default_sequence_starts_at_zero_and_timestamp_tracks_frame_duration() {
    let target = MediaFanOutTarget::new(addr(10021), &secret(5), 0xBBBB_0001).unwrap();
    let captured: Arc<Mutex<Vec<Vec<u8>>>> = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&captured);
    let fanout = MediaFanOut::new(vec![target], move |datagram, _| {
        sink.lock().unwrap().push(datagram.to_vec());
        Ok(())
    })
    .unwrap();
    let payload = payload();
    let mut buf = [0u8; 2048];
    for _ in 0..3 {
        assert_eq!(
            fanout
                .send_into(&template(FrameDuration::Ms20), &payload, &mut buf)
                .unwrap()
                .succeeded,
            1
        );
    }
    let captured = captured.lock().unwrap();
    let mut receiver =
        MediaProtector::create_from_session_secret(&secret(5), 0xBBBB_0001, "receiver", "host")
            .unwrap();
    for (i, datagram) in captured.iter().enumerate() {
        let mut plain = [0u8; 256];
        let header = receiver.open_into(datagram, &mut plain).unwrap();
        assert_eq!(header.sequence, i as u32);
        assert_eq!(header.timestamp, i as u32 * 960);
        assert_eq!(header.frame, FrameDuration::Ms20);
    }
}

#[test]
fn small_caller_buffer_is_rejected_without_sending_or_counting() {
    let target = MediaFanOutTarget::new(addr(10031), &secret(6), 0xCCCC_0001).unwrap();
    let captured: Arc<Mutex<Vec<Vec<u8>>>> = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&captured);
    let fanout = MediaFanOut::new(vec![target], move |datagram, _| {
        sink.lock().unwrap().push(datagram.to_vec());
        Ok(())
    })
    .unwrap();
    let payload = payload();
    let mut tiny = [0u8; 20];
    match fanout.send_into(&template(FrameDuration::Ms10), &payload, &mut tiny) {
        Err(MediaError::DestinationTooSmall { required, actual }) => {
            assert_eq!(required, 20 + payload.len() + 16);
            assert_eq!(actual, 20);
        }
        other => panic!("expected DestinationTooSmall, got {other:?}"),
    }
    assert!(captured.lock().unwrap().is_empty());
    let stats = fanout.stats();
    assert_eq!(stats[0].sent, 0);
    assert_eq!(stats[0].next_sequence, 0);
}

#[test]
fn concurrent_sends_are_thread_safe_with_unique_sequences_per_target() {
    let secrets = [secret(10), secret(20), secret(30)];
    let sessions = [0xCCCC_0001u32, 0xCCCC_0002, 0xCCCC_0003];
    let initials = [10u32, 20, 30];
    let targets = (0..3)
        .map(|i| {
            MediaFanOutTarget::new(addr(10041 + i as u16), &secrets[i], sessions[i])
                .unwrap()
                .with_initial_sequence(initials[i])
        })
        .collect();
    let captured: Captured = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&captured);
    let fanout = MediaFanOut::new(targets, move |datagram, endpoint| {
        sink.lock().unwrap().push((endpoint, datagram.to_vec()));
        Ok(())
    })
    .unwrap();
    let payload = payload();
    const THREADS: usize = 8;
    const PER_THREAD: usize = 50;
    std::thread::scope(|scope| {
        for _ in 0..THREADS {
            scope.spawn(|| {
                let mut buf = [0u8; 2048];
                for _ in 0..PER_THREAD {
                    let result = fanout
                        .send_into(&template(FrameDuration::Ms10), &payload, &mut buf)
                        .unwrap();
                    assert_eq!((result.succeeded, result.failed), (3, 0));
                }
            });
        }
    });
    let total = (THREADS * PER_THREAD) as u32;
    let stats = fanout.stats();
    let captured = captured.lock().unwrap();
    for i in 0..3 {
        assert_eq!(stats[i].sent, total as u64);
        assert_eq!(stats[i].failed, 0);
        assert_eq!(stats[i].next_sequence, initials[i] + total);
        let endpoint = addr(10041 + i as u16);
        let mut datagrams: Vec<&Vec<u8>> = captured
            .iter()
            .filter(|(e, _)| *e == endpoint)
            .map(|(_, d)| d)
            .collect();
        assert_eq!(datagrams.len(), total as usize);
        let mut parsed: Vec<(u32, &Vec<u8>)> = datagrams
            .drain(..)
            .map(|d| (MediaHeader::parse(&d[..20]).unwrap().sequence, d))
            .collect();
        parsed.sort_by_key(|(seq, _)| *seq);
        let expected: Vec<u32> = (0..total).map(|n| initials[i] + n).collect();
        assert_eq!(
            parsed.iter().map(|(seq, _)| *seq).collect::<Vec<_>>(),
            expected
        );
        let mut receiver = MediaProtector::create_from_session_secret(
            &secrets[i],
            sessions[i],
            "receiver",
            "host",
        )
        .unwrap();
        for (n, (_, datagram)) in parsed.iter().enumerate() {
            let mut plain = [0u8; 256];
            let header = receiver.open_into(datagram, &mut plain).unwrap();
            assert_eq!(header.sequence, initials[i] + n as u32);
            assert_eq!(header.timestamp, (initials[i] + n as u32) * 480);
            assert_eq!(&plain[..header.payload_length as usize], payload.as_slice());
        }
    }
}
