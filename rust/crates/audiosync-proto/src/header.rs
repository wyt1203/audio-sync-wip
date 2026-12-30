use std::fmt;
use std::ops::{BitAnd, BitOr};

/// Errors returned by header parsing/serialization, replay window construction and identity helpers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProtoError {
    ShortHeader { len: usize },
    UnsupportedVersion(u8),
    UnknownPacketType(u8),
    UnknownCodec(u8),
    UnknownFrameDuration(u8),
    PayloadTooLarge(usize),
    DestinationTooSmall { required: usize, actual: usize },
    InvalidReplayWindowSize(usize),
    EmptySpki,
}

impl fmt::Display for ProtoError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ProtoError::ShortHeader { len } => {
                write!(f, "datagram shorter than 20-byte header (got {len} bytes)")
            }
            ProtoError::UnsupportedVersion(v) => write!(f, "unsupported protocol version: {v}"),
            ProtoError::UnknownPacketType(v) => write!(f, "unknown packet type: {v}"),
            ProtoError::UnknownCodec(v) => write!(f, "unknown codec: {v}"),
            ProtoError::UnknownFrameDuration(v) => write!(f, "unknown frame duration: {v}"),
            ProtoError::PayloadTooLarge(len) => {
                write!(f, "payload length exceeds limit of 1200 bytes: {len}")
            }
            ProtoError::DestinationTooSmall { required, actual } => {
                write!(
                    f,
                    "destination buffer too small: need {required} bytes, got {actual}"
                )
            }
            ProtoError::InvalidReplayWindowSize(size) => {
                write!(f, "replay window size must be 1..=64: {size}")
            }
            ProtoError::EmptySpki => write!(f, "SPKI DER is empty"),
        }
    }
}

impl std::error::Error for ProtoError {}

/// Packet type field (2 bits on the wire). SessionControl = 4 cannot be encoded in 2 bits;
/// like the .NET writer it is masked to 0 (Audio) when written. Wire parsing accepts 0..=3.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum PacketType {
    Audio = 0,
    Feedback = 1,
    Nack = 2,
    PingPong = 3,
    SessionControl = 4,
}

impl PacketType {
    pub const fn as_u8(self) -> u8 {
        self as u8
    }

    pub const fn from_u8(value: u8) -> Option<Self> {
        match value {
            0 => Some(PacketType::Audio),
            1 => Some(PacketType::Feedback),
            2 => Some(PacketType::Nack),
            3 => Some(PacketType::PingPong),
            4 => Some(PacketType::SessionControl),
            _ => None,
        }
    }
}

/// Low nibble of byte 0. Mirrors .NET MediaFlags ([Flags] byte) with named bits.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct MediaFlags(u8);

impl MediaFlags {
    pub const NONE: Self = Self(0);
    pub const DTX: Self = Self(0x01);
    pub const FEC: Self = Self(0x02);
    pub const RETRANSMIT: Self = Self(0x04);
    pub const DISCONTINUITY: Self = Self(0x08);

    pub const fn empty() -> Self {
        Self::NONE
    }

    pub const fn bits(self) -> u8 {
        self.0 & 0x0F
    }

    pub const fn from_bits_truncate(bits: u8) -> Self {
        Self(bits & 0x0F)
    }

    pub const fn from_bits(bits: u8) -> Option<Self> {
        if bits & !0x0F == 0 {
            Some(Self(bits))
        } else {
            None
        }
    }

    pub const fn contains(self, other: Self) -> bool {
        (self.0 & other.0) == other.0
    }

    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }

    pub const fn union(self, other: Self) -> Self {
        Self((self.0 | other.0) & 0x0F)
    }
}

impl BitOr for MediaFlags {
    type Output = Self;

    fn bitor(self, rhs: Self) -> Self::Output {
        self.union(rhs)
    }
}

impl BitAnd for MediaFlags {
    type Output = Self;

    fn bitand(self, rhs: Self) -> Self::Output {
        Self(self.0 & rhs.0 & 0x0F)
    }
}

/// Codec field (high nibble of byte 1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum CodecId {
    Opus = 0,
    Pcm16 = 1,
}

impl CodecId {
    pub const fn as_u8(self) -> u8 {
        self as u8
    }

    pub const fn from_u8(value: u8) -> Option<Self> {
        match value {
            0 => Some(CodecId::Opus),
            1 => Some(CodecId::Pcm16),
            _ => None,
        }
    }
}

/// Frame duration field (low nibble of byte 1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum FrameDuration {
    Ms20 = 0,
    Ms10 = 1,
    Ms5 = 2,
    Ms2_5 = 3,
}

impl FrameDuration {
    pub const fn as_u8(self) -> u8 {
        self as u8
    }

    pub const fn from_u8(value: u8) -> Option<Self> {
        match value {
            0 => Some(FrameDuration::Ms20),
            1 => Some(FrameDuration::Ms10),
            2 => Some(FrameDuration::Ms5),
            3 => Some(FrameDuration::Ms2_5),
            _ => None,
        }
    }

    pub const fn to_milliseconds(self) -> f64 {
        match self {
            FrameDuration::Ms20 => 20.0,
            FrameDuration::Ms10 => 10.0,
            FrameDuration::Ms5 => 5.0,
            FrameDuration::Ms2_5 => 2.5,
        }
    }

