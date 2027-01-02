//! AudioSync Rust control plane: device identity, SPKI-pinned mTLS, QR pairing,
//! host approval gate, trusted-device persistence and the JSON control frame protocol.
//!
//! Mirrors the .NET AudioSync.Control MVP slice. TLS is rustls 0.23 with the ring provider,
//! TLS 1.3 only, mutual certificates and custom SPKI pin/allow-list verification.

#![forbid(unsafe_code)]

pub mod approval;
pub mod control;
pub mod discovery;
pub mod error;
pub mod frame;
pub mod identity;
pub mod pairing;
pub mod store;
pub mod tls;

pub use approval::{
    ApprovalOutcome, ApprovalRequest, ApprovalStatus, ConnectionFeatures, HostApprovalGate,
};
pub use control::{ControlClient, ControlServer, ControlServerOptions, SessionGrant};
pub use discovery::{browse, DiscoveredHost, MdnsAdvertiser, SERVICE_TYPE as MDNS_SERVICE_TYPE};
pub use error::ControlError;
pub use frame::{read_frame, write_frame, ControlMessage, ControlMessageType, MAX_FRAME_BYTES};
pub use identity::{
    certificate_info, device_id_from_spki, is_valid_device_id, validate_device_id, CertificateInfo,
    DeviceCredentials,
};
pub use pairing::{PairingOffer, PairingQrPayload};
pub use store::{TrustedDevice, TrustedDeviceStore};
pub use tls::{
    accept, build_client_config, build_server_config, connect, peer_device_id, PeerPolicy,
    SpkiVerifier,
};
