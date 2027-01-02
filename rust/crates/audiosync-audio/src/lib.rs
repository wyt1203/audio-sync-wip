#![forbid(unsafe_code)]
//! AudioSync native audio primitives: Opus via audiopus/libopus, strict 48 kHz stereo 16-bit WAV,
//! and optional Windows WASAPI loopback capture/playback (stubs return Unsupported on other platforms).

use std::fmt;

pub mod opus;
pub mod wasapi;
pub mod wav;

pub const SAMPLE_RATE: u32 = 48_000;
pub const CHANNELS: usize = 2;
pub const FRAME_DURATION_MS: u32 = 10;
pub const FRAME_SAMPLES_PER_CHANNEL: usize = 480;
pub const FRAME_INTERLEAVED_SAMPLES: usize = FRAME_SAMPLES_PER_CHANNEL * CHANNELS;
pub const FRAME_BYTES: usize = FRAME_INTERLEAVED_SAMPLES * 2;

/// One 10 ms stereo frame: 480 samples per channel, 960 interleaved i16 values.
pub type PcmFrame = [i16; FRAME_INTERLEAVED_SAMPLES];

#[derive(Debug)]
pub enum AudioError {
    Io(std::io::Error),
    Opus(String),
    Wav(String),
    Device(String),
    Unsupported(String),
    InvalidArgument(String),
}

impl fmt::Display for AudioError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(err) => write!(f, "I/O error: {err}"),
            Self::Opus(err) => write!(f, "Opus error: {err}"),
            Self::Wav(err) => write!(f, "WAV error: {err}"),
            Self::Device(err) => write!(f, "audio device error: {err}"),
            Self::Unsupported(err) => write!(f, "unsupported: {err}"),
            Self::InvalidArgument(err) => write!(f, "invalid argument: {err}"),
        }
    }
}

impl std::error::Error for AudioError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(err) => Some(err),
            _ => None,
        }
    }
}

impl From<std::io::Error> for AudioError {
    fn from(value: std::io::Error) -> Self {
        Self::Io(value)
    }
}

pub type Result<T> = std::result::Result<T, AudioError>;
