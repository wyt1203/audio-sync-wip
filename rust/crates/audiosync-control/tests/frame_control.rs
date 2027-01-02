use audiosync_control::{
    read_frame, write_frame, ConnectionFeatures, ControlClient, ControlMessage, ControlMessageType,
    ControlServer, ControlServerOptions, DeviceCredentials, PairingOffer, PeerPolicy,
    TrustedDeviceStore,
};
use base64::Engine;
use std::io::Cursor;
use std::net::TcpListener;
use std::sync::Arc;
use std::thread;
use std::time::{SystemTime, UNIX_EPOCH};

#[test]
fn control_frame_roundtrip_camelcase_numeric_type_and_length_checks() {
    let mut message = ControlMessage::new(ControlMessageType::CreateSession);
    message.request_id = Some("req-1".to_string());
    message.approval_id = Some("approval-1".to_string());
    message.device_id = Some("a".repeat(64));
    message.display_name = Some("Phone".to_string());
    message.platform = Some("android".to_string());
    message.requested_features = Some(ConnectionFeatures::DEFAULT);
    message.features = Some(ConnectionFeatures::CAN_RECEIVE_AUDIO);
    message.status = Some("pending".to_string());
    message.expires_at_unix = Some(1_900_000_000);
    message.pairing_token = Some("tok".to_string());
    message.session_id = Some(42);
    message.session_secret = Some("c2VjcmV0".to_string());
    message.codec = Some("Opus".to_string());
    message.frame_ms = Some(10);
    message.pipelines = Some(vec![1, 2]);
    message.udp_port = Some(50000);

    let mut bytes = Vec::new();
    write_frame(&mut bytes, &message).unwrap();
    let declared = u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as usize;
    assert_eq!(declared, bytes.len() - 4);
    let json = std::str::from_utf8(&bytes[4..]).unwrap();
    assert!(json.contains("\"type\":7"));
    assert!(json.contains("\"udpPort\":50000"));
    assert!(json.contains("\"requestedFeatures\":3"));
    assert!(json.contains("\"approvalId\":\"approval-1\""));

    let mut cursor = Cursor::new(bytes);
    let parsed = read_frame(&mut cursor).unwrap().unwrap();
    assert_eq!(parsed.message_type, ControlMessageType::CreateSession);
    assert_eq!(parsed.request_id.as_deref(), Some("req-1"));
    assert_eq!(parsed.approval_id.as_deref(), Some("approval-1"));
    assert_eq!(parsed.requested_features, Some(ConnectionFeatures::DEFAULT));
    assert_eq!(parsed.features, Some(ConnectionFeatures::CAN_RECEIVE_AUDIO));
    assert_eq!(parsed.udp_port, Some(50000));
    assert_eq!(parsed.pipelines, Some(vec![1, 2]));
    assert!(read_frame(&mut cursor).unwrap().is_none());

    let zero = Cursor::new(vec![0u8, 0, 0, 0]);
    assert!(read_frame(&mut { zero }).is_err());
    let oversized = Cursor::new(vec![0u8, 0x10, 0, 1]);
    assert!(read_frame(&mut { oversized }).is_err());
    let truncated = Cursor::new(vec![0u8, 0, 0, 5, b'{']);
    assert!(read_frame(&mut { truncated }).is_err());
    let bad_json = Cursor::new({
        let mut data = vec![0u8, 0, 0, 2];
        data.extend_from_slice(b"{}");
        data
    });
    assert!(read_frame(&mut { bad_json }).is_err());

    for value in 1u8..=9 {
        let t = ControlMessageType::from_u8(value).unwrap();
        let mut msg = ControlMessage::new(t);
        msg.request_id = Some(format!("r{value}"));
        let mut buf = Vec::new();
        write_frame(&mut buf, &msg).unwrap();
        let decoded = read_frame(&mut Cursor::new(buf)).unwrap().unwrap();
        assert_eq!(decoded.message_type, t);
    }
    assert!(ControlMessageType::from_u8(0).is_none());
    assert!(ControlMessageType::from_u8(10).is_none());
}

