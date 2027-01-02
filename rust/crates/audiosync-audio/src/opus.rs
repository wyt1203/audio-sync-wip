//! Opus 48 kHz stereo 10 ms codec wrapper around audiopus (libopus).
//! Encoding takes exactly 960 interleaved i16 samples (480 per channel); decoding returns the same.
//! Passing `None` to the decoder triggers libopus packet-loss concealment (PLC).

use std::convert::TryFrom;

use audiopus::coder::{Decoder, Encoder};
use audiopus::packet::Packet;
use audiopus::{Application, Bitrate, Channels, MutSignals, SampleRate};

use crate::{AudioError, Result, FRAME_INTERLEAVED_SAMPLES, FRAME_SAMPLES_PER_CHANNEL};

pub const DEFAULT_BITRATE: i32 = 96_000;
pub const MAX_PACKET_BYTES: usize = 4000;

fn opus_err(err: audiopus::Error) -> AudioError {
    AudioError::Opus(err.to_string())
}

pub struct OpusEncoder {
    inner: Encoder,
    bitrate: i32,
}

impl OpusEncoder {
    pub fn new() -> Result<Self> {
        Self::with_bitrate(DEFAULT_BITRATE)
    }

    pub fn with_bitrate(bitrate: i32) -> Result<Self> {
        if !(6_000..=510_000).contains(&bitrate) {
            return Err(AudioError::InvalidArgument(format!(
                "Opus bitrate {bitrate} is outside 6000..=510000 bps"
            )));
        }
        let mut inner = Encoder::new(SampleRate::Hz48000, Channels::Stereo, Application::Audio)
            .map_err(opus_err)?;
        inner
            .set_bitrate(Bitrate::BitsPerSecond(bitrate))
            .map_err(opus_err)?;
        inner.set_complexity(5).map_err(opus_err)?;
        Ok(Self { inner, bitrate })
    }

    pub fn bitrate(&self) -> i32 {
        self.bitrate
    }

    /// Encodes one interleaved 48 kHz stereo frame (480 samples per channel) into `out`.
    pub fn encode_into(&self, pcm: &[i16], out: &mut [u8]) -> Result<usize> {
        if pcm.len() != FRAME_INTERLEAVED_SAMPLES {
            return Err(AudioError::InvalidArgument(format!(
                "Opus 10 ms stereo frame requires {FRAME_INTERLEAVED_SAMPLES} interleaved samples, got {}",
                pcm.len()
            )));
        }
        self.inner.encode(pcm, out).map_err(opus_err)
    }

    /// Convenience allocating encode (max Opus packet size for 48 kHz stereo is far below 4000 bytes).
    pub fn encode(&self, pcm: &[i16]) -> Result<Vec<u8>> {
        let mut out = vec![0u8; MAX_PACKET_BYTES];
        let len = self.encode_into(pcm, &mut out)?;
        out.truncate(len);
        Ok(out)
    }
}

pub struct OpusDecoder {
    inner: Decoder,
}

impl OpusDecoder {
    pub fn new() -> Result<Self> {
        let inner = Decoder::new(SampleRate::Hz48000, Channels::Stereo).map_err(opus_err)?;
        Ok(Self { inner })
    }

    /// Decodes one 10 ms packet into exactly 960 interleaved i16 samples.
    /// `packet = None` asks libopus to conceal a lost frame using decoder history (PLC).
    /// Returns the number of samples per channel (normally 480).
    pub fn decode_into(&mut self, packet: Option<&[u8]>, pcm_out: &mut [i16]) -> Result<usize> {
        if pcm_out.len() != FRAME_INTERLEAVED_SAMPLES {
            return Err(AudioError::InvalidArgument(format!(
                "Opus decode buffer requires {FRAME_INTERLEAVED_SAMPLES} interleaved samples, got {}",
                pcm_out.len()
            )));
        }
        let input = match packet {
            Some(bytes) if !bytes.is_empty() => Some(Packet::try_from(bytes).map_err(opus_err)?),
            _ => None,
        };
        let signals = MutSignals::try_from(pcm_out).map_err(opus_err)?;
        self.inner.decode(input, signals, false).map_err(opus_err)
    }

    /// Convenience decode returning 960 interleaved samples (or error on unexpected frame length).
    pub fn decode(&mut self, packet: Option<&[u8]>) -> Result<Vec<i16>> {
        let mut pcm = vec![0i16; FRAME_INTERLEAVED_SAMPLES];
        let per_channel = self.decode_into(packet, &mut pcm)?;
        if per_channel != FRAME_SAMPLES_PER_CHANNEL {
            return Err(AudioError::Opus(format!(
                "decoded {per_channel} samples per channel; expected {FRAME_SAMPLES_PER_CHANNEL} (10 ms)"
            )));
        }
        Ok(pcm)
    }
}