    /// Mirrors .NET FrameDurations.FromMilliseconds: only 20, 10 and 5 are accepted.
    pub const fn from_milliseconds(milliseconds: i32) -> Option<Self> {
        match milliseconds {
            20 => Some(FrameDuration::Ms20),
            10 => Some(FrameDuration::Ms10),
            5 => Some(FrameDuration::Ms5),
            _ => None,
        }
    }
}

/// Fixed 20-byte AudioSync v1 media header. All multi-byte fields are big-endian.
///
/// Byte 0: version[7:6] (1) | type[5:4] | flags[3:0]
/// Byte 1: codec[7:4] | frame duration[3:0]
/// Bytes 2-3: payload length (max 1200)
/// Bytes 4-7: session id
/// Bytes 8-9: pipeline id
/// Bytes 10-11: stream id
/// Bytes 12-15: sequence
/// Bytes 16-19: 48 kHz timestamp
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MediaHeader {
    pub packet_type: PacketType,
    pub flags: MediaFlags,
    pub codec: CodecId,
    pub frame: FrameDuration,
    pub payload_length: u16,
    pub session_id: u32,
    pub pipeline_id: u16,
    pub stream_id: u16,
    pub sequence: u32,
    pub timestamp: u32,
}

/// Alias matching the .NET constant name.
pub const HEADER_SIZE: usize = MediaHeader::SIZE;

impl MediaHeader {
    pub const SIZE: usize = 20;
    pub const VERSION: u8 = 1;
    pub const MAX_PAYLOAD_LENGTH: usize = 1200;

    #[allow(clippy::too_many_arguments)]
    pub const fn new(
        packet_type: PacketType,
        flags: MediaFlags,
        codec: CodecId,
        frame: FrameDuration,
        payload_length: u16,
        session_id: u32,
        pipeline_id: u16,
        stream_id: u16,
        sequence: u32,
        timestamp: u32,
    ) -> Self {
        Self {
            packet_type,
            flags,
            codec,
            frame,
            payload_length,
            session_id,
            pipeline_id,
            stream_id,
            sequence,
            timestamp,
        }
    }

    /// Writes the 20-byte big-endian header into dst. Fails only when dst is shorter than 20 bytes.
    pub fn write(&self, dst: &mut [u8]) -> Result<(), ProtoError> {
        if dst.len() < Self::SIZE {
            return Err(ProtoError::DestinationTooSmall {
                required: Self::SIZE,
                actual: dst.len(),
            });
        }
        dst[0] = (Self::VERSION << 6)
            | (((self.packet_type.as_u8()) & 0x03) << 4)
            | (self.flags.bits() & 0x0F);
        dst[1] = (((self.codec.as_u8()) & 0x0F) << 4) | (self.frame.as_u8() & 0x0F);
        dst[2..4].copy_from_slice(&self.payload_length.to_be_bytes());
        dst[4..8].copy_from_slice(&self.session_id.to_be_bytes());
        dst[8..10].copy_from_slice(&self.pipeline_id.to_be_bytes());
        dst[10..12].copy_from_slice(&self.stream_id.to_be_bytes());
        dst[12..16].copy_from_slice(&self.sequence.to_be_bytes());
        dst[16..20].copy_from_slice(&self.timestamp.to_be_bytes());
        Ok(())
    }

    /// Convenience zero-allocation encoder returning a fixed 20-byte array.
    pub fn encode(&self) -> [u8; Self::SIZE] {
        let mut out = [0u8; Self::SIZE];
        self.write(&mut out)
            .expect("20-byte destination is always large enough");
        out
    }

    /// Parses the first 20 bytes of src. Trailing bytes (payload) are ignored, matching .NET TryParse.
    pub fn parse(src: &[u8]) -> Result<Self, ProtoError> {
        if src.len() < Self::SIZE {
            return Err(ProtoError::ShortHeader { len: src.len() });
        }
        let b0 = src[0];
        let version = b0 >> 6;
        if version != Self::VERSION {
            return Err(ProtoError::UnsupportedVersion(version));
        }
        let type_bits = (b0 >> 4) & 0x03;
        let packet_type =
            PacketType::from_u8(type_bits).ok_or(ProtoError::UnknownPacketType(type_bits))?;
        let flags = MediaFlags::from_bits_truncate(b0 & 0x0F);
        let b1 = src[1];
        let codec_bits = b1 >> 4;
        let codec = CodecId::from_u8(codec_bits).ok_or(ProtoError::UnknownCodec(codec_bits))?;
        let frame_bits = b1 & 0x0F;
        let frame = FrameDuration::from_u8(frame_bits)
            .ok_or(ProtoError::UnknownFrameDuration(frame_bits))?;
        let payload_length = u16::from_be_bytes([src[2], src[3]]);
        if payload_length as usize > Self::MAX_PAYLOAD_LENGTH {
            return Err(ProtoError::PayloadTooLarge(payload_length as usize));
        }
        Ok(Self {
            packet_type,
            flags,
            codec,
            frame,
            payload_length,
            session_id: u32::from_be_bytes([src[4], src[5], src[6], src[7]]),
            pipeline_id: u16::from_be_bytes([src[8], src[9]]),
            stream_id: u16::from_be_bytes([src[10], src[11]]),
            sequence: u32::from_be_bytes([src[12], src[13], src[14], src[15]]),
            timestamp: u32::from_be_bytes([src[16], src[17], src[18], src[19]]),
        })
    }

    pub fn try_parse(src: &[u8]) -> Option<Self> {
        Self::parse(src).ok()
    }
}
