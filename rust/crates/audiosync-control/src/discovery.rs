use crate::error::ControlError;
use crate::identity::validate_device_id;
use mdns_sd::{RecvTimeoutError, ResolvedService, ServiceDaemon, ServiceEvent, ServiceInfo};
use std::collections::{HashMap, HashSet};
use std::net::IpAddr;
use std::time::{Duration, Instant};

/// Service type used for AudioSync control-plane discovery.
pub const SERVICE_TYPE: &str = "_audiosync._tcp.local.";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiscoveredHost {
    pub name: String,
    pub host: String,
    pub addresses: Vec<IpAddr>,
    pub port: u16,
    pub device_id: String,
    pub display_name: String,
    pub udp_port: u16,
}

/// Advertises an _audiosync._tcp service with TXT id/name/udpPort. Unregisters and shuts down on Drop.
pub struct MdnsAdvertiser {
    daemon: ServiceDaemon,
    fullname: String,
}

impl MdnsAdvertiser {
    pub fn start(
        instance_name: &str,
        device_id: &str,
        display_name: &str,
        control_port: u16,
        udp_port: u16,
    ) -> Result<Self, ControlError> {
        if instance_name.trim().is_empty() {
            return Err(ControlError::InvalidInput(
                "mDNS instance name is required".to_string(),
            ));
        }
        if control_port == 0 {
            return Err(ControlError::InvalidInput(
                "control port must be non-zero".to_string(),
            ));
        }
        let properties = build_properties(device_id, display_name, udp_port)?;
        let host_label = sanitize_host_label(instance_name);
        let host_name = format!("{host_label}.local.");
        let service = ServiceInfo::new(
            SERVICE_TYPE,
            instance_name,
            &host_name,
            (),
            control_port,
            properties,
        )
        .map_err(mdns_error)?
        .enable_addr_auto();
        let fullname = service.get_fullname().to_string();
        let daemon = ServiceDaemon::new().map_err(mdns_error)?;
        daemon.register(service).map_err(mdns_error)?;
        Ok(Self { daemon, fullname })
    }

    pub fn fullname(&self) -> &str {
        &self.fullname
    }
}

impl Drop for MdnsAdvertiser {
    fn drop(&mut self) {
        let _ = self.daemon.unregister(&self.fullname);
        let _ = self.daemon.shutdown();
    }
}

/// Browses _audiosync._tcp.local. for up to timeout and returns deduplicated resolved hosts.
pub fn browse(timeout: Duration) -> Result<Vec<DiscoveredHost>, ControlError> {
    let daemon = ServiceDaemon::new().map_err(mdns_error)?;
    let receiver = daemon.browse(SERVICE_TYPE).map_err(mdns_error)?;
    let deadline = Instant::now() + timeout;
    let mut found = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    loop {
        let now = Instant::now();
        if now >= deadline {
            break;
        }
        match receiver.recv_timeout(deadline - now) {
            Ok(ServiceEvent::ServiceResolved(resolved)) => {
                if let Some(host) = host_from_resolved(&resolved) {
                    let key = if host.device_id.is_empty() {
                        host.name.clone()
                    } else {
                        host.device_id.clone()
                    };
                    if seen.insert(key) {
                        found.push(host);
                    }
                }
            }
            Ok(_) => {}
            Err(RecvTimeoutError::Timeout) | Err(RecvTimeoutError::Disconnected) => break,
        }
    }
    let _ = daemon.stop_browse(SERVICE_TYPE);
    let _ = daemon.shutdown();
    Ok(found)
}

fn build_properties(
    device_id: &str,
    display_name: &str,
    udp_port: u16,
) -> Result<HashMap<String, String>, ControlError> {
    let device_id = validate_device_id(device_id)?;
    let display_name = display_name.trim();
    if display_name.is_empty()
        || display_name.chars().count() > 128
        || display_name.chars().any(char::is_control)
    {
        return Err(ControlError::InvalidInput(
            "display name must be 1..=128 chars without control characters".to_string(),
        ));
    }
    let mut properties = HashMap::new();
    properties.insert("id".to_string(), device_id);
    properties.insert("name".to_string(), display_name.to_string());
    properties.insert("udpPort".to_string(), udp_port.to_string());
    Ok(properties)
}

