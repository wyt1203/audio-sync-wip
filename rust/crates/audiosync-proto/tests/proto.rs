use audiosync_proto::{
    device_id_from_spki, device_id_hex, CodecId, FrameDuration, MediaFlags, MediaHeader,
    PacketType, ProtoError, ReplayWindow,
};

fn sample_header() -> MediaHeader {
    MediaHeader::new(
        PacketType::Nack,
        MediaFlags::DTX | MediaFlags::RETRANSMIT,
        CodecId::Opus,
        FrameDuration::Ms10,
        3,
        0x0102_0304,
        0x0002,
        0x0001,
        0x1122_3344,
        0x5566_7788,
    )
}

#[test]
fn header_roundtrip_matches_dotnet_big_endian_layout() {
    let header = sample_header();
    let bytes = header.encode();
    assert_eq!(
        bytes,
        [
            0x65, 0x01, 0x00, 0x03, 0x01, 0x02, 0x03, 0x04, 0x00, 0x02, 0x00, 0x01, 0x11, 0x22,
            0x33, 0x44, 0x55, 0x66, 0x77, 0x88
        ]
    );
    assert_eq!(MediaHeader::parse(&bytes), Ok(header));
    assert_eq!(MediaHeader::try_parse(&bytes), Some(header));

    let mut with_payload = bytes.to_vec();
    with_payload.extend_from_slice(b"abc");
    assert_eq!(MediaHeader::parse(&with_payload), Ok(header));

    let mut out = [0u8; 20];
    header.write(&mut out).unwrap();
    assert_eq!(out, bytes);
}

#[test]
fn header_rejects_short_bad_version_codec_frame_and_oversized_payload() {
    for len in 0..20usize {
        assert_eq!(
            MediaHeader::parse(&vec![0u8; len]),
            Err(ProtoError::ShortHeader { len })
        );
    }

    let mut raw = sample_header().encode();
    raw[0] = (raw[0] & 0x3F) | (2 << 6);
    assert_eq!(
        MediaHeader::parse(&raw),
        Err(ProtoError::UnsupportedVersion(2))
    );

    let mut raw = sample_header().encode();
    raw[1] = (2 << 4) | 0x01;
    assert_eq!(MediaHeader::parse(&raw), Err(ProtoError::UnknownCodec(2)));

    let mut raw = sample_header().encode();
    raw[1] = 0x04;
    assert_eq!(
        MediaHeader::parse(&raw),
        Err(ProtoError::UnknownFrameDuration(4))
    );

    let mut raw = sample_header().encode();
    raw[2..4].copy_from_slice(&1201u16.to_be_bytes());
    assert_eq!(
        MediaHeader::parse(&raw),
        Err(ProtoError::PayloadTooLarge(1201))
    );

    raw[2..4].copy_from_slice(&1200u16.to_be_bytes());
    let parsed = MediaHeader::parse(&raw).unwrap();
    assert_eq!(parsed.payload_length, 1200);

    let mut small = [0u8; 19];
    assert_eq!(
        sample_header().write(&mut small),
        Err(ProtoError::DestinationTooSmall {
            required: 20,
            actual: 19
        })
    );
}

#[test]
fn type_is_two_bits_and_session_control_is_masked_like_dotnet() {
    let header = MediaHeader::new(
        PacketType::SessionControl,
        MediaFlags::NONE,
        CodecId::Opus,
        FrameDuration::Ms20,
        0,
        1,
        0,
        0,
        0,
        0,
    );
    let raw = header.encode();
    assert_eq!(raw[0] & 0x30, 0, "type field is masked to 2 bits");
    assert_eq!(
        MediaHeader::parse(&raw).unwrap().packet_type,
        PacketType::Audio
    );
    assert_eq!(PacketType::from_u8(4), Some(PacketType::SessionControl));
    assert_eq!(PacketType::from_u8(5), None);
}