#[test]
fn tls_control_flow_request_approve_watch_create_session() {
    let server_creds = DeviceCredentials::generate("Host").unwrap();
    let client_creds = DeviceCredentials::generate("Client").unwrap();
    let server_id = server_creds.device_id().to_string();
    let client_id = client_creds.device_id().to_string();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let server = Arc::new(
        ControlServer::new(
            server_creds,
            PeerPolicy::pin(&client_id).unwrap(),
            ControlServerOptions::default(),
        )
        .unwrap(),
    );
    let server_thread = Arc::clone(&server);
    let handle = thread::spawn(move || {
        server_thread
            .accept_and_serve(&listener)
            .map_err(|e| e.to_string())
    });
    let mut client =
        ControlClient::connect(addr, &client_creds, PeerPolicy::pin(&server_id).unwrap()).unwrap();

    let mut request = ControlMessage::new(ControlMessageType::RequestConnection);
    request.request_id = Some("req-1".to_string());
    request.device_id = Some(client_id.clone());
    request.display_name = Some("Pixel 9".to_string());
    request.platform = Some("android".to_string());
    request.requested_features = Some(ConnectionFeatures::DEFAULT);
    client.send(&request).unwrap();
    let result = client.receive().unwrap().unwrap();
    assert_eq!(
        result.message_type,
        ControlMessageType::RequestConnectionResult
    );
    assert_eq!(result.status.as_deref(), Some("pending"));
    let approval_id = result.approval_id.clone().unwrap();
    assert_eq!(result.device_id.as_deref(), Some(client_id.as_str()));
    assert!(result.expires_at_unix.unwrap() > 0);

    let mut watch = ControlMessage::new(ControlMessageType::WatchApproval);
    watch.request_id = Some("req-2".to_string());
    watch.approval_id = Some(approval_id.clone());
    client.send(&watch).unwrap();
    let first = client.receive().unwrap().unwrap();
    assert_eq!(first.message_type, ControlMessageType::ApprovalEvent);
    assert_eq!(first.status.as_deref(), Some("pending"));
    assert!(server.approve(&approval_id, None).unwrap());
    let approved = loop {
        let event = client.receive().unwrap().unwrap();
        assert_eq!(event.message_type, ControlMessageType::ApprovalEvent);
        if event.status.as_deref() != Some("pending") {
            break event;
        }
    };
    assert_eq!(approved.status.as_deref(), Some("approved"));
    assert_eq!(approved.features, Some(ConnectionFeatures::DEFAULT));

    let mut create = ControlMessage::new(ControlMessageType::CreateSession);
    create.request_id = Some("req-3".to_string());
    create.approval_id = Some(approval_id.clone());
    create.codec = Some("Opus".to_string());
    create.frame_ms = Some(10);
    create.pipelines = Some(vec![1, 2]);
    client.send(&create).unwrap();
    let session = client.receive().unwrap().unwrap();
    assert_eq!(
        session.message_type,
        ControlMessageType::CreateSessionResult
    );
    assert_ne!(session.session_id.unwrap(), 0);
    let secret = base64::engine::general_purpose::STANDARD
        .decode(session.session_secret.unwrap())
        .unwrap();
    assert_eq!(secret.len(), 32);
    assert_eq!(session.features, Some(ConnectionFeatures::DEFAULT));
    assert_eq!(session.codec.as_deref(), Some("Opus"));
    assert_eq!(session.frame_ms, Some(10));
    assert_eq!(session.pipelines, Some(vec![1, 2]));

    drop(client);
    let server_result = handle.join().unwrap();
    assert!(
        server_result.is_ok(),
        "server thread failed: {server_result:?}"
    );
    let grants = server.sessions();
    assert_eq!(grants.len(), 1);
    assert_eq!(grants[0].peer_device_id, client_id);
}

