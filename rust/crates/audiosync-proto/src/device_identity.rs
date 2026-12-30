use crate::header::ProtoError;
use sha2::{Digest, Sha256};

/// Number of bytes in a device id (SHA-256 digest).
pub const DEVICE_ID_LEN: usize = 32;

/// Device id = SHA-256 of the X.509 SubjectPublicKeyInfo DER. Mirrors .NET DeviceIdentity.ComputeDeviceId.
pub fn device_id_from_spki(spki_der: &[u8]) -> Result<[u8; DEVICE_ID_LEN], ProtoError> {
    if spki_der.is_empty() {
        return Err(ProtoError::EmptySpki);
    }
    let digest = Sha256::digest(spki_der);
    let mut id = [0u8; DEVICE_ID_LEN];
    id.copy_from_slice(&digest);
    Ok(id)
}

/// Lowercase hex device id (64 chars), matching .NET ComputeDeviceId output.
pub fn device_id_hex(spki_der: &[u8]) -> Result<String, ProtoError> {
    let id = device_id_from_spki(spki_der)?;
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(DEVICE_ID_LEN * 2);
    for byte in id {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0x0F) as usize] as char);
    }
    Ok(out)
}
