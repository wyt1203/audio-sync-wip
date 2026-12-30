use audiosync_jitter::{JitterBuffer, JitterBufferOptions, FLAG_RETRANSMIT, MAX_PAYLOAD_LEN};

fn payload(len: usize, seed: u8) -> Vec<u8> {
    (0..len).map(|i| seed.wrapping_add(i as u8)).collect()
}

fn offer_default(buffer: &mut JitterBuffer, seq: u32, arrival_ms: f64, data: &[u8]) -> bool {
    buffer.offer(seq, seq.wrapping_mul(480), 0, data, arrival_ms)
}

#[test]
fn starts_after_initial_target_and_pops_in_order_with_timestamps() {
    let mut buffer = JitterBuffer::new(JitterBufferOptions::default());
    let data = payload(16, 1);
    assert!(offer_default(&mut buffer, 10, 0.0, &data));
    assert!(offer_default(&mut buffer, 11, 0.0, &data));
    assert!(!buffer.is_started());
    assert!(buffer.try_pop(29.0).is_none());
    assert!(offer_default(&mut buffer, 12, 0.0, &data));
    assert!(buffer.is_started());
    // start_time = oldest arrival (0) + target (3 * 10ms) = 30ms
    assert!(buffer.try_pop(29.999).is_none());
    {
        let frame = buffer.try_pop(30.0).expect("first frame due");
        assert_eq!(frame.sequence, 10);
        assert_eq!(frame.timestamp, 10 * 480);
        assert_eq!(frame.payload, Some(data.as_slice()));
        assert!(!frame.is_plc);
        assert!(!frame.is_retransmit);
        assert!(!frame.is_lost());
    }
    {
        let frame = buffer.try_pop(40.0).expect("second frame due");
        assert_eq!(frame.sequence, 11);
        assert_eq!(frame.timestamp, 11 * 480);
        assert_eq!(frame.payload, Some(data.as_slice()));
    }
    {
        let frame = buffer.try_pop(50.0).expect("third frame due");
        assert_eq!(frame.sequence, 12);
        assert_eq!(frame.timestamp, 12 * 480);
    }
    let stats = buffer.stats();
    assert_eq!(stats.received, 3);
    assert_eq!(stats.emitted, 3);
    assert_eq!(stats.plc_frames, 0);
    assert_eq!(stats.buffered_frames, 0);
    assert_eq!(stats.target_frames, 3);
    assert_eq!(stats.duplicates, 0);
    assert_eq!(stats.late_dropped, 0);
}

#[test]
fn waits_for_time_when_fewer_than_target_packets_arrive() {
    let mut buffer = JitterBuffer::new(JitterBufferOptions::default());
    let data = payload(4, 2);
    assert!(offer_default(&mut buffer, 100, 100.0, &data));
    assert!(offer_default(&mut buffer, 101, 100.0, &data));
    assert!(!buffer.is_started());
    assert!(buffer.try_pop(129.0).is_none());
    // waited >= target (30ms) -> starts at now=130, start_time = oldest + 30 = 130
    {
        let frame = buffer.try_pop(130.0).expect("starts by waiting");
        assert_eq!(frame.sequence, 100);
        assert_eq!(frame.payload, Some(data.as_slice()));
    }
    {
        let frame = buffer.try_pop(140.0).expect("second frame");
        assert_eq!(frame.sequence, 101);
    }
}

