//! Machine-event parsing for the audiosync-rs CLI contract.
//!
//! stdout lines look like:
//!   event: {"type":"listening","address":"...","deviceId":"...","qr":"...","code":"...","token":"...","expiresAt":123}
//! Human logs (and stderr) are not machine events and must be ignored by parse_event_line.

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, PartialEq)]
pub struct Event {
    pub name: String,
    pub data: Value,
}

#[allow(dead_code)]
impl Event {
    pub fn get(&self, key: &str) -> Option<&Value> {
        self.data
            .get(key)
            .or_else(|| self.data.get("data").and_then(|d| d.get(key)))
    }

    pub fn str_field(&self, key: &str) -> Option<&str> {
        self.get(key).and_then(Value::as_str)
    }

    pub fn u64_field(&self, key: &str) -> Option<u64> {
        self.get(key).and_then(Value::as_u64)
    }

    pub fn f64_field(&self, key: &str) -> Option<f64> {
        self.get(key).and_then(Value::as_f64)
    }

    pub fn typed<T: DeserializeOwned>(&self) -> Result<T, serde_json::Error> {
        serde_json::from_value(self.data.clone())
    }

    pub fn compact_json(&self) -> String {
        serde_json::to_string(&self.data).unwrap_or_else(|_| self.data.to_string())
    }
}

