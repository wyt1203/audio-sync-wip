use crate::error::ControlError;
use crate::identity::{certificate_info, validate_device_id, CertificateInfo, DeviceCredentials};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
#[allow(deprecated)]
fn crypto_provider() -> rustls::crypto::CryptoProvider {
    rustls::crypto::ring::default_provider()
}
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::server::danger::{ClientCertVerified, ClientCertVerifier};
use rustls::{
    ClientConfig, ClientConnection, DigitallySignedStruct, DistinguishedName, Error as RustlsError,
    ServerConfig, ServerConnection, SignatureScheme, StreamOwned,
};
use std::net::{TcpListener, TcpStream, ToSocketAddrs};
use std::sync::Arc;
use std::time::Duration;

/// Peer identity policy: require the certificate SPKI deviceId to equal a pin and/or be in an allow-list.
#[derive(Clone, Debug)]
pub struct PeerPolicy {
    pinned: Option<String>,
    allowlist: Option<Vec<String>>,
    accept_any: bool,
}

impl PeerPolicy {
    pub fn pin(device_id: &str) -> Result<Self, ControlError> {
        Ok(Self {
            pinned: Some(validate_device_id(device_id)?),
            allowlist: None,
            accept_any: false,
        })
    }

    pub fn allowlist<I, S>(ids: I) -> Result<Self, ControlError>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        let mut allowlist = Vec::new();
        for id in ids {
            allowlist.push(validate_device_id(id.as_ref())?);
        }
        if allowlist.is_empty() {
            return Err(ControlError::InvalidInput(
                "allow-list must not be empty".to_string(),
            ));
        }
        Ok(Self {
            pinned: None,
            allowlist: Some(allowlist),
            accept_any: false,
        })
    }

    /// Accepts any parseable, currently valid ECDSA certificate without an SPKI pin or allow-list match.
    ///
    /// Intended ONLY for first-time pairing / approval flows where the host does not yet know the
    /// client's deviceId. rustls still verifies the TLS handshake signature, the certificate must be
    /// ECDSA and within its validity window, and the security anchors are the one-time pairing token
    /// plus local host approval. Do NOT use this policy for connections to already-known devices;
    /// use `pin` or `allowlist` instead.
    pub fn accept_any() -> Self {
        Self {
            pinned: None,
            allowlist: None,
            accept_any: true,
        }
    }

    pub fn validate(
        &self,
        certificate_der: &[u8],
        now_unix: i64,
    ) -> Result<CertificateInfo, ControlError> {
        let info = certificate_info(certificate_der)?;
        if now_unix < info.not_before || now_unix > info.not_after {
            return Err(ControlError::Rejected(
                "certificate is outside its validity window".to_string(),
            ));
        }
        if let Some(pin) = &self.pinned {
            if pin != &info.device_id {
                return Err(ControlError::Rejected(format!(
                    "certificate deviceId {} does not match pinned deviceId {}",
                    info.device_id, pin
                )));
            }
        }
        if let Some(allowlist) = &self.allowlist {
            if !allowlist.iter().any(|id| id == &info.device_id) {
                return Err(ControlError::Rejected(format!(
                    "certificate deviceId {} is not in the allow-list",
                    info.device_id
                )));
            }
        }
        if !self.accept_any && self.pinned.is_none() && self.allowlist.is_none() {
            return Err(ControlError::Rejected(
                "no SPKI pin or allow-list configured".to_string(),
            ));
        }
        Ok(info)
    }
}

/// Custom rustls verifier used for both server and client certificates: SPKI pin/allow-list + validity.
#[derive(Clone, Debug)]
pub struct SpkiVerifier {
    policy: PeerPolicy,
}

impl SpkiVerifier {
    pub fn new(policy: PeerPolicy) -> Self {
        Self { policy }
    }

    fn verify_peer(&self, cert: &CertificateDer<'_>, now: UnixTime) -> Result<(), RustlsError> {
        self.policy
            .validate(cert.as_ref(), now.as_secs() as i64)
            .map(|_| ())
            .map_err(|err| RustlsError::General(err.to_string()))
    }
}

fn verify_tls12(
    message: &[u8],
    cert: &CertificateDer<'_>,
    dss: &DigitallySignedStruct,
) -> Result<HandshakeSignatureValid, RustlsError> {
    let provider = crypto_provider();
    rustls::crypto::verify_tls12_signature(
        message,
        cert,
        dss,
        &provider.signature_verification_algorithms,
    )
}

