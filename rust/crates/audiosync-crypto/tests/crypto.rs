use audiosync_crypto::{
    derive_direction_key, CryptoError, MediaProtector, HEADER_SIZE, MIN_DATAGRAM_LEN, TAG_SIZE,
};
use audiosync_proto::{CodecId, FrameDuration, MediaFlags, MediaHeader, PacketType};

const SECRET: &[u8; 32] = b"0123456789abcdef0123456789abcdef";
const SESSION: u32 = 0x0102_0304;

fn header(sequence: u32, payload_len: usize) -> MediaHeader {
    MediaHeader::new(
        PacketType::Audio,
        MediaFlags::NONE,
        CodecId::Opus,
        FrameDuration::Ms10,
        payload_len as u16,
        SESSION,
        1,
        1,
        sequence,
        1000,
    )
}

fn sender() -> MediaProtector {
    MediaProtector::create_from_session_secret(SECRET, SESSION, "host", "receiver").unwrap()
}

fn receiver() -> MediaProtector {
    MediaProtector::create_from_session_secret(SECRET, SESSION, "receiver", "host").unwrap()
}

fn hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0x0F) as usize] as char);
    }
    out
}

#[test]
fn hkdf_direction_keys_match_reference_vectors_and_differ() {
    let send = derive_direction_key(SECRET, SESSION, "host", "receiver").unwrap();
    let receive = derive_direction_key(SECRET, SESSION, "receiver", "host").unwrap();
    assert_eq!(
        hex(&send),
        "20d876fd7a2fdc84af5f4d100f478e232070690b76cff293f42a199abda35989"
    );
    assert_eq!(
        hex(&receive),
        "258a256ae8bf9eec6731ce8b633d8ecf0478e330cf9429d5c88fecb796d62b49"
    );
    assert_ne!(send, receive);
    assert_ne!(
        derive_direction_key(SECRET, SESSION + 1, "host", "receiver").unwrap(),
        send
    );
    assert_eq!(
        derive_direction_key(b"short", SESSION, "host", "receiver"),
        Err(CryptoError::SessionSecretTooShort {
            len: 5,
            minimum: 16
        })
    );
    assert!(derive_direction_key(&[0u8; 16], SESSION, "host", "receiver").is_ok());
}

#[test]
fn seal_open_roundtrip_and_deterministic_retransmission() {
    let send = sender();
    let mut receive = receiver();
    let payload = b"hello audiosync";
    let h = header(1, payload.len());
    let datagram = send.seal(&h, payload).unwrap();
    assert_eq!(datagram.len(), HEADER_SIZE + payload.len() + TAG_SIZE);
    assert_eq!(datagram.len(), 20 + payload.len() + 16);
    assert_eq!(MIN_DATAGRAM_LEN, 36);

    // Retransmission semantics: sealing the same header/payload yields identical bytes.
    let retransmit = send.seal(&h, payload).unwrap();
    assert_eq!(datagram, retransmit);

    let (parsed_header, parsed_payload) = receive.open(&datagram).unwrap();
    assert_eq!(parsed_header, h);
    assert_eq!(parsed_payload, payload);
    assert_eq!(receive.open(&datagram), Err(CryptoError::ReplayRejected));

    // Empty payload (36-byte datagram) is supported.
    let empty_header = header(2, 0);
    let empty_datagram = send.seal(&empty_header, b"").unwrap();
    assert_eq!(empty_datagram.len(), 36);
    let mut receive2 = receiver();
    let (h, p) = receive2.open(&empty_datagram).unwrap();
    assert_eq!(h, empty_header);
    assert!(p.is_empty());
}

