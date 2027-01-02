use crate::approval::{ApprovalRequest, ApprovalStatus, ConnectionFeatures, HostApprovalGate};
use crate::error::ControlError;
use crate::frame::{read_frame, write_frame, ControlMessage, ControlMessageType};
use crate::identity::DeviceCredentials;
use crate::pairing::PairingOffer;
use crate::store::TrustedDeviceStore;
use crate::tls::{accept, connect, peer_device_id, PeerPolicy};
use base64::Engine;
use rand::RngCore;
use rustls::{ClientConnection, ServerConnection, StreamOwned};
use std::collections::HashMap;
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::Mutex;
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionGrant {
    pub approval_id: String,
    pub peer_device_id: String,
    pub session_id: u32,
    pub session_secret: Vec<u8>,
    pub codec: String,
    pub frame_ms: i32,
    pub pipelines: Vec<u16>,
    pub features: ConnectionFeatures,
    pub peer_addr: Option<SocketAddr>,
    pub udp_port: Option<u16>,
}

#[derive(Clone, Debug)]
pub struct ControlServerOptions {
    pub approval_timeout_secs: i64,
    pub poll_interval_ms: u64,
}

impl Default for ControlServerOptions {
    fn default() -> Self {
        Self {
            approval_timeout_secs: HostApprovalGate::DEFAULT_TIMEOUT_SECS,
            poll_interval_ms: 10,
        }
    }
}

pub struct ControlServer {
    identity: DeviceCredentials,
    client_policy: PeerPolicy,
    options: ControlServerOptions,
    gate: Mutex<HostApprovalGate>,
    approval_owner: Mutex<HashMap<String, String>>,
    approval_expiry: Mutex<HashMap<String, i64>>,
    pairing_offer: Mutex<Option<PairingOffer>>,
    trusted_store: Mutex<Option<TrustedDeviceStore>>,
    last_store_error: Mutex<Option<String>>,
    sessions: Mutex<HashMap<u32, SessionGrant>>,
}

impl ControlServer {
    pub fn new(
        identity: DeviceCredentials,
        client_policy: PeerPolicy,
        options: ControlServerOptions,
    ) -> Result<Self, ControlError> {
        if options.poll_interval_ms == 0 {
            return Err(ControlError::InvalidInput(
                "poll_interval_ms must be positive".to_string(),
            ));
        }
        let gate = HostApprovalGate::with_timeout_secs(options.approval_timeout_secs)?;
        Ok(Self {
            identity,
            client_policy,
            options,
            gate: Mutex::new(gate),
            approval_owner: Mutex::new(HashMap::new()),
            approval_expiry: Mutex::new(HashMap::new()),
            pairing_offer: Mutex::new(None),
            trusted_store: Mutex::new(None),
            last_store_error: Mutex::new(None),
            sessions: Mutex::new(HashMap::new()),
        })
    }

    pub fn identity(&self) -> &DeviceCredentials {
        &self.identity
    }

    /// Enables (Some) or disables (None) mandatory one-time pairing-token redemption on RequestConnection.
    pub fn set_pairing_offer(&self, offer: Option<PairingOffer>) {
        let mut slot = match self.pairing_offer.lock() {
            Ok(slot) => slot,
            Err(poisoned) => poisoned.into_inner(),
        };
        *slot = offer;
    }

    /// Enables (Some) or disables (None) the trusted-device store used for automatic reconnect.
    pub fn set_trusted_store(&self, store: Option<TrustedDeviceStore>) {
        let mut slot = match self.trusted_store.lock() {
            Ok(slot) => slot,
            Err(poisoned) => poisoned.into_inner(),
        };
        *slot = store;
        let mut error = match self.last_store_error.lock() {
            Ok(slot) => slot,
            Err(poisoned) => poisoned.into_inner(),
        };
        *error = None;
    }

    /// Last trusted-store write failure (does not fail approvals/sessions).
    pub fn last_store_error(&self) -> Option<String> {
        match self.last_store_error.lock() {
            Ok(slot) => slot.clone(),
            Err(poisoned) => poisoned.into_inner().clone(),
        }
    }

    /// True when the configured trusted store contains this deviceId.
    pub fn is_trusted(&self, device_id: &str) -> bool {
        let slot = match self.trusted_store.lock() {
            Ok(slot) => slot,
            Err(poisoned) => poisoned.into_inner(),
        };
        slot.as_ref()
            .map(|store| store.is_approved(device_id))
            .unwrap_or(false)
    }

