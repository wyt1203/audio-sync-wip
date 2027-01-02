//! Authenticated media datagram protection, byte-for-byte compatible with .NET MediaProtector.
//!
//! Datagram = 20-byte header || ciphertext(payload) || 16-byte tag.
//! - Keys: HKDF-SHA256(ikm = session secret (>= 16 bytes), salt = sessionId big-endian 4 bytes,
//!   info = "audiosync/v1 media {sender}->{receiver}"), 32-byte key per direction.
//! - Cipher: AES-256-GCM, 16-byte tag. The 20-byte header is AAD.
//! - Nonce: sessionId(4 BE) || 0x00000000(4) || sequence(4 BE).
//! - Replay: 64-packet sliding window; the window is updated ONLY after successful authentication.
//! - Retransmissions MUST resend the identical sealed datagram; never re-encrypt the same sequence
//!   under the same key. Deterministic sealing makes seal(header, payload) repeatable byte-for-byte.
//!
//! Hot paths seal_into/open_into/open_in_place are allocation-free. seal/open allocate one buffer
//! for convenience.
//! Raw AES-256-GCM helpers (seal_raw_into/open_raw_into/RawAes256Gcm) are also allocation-free and
//! use layout ciphertext || 16-byte tag with caller-provided AAD and output buffers.

#![forbid(unsafe_code)]

use aes_gcm::aead::{AeadInPlace, KeyInit};
use aes_gcm::{Aes256Gcm, Nonce, Tag};
use audiosync_proto::{MediaHeader, ProtoError, ReplayWindow};
use hkdf::Hkdf;
use sha2::Sha256;
use std::fmt;

pub const HEADER_SIZE: usize = MediaHeader::SIZE;
pub const TAG_SIZE: usize = 16;
pub const KEY_SIZE: usize = 32;
pub const MIN_SECRET_LEN: usize = 16;
pub const MIN_DATAGRAM_LEN: usize = HEADER_SIZE + TAG_SIZE;
pub const NONCE_SIZE: usize = 12;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CryptoError {
    SessionSecretTooShort {
        len: usize,
        minimum: usize,
    },
    Proto(ProtoError),
    HeaderPayloadMismatch {
        header_payload_length: usize,
        actual: usize,
    },
    PayloadTooLarge(usize),
    DestinationTooSmall {
        required: usize,
        actual: usize,
    },
    DatagramTooShort {
        len: usize,
        minimum: usize,
    },
    InvalidDatagramLength {
        expected: usize,
        actual: usize,
    },
    AuthenticationFailed,
    ReplayRejected,
    KeyDerivationFailed,
}

impl fmt::Display for CryptoError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CryptoError::SessionSecretTooShort { len, minimum } => {
                write!(
                    f,
                    "session secret must be at least {minimum} bytes (got {len})"
                )
            }
            CryptoError::Proto(err) => write!(f, "invalid media header: {err}"),
            CryptoError::HeaderPayloadMismatch {
                header_payload_length,
                actual,
            } => {
                write!(f, "payload length {actual} does not match header payload length {header_payload_length}")
            }
            CryptoError::PayloadTooLarge(len) => write!(f, "payload too large: {len} bytes"),
            CryptoError::DestinationTooSmall { required, actual } => {
                write!(
                    f,
                    "destination buffer too small: need {required} bytes, got {actual}"
                )
            }
            CryptoError::DatagramTooShort { len, minimum } => {
                write!(
                    f,
                    "datagram shorter than minimum {minimum} bytes (got {len})"
                )
            }
            CryptoError::InvalidDatagramLength { expected, actual } => {
                write!(
                    f,
                    "datagram length {actual} does not match header (expected {expected})"
                )
            }
            CryptoError::AuthenticationFailed => write!(f, "AES-GCM authentication failed"),
            CryptoError::ReplayRejected => write!(f, "sequence rejected by replay window"),
            CryptoError::KeyDerivationFailed => write!(f, "HKDF key derivation failed"),
        }
    }
}

impl std::error::Error for CryptoError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            CryptoError::Proto(err) => Some(err),
            _ => None,
        }
    }
}

impl From<ProtoError> for CryptoError {
    fn from(value: ProtoError) -> Self {
        CryptoError::Proto(value)
    }
}