#[test]
fn missing_sequence_becomes_plc_and_nack_hints_list_gaps() {
    let mut buffer = JitterBuffer::new(JitterBufferOptions::default());
    let data = payload(8, 3);
    // 5, 7, 9 buffered -> starts with target=3; 6 and 8 are missing.
    for seq in [5u32, 7, 9] {
        assert!(offer_default(&mut buffer, seq, 0.0, &data));
    }
    assert!(buffer.is_started());
    let mut missing = [0u32; 8];
    let count = buffer.missing_sequences(&mut missing);
    assert_eq!(&missing[..count], &[6, 8]);
    assert_eq!(buffer.get_missing_sequences(32), vec![6, 8]);
    assert_eq!(buffer.get_missing_sequences(1), vec![6]);
    let mut tiny = [0u32; 0];
    assert_eq!(buffer.missing_sequences(&mut tiny), 0);

    {
        let frame = buffer.try_pop(30.0).expect("seq 5 due");
        assert_eq!(frame.sequence, 5);
        assert_eq!(frame.payload, Some(data.as_slice()));
        assert!(!frame.is_plc);
    }
    {
        let frame = buffer.try_pop(40.0).expect("seq 6 PLC due");
        assert_eq!(frame.sequence, 6);
        assert!(frame.is_plc);
        assert!(frame.is_lost());
        assert_eq!(frame.payload, None);
        assert_eq!(frame.timestamp, 0);
        assert_eq!(frame.flags, 0);
        assert!(!frame.is_retransmit);
    }
    {
        let frame = buffer.try_pop(50.0).expect("seq 7 due");
        assert_eq!(frame.sequence, 7);
        assert_eq!(frame.payload, Some(data.as_slice()));
    }
    {
        let frame = buffer.try_pop(60.0).expect("seq 8 PLC due");
        assert_eq!(frame.sequence, 8);
        assert!(frame.is_plc);
    }
    {
        let frame = buffer.try_pop(70.0).expect("seq 9 due");
        assert_eq!(frame.sequence, 9);
        assert_eq!(frame.payload, Some(data.as_slice()));
    }
    let stats = buffer.stats();
    assert_eq!(stats.received, 3);
    assert_eq!(stats.plc_frames, 2);
    assert_eq!(stats.emitted, 5);
    assert_eq!(stats.buffered_frames, 0);
    assert!(buffer.get_missing_sequences(32).is_empty());
}

#[test]
fn duplicates_and_late_packets_are_counted() {
    let mut buffer = JitterBuffer::new(JitterBufferOptions::default());
    let data = payload(6, 4);
    // duplicate before start
    assert!(offer_default(&mut buffer, 0, 0.0, &data));
    assert!(!offer_default(&mut buffer, 0, 1.0, &data));
    assert_eq!(buffer.stats().duplicates, 1);
    assert_eq!(buffer.stats().received, 1);
    assert!(offer_default(&mut buffer, 1, 0.0, &data));
    assert!(offer_default(&mut buffer, 2, 0.0, &data));
    assert!(buffer.is_started());
    // pop seq 0 -> next_sequence = 1
    assert_eq!(buffer.try_pop(30.0).unwrap().sequence, 0);
    // late (before next_sequence) takes precedence over duplicate check
    assert!(!offer_default(&mut buffer, 0, 31.0, &data));
    assert_eq!(buffer.stats().late_dropped, 1);
    assert_eq!(buffer.stats().duplicates, 1);
    // duplicate of a still-buffered future sequence
    assert!(!offer_default(&mut buffer, 2, 31.0, &data));
    assert_eq!(buffer.stats().duplicates, 2);
    assert!(!offer_default(&mut buffer, 1, 31.0, &data));
    assert_eq!(buffer.stats().duplicates, 3);
    assert_eq!(buffer.stats().received, 3);
    assert_eq!(buffer.stats().late_dropped, 1);
    assert_eq!(buffer.stats().buffered_frames, 2);
    // buffer continues normally
    assert_eq!(buffer.try_pop(40.0).unwrap().sequence, 1);
    assert_eq!(buffer.try_pop(50.0).unwrap().sequence, 2);
}

#[test]
fn retransmit_flag_is_surfaced() {
    let mut buffer = JitterBuffer::new(JitterBufferOptions::default());
    let data = payload(5, 5);
    assert!(buffer.offer(1, 111, FLAG_RETRANSMIT, &data, 0.0));
    assert!(buffer.offer(2, 222, 0, &data, 0.0));
    assert!(buffer.offer(3, 333, 0, &data, 0.0));
    let frame = buffer.try_pop(30.0).unwrap();
    assert_eq!(frame.sequence, 1);
    assert!(frame.is_retransmit);
    assert_eq!(frame.flags, FLAG_RETRANSMIT);
    assert_eq!(frame.timestamp, 111);
    assert!(!buffer.try_pop(40.0).unwrap().is_retransmit);
}