    /// Snapshot of currently pending approval requests.
    pub fn pending_approvals(&self) -> Vec<ApprovalRequest> {
        match self.gate.lock() {
            Ok(gate) => gate.pending(),
            Err(poisoned) => poisoned.into_inner().pending(),
        }
    }

    /// Local host approval (thread-safe; call from UI/CLI while the server thread serves a connection).
    pub fn approve(
        &self,
        approval_id: &str,
        features: Option<ConnectionFeatures>,
    ) -> Result<bool, ControlError> {
        let now = unix_now();
        let (approved, request) = {
            let mut gate = self
                .gate
                .lock()
                .map_err(|_| ControlError::Protocol("approval gate lock poisoned".to_string()))?;
            let request = gate
                .pending()
                .into_iter()
                .find(|pending| pending.id == approval_id);
            let approved = gate.approve(approval_id, now, features)?;
            (approved, request)
        };
        if approved {
            if let Some(request) = request {
                let granted =
                    features.unwrap_or(request.requested_features) & request.requested_features;
                self.persist_trusted_approval(
                    &request.device_id,
                    &request.display_name,
                    granted,
                    now,
                );
            }
        }
        Ok(approved)
    }

    pub fn deny(&self, approval_id: &str) -> bool {
        let mut gate = match self.gate.lock() {
            Ok(gate) => gate,
            Err(poisoned) => poisoned.into_inner(),
        };
        gate.deny(approval_id, unix_now())
    }

    pub fn sessions(&self) -> Vec<SessionGrant> {
        self.sessions
            .lock()
            .map(|map| map.values().cloned().collect())
            .unwrap_or_default()
    }

    pub fn accept_and_serve(&self, listener: &TcpListener) -> Result<(), ControlError> {
        let stream = accept(listener, &self.identity, self.client_policy.clone())?;
        self.serve_connection(stream)
    }

    pub fn serve_connection(
        &self,
        mut stream: StreamOwned<ServerConnection, TcpStream>,
    ) -> Result<(), ControlError> {
        let peer_id = peer_device_id(&stream.conn)?;
        let peer_addr = stream.sock.peer_addr().ok();
        loop {
            let message = match read_frame(&mut stream) {
                Ok(Some(message)) => message,
                Ok(None) => return Ok(()),
                Err(ControlError::Io(_)) => return Ok(()),
                Err(err) => return Err(err),
            };
            let result = self.handle_message(&mut stream, &peer_id, peer_addr, message);
            if let Err(err) = result {
                if matches!(err, ControlError::Io(_)) {
                    return Ok(());
                }
                return Err(err);
            }
        }
    }

