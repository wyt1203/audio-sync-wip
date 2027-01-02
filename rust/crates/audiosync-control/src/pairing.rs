use crate::error::ControlError;
use crate::identity::{is_valid_device_id, validate_device_id};
use base64::Engine;
use rand::RngCore;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PairingQrPayload {
    pub host: String,
    pub port: u16,
    pub device_id: String,
    pub token: String,
    pub expires_at_unix: i64,
}

impl PairingQrPayload {
    pub fn is_expired(&self, now_unix: i64) -> bool {
        now_unix >= self.expires_at_unix
    }

    /// audiosync://pair?host=<host>&port=<port>&id=<deviceId>&t=<token>&exp=<unix>
    /// IPv6 hosts are bracketed in the URI, e.g. host=[fe80::1].
    pub fn to_uri(&self) -> Result<String, ControlError> {
        validate_payload(self)?;
        let host = format_host_for_uri(&self.host);
        let host_encoded = percent_encode(&host);
        let token_encoded = percent_encode(&self.token);
        Ok(format!(
            "audiosync://pair?host={}&port={}&id={}&t={}&exp={}",
            host_encoded, self.port, self.device_id, token_encoded, self.expires_at_unix
        ))
    }

    /// Parses the QR URI. Accepts both separate host+port (current format) and the legacy
    /// combined host=addr:port form when port is absent.
    pub fn parse(uri: &str) -> Result<Self, ControlError> {
        let trimmed = uri.trim();
        let rest = trimmed.strip_prefix("audiosync://pair?").ok_or_else(|| {
            ControlError::InvalidInput("pairing URI must start with audiosync://pair?".to_string())
        })?;
        let mut host: Option<String> = None;
        let mut port: Option<u16> = None;
        let mut id: Option<String> = None;
        let mut token: Option<String> = None;
        let mut exp: Option<i64> = None;
        for part in rest.split('&') {
            if part.is_empty() {
                continue;
            }
            let (key, value) = part.split_once('=').ok_or_else(|| {
                ControlError::InvalidInput("invalid pairing query component".to_string())
            })?;
            let key = percent_decode(key)?;
            let value = percent_decode(value)?;
            match key.as_str() {
                "host" => host = Some(value),
                "port" => {
                    port = Some(value.parse::<u16>().map_err(|_| {
                        ControlError::InvalidInput("invalid pairing port".to_string())
                    })?);
                }
                "id" => id = Some(value),
                "t" => token = Some(value),
                "exp" => {
                    exp = Some(value.parse::<i64>().map_err(|_| {
                        ControlError::InvalidInput("invalid pairing expiry".to_string())
                    })?);
                }
                _ => {}
            }
        }
        let mut host = host
            .ok_or_else(|| ControlError::InvalidInput("pairing URI is missing host".to_string()))?;
        let port = match port {
            Some(port) => port,
            None => {
                // Legacy .NET format: host=<addr:port>.
                let (h, p) = split_host_port(&host)?;
                host = h;
                p
            }
        };
        host = strip_brackets(host);
        let id =
            id.ok_or_else(|| ControlError::InvalidInput("pairing URI is missing id".to_string()))?;
        let id = validate_device_id(&id)?;
        let token = token.ok_or_else(|| {
            ControlError::InvalidInput("pairing URI is missing token".to_string())
        })?;
        let exp = exp
            .ok_or_else(|| ControlError::InvalidInput("pairing URI is missing exp".to_string()))?;
        let payload = Self {
            host,
            port,
            device_id: id,
            token,
            expires_at_unix: exp,
        };
        validate_payload(&payload)?;
        Ok(payload)
    }
}

/// Short-lived pairing offer: 6-digit code + 32-byte token + TTL + 5-attempt lockout.
/// Either the token or the code can be redeemed exactly once.
#[derive(Clone, Debug)]
pub struct PairingOffer {
    payload: PairingQrPayload,
    code: String,
    attempts: u8,
    locked: bool,
    redeemed: bool,
}

impl PairingOffer {
    pub const MAX_ATTEMPTS: u8 = 5;
    pub const DEFAULT_TTL_SECS: i64 = 180;

    pub fn create(
        device_id: &str,
        host: &str,
        port: u16,
        ttl_secs: Option<i64>,
        now_unix: i64,
    ) -> Result<Self, ControlError> {
        let device_id = validate_device_id(device_id)?;
        let ttl = ttl_secs.unwrap_or(Self::DEFAULT_TTL_SECS);
        if !(1..=3600).contains(&ttl) {
            return Err(ControlError::InvalidInput(
                "pairing TTL must be between 1 and 3600 seconds".to_string(),
            ));
        }
        let mut token_bytes = [0u8; 32];
        rand::rngs::OsRng.fill_bytes(&mut token_bytes);
        let token = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(token_bytes);
        let code = format!("{:06}", rand::rngs::OsRng.next_u32() % 1_000_000);
        let payload = PairingQrPayload {
            host: host.to_string(),
            port,
            device_id,
            token,
            expires_at_unix: now_unix + ttl,
        };
        validate_payload(&payload)?;
        Ok(Self {
            payload,
            code,
            attempts: 0,
            locked: false,
            redeemed: false,
        })
    }

    pub fn payload(&self) -> &PairingQrPayload {
        &self.payload
    }