fn parse_txt_values(
    id: Option<&str>,
    name: Option<&str>,
    udp_port: Option<&str>,
) -> (String, String, u16) {
    let device_id = id.unwrap_or("").trim().to_ascii_lowercase();
    let display_name = name.unwrap_or("").trim().to_string();
    let udp_port = udp_port
        .and_then(|value| value.trim().parse::<u16>().ok())
        .unwrap_or(0);
    (device_id, display_name, udp_port)
}

fn host_from_resolved(resolved: &ResolvedService) -> Option<DiscoveredHost> {
    let (device_id, display_name, udp_port) = parse_txt_values(
        resolved.get_property_val_str("id"),
        resolved.get_property_val_str("name"),
        resolved.get_property_val_str("udpPort"),
    );
    if device_id.is_empty() {
        return None;
    }
    let suffix = format!(".{SERVICE_TYPE}");
    let name = resolved
        .fullname
        .strip_suffix(&suffix)
        .unwrap_or(&resolved.fullname)
        .to_string();
    let display_name = if display_name.is_empty() {
        name.clone()
    } else {
        display_name
    };
    let mut addresses: Vec<IpAddr> = resolved
        .addresses
        .iter()
        .map(|address| address.to_ip_addr())
        .collect();
    addresses.sort();
    addresses.dedup();
    Some(DiscoveredHost {
        name,
        host: resolved.host.clone(),
        addresses,
        port: resolved.port,
        device_id,
        display_name,
        udp_port,
    })
}

fn sanitize_host_label(instance_name: &str) -> String {
    let mut label = String::new();
    for ch in instance_name.chars() {
        if ch.is_ascii_alphanumeric() || ch == '-' {
            label.push(ch.to_ascii_lowercase());
        } else if !label.ends_with('-') {
            label.push('-');
        }
        if label.len() >= 63 {
            break;
        }
    }
    let trimmed = label.trim_matches('-').to_string();
    if trimmed.is_empty() {
        "audiosync".to_string()
    } else {
        trimmed
    }
}

fn mdns_error(err: impl std::fmt::Display) -> ControlError {
    ControlError::Protocol(format!("mDNS error: {err}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn device_id() -> String {
        "a".repeat(64)
    }

    #[test]
    fn txt_properties_roundtrip_and_parse() {
        let properties = build_properties(&device_id(), "  Living Room PC  ", 41234).unwrap();
        assert_eq!(
            properties.get("id").map(String::as_str),
            Some(device_id().as_str())
        );
        assert_eq!(
            properties.get("name").map(String::as_str),
            Some("Living Room PC")
        );
        assert_eq!(properties.get("udpPort").map(String::as_str), Some("41234"));
        let (id, name, udp) = parse_txt_values(
            properties.get("id").map(String::as_str),
            properties.get("name").map(String::as_str),
            properties.get("udpPort").map(String::as_str),
        );
        assert_eq!(id, device_id());
        assert_eq!(name, "Living Room PC");
        assert_eq!(udp, 41234);

        let (id, name, udp) = parse_txt_values(Some("AABB"), Some(" X "), Some("not-a-port"));
        assert_eq!(id, "aabb");
        assert_eq!(name, "X");
        assert_eq!(udp, 0);
        assert_eq!(
            parse_txt_values(None, None, None),
            (String::new(), String::new(), 0)
        );
    }

    #[test]
    fn txt_validation_rejects_bad_id_or_name() {
        assert!(build_properties("bad-id", "Name", 1).is_err());
        assert!(build_properties(&device_id(), "   ", 1).is_err());
        assert!(build_properties(&device_id(), "bad\u{0007}name", 1).is_err());
        let properties = build_properties(&device_id(), "Name", 0).unwrap();
        assert_eq!(properties.get("udpPort").map(String::as_str), Some("0"));
    }

    #[test]
    fn host_label_is_sanitized() {
        assert_eq!(sanitize_host_label("Living Room PC"), "living-room-pc");
        assert_eq!(sanitize_host_label("!!!"), "audiosync");
        assert!(sanitize_host_label(&"A".repeat(100)).len() <= 63);
    }

    #[test]
    #[ignore = "requires a multicast-capable LAN/loopback environment"]
    fn mdns_advertise_and_browse_best_effort() {
        let id = device_id();
        let advertiser =
            MdnsAdvertiser::start("audiosync-test", &id, "Test Host", 38470, 41234).unwrap();
        let hosts = browse(Duration::from_secs(2)).unwrap();
        assert!(hosts.iter().any(|host| host.device_id == id));
        drop(advertiser);
    }
}