/// Derives one 32-byte direction key. Matches .NET MediaProtector.CreateFromSessionSecret HKDF inputs.
pub fn derive_direction_key(
    session_secret: &[u8],
    session_id: u32,
    sender_role: &str,
    receiver_role: &str,
) -> Result<[u8; KEY_SIZE], CryptoError> {
    if session_secret.len() < MIN_SECRET_LEN {
        return Err(CryptoError::SessionSecretTooShort {
            len: session_secret.len(),
            minimum: MIN_SECRET_LEN,
        });
    }
    let salt = session_id.to_be_bytes();
    let info = format!("audiosync/v1 media {sender_role}->{receiver_role}");
    let hk = Hkdf::<Sha256>::new(Some(&salt), session_secret);
    let mut key = [0u8; KEY_SIZE];
    hk.expand(info.as_bytes(), &mut key)
        .map_err(|_| CryptoError::KeyDerivationFailed)?;
    Ok(key)
}

fn nonce_for(session_id: u32, sequence: u32) -> [u8; 12] {
    let mut nonce = [0u8; 12];
    nonce[0..4].copy_from_slice(&session_id.to_be_bytes());
    // bytes 4..8 remain zero
    nonce[8..12].copy_from_slice(&sequence.to_be_bytes());
    nonce
}

/// Directional media protector (send key + receive key + 64-packet receive replay window).
pub struct MediaProtector {
    send_cipher: Aes256Gcm,
    receive_cipher: Aes256Gcm,
    replay: ReplayWindow,
}

impl MediaProtector {
    /// Equivalent to .NET MediaProtector.CreateFromSessionSecret(secret, sessionId, senderRole, receiverRole).
    /// The send key uses info "audiosync/v1 media senderRole->receiverRole"; the receive key uses the reverse.
    pub fn create_from_session_secret(
        session_secret: &[u8],
        session_id: u32,
        sender_role: &str,
        receiver_role: &str,
    ) -> Result<Self, CryptoError> {
        let send_key =
            derive_direction_key(session_secret, session_id, sender_role, receiver_role)?;
        let receive_key =
            derive_direction_key(session_secret, session_id, receiver_role, sender_role)?;
        let send_cipher =
            Aes256Gcm::new_from_slice(&send_key).map_err(|_| CryptoError::KeyDerivationFailed)?;
        let receive_cipher = Aes256Gcm::new_from_slice(&receive_key)
            .map_err(|_| CryptoError::KeyDerivationFailed)?;
        Ok(Self {
            send_cipher,
            receive_cipher,
            replay: ReplayWindow::new_64(),
        })
    }

    /// Seals into a caller-provided datagram buffer (allocation-free).
    /// Returns the number of bytes written: 20 + payload.len() + 16.
    /// The caller must ensure the header and payload match; payload.len() must equal header.payload_length.
    pub fn seal_into(
        &self,
        header: &MediaHeader,
        payload: &[u8],
        datagram: &mut [u8],
    ) -> Result<usize, CryptoError> {
        let payload_len = payload.len();
        if payload_len != header.payload_length as usize {
            return Err(CryptoError::HeaderPayloadMismatch {
                header_payload_length: header.payload_length as usize,
                actual: payload_len,
            });
        }
        if payload_len > MediaHeader::MAX_PAYLOAD_LENGTH {
            return Err(CryptoError::PayloadTooLarge(payload_len));
        }
        let required = HEADER_SIZE + payload_len + TAG_SIZE;
        if datagram.len() < required {
            return Err(CryptoError::DestinationTooSmall {
                required,
                actual: datagram.len(),
            });
        }
        let mut aad = [0u8; HEADER_SIZE];
        header.write(&mut aad)?;
        datagram[..HEADER_SIZE].copy_from_slice(&aad);
        datagram[HEADER_SIZE..HEADER_SIZE + payload_len].copy_from_slice(payload);
        let nonce_bytes = nonce_for(header.session_id, header.sequence);
        let nonce = Nonce::from_slice(&nonce_bytes);
        let tag = self
            .send_cipher
            .encrypt_in_place_detached(
                nonce,
                &aad,
                &mut datagram[HEADER_SIZE..HEADER_SIZE + payload_len],
            )
            .map_err(|_| CryptoError::AuthenticationFailed)?;
        datagram[HEADER_SIZE + payload_len..required].copy_from_slice(tag.as_slice());
        Ok(required)
    }

    /// Convenience allocating seal: returns header || ciphertext || tag.
    pub fn seal(&self, header: &MediaHeader, payload: &[u8]) -> Result<Vec<u8>, CryptoError> {
        if payload.len() != header.payload_length as usize {
            return Err(CryptoError::HeaderPayloadMismatch {
                header_payload_length: header.payload_length as usize,
                actual: payload.len(),
            });
        }
        if payload.len() > MediaHeader::MAX_PAYLOAD_LENGTH {
            return Err(CryptoError::PayloadTooLarge(payload.len()));
        }
        let mut datagram = vec![0u8; HEADER_SIZE + payload.len() + TAG_SIZE];
        self.seal_into(header, payload, &mut datagram)?;
        Ok(datagram)
    }

