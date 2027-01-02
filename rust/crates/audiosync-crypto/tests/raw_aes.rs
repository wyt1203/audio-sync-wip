use audiosync_crypto::{open_raw_into, seal_raw_into, CryptoError, RawAes256Gcm, TAG_SIZE};

const KEY: [u8; 32] = [0x42; 32];
const NONCE: [u8; 12] = [0x24; 12];

#[test]
fn raw_aes_256_gcm_matches_nist_empty_plaintext_vector() {
    // NIST SP 800-38D AES-256-GCM Test Case 13: zero key, zero 96-bit IV, empty PT/AAD.
    let key = [0u8; 32];
    let nonce = [0u8; 12];
    let mut tag_only = [0xFFu8; TAG_SIZE];
    let written = seal_raw_into(&key, &nonce, &[], &[], &mut tag_only).expect("seal");
    assert_eq!(written, TAG_SIZE);
    assert_eq!(
        tag_only,
        [
            0x53, 0x0f, 0x8a, 0xfb, 0xc7, 0x45, 0x36, 0xb9, 0xa9, 0x63, 0xb4, 0xf1, 0xc4, 0xcb,
            0x73, 0x8b
        ]
    );
    let mut empty = [];
    assert_eq!(
        open_raw_into(&key, &nonce, &[], &tag_only, &mut empty).expect("open"),
        0
    );
}

#[test]
fn raw_aes_roundtrips_small_and_64k_buffers_with_aad() {
    let raw = RawAes256Gcm::new(&KEY).expect("cipher");
    let plaintext: Vec<u8> = (0..65_536).map(|i| (i * 13 + 7) as u8).collect();
    let aad = b"raw-aes-aad";
    let mut sealed = vec![0u8; plaintext.len() + TAG_SIZE];
    let written = raw
        .seal_into(&NONCE, aad, &plaintext, &mut sealed)
        .expect("seal 64k");
    assert_eq!(written, plaintext.len() + TAG_SIZE);
    assert_ne!(&sealed[..plaintext.len()], plaintext.as_slice());
    let mut opened = vec![0u8; plaintext.len()];
    let opened_len = raw
        .open_into(&NONCE, aad, &sealed[..written], &mut opened)
        .expect("open 64k");
    assert_eq!(opened_len, plaintext.len());
    assert_eq!(opened, plaintext);

    // Free-function wrappers, including empty plaintext and distinct AAD.
    let small = b"hello raw aes-gcm";
    let mut small_sealed = vec![0u8; small.len() + TAG_SIZE];
    let n = seal_raw_into(&KEY, &NONCE, b"", small, &mut small_sealed).expect("seal small");
    assert_eq!(n, small.len() + TAG_SIZE);
    let mut small_plain = vec![0u8; small.len()];
    let m =
        open_raw_into(&KEY, &NONCE, b"", &small_sealed[..n], &mut small_plain).expect("open small");
    assert_eq!(m, small.len());
    assert_eq!(small_plain, small);

    let mut tag_only = [0u8; TAG_SIZE];
    assert_eq!(
        seal_raw_into(&KEY, &NONCE, b"aad", &[], &mut tag_only).expect("seal empty"),
        TAG_SIZE
    );
    let mut empty = [];
    assert_eq!(
        open_raw_into(&KEY, &NONCE, b"aad", &tag_only, &mut empty).expect("open empty"),
        0
    );
}

#[test]
fn raw_aes_rejects_tampering_and_wrong_aad_nonce_key() {
    let raw = RawAes256Gcm::new(&KEY).expect("cipher");
    let plaintext = b"authenticated plaintext for raw aes-gcm ".repeat(8);
    let mut sealed = vec![0u8; plaintext.len() + TAG_SIZE];
    let written = raw
        .seal_into(&NONCE, b"aad", &plaintext, &mut sealed)
        .expect("seal");
    let mut out = vec![0xA5u8; plaintext.len()];

    let mut bad_ciphertext = sealed.clone();
    bad_ciphertext[0] ^= 0x01;
    assert_eq!(
        raw.open_into(&NONCE, b"aad", &bad_ciphertext[..written], &mut out),
        Err(CryptoError::AuthenticationFailed)
    );
    assert!(
        out.iter().all(|&byte| byte == 0),
        "failed open must zero output"
    );

    let mut bad_tag = sealed.clone();
    bad_tag[written - 1] ^= 0x80;
    assert_eq!(
        raw.open_into(&NONCE, b"aad", &bad_tag[..written], &mut out),
        Err(CryptoError::AuthenticationFailed)
    );
    assert_eq!(
        raw.open_into(&NONCE, b"other-aad", &sealed[..written], &mut out),
        Err(CryptoError::AuthenticationFailed)
    );
    let wrong_nonce = [0x11u8; 12];
    assert_eq!(
        raw.open_into(&wrong_nonce, b"aad", &sealed[..written], &mut out),
        Err(CryptoError::AuthenticationFailed)
    );
    let other_key = [0x43u8; 32];
    let other = RawAes256Gcm::new(&other_key).expect("other cipher");
    assert_eq!(
        other.open_into(&NONCE, b"aad", &sealed[..written], &mut out),
        Err(CryptoError::AuthenticationFailed)
    );
    assert_eq!(
        raw.open_into(&NONCE, b"aad", &sealed[..TAG_SIZE - 1], &mut out),
        Err(CryptoError::DatagramTooShort {
            len: TAG_SIZE - 1,
            minimum: TAG_SIZE,
        })
    );

    let opened = raw
        .open_into(&NONCE, b"aad", &sealed[..written], &mut out)
        .expect("valid open still works");
    assert_eq!(opened, plaintext.len());
    assert_eq!(out, plaintext);
}

#[test]
fn raw_aes_reports_destination_too_small_without_partial_writes() {
    let raw = RawAes256Gcm::new(&KEY).expect("cipher");
    let plaintext = vec![0x5Au8; 1024];
    let mut small_seal = vec![0xEEu8; plaintext.len() + TAG_SIZE - 1];
    assert_eq!(
        raw.seal_into(&NONCE, &[], &plaintext, &mut small_seal),
        Err(CryptoError::DestinationTooSmall {
            required: plaintext.len() + TAG_SIZE,
            actual: plaintext.len() + TAG_SIZE - 1,
        })
    );
    assert!(small_seal.iter().all(|&byte| byte == 0xEE));

    // Generous output: only the reported prefix is written, trailing bytes stay untouched.
    let mut generous = vec![0xEEu8; plaintext.len() + TAG_SIZE + 8];
    let written = raw
        .seal_into(&NONCE, &[], &plaintext, &mut generous)
        .expect("seal");
    assert_eq!(written, plaintext.len() + TAG_SIZE);
    assert!(generous[written..].iter().all(|&byte| byte == 0xEE));

    let mut small_open = vec![0xEEu8; plaintext.len() - 1];
    assert_eq!(
        raw.open_into(&NONCE, &[], &generous[..written], &mut small_open),
        Err(CryptoError::DestinationTooSmall {
            required: plaintext.len(),
            actual: plaintext.len() - 1,
        })
    );
    assert!(small_open.iter().all(|&byte| byte == 0xEE));

    let mut exact = vec![0u8; plaintext.len()];
    assert_eq!(
        raw.open_into(&NONCE, &[], &generous[..written], &mut exact)
            .expect("open exact"),
        plaintext.len()
    );
    assert_eq!(exact, plaintext);
}
