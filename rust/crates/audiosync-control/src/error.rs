use std::fmt;

#[derive(Debug)]
pub enum ControlError {
    Io(std::io::Error),
    Json(serde_json::Error),
    Certificate(String),
    Tls(String),
    InvalidInput(String),
    Protocol(String),
    Rejected(String),
    NotFound,
}

impl fmt::Display for ControlError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ControlError::Io(err) => write!(f, "I/O error: {err}"),
            ControlError::Json(err) => write!(f, "JSON error: {err}"),
            ControlError::Certificate(msg) => write!(f, "certificate error: {msg}"),
            ControlError::Tls(msg) => write!(f, "TLS error: {msg}"),
            ControlError::InvalidInput(msg) => write!(f, "invalid input: {msg}"),
            ControlError::Protocol(msg) => write!(f, "protocol error: {msg}"),
            ControlError::Rejected(msg) => write!(f, "rejected: {msg}"),
            ControlError::NotFound => write!(f, "not found"),
        }
    }
}

impl std::error::Error for ControlError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            ControlError::Io(err) => Some(err),
            ControlError::Json(err) => Some(err),
            _ => None,
        }
    }
}

impl From<std::io::Error> for ControlError {
    fn from(value: std::io::Error) -> Self {
        ControlError::Io(value)
    }
}

impl From<serde_json::Error> for ControlError {
    fn from(value: serde_json::Error) -> Self {
        ControlError::Json(value)
    }
}

impl From<rustls::Error> for ControlError {
    fn from(value: rustls::Error) -> Self {
        ControlError::Tls(value.to_string())
    }
}

impl From<rcgen::Error> for ControlError {
    fn from(value: rcgen::Error) -> Self {
        ControlError::Certificate(value.to_string())
    }
}
