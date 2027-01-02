use crate::error::ControlError;
use crate::identity::validate_device_id;
use base64::Engine;
use rand::RngCore;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::ops::{BitAnd, BitOr};

/// Bitmask: CanReceiveAudio = 1, CanSendAudio = 2, Default = 3.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ConnectionFeatures(pub u8);

impl ConnectionFeatures {
    pub const NONE: Self = Self(0);
    pub const CAN_RECEIVE_AUDIO: Self = Self(1);
    pub const CAN_SEND_AUDIO: Self = Self(2);
    pub const DEFAULT: Self = Self(3);

    pub const fn bits(self) -> u8 {
        self.0
    }

    pub const fn is_valid(self) -> bool {
        (self.0 & !Self::DEFAULT.0) == 0
    }

    pub const fn contains(self, other: Self) -> bool {
        (self.0 & other.0) == other.0
    }

    pub const fn intersects(self, other: Self) -> bool {
        (self.0 & other.0) != 0
    }
}

impl BitOr for ConnectionFeatures {
    type Output = Self;
    fn bitor(self, rhs: Self) -> Self::Output {
        Self(self.0 | rhs.0)
    }
}

impl BitAnd for ConnectionFeatures {
    type Output = Self;
    fn bitand(self, rhs: Self) -> Self::Output {
        Self(self.0 & rhs.0)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ApprovalStatus {
    Pending,
    Approved,
    Denied,
    Expired,
    Unknown,
}

impl ApprovalStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            ApprovalStatus::Pending => "pending",
            ApprovalStatus::Approved => "approved",
            ApprovalStatus::Denied => "denied",
            ApprovalStatus::Expired => "expired",
            ApprovalStatus::Unknown => "unknown",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ApprovalRequest {
    pub id: String,
    pub device_id: String,
    pub display_name: String,
    pub created_at: i64,
    pub expires_at: i64,
    pub requested_features: ConnectionFeatures,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ApprovalOutcome {
    pub status: ApprovalStatus,
    pub features: ConnectionFeatures,
}

/// Host-side first-connection approval gate. Default timeout 5 minutes.
#[derive(Debug)]
pub struct HostApprovalGate {
    timeout_secs: i64,
    pending: HashMap<String, ApprovalRequest>,
    decided: HashMap<String, ApprovalOutcome>,
}

impl Default for HostApprovalGate {
    fn default() -> Self {
        Self::new()
    }
}

impl HostApprovalGate {
    pub const DEFAULT_TIMEOUT_SECS: i64 = 300;

    pub fn new() -> Self {
        Self {
            timeout_secs: Self::DEFAULT_TIMEOUT_SECS,
            pending: HashMap::new(),
            decided: HashMap::new(),
        }
    }

    pub fn with_timeout_secs(timeout_secs: i64) -> Result<Self, ControlError> {
        if timeout_secs <= 0 {
            return Err(ControlError::InvalidInput(
                "approval timeout must be positive".to_string(),
            ));
        }
        Ok(Self {
            timeout_secs,
            pending: HashMap::new(),
            decided: HashMap::new(),
        })
    }

    pub fn timeout_secs(&self) -> i64 {
        self.timeout_secs
    }

    pub fn pending_count(&self) -> usize {
        self.pending.len()
    }

    pub fn pending(&self) -> Vec<ApprovalRequest> {
        let mut list: Vec<ApprovalRequest> = self.pending.values().cloned().collect();
        list.sort_by(|a, b| {
            a.expires_at
                .cmp(&b.expires_at)
                .then_with(|| a.id.cmp(&b.id))
        });
        list
    }

    pub fn request(
        &mut self,
        device_id: &str,
        display_name: &str,
        now_unix: i64,
        requested_features: ConnectionFeatures,
    ) -> Result<ApprovalRequest, ControlError> {
        let device_id = validate_device_id(device_id)?;
        if !requested_features.is_valid() {
            return Err(ControlError::InvalidInput(
                "requested features contain unknown bits".to_string(),
            ));
        }
        let display_name = display_name.trim();
        if display_name.chars().count() > 128 || display_name.chars().any(char::is_control) {
            return Err(ControlError::InvalidInput(
                "display name is invalid".to_string(),
            ));
        }
        let id = random_id();
        let request = ApprovalRequest {
            id: id.clone(),
            device_id,
            display_name: display_name.to_string(),
            created_at: now_unix,
            expires_at: now_unix + self.timeout_secs,
            requested_features,
        };
        self.pending.insert(id, request.clone());
        Ok(request)
    }

    /// Approves a pending request. Returns Ok(false) when unknown/expired; invalid feature bits error.
    pub fn approve(
        &mut self,
        request_id: &str,
        now_unix: i64,
        features: Option<ConnectionFeatures>,
    ) -> Result<bool, ControlError> {
        if let Some(value) = features {
            if !value.is_valid() {
                return Err(ControlError::InvalidInput(
                    "features contain unknown bits".to_string(),
                ));
            }
        }
        let Some(request) = self.pending.remove(request_id) else {
            return Ok(false);
        };
        if now_unix >= request.expires_at {
            self.decided.insert(
                request_id.to_string(),
                ApprovalOutcome {
                    status: ApprovalStatus::Expired,
                    features: ConnectionFeatures::NONE,
                },
            );
            return Ok(false);
        }
        let granted = features.unwrap_or(request.requested_features) & request.requested_features;
        self.decided.insert(
            request_id.to_string(),
            ApprovalOutcome {
                status: ApprovalStatus::Approved,
                features: granted,
            },
        );
        Ok(true)
    }

    pub fn deny(&mut self, request_id: &str, now_unix: i64) -> bool {
        let Some(request) = self.pending.remove(request_id) else {
            return false;
        };
        if now_unix >= request.expires_at {
            self.decided.insert(
                request_id.to_string(),
                ApprovalOutcome {
                    status: ApprovalStatus::Expired,
                    features: ConnectionFeatures::NONE,
                },
            );
            return false;
        }
        self.decided.insert(
            request_id.to_string(),
            ApprovalOutcome {
                status: ApprovalStatus::Denied,
                features: ConnectionFeatures::NONE,
            },
        );
        true
    }

    /// Polls an approval, applying expiry lazily exactly like .NET HostApprovalGate.Poll.
    pub fn poll(&mut self, request_id: &str, now_unix: i64) -> ApprovalOutcome {
        if let Some(outcome) = self.decided.get(request_id) {
            return *outcome;
        }
        let Some(request) = self.pending.get(request_id) else {
            return ApprovalOutcome {
                status: ApprovalStatus::Unknown,
                features: ConnectionFeatures::NONE,
            };
        };
        if now_unix >= request.expires_at {
            let expired = ApprovalOutcome {
                status: ApprovalStatus::Expired,
                features: ConnectionFeatures::NONE,
            };
            self.pending.remove(request_id);
            self.decided.insert(request_id.to_string(), expired);
            return expired;
        }
        ApprovalOutcome {
            status: ApprovalStatus::Pending,
            features: request.requested_features,
        }
    }
}

pub(crate) fn random_id() -> String {
    let mut bytes = [0u8; 16];
    rand::rngs::OsRng.fill_bytes(&mut bytes);
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}