#[test]
fn create_session_requires_approval_and_can_receive_audio() {
    let server_creds = DeviceCredentials::generate("Host").unwrap();
    let client_creds = DeviceCredentials::generate("Client").unwrap();
    let server_id = server_creds.device_id().to_string();
    let client_id = client_creds.device_id().to_string();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let server = Arc::new(
        ControlServer::new(
            server_creds,
            PeerPolicy::pin(&client_id).unwrap(),
            ControlServerOptions::default(),
        )
        .unwrap(),
    );
    let server_thread = Arc::clone(&server);
    let handle = thread::spawn(move || {
        server_thread
            .accept_and_serve(&listener)
            .map_err(|e| e.to_string())
    });
    let mut client =
        ControlClient::connect(addr, &client_creds, PeerPolicy::pin(&server_id).unwrap()).unwrap();

    let mut request = ControlMessage::new(ControlMessageType::RequestConnection);
    request.request_id = Some("req-1".to_string());
    request.display_name = Some("Pixel".to_string());
    request.requested_features = Some(ConnectionFeatures::DEFAULT);
    client.send(&request).unwrap();
    let result = client.receive().unwrap().unwrap();
    let approval_id = result.approval_id.unwrap();

    let mut create = ControlMessage::new(ControlMessageType::CreateSession);
    create.request_id = Some("req-2".to_string());
    create.approval_id = Some(approval_id.clone());
    client.send(&create).unwrap();
    let pending_error = client.receive().unwrap().unwrap();
    assert_eq!(pending_error.message_type, ControlMessageType::Error);
    assert_eq!(pending_error.error.as_deref(), Some("not_approved"));

    assert!(server
        .approve(&approval_id, Some(ConnectionFeatures::CAN_SEND_AUDIO))
        .unwrap());
    create.request_id = Some("req-3".to_string());
    client.send(&create).unwrap();
    let feature_error = client.receive().unwrap().unwrap();
    assert_eq!(feature_error.message_type, ControlMessageType::Error);
    assert_eq!(feature_error.error.as_deref(), Some("feature_not_granted"));

    drop(client);
    let _ = handle.join().unwrap();
}

#[test]
fn pairing_token_pending_approvals_and_udp_port() {
    let server_creds = DeviceCredentials::generate("Host").unwrap();
    let client_creds = DeviceCredentials::generate("Client").unwrap();
    let server_id = server_creds.device_id().to_string();
    let client_id = client_creds.device_id().to_string();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let server = Arc::new(
        ControlServer::new(
            server_creds,
            PeerPolicy::pin(&client_id).unwrap(),
            ControlServerOptions::default(),
        )
        .unwrap(),
    );
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    let offer = PairingOffer::create(&client_id, "127.0.0.1", 38470, Some(120), now).unwrap();
    let token = offer.token().to_string();
    server.set_pairing_offer(Some(offer));
    let server_thread = Arc::clone(&server);
    let handle = thread::spawn(move || {
        server_thread
            .accept_and_serve(&listener)
            .map_err(|e| e.to_string())
    });
    let mut client =
        ControlClient::connect(addr, &client_creds, PeerPolicy::pin(&server_id).unwrap()).unwrap();

    let mut request = ControlMessage::new(ControlMessageType::RequestConnection);
    request.request_id = Some("r1".to_string());
    request.display_name = Some("Pixel".to_string());
    request.requested_features = Some(ConnectionFeatures::DEFAULT);
    client.send(&request).unwrap();
    let missing = client.receive().unwrap().unwrap();
    assert_eq!(missing.message_type, ControlMessageType::Error);
    assert_eq!(missing.error.as_deref(), Some("invalid_pairing_token"));
    assert!(server.pending_approvals().is_empty());

    request.request_id = Some("r2".to_string());
    request.pairing_token = Some("wrong-token".to_string());
    client.send(&request).unwrap();
    let wrong = client.receive().unwrap().unwrap();
    assert_eq!(wrong.error.as_deref(), Some("invalid_pairing_token"));
    assert!(server.pending_approvals().is_empty());

    request.request_id = Some("r3".to_string());
    request.pairing_token = Some(token.clone());
    client.send(&request).unwrap();
    let result = client.receive().unwrap().unwrap();
    assert_eq!(
        result.message_type,
        ControlMessageType::RequestConnectionResult
    );
    let approval_id = result.approval_id.clone().unwrap();
    let pending = server.pending_approvals();
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].id, approval_id);
    assert_eq!(pending[0].device_id, client_id);

    request.request_id = Some("r4".to_string());
    request.pairing_token = Some(token);
    client.send(&request).unwrap();
    let reused = client.receive().unwrap().unwrap();
    assert_eq!(reused.error.as_deref(), Some("invalid_pairing_token"));

    assert!(server.approve(&approval_id, None).unwrap());
    let mut create = ControlMessage::new(ControlMessageType::CreateSession);
    create.request_id = Some("c1".to_string());
    create.approval_id = Some(approval_id.clone());
    create.udp_port = Some(0);
    client.send(&create).unwrap();
    let bad_port = client.receive().unwrap().unwrap();
    assert_eq!(bad_port.message_type, ControlMessageType::Error);
    assert_eq!(bad_port.error.as_deref(), Some("invalid_udp_port"));

    create.request_id = Some("c2".to_string());
    create.udp_port = Some(41234);
    client.send(&create).unwrap();
    let session = client.receive().unwrap().unwrap();
    assert_eq!(
        session.message_type,
        ControlMessageType::CreateSessionResult
    );
    assert_eq!(session.udp_port, Some(41234));
    let grants = server.sessions();
    assert_eq!(grants.len(), 1);
    assert_eq!(grants[0].peer_device_id, client_id);
    assert_eq!(grants[0].udp_port, Some(41234));
    assert_eq!(
        grants[0].peer_addr.unwrap().ip(),
        std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST)
    );

    drop(client);
    let _ = handle.join().unwrap();
}