    pub fn uri(&self) -> Result<String, ControlError> {
        self.payload.to_uri()
    }

    pub fn code(&self) -> &str {
        &self.code
    }

    pub fn token(&self) -> &str {
        &self.payload.token
    }

    pub fn expires_at(&self) -> i64 {
        self.payload.expires_at_unix
    }

    pub fn attempts(&self) -> u8 {
        self.attempts
    }

    pub fn is_locked(&self) -> bool {
        self.locked
    }

    pub fn is_redeemed(&self) -> bool {
        self.redeemed
    }

    pub fn try_redeem_token(&mut self, token: &str, now_unix: i64) -> bool {
        if self.redeemed || self.locked || now_unix >= self.payload.expires_at_unix {
            return false;
        }
        if token.is_empty() || token != self.payload.token {
            return false;
        }
        self.redeemed = true;
        true
    }

    pub fn try_redeem_code(&mut self, code: &str, now_unix: i64) -> bool {
        if self.redeemed || self.locked || now_unix >= self.payload.expires_at_unix {
            return false;
        }
        if code == self.code {
            self.redeemed = true;
            return true;
        }
        self.attempts = self.attempts.saturating_add(1);
        if self.attempts >= Self::MAX_ATTEMPTS {
            self.locked = true;
        }
        false
    }
}

fn validate_payload(payload: &PairingQrPayload) -> Result<(), ControlError> {
    if payload.host.trim().is_empty()
        || payload
            .host
            .chars()
            .any(|c| c.is_whitespace() || c.is_control())
        || payload.host.contains(['/', '?', '#'])
    {
        return Err(ControlError::InvalidInput(
            "invalid pairing host".to_string(),
        ));
    }
    if payload.port == 0 {
        return Err(ControlError::InvalidInput(
            "invalid pairing port".to_string(),
        ));
    }
    if !is_valid_device_id(&payload.device_id) {
        return Err(ControlError::InvalidInput(
            "invalid pairing deviceId".to_string(),
        ));
    }
    if payload.token.trim().is_empty()
        || payload.token.len() > 512
        || payload.token.chars().any(char::is_whitespace)
    {
        return Err(ControlError::InvalidInput(
            "invalid pairing token".to_string(),
        ));
    }
    if payload.expires_at_unix <= 0 {
        return Err(ControlError::InvalidInput(
            "invalid pairing expiry".to_string(),
        ));
    }
    Ok(())
}

fn format_host_for_uri(host: &str) -> String {
    let bare = strip_brackets(host.to_string());
    if bare.contains(':') {
        format!("[{}]", bare)
    } else {
        bare
    }
}

fn strip_brackets(host: String) -> String {
    if host.starts_with('[') && host.ends_with(']') && host.len() >= 2 {
        host[1..host.len() - 1].to_string()
    } else {
        host
    }
}

fn split_host_port(value: &str) -> Result<(String, u16), ControlError> {
    let (host, port_text) = if value.starts_with('[') {
        let end = value
            .find(']')
            .ok_or_else(|| ControlError::InvalidInput("invalid IPv6 host".to_string()))?;
        if end + 1 >= value.len() || &value[end + 1..end + 2] != ":" {
            return Err(ControlError::InvalidInput(
                "host must be addr:port".to_string(),
            ));
        }
        (&value[1..end], &value[end + 2..])
    } else {
        let colon = value
            .rfind(':')
            .ok_or_else(|| ControlError::InvalidInput("host must be addr:port".to_string()))?;
        (&value[..colon], &value[colon + 1..])
    };
    if host.is_empty() || port_text.is_empty() {
        return Err(ControlError::InvalidInput(
            "host must be addr:port".to_string(),
        ));
    }
    let port = port_text
        .parse::<u16>()
        .map_err(|_| ControlError::InvalidInput("invalid pairing port".to_string()))?;
    if port == 0 {
        return Err(ControlError::InvalidInput(
            "invalid pairing port".to_string(),
        ));
    }
    Ok((host.to_string(), port))
}

fn percent_encode(value: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric()
            || matches!(byte, b'-' | b'.' | b'_' | b'~' | b':' | b'[' | b']')
        {
            out.push(byte as char);
        } else {
            out.push('%');
            out.push(HEX[(byte >> 4) as usize] as char);
            out.push(HEX[(byte & 0x0F) as usize] as char);
        }
    }
    out
}

fn percent_decode(value: &str) -> Result<String, ControlError> {
    let bytes = value.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' {
            if index + 2 >= bytes.len() {
                return Err(ControlError::InvalidInput(
                    "truncated percent encoding".to_string(),
                ));
            }
            let hi = (bytes[index + 1] as char).to_digit(16).ok_or_else(|| {
                ControlError::InvalidInput("invalid percent encoding".to_string())
            })?;
            let lo = (bytes[index + 2] as char).to_digit(16).ok_or_else(|| {
                ControlError::InvalidInput("invalid percent encoding".to_string())
            })?;
            out.push(((hi << 4) | lo) as u8);
            index += 3;
        } else {
            out.push(bytes[index]);
            index += 1;
        }
    }
    String::from_utf8(out)
        .map_err(|_| ControlError::InvalidInput("pairing URI is not UTF-8".to_string()))
}
