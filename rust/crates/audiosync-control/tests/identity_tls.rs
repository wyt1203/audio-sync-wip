use audiosync_control::tls::build_client_config_no_auth;
use audiosync_control::{accept, certificate_info, connect, DeviceCredentials, PeerPolicy};
use rustls::pki_types::ServerName;
use rustls::{ClientConnection, ProtocolVersion, StreamOwned};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

#[test]
fn identity_generate_load_and_spki_device_id() {
    let host = DeviceCredentials::generate("Host").unwrap();
    assert_eq!(host.device_id().len(), 64);
    assert!(host
        .device_id()
        .bytes()
        .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()));
    let info = certificate_info(host.certificate_der()).unwrap();
    assert_eq!(host.device_id(), info.device_id);
    assert_eq!(
        host.device_id(),
        audiosync_proto::device_id_hex(&info.spki_der).unwrap()
    );
    assert!(info.not_after - info.not_before >= 364 * 86_400);
    assert!(info.not_after - info.not_before <= 366 * 86_400);

    let loaded = DeviceCredentials::load(
        host.certificate_pem(),
        host.private_key_pem(),
        Some(host.device_id()),
        Some("Loaded"),
    )
    .unwrap();
    assert_eq!(loaded.device_id(), host.device_id());
    assert_eq!(loaded.certificate_der(), host.certificate_der());
    assert_eq!(loaded.display_name(), "Loaded");
    assert!(DeviceCredentials::load(
        host.certificate_pem(),
        host.private_key_pem(),
        Some(&"0".repeat(64)),
        None
    )
    .is_err());
    assert!(DeviceCredentials::load("not a pem", host.private_key_pem(), None, None).is_err());
}

#[test]
fn mutual_tls_localhost_handshake_with_spki_pins() {
    let server = DeviceCredentials::generate("Host").unwrap();
    let client = DeviceCredentials::generate("Client").unwrap();
    let server_id = server.device_id().to_string();
    let client_id = client.device_id().to_string();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let handle = thread::spawn(move || -> Result<(), String> {
        let mut stream = accept(
            &listener,
            &server,
            PeerPolicy::pin(&client_id).map_err(|e| e.to_string())?,
        )
        .map_err(|e| e.to_string())?;
        assert_eq!(
            stream.conn.protocol_version(),
            Some(ProtocolVersion::TLSv1_3)
        );
        let mut buffer = [0u8; 4];
        stream.read_exact(&mut buffer).map_err(|e| e.to_string())?;
        stream.write_all(&buffer).map_err(|e| e.to_string())?;
        stream.flush().map_err(|e| e.to_string())?;
        Ok(())
    });
    let mut stream = connect(addr, &client, PeerPolicy::pin(&server_id).unwrap()).unwrap();
    assert_eq!(
        stream.conn.protocol_version(),
        Some(ProtocolVersion::TLSv1_3)
    );
    stream.write_all(b"ping").unwrap();
    stream.flush().unwrap();
    let mut buffer = [0u8; 4];
    stream.read_exact(&mut buffer).unwrap();
    assert_eq!(&buffer, b"ping");
    drop(stream);
    handle.join().unwrap().unwrap();
}

#[test]
fn tls_rejects_wrong_server_pin() {
    let server = DeviceCredentials::generate("Host").unwrap();
    let client = DeviceCredentials::generate("Client").unwrap();
    let wrong = DeviceCredentials::generate("Wrong").unwrap();
    let client_id = client.device_id().to_string();
    let wrong_id = wrong.device_id().to_string();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let handle = thread::spawn(move || -> Result<(), String> {
        let _ = accept(
            &listener,
            &server,
            PeerPolicy::pin(&client_id).map_err(|e| e.to_string())?,
        )
        .map_err(|e| e.to_string())?;
        Ok(())
    });
    let result = connect(addr, &client, PeerPolicy::pin(&wrong_id).unwrap());
    assert!(result.is_err());
    let _ = handle.join().unwrap();
}