    fn handle_message(
        &self,
        stream: &mut StreamOwned<ServerConnection, TcpStream>,
        peer_id: &str,
        peer_addr: Option<SocketAddr>,
        message: ControlMessage,
    ) -> Result<(), ControlError> {
        let request_id = message.request_id.clone();
        match message.message_type {
            ControlMessageType::RequestConnection => {
                if message.request_id.is_none() {
                    return send_error(stream, None, "invalid_request", "RequestId is required.");
                }
                if let Some(device_id) = &message.device_id {
                    if device_id != peer_id {
                        return send_error(
                            stream,
                            request_id,
                            "device_id_mismatch",
                            "DeviceId does not match the certificate identity.",
                        );
                    }
                }
                let display_name = match &message.display_name {
                    Some(name) if !name.trim().is_empty() && name.trim().chars().count() <= 128 => {
                        name.trim().to_string()
                    }
                    _ => {
                        return send_error(
                            stream,
                            request_id,
                            "invalid_request",
                            "DisplayName is required (max 128 chars).",
                        )
                    }
                };
                let requested = message
                    .requested_features
                    .unwrap_or(ConnectionFeatures::DEFAULT);
                if !requested.is_valid() {
                    return send_error(
                        stream,
                        request_id,
                        "invalid_features",
                        "Requested features are invalid.",
                    );
                }
                let now = unix_now();
                let trusted = self.trusted_features(peer_id);
                let (request, auto_approved) = if let Some(stored_features) = trusted {
                    let granted = requested & stored_features;
                    if !granted.contains(ConnectionFeatures::CAN_RECEIVE_AUDIO) {
                        return send_error(
                            stream,
                            request_id,
                            "feature_not_granted",
                            "Stored trusted features do not allow receiving audio.",
                        );
                    }
                    let request = {
                        let mut gate = self.gate.lock().map_err(|_| {
                            ControlError::Protocol("approval gate lock poisoned".to_string())
                        })?;
                        let request = gate.request(peer_id, &display_name, now, requested)?;
                        let _approved = gate.approve(&request.id, now, Some(granted))?;
                        request
                    };
                    self.update_trusted_reconnect(peer_id, &display_name, now);
                    (request, true)
                } else {
                    {
                        let mut slot = self.pairing_offer.lock().map_err(|_| {
                            ControlError::Protocol("pairing offer lock poisoned".to_string())
                        })?;
                        if let Some(offer) = slot.as_mut() {
                            let token = message.pairing_token.as_deref();
                            let valid = token
                                .map(|token| offer.try_redeem_token(token, now))
                                .unwrap_or(false);
                            if !valid {
                                return send_error(
                                    stream,
                                    request_id,
                                    "invalid_pairing_token",
                                    "A valid, unused pairing token is required.",
                                );
                            }
                        }
                    }
                    let request = {
                        let mut gate = self.gate.lock().map_err(|_| {
                            ControlError::Protocol("approval gate lock poisoned".to_string())
                        })?;
                        gate.request(peer_id, &display_name, now, requested)?
                    };
                    (request, false)
                };
                {
                    let mut owners = self.approval_owner.lock().map_err(|_| {
                        ControlError::Protocol("approval owner lock poisoned".to_string())
                    })?;
                    owners.insert(request.id.clone(), peer_id.to_string());
                    let mut expiry = self.approval_expiry.lock().map_err(|_| {
                        ControlError::Protocol("approval expiry lock poisoned".to_string())
                    })?;
                    expiry.insert(request.id.clone(), request.expires_at);
                }
                let mut response = ControlMessage::new(ControlMessageType::RequestConnectionResult);
                response.request_id = request_id;
                response.approval_id = Some(request.id.clone());
                response.device_id = Some(peer_id.to_string());
                response.display_name = Some(request.display_name.clone());
                response.requested_features = Some(request.requested_features);
                response.status = Some(if auto_approved {
                    "approved".to_string()
                } else {
                    "pending".to_string()
                });
                response.expires_at_unix = Some(request.expires_at);
                write_frame(stream, &response)
            }
            ControlMessageType::WatchApproval => {
                let Some(approval_id) = message.approval_id.clone() else {
                    return send_error(
                        stream,
                        request_id,
                        "invalid_request",
                        "ApprovalId is required.",
                    );
                };
                if !self.is_owned_by(&approval_id, peer_id)? {
                    return send_error(
                        stream,
                        request_id,
                        "unknown_approval",
                        "Approval request was not created by this connection.",
                    );
                }
                let expires_at = self.approval_expiry(&approval_id)?;
                loop {
                    let outcome = {
                        let mut gate = self.gate.lock().map_err(|_| {
                            ControlError::Protocol("approval gate lock poisoned".to_string())
                        })?;
                        gate.poll(&approval_id, unix_now())
                    };
                    if outcome.status == ApprovalStatus::Unknown {
                        return send_error(
                            stream,
                            request_id,
                            "unknown_approval",
                            "Approval request no longer exists.",
                        );
                    }
                    let mut event = ControlMessage::new(ControlMessageType::ApprovalEvent);
                    event.request_id = request_id.clone();
                    event.approval_id = Some(approval_id.clone());
                    event.status = Some(outcome.status.as_str().to_string());
                    event.features = Some(outcome.features);
                    event.expires_at_unix = Some(expires_at);
                    write_frame(stream, &event)?;
                    if outcome.status != ApprovalStatus::Pending {
                        return Ok(());
                    }
                    thread::sleep(Duration::from_millis(self.options.poll_interval_ms));
                }
            }
            ControlMessageType::CreateSession => {
                let Some(request_id) = request_id else {
                    return send_error(stream, None, "invalid_request", "RequestId is required.");
                };
                let Some(approval_id) = message.approval_id.clone() else {
                    return send_error(
                        stream,
                        Some(request_id),
                        "invalid_request",
                        "ApprovalId is required.",
                    );
                };
                if !self.is_owned_by(&approval_id, peer_id)? {
                    return send_error(
                        stream,
                        Some(request_id),
                        "unknown_approval",
                        "Approval request was not created by this connection.",
                    );
                }
                let outcome = {
                    let mut gate = self.gate.lock().map_err(|_| {
                        ControlError::Protocol("approval gate lock poisoned".to_string())
                    })?;
                    gate.poll(&approval_id, unix_now())
                };
                if outcome.status != ApprovalStatus::Approved {
                    let code = match outcome.status {
                        ApprovalStatus::Pending => "not_approved",
                        ApprovalStatus::Denied => "approval_denied",
                        ApprovalStatus::Expired => "approval_expired",
                        _ => "unknown_approval",
                    };
                    return send_error(
                        stream,
                        Some(request_id),
                        code,
                        &format!(
                            "Session creation requires an approved connection (status: {}).",
                            outcome.status.as_str()
                        ),
                    );
                }
                if !outcome
                    .features
                    .contains(ConnectionFeatures::CAN_RECEIVE_AUDIO)
                {
                    return send_error(
                        stream,
                        Some(request_id),
                        "feature_not_granted",
                        "CanReceiveAudio was not granted for this approval.",
                    );
                }
                let codec = message.codec.clone().unwrap_or_else(|| "Opus".to_string());
                if !codec.eq_ignore_ascii_case("Opus") {
                    return send_error(
                        stream,
                        Some(request_id),
                        "unsupported_codec",
                        "Only Opus is supported by the MVP control plane.",
                    );
                }
                let frame_ms = message.frame_ms.unwrap_or(10);
                if !matches!(frame_ms, 5 | 10 | 20) {
                    return send_error(
                        stream,
                        Some(request_id),
                        "unsupported_frame_ms",
                        "FrameMs must be 5, 10, or 20.",
                    );
                }
                let pipelines = message.pipelines.clone().unwrap_or_else(|| vec![1, 2]);
                let unique: std::collections::HashSet<u16> = pipelines.iter().copied().collect();
                if pipelines.is_empty()
                    || pipelines.len() > 16
                    || pipelines.contains(&0)
                    || unique.len() != pipelines.len()
                {
                    return send_error(
                        stream,
                        Some(request_id),
                        "invalid_pipelines",
                        "Pipelines must be 1..16 unique positive ids.",
                    );
                }
                let udp_port = match message.udp_port {
                    Some(0) => {
                        return send_error(
                            stream,
                            Some(request_id),
                            "invalid_udp_port",
                            "UdpPort must be non-zero.",
                        )
                    }
                    other => other,
                };
                let mut secret = vec![0u8; 32];
                rand::rngs::OsRng.fill_bytes(&mut secret);
                let mut sessions = self
                    .sessions
                    .lock()
                    .map_err(|_| ControlError::Protocol("session lock poisoned".to_string()))?;
                let mut session_id;
                loop {
                    session_id = rand::rngs::OsRng.next_u32();
                    if session_id != 0 && !sessions.contains_key(&session_id) {
                        break;
                    }
                }
                let grant = SessionGrant {
                    approval_id: approval_id.clone(),
                    peer_device_id: peer_id.to_string(),
                    session_id,
                    session_secret: secret.clone(),
                    codec: "Opus".to_string(),
                    frame_ms,
                    pipelines: pipelines.clone(),
                    features: outcome.features,
                    peer_addr,
                    udp_port,
                };
                sessions.insert(session_id, grant.clone());
                drop(sessions);
                self.touch_trusted_last_seen(peer_id, unix_now());
                let mut response = ControlMessage::new(ControlMessageType::CreateSessionResult);
                response.request_id = Some(request_id);
                response.approval_id = Some(approval_id);
                response.session_id = Some(grant.session_id);
                response.session_secret =
                    Some(base64::engine::general_purpose::STANDARD.encode(&grant.session_secret));
                response.codec = Some(grant.codec);
                response.frame_ms = Some(grant.frame_ms);
                response.pipelines = Some(grant.pipelines);
                response.features = Some(grant.features);
                response.udp_port = grant.udp_port;
                response.status = Some("approved".to_string());
                write_frame(stream, &response)
            }
            ControlMessageType::Approve | ControlMessageType::Deny => send_error(
                stream,
                request_id,
                "remote_approval_disabled",
                "Approval decisions must be made locally on the host.",
            ),
            _ => send_error(
                stream,
                request_id,
                "unexpected_message",
                "This message type is not accepted by the server.",
            ),
        }
    }

