use crate::error::ControlError;
use rcgen::{
    CertificateParams, DistinguishedName, DnType, ExtendedKeyUsagePurpose, IsCa, KeyPair,
    KeyUsagePurpose,
};
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use std::io::{BufReader, Cursor};
use time::{Duration, OffsetDateTime};
use x509_parser::prelude::{FromDer, X509Certificate};
use x509_parser::public_key::PublicKey;

#[derive(Clone, Debug)]
pub struct CertificateInfo {
    pub device_id: String,
    pub spki_der: Vec<u8>,
    pub not_before: i64,
    pub not_after: i64,
}

#[derive(Clone, Debug)]
pub struct DeviceCredentials {
    device_id: String,
    display_name: String,
    certificate_pem: String,
    private_key_pem: String,
    certificate_der: Vec<u8>,
}

impl DeviceCredentials {
    /// Generates a self-signed ECDSA P-256 certificate (CN=audiosync, 365 days) and PKCS#8 key.
    pub fn generate(display_name: &str) -> Result<Self, ControlError> {
        let name = validate_display_name(display_name)?;
        let mut params = CertificateParams::new(vec!["audiosync".to_string()])
            .map_err(|err| ControlError::Certificate(err.to_string()))?;
        params.distinguished_name = DistinguishedName::new();
        params
            .distinguished_name
            .push(DnType::CommonName, "audiosync");
        params.is_ca = IsCa::NoCa;
        params.not_before = OffsetDateTime::now_utc();
        params.not_after = params.not_before + Duration::days(365);
        params.key_usages = vec![KeyUsagePurpose::DigitalSignature];
        params.extended_key_usages = vec![
            ExtendedKeyUsagePurpose::ServerAuth,
            ExtendedKeyUsagePurpose::ClientAuth,
        ];
        let key_pair = KeyPair::generate_for(&rcgen::PKCS_ECDSA_P256_SHA256)
            .map_err(|err| ControlError::Certificate(err.to_string()))?;
        let certificate = params
            .self_signed(&key_pair)
            .map_err(|err| ControlError::Certificate(err.to_string()))?;
        let certificate_der = certificate.der().to_vec();
        let certificate_pem = certificate.pem();
        let private_key_pem = key_pair.serialize_pem();
        let info = certificate_info(&certificate_der)?;
        Ok(Self {
            device_id: info.device_id,
            display_name: name,
            certificate_pem,
            private_key_pem,
            certificate_der,
        })
    }

    /// Loads PEM certificate and private key, validates the key material and optional expected deviceId.
    pub fn load(
        certificate_pem: &str,
        private_key_pem: &str,
        expected_device_id: Option<&str>,
        display_name: Option<&str>,
    ) -> Result<Self, ControlError> {
        if certificate_pem.trim().is_empty() || private_key_pem.trim().is_empty() {
            return Err(ControlError::InvalidInput(
                "certificate and private key PEM are required".to_string(),
            ));
        }
        let mut cert_reader = BufReader::new(Cursor::new(certificate_pem.as_bytes()));
        let certs: Vec<CertificateDer<'static>> = rustls_pemfile::certs(&mut cert_reader)
            .collect::<Result<Vec<_>, _>>()
            .map_err(|err| ControlError::Certificate(err.to_string()))?;
        let certificate_der = certs
            .first()
            .ok_or_else(|| ControlError::Certificate("no certificate found in PEM".to_string()))?
            .as_ref()
            .to_vec();
        let mut key_reader = BufReader::new(Cursor::new(private_key_pem.as_bytes()));
        let private_key = rustls_pemfile::private_key(&mut key_reader)
            .map_err(|err| ControlError::Certificate(err.to_string()))?
            .ok_or_else(|| ControlError::Certificate("no private key found in PEM".to_string()))?;
        drop(private_key);
        let info = certificate_info(&certificate_der)?;
        if let Some(expected) = expected_device_id {
            let expected = validate_device_id(expected)?;
            if expected != info.device_id {
                return Err(ControlError::Rejected(format!(
                    "certificate deviceId {} does not match expected {}",
                    info.device_id, expected
                )));
            }
        }
        let name = match display_name {
            Some(value) => validate_display_name(value)?,
            None => "audiosync".to_string(),
        };
        Ok(Self {
            device_id: info.device_id,
            display_name: name,
            certificate_pem: certificate_pem.to_string(),
            private_key_pem: private_key_pem.to_string(),
            certificate_der,
        })
    }

    pub fn device_id(&self) -> &str {
        &self.device_id
    }

    pub fn display_name(&self) -> &str {
        &self.display_name
    }

    pub fn certificate_pem(&self) -> &str {
        &self.certificate_pem
    }

    pub fn private_key_pem(&self) -> &str {
        &self.private_key_pem
    }

    pub fn certificate_der(&self) -> &[u8] {
        &self.certificate_der
    }

    pub fn certificate_chain(&self) -> Vec<CertificateDer<'static>> {
        vec![CertificateDer::from(self.certificate_der.clone())]
    }

    pub fn private_key_der(&self) -> Result<PrivateKeyDer<'static>, ControlError> {
        let mut reader = BufReader::new(Cursor::new(self.private_key_pem.as_bytes()));
        rustls_pemfile::private_key(&mut reader)
            .map_err(|err| ControlError::Certificate(err.to_string()))?
            .ok_or_else(|| ControlError::Certificate("no private key found in PEM".to_string()))
    }
}

/// Parses the certificate, extracts the raw SPKI DER, deviceId and validity window.
pub fn certificate_info(certificate_der: &[u8]) -> Result<CertificateInfo, ControlError> {
    let (_, cert) = X509Certificate::from_der(certificate_der)
        .map_err(|err| ControlError::Certificate(format!("X.509 parse failed: {err}")))?;
    let public_key = cert.public_key();
    match public_key.parsed() {
        Ok(PublicKey::EC(_)) => {}
        Ok(_) => {
            return Err(ControlError::Certificate(
                "only ECDSA device certificates are accepted".to_string(),
            ))
        }
        Err(err) => {
            return Err(ControlError::Certificate(format!(
                "invalid public key: {err}"
            )))
        }
    }
    let spki_der = public_key.raw.to_vec();
    let device_id = device_id_from_spki(&spki_der)?;
    Ok(CertificateInfo {
        device_id,
        spki_der,
        not_before: cert.validity().not_before.timestamp(),
        not_after: cert.validity().not_after.timestamp(),
    })
}

/// Lowercase hex SHA-256 of the SPKI DER (same as .NET DeviceIdentity.ComputeDeviceId).
pub fn device_id_from_spki(spki_der: &[u8]) -> Result<String, ControlError> {
    audiosync_proto::device_id_hex(spki_der)
        .map_err(|err| ControlError::Certificate(err.to_string()))
}

pub fn is_valid_device_id(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|b| b.is_ascii_hexdigit())
}

pub fn validate_device_id(value: &str) -> Result<String, ControlError> {
    if !is_valid_device_id(value) {
        return Err(ControlError::InvalidInput(
            "deviceId must be 64 hexadecimal characters".to_string(),
        ));
    }
    Ok(value.to_ascii_lowercase())
}

fn validate_display_name(value: &str) -> Result<String, ControlError> {
    let trimmed = value.trim();
    if trimmed.is_empty() || trimmed.chars().count() > 128 || trimmed.chars().any(char::is_control)
    {
        return Err(ControlError::InvalidInput(
            "display name must be 1..=128 chars without control characters".to_string(),
        ));
    }
    Ok(trimmed.to_string())
}