#[test]
fn adaptive_ewma_rises_fast_caps_at_desired_and_clamps_to_max() {
    let options = JitterBufferOptions::default();
    let mut buffer = JitterBuffer::new(options);
    let data = payload(4, 6);
    // seq 0 @ 0ms
    assert!(offer_default(&mut buffer, 0, 0.0, &data));
    // seq 1 @ 100ms: sample = |100 - 10| = 90; jitter = 90/16 = 5.625; desired = ceil(2.125) = 3; target stays 3
    assert!(offer_default(&mut buffer, 1, 100.0, &data));
    assert!((buffer.jitter_ms() - 5.625).abs() < 1e-12);
    assert_eq!(buffer.target_frames(), 3);
    // seq 2 @ 300ms: sample = |200 - 10| = 190; jitter = 17.1484375; desired = ceil(4.4296875) = 5; target = min(5, 3+2) = 5
    assert!(offer_default(&mut buffer, 2, 300.0, &data));
    assert!((buffer.jitter_ms() - 17.1484375).abs() < 1e-12);
    assert_eq!(buffer.target_frames(), 5);
    // seq 3 @ 700ms: sample = |400 - 10| = 390; jitter = 40.45166015625; desired = ceil(9.09033203125) = 10; target = min(10, 5+2) = 7
    assert!(offer_default(&mut buffer, 3, 700.0, &data));
    assert!((buffer.jitter_ms() - 40.45166015625).abs() < 1e-9);
    assert_eq!(buffer.target_frames(), 7);

    // Steady 10ms arrivals decay jitter (alpha = 1/16) and slowly reduce the target to the minimum 2.
    let mut arrival = 710.0;
    for seq in 4u32..200 {
        assert!(offer_default(&mut buffer, seq, arrival, &data));
        arrival += 10.0;
    }
    assert!(
        buffer.jitter_ms() < 0.01,
        "jitter did not decay: {}",
        buffer.jitter_ms()
    );
    // desired clamps to min=2, but the slow-decline rule (desired < target - 1) stops at target=3 when starting from 3.
    assert_eq!(buffer.target_frames(), 3);

    // Clamp to max=12: very large gaps raise desired far above 12, but the target rises by only 2 per packet.
    let mut buffer = JitterBuffer::new(JitterBufferOptions::default());
    assert!(offer_default(&mut buffer, 0, 0.0, &data));
    assert!(offer_default(&mut buffer, 1, 10_000.0, &data)); // desired huge -> clamped 12; target 3+2=5
    assert_eq!(buffer.target_frames(), 5);
    assert!(offer_default(&mut buffer, 2, 20_000.0, &data)); // target 5+2=7
    assert_eq!(buffer.target_frames(), 7);
    assert!(offer_default(&mut buffer, 3, 30_000.0, &data)); // target 7+2=9
    assert_eq!(buffer.target_frames(), 9);
    assert!(offer_default(&mut buffer, 4, 40_000.0, &data)); // target 9+2=11
    assert_eq!(buffer.target_frames(), 11);
    assert!(offer_default(&mut buffer, 5, 50_000.0, &data)); // target = min(12, 11+2) = 12
    assert_eq!(buffer.target_frames(), 12);
    assert!(offer_default(&mut buffer, 6, 60_000.0, &data)); // stays clamped
    assert_eq!(buffer.target_frames(), 12);
}