/// Parses one stdout line. Returns None for human logs, malformed JSON, or JSON without an event name.
///
/// Supported shapes:
/// - {"type":"listening", ...fields...} (contract used by audiosync-rs)
/// - {"event":"listening", ...} / {"kind":"listening", ...} / {"name":"listening", ...}
/// - {"listening": {...}} (single-key wrapper)
pub fn parse_event_line(line: &str) -> Option<Event> {
    let trimmed = line.trim_start();
    let rest = trimmed.strip_prefix("event:")?.trim();
    let value: Value = serde_json::from_str(rest).ok()?;
    let obj = value.as_object()?;

    let mut name = None;
    for key in ["type", "event", "kind", "name"] {
        if let Some(s) = obj.get(key).and_then(Value::as_str) {
            name = Some(s.to_string());
            break;
        }
    }
    if let Some(name) = name {
        let data = match obj.get("data") {
            Some(inner) if inner.is_object() && obj.len() <= 4 => inner.clone(),
            _ => value.clone(),
        };
        return Some(Event { name, data });
    }
    if obj.len() == 1 {
        let (name, inner) = obj.iter().next()?;
        if inner.is_object() {
            return Some(Event {
                name: name.clone(),
                data: inner.clone(),
            });
        }
    }
    None
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ListeningInfo {
    pub address: String,
    pub device_id: String,
    pub display_name: String,
    pub qr: String,
    pub code: String,
    pub token: String,
    pub expires_at: Option<u64>,
}

/// One host returned by `audiosync-rs discover` (`event: {"type":"host",...}`).
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", default)]
pub struct DiscoveredHostInfo {
    pub name: String,
    pub host: String,
    pub addresses: Vec<String>,
    pub port: u16,
    pub device_id: String,
    pub display_name: String,
    pub udp_port: u16,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ApprovalRequestedInfo {
    pub approval_id: String,
    pub device_id: String,
    pub display_name: String,
    pub platform: String,
    pub requested_features: Option<u64>,
    pub expires_at: Option<u64>,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ApprovalDecidedInfo {
    pub approval_id: String,
    pub approved: bool,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", default)]
pub struct HostSessionEstablished {
    pub session_id: u64,
    pub peer_device_id: String,
    pub udp_target: String,
    pub frame_ms: Option<u32>,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", default)]
pub struct HostStreamStats {
    pub sent_frames: u64,
    pub sent_datagrams: u64,
    pub failed_sends: u64,
    pub sent_bytes: u64,
    pub elapsed_ms: f64,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", default)]
pub struct FinishedHost {
    pub reason: String,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ErrorInfo {
    pub message: String,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ConnectingInfo {
    pub host: String,
    pub port: u16,
    pub host_device_id: String,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ApprovalPendingInfo {
    pub approval_id: String,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ApprovedInfo {
    pub approval_id: String,
    pub features: Option<u64>,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ListenerSessionEstablished {
    pub session_id: u64,
    pub host_device_id: String,
    pub udp_port: u16,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ListenerStreamStats {
    pub datagrams: u64,
    pub authenticated: u64,
    pub auth_failed: u64,
    pub audio_packets: u64,
    pub emitted: u64,
    pub decoded_frames: u64,
    pub plc_frames: u64,
    pub output_frames: u64,
    pub rms: f64,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", default)]
pub struct FinishedListener {
    pub reason: String,
    pub output_frames: Option<u64>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_host_events_contract_lines() {
        let lines = [
            r#"event: {"type":"listening","address":"127.0.0.1:29161","deviceId":"devhost","displayName":"Host","qr":"audiosync://pair?host=127.0.0.1&port=29161&id=devhost&t=tok&exp=999","code":"123456","token":"tok","expiresAt":999}"#,
            r#"event: {"type":"approval_requested","approvalId":"ap-1","deviceId":"devclient","displayName":"Phone","platform":"cli","requestedFeatures":1,"expiresAt":999}"#,
            r#"event: {"type":"approval_decided","approvalId":"ap-1","approved":true}"#,
            r#"event: {"type":"session_established","sessionId":1095989582,"peerDeviceId":"devclient","udpTarget":"127.0.0.1:50000","frameMs":10}"#,
            r#"event: {"type":"stream_stats","sentFrames":100,"sentDatagrams":100,"failedSends":0,"sentBytes":50000,"elapsedMs":1000.5}"#,
            r#"event: {"type":"finished","reason":"completed"}"#,
            r#"event: {"type":"error","message":"boom"}"#,
        ];
        let events: Vec<Event> = lines
            .iter()
            .map(|l| parse_event_line(l).expect("event"))
            .collect();
        assert_eq!(events[0].name, "listening");
        let listening: ListeningInfo = events[0].typed().unwrap();
        assert_eq!(listening.code, "123456");
        assert_eq!(listening.expires_at, Some(999));
        assert_eq!(listening.device_id, "devhost");

        let requested: ApprovalRequestedInfo = events[1].typed().unwrap();
        assert_eq!(requested.approval_id, "ap-1");
        assert_eq!(requested.requested_features, Some(1));
        assert_eq!(requested.platform, "cli");

        let decided: ApprovalDecidedInfo = events[2].typed().unwrap();
        assert!(decided.approved);
        let session: HostSessionEstablished = events[3].typed().unwrap();
        assert_eq!(session.session_id, 1_095_989_582);
        assert_eq!(session.frame_ms, Some(10));
        let stats: HostStreamStats = events[4].typed().unwrap();
        assert_eq!(stats.sent_frames, 100);
        assert!((stats.elapsed_ms - 1000.5).abs() < 1e-9);
        assert_eq!(
            events[5].typed::<FinishedHost>().unwrap().reason,
            "completed"
        );
        assert_eq!(events[6].typed::<ErrorInfo>().unwrap().message, "boom");
    }

    #[test]
    fn parses_listener_events_contract_lines() {
        let lines = [
            r#"event: {"type":"connecting","host":"127.0.0.1","port":29161,"hostDeviceId":"devhost"}"#,
            r#"event: {"type":"approval_pending","approvalId":"ap-1"}"#,
            r#"event: {"type":"approved","approvalId":"ap-1","features":1}"#,
            r#"event: {"type":"session_established","sessionId":1095989582,"hostDeviceId":"devhost","udpPort":50000}"#,
            r#"event: {"type":"stream_stats","datagrams":10,"authenticated":10,"authFailed":0,"audioPackets":9,"emitted":10,"decodedFrames":9,"plcFrames":1,"outputFrames":10,"rms":0.25}"#,
            r#"event: {"type":"finished","reason":"completed","outputFrames":10}"#,
        ];
        let e: Vec<Event> = lines
            .iter()
            .map(|l| parse_event_line(l).expect("event"))
            .collect();
        let connecting: ConnectingInfo = e[0].typed().unwrap();
        assert_eq!(connecting.port, 29161);
        assert_eq!(
            e[1].typed::<ApprovalPendingInfo>().unwrap().approval_id,
            "ap-1"
        );
        assert_eq!(e[2].typed::<ApprovedInfo>().unwrap().features, Some(1));
        let session: ListenerSessionEstablished = e[3].typed().unwrap();
        assert_eq!(session.udp_port, 50000);
        let stats: ListenerStreamStats = e[4].typed().unwrap();
        assert_eq!(stats.auth_failed, 0);
        assert_eq!(stats.plc_frames, 1);
        assert!((stats.rms - 0.25).abs() < 1e-9);
        assert_eq!(
            e[5].typed::<FinishedListener>().unwrap().output_frames,
            Some(10)
        );
    }

    #[test]
    fn accepts_alternate_event_envelopes() {
        let by_event = parse_event_line(r#"event: {"event":"listening","address":"a"}"#).unwrap();
        assert_eq!(by_event.name, "listening");
        assert_eq!(by_event.str_field("address"), Some("a"));

        let single_key = parse_event_line(r#"event: {"finished":{"reason":"done"}}"#).unwrap();
        assert_eq!(single_key.name, "finished");
        assert_eq!(single_key.str_field("reason"), Some("done"));

        let nested =
            parse_event_line(r#"event: {"type":"error","data":{"message":"nested"}}"#).unwrap();
        assert_eq!(nested.name, "error");
        assert_eq!(nested.str_field("message"), Some("nested"));

        assert!(parse_event_line("not an event").is_none());
        assert!(parse_event_line("event: {bad json}").is_none());
        assert!(parse_event_line("event: {\"foo\":1}").is_none());
        assert!(parse_event_line("event: {\"type\":\"x\"} trailing").is_none());
        assert!(parse_event_line("{\"type\":\"listening\"}").is_none());
    }

    #[test]
    fn typed_parse_tolerates_missing_optional_fields() {
        let e = parse_event_line(r#"event: {"type":"stream_stats","datagrams":3}"#).unwrap();
        let stats: ListenerStreamStats = e.typed().unwrap();
        assert_eq!(stats.datagrams, 3);
        assert_eq!(stats.authenticated, 0);
    }
}