    /// Authenticates and decrypts in place, returning (header, borrowed plaintext).
    /// The replay window is updated only after successful authentication.
    pub fn open_in_place<'a>(
        &mut self,
        datagram: &'a mut [u8],
    ) -> Result<(MediaHeader, &'a [u8]), CryptoError> {
        let len = datagram.len();
        if len < MIN_DATAGRAM_LEN {
            return Err(CryptoError::DatagramTooShort {
                len,
                minimum: MIN_DATAGRAM_LEN,
            });
        }
        let mut aad = [0u8; HEADER_SIZE];
        aad.copy_from_slice(&datagram[..HEADER_SIZE]);
        let header = MediaHeader::parse(&aad)?;
        let payload_len = header.payload_length as usize;
        let expected = HEADER_SIZE + payload_len + TAG_SIZE;
        if len != expected {
            return Err(CryptoError::InvalidDatagramLength {
                expected,
                actual: len,
            });
        }
        let mut tag = [0u8; TAG_SIZE];
        tag.copy_from_slice(&datagram[HEADER_SIZE + payload_len..expected]);
        let nonce_bytes = nonce_for(header.session_id, header.sequence);
        let nonce = Nonce::from_slice(&nonce_bytes);
        let (_, rest) = datagram.split_at_mut(HEADER_SIZE);
        let (ciphertext, _) = rest.split_at_mut(payload_len);
        self.receive_cipher
            .decrypt_in_place_detached(nonce, &aad, ciphertext, Tag::from_slice(&tag))
            .map_err(|_| CryptoError::AuthenticationFailed)?;
        if !self.replay.try_accept(header.sequence) {
            return Err(CryptoError::ReplayRejected);
        }
        Ok((header, ciphertext))
    }

    /// Authenticates and decrypts into a caller-provided payload buffer (allocation-free).
    /// The replay window is updated only after successful authentication.
    pub fn open_into(
        &mut self,
        datagram: &[u8],
        payload_out: &mut [u8],
    ) -> Result<MediaHeader, CryptoError> {
        let len = datagram.len();
        if len < MIN_DATAGRAM_LEN {
            return Err(CryptoError::DatagramTooShort {
                len,
                minimum: MIN_DATAGRAM_LEN,
            });
        }
        let mut aad = [0u8; HEADER_SIZE];
        aad.copy_from_slice(&datagram[..HEADER_SIZE]);
        let header = MediaHeader::parse(&aad)?;
        let payload_len = header.payload_length as usize;
        let expected = HEADER_SIZE + payload_len + TAG_SIZE;
        if len != expected {
            return Err(CryptoError::InvalidDatagramLength {
                expected,
                actual: len,
            });
        }
        if payload_out.len() < payload_len {
            return Err(CryptoError::DestinationTooSmall {
                required: payload_len,
                actual: payload_out.len(),
            });
        }
        payload_out[..payload_len]
            .copy_from_slice(&datagram[HEADER_SIZE..HEADER_SIZE + payload_len]);
        let mut tag = [0u8; TAG_SIZE];
        tag.copy_from_slice(&datagram[HEADER_SIZE + payload_len..expected]);
        let nonce_bytes = nonce_for(header.session_id, header.sequence);
        let nonce = Nonce::from_slice(&nonce_bytes);
        self.receive_cipher
            .decrypt_in_place_detached(
                nonce,
                &aad,
                &mut payload_out[..payload_len],
                Tag::from_slice(&tag),
            )
            .map_err(|_| CryptoError::AuthenticationFailed)?;
        if !self.replay.try_accept(header.sequence) {
            return Err(CryptoError::ReplayRejected);
        }
        Ok(header)
    }

    /// Convenience allocating open: authenticates, checks replay, returns (header, plaintext Vec).
    pub fn open(&mut self, datagram: &[u8]) -> Result<(MediaHeader, Vec<u8>), CryptoError> {
        let payload_capacity = datagram.len().saturating_sub(MIN_DATAGRAM_LEN);
        let mut payload = vec![0u8; payload_capacity];
        let header = self.open_into(datagram, &mut payload)?;
        payload.truncate(header.payload_length as usize);
        Ok((header, payload))
    }

    pub fn reset_replay(&mut self) {
        self.replay.reset();
    }

    pub fn highest_sequence(&self) -> Option<u32> {
        if self.replay.is_initialized() {
            Some(self.replay.highest())
        } else {
            None
        }
    }
}

impl fmt::Debug for MediaProtector {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MediaProtector")
            .field("highest_sequence", &self.highest_sequence())
            .finish_non_exhaustive()
    }
}

// ============================== Raw AES-256-GCM ==============================