#[test]
fn server_rejects_missing_client_certificate() {
    let server = DeviceCredentials::generate("Host").unwrap();
    let client = DeviceCredentials::generate("Client").unwrap();
    let server_id = server.device_id().to_string();
    let client_id = client.device_id().to_string();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let handle = thread::spawn(move || -> Result<(), String> {
        let _ = accept(
            &listener,
            &server,
            PeerPolicy::pin(&client_id).map_err(|e| e.to_string())?,
        )
        .map_err(|e| e.to_string())?;
        Ok(())
    });
    let config = build_client_config_no_auth(PeerPolicy::pin(&server_id).unwrap()).unwrap();
    let tcp = TcpStream::connect(addr).unwrap();
    tcp.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    tcp.set_write_timeout(Some(Duration::from_secs(5))).unwrap();
    let conn = ClientConnection::new(Arc::new(config), ServerName::try_from("audiosync").unwrap())
        .unwrap();
    let mut stream = StreamOwned::new(conn, tcp);
    let _client_result = loop {
        if !stream.conn.is_handshaking() {
            break Ok(());
        }
        if let Err(err) = stream.conn.complete_io(&mut stream.sock) {
            break Err(err);
        }
    };
    let server_result = handle.join().unwrap();
    assert!(
        server_result.is_err(),
        "server must reject a client without a certificate"
    );
}

#[test]
fn accept_any_allows_unknown_valid_client_but_rejects_expired_and_missing() {
    let server = DeviceCredentials::generate("Host").unwrap();
    let client = DeviceCredentials::generate("Client").unwrap();
    let server_id = server.device_id().to_string();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let server_for_thread = server.clone();
    let handle = thread::spawn(move || -> Result<(), String> {
        let mut stream = accept(&listener, &server_for_thread, PeerPolicy::accept_any())
            .map_err(|e| e.to_string())?;
        let mut buffer = [0u8; 4];
        stream.read_exact(&mut buffer).map_err(|e| e.to_string())?;
        stream.write_all(&buffer).map_err(|e| e.to_string())?;
        stream.flush().map_err(|e| e.to_string())?;
        Ok(())
    });
    let mut stream = connect(addr, &client, PeerPolicy::pin(&server_id).unwrap()).unwrap();
    stream.write_all(b"ping").unwrap();
    stream.flush().unwrap();
    let mut buffer = [0u8; 4];
    stream.read_exact(&mut buffer).unwrap();
    assert_eq!(&buffer, b"ping");
    drop(stream);
    handle.join().unwrap().unwrap();

    // Expired certificate: policy validation rejects it and a TLS server with accept_any rejects the handshake.
    let now = time::OffsetDateTime::now_utc();
    let mut params = rcgen::CertificateParams::new(vec!["audiosync".to_string()]).unwrap();
    params.distinguished_name = rcgen::DistinguishedName::new();
    params
        .distinguished_name
        .push(rcgen::DnType::CommonName, "audiosync");
    params.not_before = now - time::Duration::days(400);
    params.not_after = now - time::Duration::days(30);
    let key = rcgen::KeyPair::generate_for(&rcgen::PKCS_ECDSA_P256_SHA256).unwrap();
    let cert = params.self_signed(&key).unwrap();
    let expired = DeviceCredentials::load(&cert.pem(), &key.serialize_pem(), None, None).unwrap();
    let now_unix = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    assert!(PeerPolicy::accept_any()
        .validate(expired.certificate_der(), now_unix)
        .is_err());
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let server_for_thread = server.clone();
    let handle = thread::spawn(move || -> Result<(), String> {
        let _ = accept(&listener, &server_for_thread, PeerPolicy::accept_any())
            .map_err(|e| e.to_string())?;
        Ok(())
    });
    let _ = connect(addr, &expired, PeerPolicy::pin(&server_id).unwrap());
    let expired_server_result = handle.join().unwrap();
    assert!(
        expired_server_result.is_err(),
        "expired client certificate must be rejected"
    );

    // Missing client certificate is still rejected with accept_any.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let server_for_thread = server.clone();
    let handle = thread::spawn(move || -> Result<(), String> {
        let _ = accept(&listener, &server_for_thread, PeerPolicy::accept_any())
            .map_err(|e| e.to_string())?;
        Ok(())
    });
    let config = build_client_config_no_auth(PeerPolicy::pin(&server_id).unwrap()).unwrap();
    let tcp = TcpStream::connect(addr).unwrap();
    tcp.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    tcp.set_write_timeout(Some(Duration::from_secs(5))).unwrap();
    let conn = ClientConnection::new(Arc::new(config), ServerName::try_from("audiosync").unwrap())
        .unwrap();
    let mut stream = StreamOwned::new(conn, tcp);
    let _client_result = loop {
        if !stream.conn.is_handshaking() {
            break Ok(());
        }
        if let Err(err) = stream.conn.complete_io(&mut stream.sock) {
            break Err(err);
        }
    };
    assert!(
        handle.join().unwrap().is_err(),
        "missing client certificate must be rejected"
    );
}
