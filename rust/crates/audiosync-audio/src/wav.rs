//! Strict 48 kHz / 16-bit / stereo PCM WAV reader and writer (RIFF, little-endian).

use std::fs::File;
use std::io::{Seek, SeekFrom, Write};
use std::path::Path;

use crate::{AudioError, Result, CHANNELS, SAMPLE_RATE};

pub const WAV_HEADER_BYTES: usize = 44;
const BLOCK_ALIGN: u16 = (CHANNELS * 2) as u16;
const BYTE_RATE: u32 = SAMPLE_RATE * BLOCK_ALIGN as u32;

fn wav_err(message: impl Into<String>) -> AudioError {
    AudioError::Wav(message.into())
}

/// Reads a complete WAV file. Rejects anything other than PCM 48 kHz stereo 16-bit.
pub fn read_wav(path: impl AsRef<Path>) -> Result<Vec<i16>> {
    let bytes = std::fs::read(path)?;
    read_wav_bytes(&bytes)
}

/// Parses an in-memory WAV image. Rejects anything other than PCM 48 kHz stereo 16-bit.
pub fn read_wav_bytes(bytes: &[u8]) -> Result<Vec<i16>> {
    if bytes.len() < 12 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return Err(wav_err("not a RIFF/WAVE file"));
    }
    let mut position = 12usize;
    let mut fmt: Option<(u16, u16, u32, u16, u16)> = None; // tag, channels, rate, bits, block_align
    let mut data: Option<&[u8]> = None;
    while position + 8 <= bytes.len() {
        let id = &bytes[position..position + 4];
        let size = u32::from_le_bytes([
            bytes[position + 4],
            bytes[position + 5],
            bytes[position + 6],
            bytes[position + 7],
        ]) as usize;
        position += 8;
        let end = position
            .checked_add(size)
            .ok_or_else(|| wav_err("WAV chunk size overflow"))?;
        if end > bytes.len() {
            return Err(wav_err(format!(
                "truncated WAV chunk (size {size} at offset {position})"
            )));
        }
        let chunk = &bytes[position..end];
        if id == b"fmt " {
            if size < 16 {
                return Err(wav_err(format!("fmt chunk too short: {size} bytes")));
            }
            fmt = Some((
                u16::from_le_bytes([chunk[0], chunk[1]]),
                u16::from_le_bytes([chunk[2], chunk[3]]),
                u32::from_le_bytes([chunk[4], chunk[5], chunk[6], chunk[7]]),
                u16::from_le_bytes([chunk[14], chunk[15]]),
                u16::from_le_bytes([chunk[12], chunk[13]]),
            ));
        } else if id == b"data" {
            data = Some(chunk);
        }
        position = end + (size & 1);
    }
    let (format_tag, channels, rate, bits_per_sample, block_align) =
        fmt.ok_or_else(|| wav_err("missing fmt chunk"))?;
    if format_tag != 1 {
        return Err(wav_err(format!(
            "WAV must be 48 kHz / 16-bit / stereo PCM (format tag {format_tag} is not PCM)"
        )));
    }
    if channels != CHANNELS as u16
        || rate != SAMPLE_RATE
        || bits_per_sample != 16
        || block_align != BLOCK_ALIGN
    {
        return Err(wav_err(format!(
            "WAV must be 48 kHz / 16-bit / stereo PCM (got {rate} Hz, {bits_per_sample}-bit, {channels} channel(s), blockAlign {block_align})"
        )));
    }
    let data = data.ok_or_else(|| wav_err("missing data chunk"))?;
    if !data.len().is_multiple_of(CHANNELS * 2) {
        return Err(wav_err(format!(
            "WAV data length {} is not a multiple of 4-byte stereo sample frames",
            data.len()
        )));
    }
    let mut samples = Vec::with_capacity(data.len() / 2);
    for pair in data.as_chunks::<2>().0 {
        samples.push(i16::from_le_bytes([pair[0], pair[1]]));
    }
    Ok(samples)
}