/// Raw AES-256-GCM seal into a caller-provided buffer (allocation-free hot path).
///
/// - `key`: 32-byte AES-256 key; `nonce`: 12-byte GCM nonce (never reuse with the same key).
/// - `aad`: additional authenticated data (may be empty).
/// - Output layout: `out[..plaintext.len()]` = ciphertext, then 16-byte tag at
///   `out[plaintext.len()..plaintext.len() + TAG_SIZE]` (`ciphertext || tag`).
/// - Returns the number of bytes written (`plaintext.len() + TAG_SIZE`).
/// - The caller owns `out`; no heap allocation occurs. `out` beyond the returned length is untouched.
pub fn seal_raw_into(
    key: &[u8; KEY_SIZE],
    nonce: &[u8; NONCE_SIZE],
    aad: &[u8],
    plaintext: &[u8],
    out: &mut [u8],
) -> Result<usize, CryptoError> {
    RawAes256Gcm::new(key)?.seal_into(nonce, aad, plaintext, out)
}

/// Raw AES-256-GCM open into a caller-provided buffer (allocation-free hot path).
///
/// - `ciphertext_and_tag`: ciphertext followed by its 16-byte tag.
/// - Returns the plaintext length (`ciphertext_and_tag.len() - TAG_SIZE`).
/// - On authentication failure returns [`CryptoError::AuthenticationFailed`] and zeroes the
///   would-be plaintext prefix of `out`. Short input returns [`CryptoError::DatagramTooShort`].
pub fn open_raw_into(
    key: &[u8; KEY_SIZE],
    nonce: &[u8; NONCE_SIZE],
    aad: &[u8],
    ciphertext_and_tag: &[u8],
    out: &mut [u8],
) -> Result<usize, CryptoError> {
    RawAes256Gcm::new(key)?.open_into(nonce, aad, ciphertext_and_tag, out)
}

/// Reusable raw AES-256-GCM cipher (no framing, no replay window, no allocation).
/// Construct once with [`RawAes256Gcm::new`] and reuse for many buffers.
pub struct RawAes256Gcm {
    cipher: Aes256Gcm,
}

impl RawAes256Gcm {
    pub fn new(key: &[u8; KEY_SIZE]) -> Result<Self, CryptoError> {
        let cipher =
            Aes256Gcm::new_from_slice(key).map_err(|_| CryptoError::KeyDerivationFailed)?;
        Ok(Self { cipher })
    }

    /// See [`seal_raw_into`] for the output layout and return value.
    pub fn seal_into(
        &self,
        nonce: &[u8; NONCE_SIZE],
        aad: &[u8],
        plaintext: &[u8],
        out: &mut [u8],
    ) -> Result<usize, CryptoError> {
        let payload_len = plaintext.len();
        let required = payload_len
            .checked_add(TAG_SIZE)
            .ok_or(CryptoError::PayloadTooLarge(payload_len))?;
        if out.len() < required {
            return Err(CryptoError::DestinationTooSmall {
                required,
                actual: out.len(),
            });
        }
        out[..payload_len].copy_from_slice(plaintext);
        let tag = self
            .cipher
            .encrypt_in_place_detached(Nonce::from_slice(nonce), aad, &mut out[..payload_len])
            .map_err(|_| CryptoError::AuthenticationFailed)?;
        out[payload_len..required].copy_from_slice(tag.as_slice());
        Ok(required)
    }

    /// See [`open_raw_into`] for the input layout and return value.
    pub fn open_into(
        &self,
        nonce: &[u8; NONCE_SIZE],
        aad: &[u8],
        ciphertext_and_tag: &[u8],
        out: &mut [u8],
    ) -> Result<usize, CryptoError> {
        let total = ciphertext_and_tag.len();
        if total < TAG_SIZE {
            return Err(CryptoError::DatagramTooShort {
                len: total,
                minimum: TAG_SIZE,
            });
        }
        let plaintext_len = total - TAG_SIZE;
        if out.len() < plaintext_len {
            return Err(CryptoError::DestinationTooSmall {
                required: plaintext_len,
                actual: out.len(),
            });
        }
        let (ciphertext, tag_bytes) = ciphertext_and_tag.split_at(plaintext_len);
        out[..plaintext_len].copy_from_slice(ciphertext);
        let result = self.cipher.decrypt_in_place_detached(
            Nonce::from_slice(nonce),
            aad,
            &mut out[..plaintext_len],
            Tag::from_slice(tag_bytes),
        );
        match result {
            Ok(()) => Ok(plaintext_len),
            Err(_) => {
                out[..plaintext_len].fill(0);
                Err(CryptoError::AuthenticationFailed)
            }
        }
    }
}

impl fmt::Debug for RawAes256Gcm {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RawAes256Gcm").finish_non_exhaustive()
    }
}
