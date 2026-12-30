use crate::header::ProtoError;

/// 64-packet sliding anti-replay window (configurable 1..=64).
///
/// Sequence comparison assumes no wrap-around (2^32 packets is ~497 days at 10 ms).
/// Crypto callers must authenticate a datagram BEFORE calling try_accept so forged
/// packets cannot poison the window.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplayWindow {
    size: u32,
    initialized: bool,
    highest: u32,
    bitmap: u64,
}

impl ReplayWindow {
    pub const DEFAULT_SIZE: usize = 64;

    /// Creates a window of 1..=64 entries. Mirrors .NET ReplayWindow(size).
    pub fn new(size: usize) -> Result<Self, ProtoError> {
        if !(1..=64).contains(&size) {
            return Err(ProtoError::InvalidReplayWindowSize(size));
        }
        Ok(Self {
            size: size as u32,
            initialized: false,
            highest: 0,
            bitmap: 0,
        })
    }

    /// Default 64-packet window (infallible).
    pub const fn new_64() -> Self {
        Self {
            size: 64,
            initialized: false,
            highest: 0,
            bitmap: 0,
        }
    }

    pub const fn size(&self) -> usize {
        self.size as usize
    }

    pub const fn is_initialized(&self) -> bool {
        self.initialized
    }

    pub const fn highest(&self) -> u32 {
        self.highest
    }

    /// Returns true when the sequence is fresh and within the window, then records it.
    /// Mirrors .NET ReplayWindow.TryAccept bit-for-bit, including the 64-bit bitmap behavior.
    pub fn try_accept(&mut self, sequence: u32) -> bool {
        if !self.initialized {
            self.initialized = true;
            self.highest = sequence;
            self.bitmap = 1;
            return true;
        }
        if sequence == self.highest {
            return false;
        }
        if sequence > self.highest {
            let shift = sequence - self.highest;
            self.bitmap = if shift >= 64 {
                1
            } else {
                (self.bitmap << shift) | 1
            };
            self.highest = sequence;
            return true;
        }
        let diff = self.highest - sequence;
        if diff >= self.size {
            return false;
        }
        let mask = 1u64 << diff;
        if (self.bitmap & mask) != 0 {
            return false;
        }
        self.bitmap |= mask;
        true
    }

    pub fn reset(&mut self) {
        self.initialized = false;
        self.highest = 0;
        self.bitmap = 0;
    }
}

impl Default for ReplayWindow {
    fn default() -> Self {
        Self::new_64()
    }
}