#[test]
fn direction_keys_are_asymmetric_between_peers() {
    let h = header(3, 5);
    let datagram = sender().seal(&h, b"abcde").unwrap();

    // Correct receiver role opens; a host-role protector cannot open its own send direction.
    let mut receive = receiver();
    assert!(receive.open(&datagram).is_ok());
    let mut same_direction = sender();
    assert_eq!(
        same_direction.open(&datagram),
        Err(CryptoError::AuthenticationFailed)
    );

    // Reverse direction: receiver-role sends, host-role receives.
    let reverse = receiver().seal(&header(4, 5), b"fghij").unwrap();
    let mut host_receive = sender();
    let (parsed, payload) = host_receive.open(&reverse).unwrap();
    assert_eq!(parsed, header(4, 5));
    assert_eq!(payload, b"fghij");
}

#[test]
fn caller_buffers_zero_copy_paths_work() {
    let send = sender();
    let payload = b"12345678";
    let h = header(5, payload.len());
    let mut datagram = [0u8; 20 + 8 + 16];
    let written = send.seal_into(&h, payload, &mut datagram).unwrap();
    assert_eq!(written, 44);
    assert_eq!(&datagram[..written], &send.seal(&h, payload).unwrap()[..]);

    let mut out = [0u8; 8];
    let mut receive = receiver();
    assert_eq!(
        receive.open_into(&datagram[..written], &mut out).unwrap(),
        h
    );
    assert_eq!(&out, payload);

    let mut receive_in_place = receiver();
    let mut mutable = datagram;
    let (header_in_place, payload_in_place) = receive_in_place.open_in_place(&mut mutable).unwrap();
    assert_eq!(header_in_place, h);
    assert_eq!(payload_in_place, payload);

    // Too-small output buffer fails without consuming the replay window.
    let mut small_out = [0u8; 7];
    let mut receive_small = receiver();
    assert_eq!(
        receive_small.open_into(&datagram[..written], &mut small_out),
        Err(CryptoError::DestinationTooSmall {
            required: 8,
            actual: 7
        })
    );
    let mut out_after = [0u8; 8];
    assert_eq!(
        receive_small
            .open_into(&datagram[..written], &mut out_after)
            .unwrap(),
        h
    );

    let mut small_datagram = [0u8; 43];
    assert_eq!(
        send.seal_into(&h, payload, &mut small_datagram),
        Err(CryptoError::DestinationTooSmall {
            required: 44,
            actual: 43
        })
    );

    let mut short = datagram[..written - 1].to_vec();
    let mut receive_short = receiver();
    assert_eq!(
        receive_short.open_in_place(&mut short),
        Err(CryptoError::InvalidDatagramLength {
            expected: 44,
            actual: 43
        })
    );
}

#[test]
fn seal_rejects_mismatched_or_oversized_payloads_and_open_rejects_bad_lengths() {
    let send = sender();
    let mismatch_header = header(6, 4);
    assert_eq!(
        send.seal(&mismatch_header, b"12345"),
        Err(CryptoError::HeaderPayloadMismatch {
            header_payload_length: 4,
            actual: 5
        })
    );
    let big = vec![0u8; 1201];
    let big_header = header(7, 1201);
    assert_eq!(
        send.seal(&big_header, &big),
        Err(CryptoError::PayloadTooLarge(1201))
    );
    assert_eq!(
        send.seal(&big_header, b"12345"),
        Err(CryptoError::HeaderPayloadMismatch {
            header_payload_length: 1201,
            actual: 5
        })
    );

    let mut receive = receiver();
    assert_eq!(
        receive.open(&[0u8; 35]),
        Err(CryptoError::DatagramTooShort {
            len: 35,
            minimum: 36
        })
    );

    let datagram = send.seal(&header(8, 3), b"abc").unwrap();
    let mut bad_version = datagram.clone();
    bad_version[0] = (bad_version[0] & 0x3F) | (3 << 6);
    let mut receive_bad = receiver();
    assert!(matches!(
        receive_bad.open(&bad_version),
        Err(CryptoError::Proto(
            audiosync_proto::ProtoError::UnsupportedVersion(3)
        ))
    ));

    let mut extra = datagram.clone();
    extra.push(0);
    let mut receive_extra = receiver();
    assert_eq!(
        receive_extra.open(&extra),
        Err(CryptoError::InvalidDatagramLength {
            expected: 39,
            actual: 40
        })
    );
}