fn header(data_bytes: u32) -> Result<[u8; WAV_HEADER_BYTES]> {
    let riff_size = 36u32
        .checked_add(data_bytes)
        .ok_or_else(|| wav_err("WAV data too large for a 32-bit RIFF size"))?;
    let mut h = [0u8; WAV_HEADER_BYTES];
    h[0..4].copy_from_slice(b"RIFF");
    h[4..8].copy_from_slice(&riff_size.to_le_bytes());
    h[8..12].copy_from_slice(b"WAVE");
    h[12..16].copy_from_slice(b"fmt ");
    h[16..20].copy_from_slice(&16u32.to_le_bytes());
    h[20..22].copy_from_slice(&1u16.to_le_bytes()); // PCM
    h[22..24].copy_from_slice(&(CHANNELS as u16).to_le_bytes());
    h[24..28].copy_from_slice(&SAMPLE_RATE.to_le_bytes());
    h[28..32].copy_from_slice(&BYTE_RATE.to_le_bytes());
    h[32..34].copy_from_slice(&BLOCK_ALIGN.to_le_bytes());
    h[34..36].copy_from_slice(&16u16.to_le_bytes());
    h[36..40].copy_from_slice(b"data");
    h[40..44].copy_from_slice(&data_bytes.to_le_bytes());
    Ok(h)
}

fn samples_to_le_bytes(samples: &[i16]) -> Result<Vec<u8>> {
    if !samples.len().is_multiple_of(CHANNELS) {
        return Err(wav_err(format!(
            "stereo PCM requires an even number of i16 samples, got {}",
            samples.len()
        )));
    }
    let mut bytes = Vec::with_capacity(samples.len() * 2);
    for &sample in samples {
        bytes.extend_from_slice(&sample.to_le_bytes());
    }
    Ok(bytes)
}

/// Encodes samples as a complete 48 kHz stereo 16-bit WAV image.
pub fn encode_wav_bytes(samples: &[i16]) -> Result<Vec<u8>> {
    let data = samples_to_le_bytes(samples)?;
    let data_bytes = u32::try_from(data.len()).map_err(|_| wav_err("WAV data too large"))?;
    let h = header(data_bytes)?;
    let mut out = Vec::with_capacity(WAV_HEADER_BYTES + data.len());
    out.extend_from_slice(&h);
    out.extend_from_slice(&data);
    Ok(out)
}

/// Writes a complete 48 kHz stereo 16-bit WAV file.
pub fn write_wav(path: impl AsRef<Path>, samples: &[i16]) -> Result<()> {
    let bytes = encode_wav_bytes(samples)?;
    std::fs::write(path, bytes)?;
    Ok(())
}

/// Streaming WAV writer; writes a 6deced419cb6b50e9ff12a0604318d9cf689362a header immediately and patches sizes in `finish`.
pub struct WavWriter {
    file: File,
    data_bytes: u64,
}

impl WavWriter {
    pub fn create(path: impl AsRef<Path>) -> Result<Self> {
        let mut file = File::create(path)?;
        let 6deced419cb6b50e9ff12a0604318d9cf689362a = header(0)?;
        file.write_all(&6deced419cb6b50e9ff12a0604318d9cf689362a)?;
        Ok(Self {
            file,
            data_bytes: 0,
        })
    }

    /// Appends interleaved stereo i16 samples (length must be even).
    pub fn write_samples(&mut self, samples: &[i16]) -> Result<()> {
        let bytes = samples_to_le_bytes(samples)?;
        self.data_bytes = self
            .data_bytes
            .checked_add(bytes.len() as u64)
            .ok_or_else(|| wav_err("WAV data size overflow"))?;
        if self.data_bytes > (u32::MAX as u64) - 36 {
            return Err(wav_err("WAV data too large for a 32-bit RIFF size"));
        }
        self.file.write_all(&bytes)?;
        Ok(())
    }

    /// Rewrites the header with final sizes and flushes.
    pub fn finish(mut self) -> Result<()> {
        let data_bytes =
            u32::try_from(self.data_bytes).map_err(|_| wav_err("WAV data too large"))?;
        let final_header = header(data_bytes)?;
        self.file.seek(SeekFrom::Start(0))?;
        self.file.write_all(&final_header)?;
        self.file.flush()?;
        Ok(())
    }
}
