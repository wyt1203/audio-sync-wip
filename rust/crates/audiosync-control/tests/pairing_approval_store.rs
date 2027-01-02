use audiosync_control::{
    ApprovalStatus, ConnectionFeatures, ControlError, HostApprovalGate, PairingOffer,
    PairingQrPayload, TrustedDeviceStore,
};
use std::path::PathBuf;

fn id(byte: char) -> String {
    byte.to_string().repeat(64)
}

fn temp_path(tag: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("target-test-tmp")
        .join(format!("{}-{}", tag, std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir.join("trusted.json")
}

#[test]
fn qr_roundtrip_hosts_ipv4_ipv6_and_legacy_combined() {
    let payload = PairingQrPayload {
        host: "192.168.1.50".to_string(),
        port: 38470,
        device_id: id('a'),
        token: "abcDEF_-123".to_string(),
        expires_at_unix: 1_900_000_000,
    };
    let uri = payload.to_uri().unwrap();
    assert!(uri.starts_with("audiosync://pair?host=192.168.1.50&port=38470&id="));
    assert_eq!(PairingQrPayload::parse(&uri).unwrap(), payload);

    let ipv6 = PairingQrPayload {
        host: "fe80::1".to_string(),
        ..payload.clone()
    };
    let uri6 = ipv6.to_uri().unwrap();
    assert!(uri6.contains("host=[fe80::1]&port=38470"), "uri was {uri6}");
    assert_eq!(PairingQrPayload::parse(&uri6).unwrap(), ipv6);

    let legacy = format!(
        "audiosync://pair?host=10.0.0.2:29150&id={}&t=token&exp=123",
        id('b')
    );
    let parsed = PairingQrPayload::parse(&legacy).unwrap();
    assert_eq!(parsed.host, "10.0.0.2");
    assert_eq!(parsed.port, 29150);
    assert!(parsed.is_expired(123));

    assert!(PairingQrPayload::parse("https://example.com").is_err());
    assert!(PairingQrPayload::parse("audiosync://pair?host=x&port=0&id=bad&t=t&exp=1").is_err());
    assert!(PairingQrPayload {
        host: "bad host".to_string(),
        ..payload
    }
    .to_uri()
    .is_err());
}

#[test]
fn pairing_offer_token_code_one_time_ttl_and_lockout() {
    let now = 1_000_000;
    let mut offer = PairingOffer::create(&id('a'), "10.0.0.2", 38470, Some(120), now).unwrap();
    assert_eq!(offer.token().len(), 43);
    assert_eq!(offer.code().len(), 6);
    assert_eq!(offer.expires_at(), now + 120);
    assert_eq!(offer.uri().unwrap(), offer.payload().to_uri().unwrap());
    let token = offer.token().to_string();
    let code = offer.code().to_string();
    assert!(!offer.try_redeem_token("wrong", now));
    assert!(offer.try_redeem_token(&token, now + 1));
    assert!(offer.is_redeemed());
    assert!(!offer.try_redeem_token(&token, now + 2));
    assert!(!offer.try_redeem_code(&code, now + 3));

    let mut by_code = PairingOffer::create(&id('b'), "10.0.0.3", 38470, Some(120), now).unwrap();
    let token = by_code.token().to_string();
    let code = by_code.code().to_string();
    let wrong = if code == "000000" { "000001" } else { "000000" };
    assert!(!by_code.try_redeem_code(wrong, now));
    assert_eq!(by_code.attempts(), 1);
    assert!(by_code.try_redeem_code(&code, now + 5));
    assert!(!by_code.try_redeem_token(&token, now + 6));

    let mut locked = PairingOffer::create(&id('c'), "10.0.0.4", 38470, Some(120), now).unwrap();
    let code = locked.code().to_string();
    let wrong = if code == "000000" { "000001" } else { "000000" };
    for _ in 0..PairingOffer::MAX_ATTEMPTS {
        assert!(!locked.try_redeem_code(wrong, now + 1));
    }
    assert!(locked.is_locked());
    assert_eq!(locked.attempts(), 5);
    assert!(!locked.try_redeem_code(&code, now + 2));

    let mut expired = PairingOffer::create(&id('d'), "10.0.0.5", 38470, Some(60), now).unwrap();
    let token = expired.token().to_string();
    assert!(!expired.try_redeem_token(&token, now + 60));
    assert!(PairingOffer::create(&id('e'), "h", 0, Some(60), now).is_err());
    assert!(PairingOffer::create(&id('e'), "h", 38470, Some(0), now).is_err());
}

#[test]
fn approval_gate_request_approve_deny_expire() {
    let mut gate = HostApprovalGate::new();
    assert_eq!(gate.timeout_secs(), 300);
    let request = gate
        .request(&id('a'), "Phone", 1000, ConnectionFeatures::DEFAULT)
        .unwrap();
    assert_eq!(request.expires_at, 1300);
    assert_eq!(gate.pending_count(), 1);
    assert_eq!(gate.poll(&request.id, 1001).status, ApprovalStatus::Pending);
    assert!(gate
        .approve(&request.id, 1002, Some(ConnectionFeatures::CAN_SEND_AUDIO))
        .unwrap());
    let outcome = gate.poll(&request.id, 1003);
    assert_eq!(outcome.status, ApprovalStatus::Approved);
    assert_eq!(outcome.features, ConnectionFeatures::CAN_SEND_AUDIO);
    assert!(!gate.approve(&request.id, 1004, None).unwrap());

    let denied = gate
        .request(&id('b'), "Tablet", 2000, ConnectionFeatures::DEFAULT)
        .unwrap();
    assert!(gate.deny(&denied.id, 2001));
    assert_eq!(gate.poll(&denied.id, 2002).status, ApprovalStatus::Denied);
    assert_eq!(
        gate.poll(&denied.id, 2002).features,
        ConnectionFeatures::NONE
    );

    let expired = gate
        .request(&id('c'), "Laptop", 3000, ConnectionFeatures::DEFAULT)
        .unwrap();
    assert_eq!(gate.poll(&expired.id, 3300).status, ApprovalStatus::Expired);
    assert_eq!(gate.pending_count(), 0);

    let mut short = HostApprovalGate::with_timeout_secs(10).unwrap();
    let quick = short
        .request(&id('d'), "X", 0, ConnectionFeatures::DEFAULT)
        .unwrap();
    assert!(!short.approve(&quick.id, 10, None).unwrap());
    assert_eq!(short.poll(&quick.id, 11).status, ApprovalStatus::Expired);
    assert_eq!(short.poll("missing", 0).status, ApprovalStatus::Unknown);

    assert!(gate
        .request("bad-id", "X", 0, ConnectionFeatures::DEFAULT)
        .is_err());
    assert!(gate
        .request(&id('e'), "X", 0, ConnectionFeatures(8))
        .is_err());
    assert!(gate
        .approve("missing", 0, Some(ConnectionFeatures(8)))
        .is_err());
}

#[test]
fn trusted_store_persists_updates_revokes_and_quarantines_corruption() {
    let path = temp_path("trusted-store");
    let mut store = TrustedDeviceStore::new(&path).unwrap();
    store
        .add(
            &id('a'),
            "Phone",
            ConnectionFeatures::CAN_RECEIVE_AUDIO,
            1000,
        )
        .unwrap();
    let tablet = store
        .add(&id('b'), "Tablet", ConnectionFeatures::DEFAULT, 1001)
        .unwrap();
    assert_eq!(store.len(), 2);
    assert!(store.is_approved(&id('a')));
    assert!(!store.is_approved(&id('c')));
    assert_eq!(store.find(&id('b')).unwrap().name, "Tablet");
    let updated = store
        .update(
            &id('a'),
            Some("Phone 2"),
            Some(ConnectionFeatures::DEFAULT),
            Some(1500),
        )
        .unwrap();
    assert_eq!(updated.name, "Phone 2");
    assert_eq!(updated.last_seen, Some(1500));

    let json = std::fs::read_to_string(&path).unwrap();
    assert!(json.contains("deviceId"));
    assert!(!json.to_ascii_lowercase().contains("secret"));
    let reloaded = TrustedDeviceStore::new(&path).unwrap();
    assert_eq!(reloaded.len(), 2);
    assert_eq!(reloaded.find(&id('a')).unwrap().name, "Phone 2");
    assert_eq!(reloaded.find(&id('a')).unwrap().last_seen, Some(1500));
    let names: Vec<String> = std::fs::read_dir(path.parent().unwrap())
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().to_string())
        .collect();
    assert!(
        !names.iter().any(|name| name.contains(".tmp-")),
        "temp files left behind: {names:?}"
    );

    let mut store2 = TrustedDeviceStore::new(&path).unwrap();
    assert!(store2.revoke(&id('a')).unwrap());
    assert!(!store2.revoke(&id('a')).unwrap());
    assert!(!store2.is_approved(&id('a')));
    let reloaded2 = TrustedDeviceStore::new(&path).unwrap();
    assert!(!reloaded2.is_approved(&id('a')));
    assert!(reloaded2.is_approved(&tablet.device_id));

    std::fs::write(&path, "{ this is not valid json").unwrap();
    let mut corrupted = TrustedDeviceStore::new(&path).unwrap();
    assert!(corrupted.is_empty());
    assert!(corrupted.last_load_error().is_some());
    let quarantined = corrupted.last_quarantined_file().unwrap().to_path_buf();
    assert!(quarantined.exists());
    assert!(corrupted
        .add(
            &id('d'),
            "Recovered",
            ConnectionFeatures::CAN_RECEIVE_AUDIO,
            2000
        )
        .is_ok());
    assert!(TrustedDeviceStore::new(&path)
        .unwrap()
        .is_approved(&id('d')));

    assert!(corrupted
        .add("bad", "X", ConnectionFeatures::DEFAULT, 0)
        .is_err());
    assert!(corrupted
        .add(&id('e'), " ", ConnectionFeatures::DEFAULT, 0)
        .is_err());
    assert!(corrupted
        .add(&id('e'), "X", ConnectionFeatures(8), 0)
        .is_err());
    assert!(matches!(
        corrupted.update(&id('f'), Some("X"), None, None),
        Err(ControlError::NotFound)
    ));
    let _ = std::fs::remove_dir_all(path.parent().unwrap());
}