#[test]
fn tampering_any_header_byte_ciphertext_or_tag_is_rejected() {
    let send = sender();
    let payload = b"payload-123";
    let h = header(9, payload.len());
    let datagram = send.seal(&h, payload).unwrap();

    for index in 0..20 {
        let mut tampered = datagram.clone();
        tampered[index] ^= 0x01;
        let mut receive = receiver();
        let result = receive.open(&tampered);
        assert!(result.is_err(), "tampered header byte {index} was accepted");
    }

    let mut ciphertext_tampered = datagram.clone();
    ciphertext_tampered[20] ^= 0x80;
    let mut receive = receiver();
    assert_eq!(
        receive.open(&ciphertext_tampered),
        Err(CryptoError::AuthenticationFailed)
    );

    let mut tag_tampered = datagram.clone();
    let last = tag_tampered.len() - 1;
    tag_tampered[last] ^= 0x01;
    let mut receive = receiver();
    assert_eq!(
        receive.open(&tag_tampered),
        Err(CryptoError::AuthenticationFailed)
    );

    // An unauthenticated packet must not poison the replay window: seq 9 still opens afterwards.
    let mut receive_after = receiver();
    assert_eq!(
        receive_after.open(&tag_tampered),
        Err(CryptoError::AuthenticationFailed)
    );
    let (parsed, plaintext) = receive_after.open(&datagram).unwrap();
    assert_eq!(parsed, h);
    assert_eq!(plaintext, payload);
}

#[test]
fn wrong_secret_session_or_role_is_rejected() {
    let datagram = sender().seal(&header(10, 6), b"secret").unwrap();

    let mut wrong_secret = MediaProtector::create_from_session_secret(
        b"ffffffffffffffffffffffffffffffff",
        SESSION,
        "receiver",
        "host",
    )
    .unwrap();
    assert_eq!(
        wrong_secret.open(&datagram),
        Err(CryptoError::AuthenticationFailed)
    );

    let mut wrong_session =
        MediaProtector::create_from_session_secret(SECRET, SESSION + 1, "receiver", "host")
            .unwrap();
    assert_eq!(
        wrong_session.open(&datagram),
        Err(CryptoError::AuthenticationFailed)
    );

    let mut wrong_role =
        MediaProtector::create_from_session_secret(SECRET, SESSION, "host", "receiver").unwrap();
    assert_eq!(
        wrong_role.open(&datagram),
        Err(CryptoError::AuthenticationFailed)
    );
}

#[test]
fn replay_window_boundaries_through_media_protector() {
    let send = sender();
    let mut receive = receiver();

    let d100 = send.seal(&header(100, 2), b"ab").unwrap();
    assert!(receive.open(&d100).is_ok());
    assert_eq!(receive.open(&d100), Err(CryptoError::ReplayRejected));

    let d101 = send.seal(&header(101, 2), b"ab").unwrap();
    assert!(receive.open(&d101).is_ok());

    let d99 = send.seal(&header(99, 2), b"ab").unwrap();
    assert!(receive.open(&d99).is_ok());
    assert_eq!(receive.open(&d99), Err(CryptoError::ReplayRejected));

    let d38 = send.seal(&header(38, 2), b"ab").unwrap();
    assert!(receive.open(&d38).is_ok()); // diff 63 from highest 101

    let d37 = send.seal(&header(37, 2), b"ab").unwrap();
    assert_eq!(receive.open(&d37), Err(CryptoError::ReplayRejected)); // diff 64

    let d102 = send.seal(&header(102, 2), b"ab").unwrap();
    assert!(receive.open(&d102).is_ok());
    assert_eq!(receive.highest_sequence(), Some(102));
}