    fn trusted_features(&self, device_id: &str) -> Option<ConnectionFeatures> {
        let slot = match self.trusted_store.lock() {
            Ok(slot) => slot,
            Err(poisoned) => poisoned.into_inner(),
        };
        slot.as_ref()
            .and_then(|store| store.find(device_id))
            .map(|device| device.features)
    }

    fn record_store_error(&self, message: String) {
        let mut slot = match self.last_store_error.lock() {
            Ok(slot) => slot,
            Err(poisoned) => poisoned.into_inner(),
        };
        *slot = Some(message);
    }

    fn persist_trusted_approval(
        &self,
        device_id: &str,
        display_name: &str,
        features: ConnectionFeatures,
        now: i64,
    ) {
        let result: Result<(), ControlError> = {
            let mut slot = match self.trusted_store.lock() {
                Ok(slot) => slot,
                Err(poisoned) => poisoned.into_inner(),
            };
            match slot.as_mut() {
                None => Ok(()),
                Some(store) => store
                    .add(device_id, display_name, features, now)
                    .and_then(|_| store.update(device_id, Some(display_name), None, Some(now)))
                    .map(|_| ()),
            }
        };
        if let Err(err) = result {
            self.record_store_error(format!(
                "failed to persist trusted device {device_id}: {err}"
            ));
        }
    }

