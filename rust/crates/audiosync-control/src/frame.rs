use crate::approval::ConnectionFeatures;
use crate::error::ControlError;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::io::{Read, Write};

pub const HEADER_SIZE: usize = 4;
pub const MAX_FRAME_BYTES: usize = 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum ControlMessageType {
    RequestConnection = 1,
    RequestConnectionResult = 2,
    Approve = 3,
    Deny = 4,
    WatchApproval = 5,
    ApprovalEvent = 6,
    CreateSession = 7,
    CreateSessionResult = 8,
    Error = 9,
}

impl ControlMessageType {
    pub const fn as_u8(self) -> u8 {
        self as u8
    }

    pub const fn from_u8(value: u8) -> Option<Self> {
        match value {
            1 => Some(Self::RequestConnection),
            2 => Some(Self::RequestConnectionResult),
            3 => Some(Self::Approve),
            4 => Some(Self::Deny),
            5 => Some(Self::WatchApproval),
            6 => Some(Self::ApprovalEvent),
            7 => Some(Self::CreateSession),
            8 => Some(Self::CreateSessionResult),
            9 => Some(Self::Error),
            _ => None,
        }
    }
}

impl Serialize for ControlMessageType {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_u8(self.as_u8())
    }
}

impl<'de> Deserialize<'de> for ControlMessageType {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = u8::deserialize(deserializer)?;
        Self::from_u8(value).ok_or_else(|| serde::de::Error::custom("unknown control message type"))
    }
}

/// Length-prefixed JSON control frame payload. Field names are camelCase; null fields are omitted.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ControlMessage {
    #[serde(rename = "type")]
    pub message_type: ControlMessageType,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub approval_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub device_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub platform: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub requested_features: Option<ConnectionFeatures>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub features: Option<ConnectionFeatures>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expires_at_unix: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pairing_token: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session_id: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session_secret: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub codec: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub frame_ms: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pipelines: Option<Vec<u16>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub udp_port: Option<u16>,
}

impl ControlMessage {
    pub fn new(message_type: ControlMessageType) -> Self {
        Self {
            message_type,
            request_id: None,
            approval_id: None,
            device_id: None,
            display_name: None,
            platform: None,
            requested_features: None,
            features: None,
            status: None,
            expires_at_unix: None,
            pairing_token: None,
            session_id: None,
            session_secret: None,
            codec: None,
            frame_ms: None,
            pipelines: None,
            error: None,
            message: None,
            udp_port: None,
        }
    }
}

/// Writes a frame: 4-byte big-endian body length followed by UTF-8 JSON.
pub fn write_frame<W: Write>(writer: &mut W, message: &ControlMessage) -> Result<(), ControlError> {
    let body = serde_json::to_vec(message)?;
    if body.is_empty() || body.len() > MAX_FRAME_BYTES {
        return Err(ControlError::Protocol(format!(
            "control frame body length {} is outside 1..={MAX_FRAME_BYTES}",
            body.len()
        )));
    }
    let mut header = [0u8; HEADER_SIZE];
    header.copy_from_slice(&(body.len() as u32).to_be_bytes());
    writer.write_all(&header)?;
    writer.write_all(&body)?;
    writer.flush()?;
    Ok(())
}

/// Reads one frame; returns Ok(None) on a clean EOF at a frame boundary.
pub fn read_frame<R: Read>(reader: &mut R) -> Result<Option<ControlMessage>, ControlError> {
    let mut header = [0u8; HEADER_SIZE];
    let mut read = 0usize;
    while read < HEADER_SIZE {
        match reader.read(&mut header[read..]) {
            Ok(0) if read == 0 => return Ok(None),
            Ok(0) => {
                return Err(ControlError::Protocol(
                    "control frame header was truncated".to_string(),
                ))
            }
            Ok(count) => read += count,
            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(err) => return Err(err.into()),
        }
    }
    let length = u32::from_be_bytes(header) as usize;
    if length == 0 || length > MAX_FRAME_BYTES {
        return Err(ControlError::Protocol(format!(
            "control frame length {length} is outside 1..={MAX_FRAME_BYTES}"
        )));
    }
    let mut body = vec![0u8; length];
    reader.read_exact(&mut body).map_err(|err| {
        if err.kind() == std::io::ErrorKind::UnexpectedEof {
            ControlError::Protocol("control frame body was truncated".to_string())
        } else {
            ControlError::Io(err)
        }
    })?;
    let message: ControlMessage = serde_json::from_slice(&body)
        .map_err(|err| ControlError::Protocol(format!("invalid control frame JSON: {err}")))?;
    Ok(Some(message))
}