fn now_unix() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64
}

fn temp_store_path(tag: &str) -> std::path::PathBuf {
    let dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("target-test-tmp")
        .join(format!("{}-{}", tag, std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir.join("trusted.json")
}

fn connection_request(request_id: &str, display_name: &str) -> ControlMessage {
    let mut request = ControlMessage::new(ControlMessageType::RequestConnection);
    request.request_id = Some(request_id.to_string());
    request.display_name = Some(display_name.to_string());
    request.requested_features = Some(ConnectionFeatures::DEFAULT);
    request
}

#[test]
fn trusted_device_reconnect_skips_token_and_manual_approval() {
    let path = temp_store_path("trusted-reconnect");
    let server_creds = DeviceCredentials::generate("Host").unwrap();
    let client_creds = DeviceCredentials::generate("Client").unwrap();
    let server_id = server_creds.device_id().to_string();
    let client_id = client_creds.device_id().to_string();
    let listener = Arc::new(TcpListener::bind("127.0.0.1:0").unwrap());
    let addr = listener.local_addr().unwrap();
    let server = Arc::new(
        ControlServer::new(
            server_creds,
            PeerPolicy::pin(&client_id).unwrap(),
            ControlServerOptions::default(),
        )
        .unwrap(),
    );
    server.set_trusted_store(Some(TrustedDeviceStore::new(&path).unwrap()));

    // First connection: unknown device -> pending -> manual approve -> persisted.
    let listener_thread = Arc::clone(&listener);
    let server_thread = Arc::clone(&server);
    let handle = thread::spawn(move || {
        server_thread
            .accept_and_serve(&listener_thread)
            .map_err(|e| e.to_string())
    });
    let mut client =
        ControlClient::connect(addr, &client_creds, PeerPolicy::pin(&server_id).unwrap()).unwrap();
    let request = connection_request("r1", "Pixel");
    client.send(&request).unwrap();
    let result = client.receive().unwrap().unwrap();
    assert_eq!(
        result.message_type,
        ControlMessageType::RequestConnectionResult
    );
    assert_eq!(result.status.as_deref(), Some("pending"));
    let approval_id = result.approval_id.clone().unwrap();
    assert_eq!(server.pending_approvals().len(), 1);
    assert!(server.approve(&approval_id, None).unwrap());
    assert!(server.pending_approvals().is_empty());
    drop(client);
    handle.join().unwrap().unwrap();

    let reloaded = TrustedDeviceStore::new(&path).unwrap();
    assert!(reloaded.is_approved(&client_id));
    assert_eq!(
        reloaded.find(&client_id).unwrap().features,
        ConnectionFeatures::DEFAULT
    );
    assert!(reloaded.find(&client_id).unwrap().last_seen.is_some());
    assert!(path.exists());
    assert!(server.is_trusted(&client_id));
    assert!(server.last_store_error().is_none());

    // Trusted reconnect: pairing offer configured but no token sent; auto-approved.
    let offer =
        PairingOffer::create(&client_id, "127.0.0.1", 38470, Some(120), now_unix()).unwrap();
    server.set_pairing_offer(Some(offer));
    let listener_thread = Arc::clone(&listener);
    let server_thread = Arc::clone(&server);
    let handle = thread::spawn(move || {
        server_thread
            .accept_and_serve(&listener_thread)
            .map_err(|e| e.to_string())
    });
    let mut client =
        ControlClient::connect(addr, &client_creds, PeerPolicy::pin(&server_id).unwrap()).unwrap();
    let request = connection_request("r2", "Pixel 2");
    assert!(request.pairing_token.is_none());
    client.send(&request).unwrap();
    let result = client.receive().unwrap().unwrap();
    assert_eq!(
        result.message_type,
        ControlMessageType::RequestConnectionResult
    );
    assert_eq!(result.status.as_deref(), Some("approved"));
    let approval_id = result.approval_id.clone().unwrap();
    assert!(server.pending_approvals().is_empty());

    let mut watch = ControlMessage::new(ControlMessageType::WatchApproval);
    watch.request_id = Some("r3".to_string());
    watch.approval_id = Some(approval_id.clone());
    client.send(&watch).unwrap();
    let event = client.receive().unwrap().unwrap();
    assert_eq!(event.message_type, ControlMessageType::ApprovalEvent);
    assert_eq!(event.status.as_deref(), Some("approved"));
    assert_eq!(event.features, Some(ConnectionFeatures::DEFAULT));

    let mut create = ControlMessage::new(ControlMessageType::CreateSession);
    create.request_id = Some("r4".to_string());
    create.approval_id = Some(approval_id);
    create.udp_port = Some(41234);
    client.send(&create).unwrap();
    let session = client.receive().unwrap().unwrap();
    assert_eq!(
        session.message_type,
        ControlMessageType::CreateSessionResult
    );
    assert_ne!(session.session_id.unwrap(), 0);
    assert_eq!(session.udp_port, Some(41234));
    let grants = server.sessions();
    assert_eq!(grants.len(), 1);
    assert_eq!(grants[0].peer_device_id, client_id);
    drop(client);
    handle.join().unwrap().unwrap();

    let reloaded2 = TrustedDeviceStore::new(&path).unwrap();
    assert_eq!(reloaded2.find(&client_id).unwrap().name, "Pixel 2");
    assert!(reloaded2.find(&client_id).unwrap().last_seen.is_some());
    assert_eq!(
        reloaded2.find(&client_id).unwrap().features,
        ConnectionFeatures::DEFAULT
    );
    assert!(server.last_store_error().is_none());
    let _ = std::fs::remove_dir_all(path.parent().unwrap());
}

#[test]
fn unknown_device_needs_valid_pairing_token_even_with_trusted_store() {
    let path = temp_store_path("trusted-unknown");
    let server_creds = DeviceCredentials::generate("Host").unwrap();
    let client_creds = DeviceCredentials::generate("Client").unwrap();
    let server_id = server_creds.device_id().to_string();
    let client_id = client_creds.device_id().to_string();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let server = Arc::new(
        ControlServer::new(
            server_creds,
            PeerPolicy::pin(&client_id).unwrap(),
            ControlServerOptions::default(),
        )
        .unwrap(),
    );
    server.set_trusted_store(Some(TrustedDeviceStore::new(&path).unwrap()));
    let offer =
        PairingOffer::create(&client_id, "127.0.0.1", 38470, Some(120), now_unix()).unwrap();
    let token = offer.token().to_string();
    server.set_pairing_offer(Some(offer));
    let server_thread = Arc::clone(&server);
    let handle = thread::spawn(move || {
        server_thread
            .accept_and_serve(&listener)
            .map_err(|e| e.to_string())
    });
    let mut client =
        ControlClient::connect(addr, &client_creds, PeerPolicy::pin(&server_id).unwrap()).unwrap();

    let mut request = connection_request("r1", "Unknown");
    client.send(&request).unwrap();
    let missing = client.receive().unwrap().unwrap();
    assert_eq!(missing.message_type, ControlMessageType::Error);
    assert_eq!(missing.error.as_deref(), Some("invalid_pairing_token"));
    assert!(server.pending_approvals().is_empty());

    request.request_id = Some("r2".to_string());
    request.pairing_token = Some("wrong-token".to_string());
    client.send(&request).unwrap();
    let wrong = client.receive().unwrap().unwrap();
    assert_eq!(wrong.error.as_deref(), Some("invalid_pairing_token"));
    assert!(server.pending_approvals().is_empty());

    request.request_id = Some("r3".to_string());
    request.pairing_token = Some(token);
    client.send(&request).unwrap();
    let result = client.receive().unwrap().unwrap();
    assert_eq!(
        result.message_type,
        ControlMessageType::RequestConnectionResult
    );
    assert_eq!(result.status.as_deref(), Some("pending"));
    assert_eq!(server.pending_approvals().len(), 1);
    assert!(!server.is_trusted(&client_id));
    assert!(server.last_store_error().is_none());

    drop(client);
    let _ = handle.join().unwrap();
    let _ = std::fs::remove_dir_all(path.parent().unwrap());
}

#[test]
fn trusted_device_without_receive_audio_gets_feature_not_granted() {
    let path = temp_store_path("trusted-no-receive");
    let server_creds = DeviceCredentials::generate("Host").unwrap();
    let client_creds = DeviceCredentials::generate("Client").unwrap();
    let server_id = server_creds.device_id().to_string();
    let client_id = client_creds.device_id().to_string();
    let mut store = TrustedDeviceStore::new(&path).unwrap();
    store
        .add(
            &client_id,
            "Pixel",
            ConnectionFeatures::CAN_SEND_AUDIO,
            now_unix(),
        )
        .unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let server = Arc::new(
        ControlServer::new(
            server_creds,
            PeerPolicy::pin(&client_id).unwrap(),
            ControlServerOptions::default(),
        )
        .unwrap(),
    );
    server.set_trusted_store(Some(store));
    server.set_pairing_offer(Some(
        PairingOffer::create(&client_id, "127.0.0.1", 38470, Some(120), now_unix()).unwrap(),
    ));
    let server_thread = Arc::clone(&server);
    let handle = thread::spawn(move || {
        server_thread
            .accept_and_serve(&listener)
            .map_err(|e| e.to_string())
    });
    let mut client =
        ControlClient::connect(addr, &client_creds, PeerPolicy::pin(&server_id).unwrap()).unwrap();
    let request = connection_request("r1", "Pixel");
    client.send(&request).unwrap();
    let error = client.receive().unwrap().unwrap();
    assert_eq!(error.message_type, ControlMessageType::Error);
    assert_eq!(error.error.as_deref(), Some("feature_not_granted"));
    assert!(server.pending_approvals().is_empty());
    drop(client);
    let _ = handle.join().unwrap();

    let reloaded = TrustedDeviceStore::new(&path).unwrap();
    assert_eq!(
        reloaded.find(&client_id).unwrap().features,
        ConnectionFeatures::CAN_SEND_AUDIO
    );
    assert!(server.last_store_error().is_none());
    let _ = std::fs::remove_dir_all(path.parent().unwrap());
}
