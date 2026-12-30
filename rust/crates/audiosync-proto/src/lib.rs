//! AudioSync v1 wire primitives shared by the Rust media core.
//!
//! This crate mirrors the .NET AudioSync.Core types:
//! - MediaHeader (20-byte big-endian header, see Protocol/MediaPacket.cs)
//! - ReplayWindow (64-packet sliding anti-replay window)
//! - DeviceIdentity (SHA-256 of the certificate SPKI DER)
//!
//! Parsing and serialization are allocation-free. ReplayWindow intentionally
//! assumes sequence numbers do not wrap (2^32 packets is about 497 days at 10 ms).

#![forbid(unsafe_code)]

pub mod device_identity;
pub mod header;
pub mod replay;

pub use device_identity::{device_id_from_spki, device_id_hex, DEVICE_ID_LEN};
pub use header::{
    CodecId, FrameDuration, MediaFlags, MediaHeader, PacketType, ProtoError, HEADER_SIZE,
};
pub use replay::ReplayWindow;