    fn update_trusted_reconnect(&self, device_id: &str, display_name: &str, now: i64) {
        let result: Result<(), ControlError> = {
            let mut slot = match self.trusted_store.lock() {
                Ok(slot) => slot,
                Err(poisoned) => poisoned.into_inner(),
            };
            match slot.as_mut() {
                None => Ok(()),
                Some(store) => {
                    if store.find(device_id).is_some() {
                        store
                            .update(device_id, Some(display_name), None, Some(now))
                            .map(|_| ())
                    } else {
                        Ok(())
                    }
                }
            }
        };
        if let Err(err) = result {
            self.record_store_error(format!(
                "failed to update trusted device {device_id}: {err}"
            ));
        }
    }

    fn touch_trusted_last_seen(&self, device_id: &str, now: i64) {
        let result: Result<(), ControlError> = {
            let mut slot = match self.trusted_store.lock() {
                Ok(slot) => slot,
                Err(poisoned) => poisoned.into_inner(),
            };
            match slot.as_mut() {
                None => Ok(()),
                Some(store) => {
                    if store.find(device_id).is_some() {
                        store.update(device_id, None, None, Some(now)).map(|_| ())
                    } else {
                        Ok(())
                    }
                }
            }
        };
        if let Err(err) = result {
            self.record_store_error(format!(
                "failed to update trusted device lastSeen {device_id}: {err}"
            ));
        }
    }

    fn is_owned_by(&self, approval_id: &str, peer_id: &str) -> Result<bool, ControlError> {
        let owners = self
            .approval_owner
            .lock()
            .map_err(|_| ControlError::Protocol("approval owner lock poisoned".to_string()))?;
        Ok(owners
            .get(approval_id)
            .map(|owner| owner == peer_id)
            .unwrap_or(false))
    }

    fn approval_expiry(&self, approval_id: &str) -> Result<i64, ControlError> {
        let expiry = self
            .approval_expiry
            .lock()
            .map_err(|_| ControlError::Protocol("approval expiry lock poisoned".to_string()))?;
        Ok(expiry.get(approval_id).copied().unwrap_or(0))
    }
}

/// Minimal blocking TLS control client: send/receive ControlMessage frames.
pub struct ControlClient {
    stream: StreamOwned<ClientConnection, TcpStream>,
}

impl ControlClient {
    pub fn connect(
        addr: impl std::net::ToSocketAddrs,
        identity: &DeviceCredentials,
        server_policy: PeerPolicy,
    ) -> Result<Self, ControlError> {
        Ok(Self {
            stream: connect(addr, identity, server_policy)?,
        })
    }

    pub fn send(&mut self, message: &ControlMessage) -> Result<(), ControlError> {
        write_frame(&mut self.stream, message)
    }

    pub fn receive(&mut self) -> Result<Option<ControlMessage>, ControlError> {
        read_frame(&mut self.stream)
    }
}

fn send_error(
    stream: &mut StreamOwned<ServerConnection, TcpStream>,
    request_id: Option<String>,
    code: &str,
    message: &str,
) -> Result<(), ControlError> {
    let mut response = ControlMessage::new(ControlMessageType::Error);
    response.request_id = request_id;
    response.error = Some(code.to_string());
    response.message = Some(message.to_string());
    write_frame(stream, &response)
}

fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs() as i64)
        .unwrap_or(0)
}