fn verify_tls13(
    message: &[u8],
    cert: &CertificateDer<'_>,
    dss: &DigitallySignedStruct,
) -> Result<HandshakeSignatureValid, RustlsError> {
    let provider = crypto_provider();
    rustls::crypto::verify_tls13_signature(
        message,
        cert,
        dss,
        &provider.signature_verification_algorithms,
    )
}

impl ServerCertVerifier for SpkiVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        now: UnixTime,
    ) -> Result<ServerCertVerified, RustlsError> {
        self.verify_peer(end_entity, now)?;
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, RustlsError> {
        verify_tls12(message, cert, dss)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, RustlsError> {
        verify_tls13(message, cert, dss)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        crypto_provider()
            .signature_verification_algorithms
            .supported_schemes()
    }
}

impl ClientCertVerifier for SpkiVerifier {
    fn root_hint_subjects(&self) -> &[DistinguishedName] {
        &[]
    }

    fn verify_client_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        now: UnixTime,
    ) -> Result<ClientCertVerified, RustlsError> {
        self.verify_peer(end_entity, now)?;
        Ok(ClientCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, RustlsError> {
        verify_tls12(message, cert, dss)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, RustlsError> {
        verify_tls13(message, cert, dss)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        crypto_provider()
            .signature_verification_algorithms
            .supported_schemes()
    }
}

pub fn build_server_config(
    identity: &DeviceCredentials,
    policy: PeerPolicy,
) -> Result<ServerConfig, ControlError> {
    let provider = Arc::new(crypto_provider());
    let config = ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()?
        .with_client_cert_verifier(Arc::new(SpkiVerifier::new(policy)))
        .with_single_cert(identity.certificate_chain(), identity.private_key_der()?)?;
    Ok(config)
}

pub fn build_client_config(
    identity: &DeviceCredentials,
    policy: PeerPolicy,
) -> Result<ClientConfig, ControlError> {
    let provider = Arc::new(crypto_provider());
    let config = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(SpkiVerifier::new(policy)))
        .with_client_auth_cert(identity.certificate_chain(), identity.private_key_der()?)?;
    Ok(config)
}

/// Client config without a client certificate (used to test mandatory client auth rejection).
pub fn build_client_config_no_auth(policy: PeerPolicy) -> Result<ClientConfig, ControlError> {
    let provider = Arc::new(crypto_provider());
    let config = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(SpkiVerifier::new(policy)))
        .with_no_client_auth();
    Ok(config)
}

pub fn connect(
    addr: impl ToSocketAddrs,
    identity: &DeviceCredentials,
    policy: PeerPolicy,
) -> Result<StreamOwned<ClientConnection, TcpStream>, ControlError> {
    let config = Arc::new(build_client_config(identity, policy)?);
    let tcp = TcpStream::connect(addr)?;
    tcp.set_nodelay(true).ok();
    tcp.set_read_timeout(Some(Duration::from_secs(10))).ok();
    tcp.set_write_timeout(Some(Duration::from_secs(10))).ok();
    let server_name =
        ServerName::try_from("audiosync").map_err(|err| ControlError::Tls(err.to_string()))?;
    let conn = ClientConnection::new(config, server_name)?;
    let mut stream = StreamOwned::new(conn, tcp);
    while stream.conn.is_handshaking() {
        stream.conn.complete_io(&mut stream.sock)?;
    }
    Ok(stream)
}

pub fn accept(
    listener: &TcpListener,
    identity: &DeviceCredentials,
    policy: PeerPolicy,
) -> Result<StreamOwned<ServerConnection, TcpStream>, ControlError> {
    let config = Arc::new(build_server_config(identity, policy)?);
    let (tcp, _) = listener.accept()?;
    tcp.set_nodelay(true).ok();
    tcp.set_read_timeout(Some(Duration::from_secs(10))).ok();
    tcp.set_write_timeout(Some(Duration::from_secs(10))).ok();
    let conn = ServerConnection::new(config)?;
    let mut stream = StreamOwned::new(conn, tcp);
    while stream.conn.is_handshaking() {
        stream.conn.complete_io(&mut stream.sock)?;
    }
    Ok(stream)
}

pub fn peer_device_id(conn: &ServerConnection) -> Result<String, ControlError> {
    let certificate = conn
        .peer_certificates()
        .and_then(|certs| certs.first())
        .ok_or_else(|| ControlError::Rejected("client certificate is missing".to_string()))?;
    Ok(certificate_info(certificate.as_ref())?.device_id)
}