#[test]
fn flags_codecs_and_frame_duration_mappings() {
    let flags = MediaFlags::DTX | MediaFlags::FEC | MediaFlags::DISCONTINUITY;
    assert_eq!(flags.bits(), 0x0B);
    assert!(flags.contains(MediaFlags::FEC));
    assert!(!flags.contains(MediaFlags::RETRANSMIT));
    assert!(MediaFlags::NONE.is_empty());
    assert_eq!(MediaFlags::from_bits(0x0F).unwrap().bits(), 0x0F);
    assert!(MediaFlags::from_bits(0x10).is_none());
    assert_eq!(MediaFlags::from_bits_truncate(0xFF).bits(), 0x0F);

    assert_eq!(CodecId::from_u8(0), Some(CodecId::Opus));
    assert_eq!(CodecId::from_u8(1), Some(CodecId::Pcm16));
    assert_eq!(CodecId::from_u8(2), None);

    assert_eq!(FrameDuration::Ms20.to_milliseconds(), 20.0);
    assert_eq!(FrameDuration::Ms10.to_milliseconds(), 10.0);
    assert_eq!(FrameDuration::Ms5.to_milliseconds(), 5.0);
    assert_eq!(FrameDuration::Ms2_5.to_milliseconds(), 2.5);
    assert_eq!(
        FrameDuration::from_milliseconds(20),
        Some(FrameDuration::Ms20)
    );
    assert_eq!(
        FrameDuration::from_milliseconds(10),
        Some(FrameDuration::Ms10)
    );
    assert_eq!(
        FrameDuration::from_milliseconds(5),
        Some(FrameDuration::Ms5)
    );
    assert_eq!(FrameDuration::from_milliseconds(2), None);
    assert_eq!(FrameDuration::from_u8(3), Some(FrameDuration::Ms2_5));
    assert_eq!(FrameDuration::from_u8(4), None);
}

#[test]
fn replay_window_boundaries_match_dotnet() {
    let mut window = ReplayWindow::new_64();
    assert!(!window.is_initialized());
    assert_eq!(window.highest(), 0);
    assert_eq!(window.size(), 64);
    assert!(window.try_accept(100));
    assert!(window.is_initialized());
    assert_eq!(window.highest(), 100);
    assert!(!window.try_accept(100));
    assert!(window.try_accept(101));
    assert!(window.try_accept(99));
    assert!(!window.try_accept(99));
    assert!(window.try_accept(38)); // diff 63 from highest 101
    assert!(!window.try_accept(38));
    assert!(!window.try_accept(37)); // diff 64 -> outside window
    assert!(!window.try_accept(36));
    assert!(window.try_accept(102));

    // Shifting by 63 keeps the old highest marked seen at bit 63.
    let mut shift63 = ReplayWindow::new_64();
    assert!(shift63.try_accept(0));
    assert!(shift63.try_accept(63));
    assert!(!shift63.try_accept(0));
    assert!(shift63.try_accept(1));

    // Jump >= 64 resets the bitmap; older packets outside the window are rejected.
    let mut jump = ReplayWindow::new_64();
    assert!(jump.try_accept(0));
    assert!(jump.try_accept(64));
    assert!(!jump.try_accept(0));
    assert!(jump.try_accept(1));
    let mut jump2 = ReplayWindow::new_64();
    assert!(jump2.try_accept(0));
    assert!(jump2.try_accept(1000));
    assert!(jump2.try_accept(937)); // diff 63
    assert!(!jump2.try_accept(936)); // diff 64
    assert!(!jump2.try_accept(0));

    let mut one = ReplayWindow::new(1).unwrap();
    assert_eq!(one.size(), 1);
    assert!(one.try_accept(5));
    assert!(one.try_accept(6));
    assert!(!one.try_accept(5));
    assert!(!one.try_accept(6));
    one.reset();
    assert!(!one.is_initialized());
    assert!(one.try_accept(5));

    assert_eq!(
        ReplayWindow::new(0),
        Err(ProtoError::InvalidReplayWindowSize(0))
    );
    assert!(ReplayWindow::new(65).is_err());
    assert_eq!(ReplayWindow::new(64).unwrap().size(), 64);

    let mut wrap = ReplayWindow::new_64();
    assert!(wrap.try_accept(u32::MAX));
    assert!(!wrap.try_accept(0), "v1 assumes no sequence wrap-around");

    let mut default = ReplayWindow::default();
    assert_eq!(default.size(), 64);
    assert!(default.try_accept(7));
}

#[test]
fn device_identity_is_sha256_of_spki_der() {
    const ABC_SHA256: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
    let id = device_id_from_spki(b"abc").unwrap();
    assert_eq!(id.len(), 32);
    assert_eq!(device_id_hex(b"abc").unwrap(), ABC_SHA256);
    assert_eq!(device_id_hex(b"abc").unwrap().len(), 64);
    assert_eq!(device_id_from_spki(b""), Err(ProtoError::EmptySpki));
    assert_eq!(device_id_hex(b""), Err(ProtoError::EmptySpki));
}