#[test]
fn manual_target_is_fixed_and_set_target_clamps() {
    let options = JitterBufferOptions {
        adaptive: false,
        ..Default::default()
    };
    let mut buffer = JitterBuffer::new(options);
    let data = payload(4, 7);
    assert!(offer_default(&mut buffer, 0, 0.0, &data));
    assert!(offer_default(&mut buffer, 1, 5_000.0, &data));
    assert!(offer_default(&mut buffer, 2, 10_000.0, &data));
    assert_eq!(buffer.target_frames(), 3);
    assert_eq!(buffer.jitter_ms(), 0.0);
    buffer.set_target(7);
    assert_eq!(buffer.target_frames(), 7);
    buffer.set_target(100);
    assert_eq!(buffer.target_frames(), 12);
    buffer.set_target(1);
    assert_eq!(buffer.target_frames(), 2);
    // start target was 3 at the time of TryStart (3 packets buffered), so playout begins at 30ms.
    assert!(buffer.try_pop(29.9).is_none());
    assert_eq!(buffer.try_pop(30.0).unwrap().sequence, 0);
    assert!(buffer.try_pop(40.0).unwrap().payload.is_some());
    assert!(buffer.try_pop(50.0).unwrap().payload.is_some());
}

#[test]
fn fixed_capacity_drops_colliding_new_sequence_without_breaking() {
    let options = JitterBufferOptions {
        max_target_frames: 8,
        ..Default::default()
    };
    let mut buffer = JitterBuffer::with_capacity(options, 8);
    let data = payload(4, 8);
    for seq in 0u32..8 {
        assert!(offer_default(&mut buffer, seq, 0.0, &data));
    }
    assert_eq!(buffer.stats().buffered_frames, 8);
    // Ring slot for sequence 8 is occupied by sequence 0 -> new packet is dropped (fixed capacity).
    assert!(!offer_default(&mut buffer, 8, 0.0, &data));
    assert_eq!(buffer.stats().dropped_full, 1);
    assert_eq!(buffer.stats().received, 8);
    assert_eq!(buffer.stats().buffered_frames, 8);
    // Existing packets still pop normally; sequence 8 is then missing -> PLC.
    for seq in 0u32..8 {
        let frame = buffer
            .try_pop(30.0 + seq as f64 * 10.0)
            .expect("buffered frame");
        assert_eq!(frame.sequence, seq);
        assert!(!frame.is_plc);
    }
    let plc = buffer.try_pop(110.0).expect("missing seq 8 PLC");
    assert_eq!(plc.sequence, 8);
    assert!(plc.is_plc);
}

#[test]
fn oversized_payload_is_rejected() {
    let mut buffer = JitterBuffer::new(JitterBufferOptions::default());
    let too_big = vec![0u8; MAX_PAYLOAD_LEN + 1];
    assert!(!buffer.offer(0, 0, 0, &too_big, 0.0));
    assert_eq!(buffer.stats().received, 0);
    let max = vec![7u8; MAX_PAYLOAD_LEN];
    assert!(buffer.offer(0, 0, 0, &max, 0.0));
    assert!(buffer.offer(1, 0, 0, &max, 0.0));
    assert!(buffer.offer(2, 0, 0, &max, 0.0));
    let frame = buffer.try_pop(30.0).unwrap();
    assert_eq!(frame.payload, Some(max.as_slice()));
}

#[test]
fn sequence_wraparound_is_ordered_relative_to_next_sequence() {
    let mut buffer = JitterBuffer::new(JitterBufferOptions::default());
    let data = payload(2, 9);
    // Start near u32::MAX; raw-min TryStart matches the .NET scan (0 is not buffered at start).
    assert!(offer_default(&mut buffer, u32::MAX - 2, 0.0, &data));
    assert!(offer_default(&mut buffer, u32::MAX - 1, 0.0, &data));
    assert!(offer_default(&mut buffer, u32::MAX, 0.0, &data));
    assert!(buffer.is_started());
    assert_eq!(buffer.try_pop(30.0).unwrap().sequence, u32::MAX - 2);
    assert_eq!(buffer.try_pop(40.0).unwrap().sequence, u32::MAX - 1);
    assert_eq!(buffer.try_pop(50.0).unwrap().sequence, u32::MAX);
    // Wraps to 0 and continues.
    assert!(offer_default(&mut buffer, 0, 60.0, &data));
    assert_eq!(buffer.try_pop(60.0).unwrap().sequence, 0);
    // A sequence far behind next (1) is late under wrapping sequence arithmetic.
    assert!(!offer_default(&mut buffer, u32::MAX - 3, 70.0, &data));
    assert_eq!(buffer.stats().late_dropped, 1);
}
