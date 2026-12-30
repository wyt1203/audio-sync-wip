#![forbid(unsafe_code)]
//! Zero-allocation adaptive ordered jitter buffer, aligned with `AudioSync.Core.Net.JitterBuffer`.
//!
//! The hot path (`offer`, `try_pop`) performs no heap allocation: slots and payload bytes live in
//! fixed-capacity buffers allocated once in the constructor. `try_pop` borrows the payload from the
//! internal payload store (zero-copy) until the returned frame is dropped.
//!
//! Semantics follow the .NET implementation: target defaults 3 (min 2, max 12), 10 ms frames,
//! adaptive EWMA with alpha = 1/16, desired = ceil((2*jitter + frameMs) / frameMs) clamped to
//! [min,max], fast rise (+2 per packet, capped at desired) and slow decline (-1 when desired < target-1),
//! PLC markers for missing sequences, duplicate/late counters and NACK missing-sequence hints.

/// Maximum payload bytes stored per frame (matches MediaHeader.MaxPayloadLength = 1200).
pub const MAX_PAYLOAD_LEN: usize = 1200;
/// Default number of fixed slots. Capacity must be a power of two.
pub const DEFAULT_CAPACITY_FRAMES: usize = 256;

pub const FLAG_DTX: u8 = 1;
pub const FLAG_FEC: u8 = 2;
pub const FLAG_RETRANSMIT: u8 = 4;
pub const FLAG_DISCONTINUITY: u8 = 8;

pub type MediaFlags = u8;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct JitterBufferOptions {
    pub frame_duration_ms: u32,
    pub min_target_frames: usize,
    pub max_target_frames: usize,
    pub initial_target_frames: usize,
    pub adaptive: bool,
}

impl Default for JitterBufferOptions {
    fn default() -> Self {
        Self {
            frame_duration_ms: 10,
            min_target_frames: 2,
            max_target_frames: 12,
            initial_target_frames: 3,
            adaptive: true,
        }
    }
}

impl JitterBufferOptions {
    /// Mirrors `JitterBufferOptions.Validate` in the .NET Core.
    pub fn validate(&self) -> Result<(), &'static str> {
        if self.frame_duration_ms == 0 {
            return Err("frame_duration_ms must be > 0");
        }
        if self.min_target_frames < 1 {
            return Err("min_target_frames must be >= 1");
        }
        if self.max_target_frames < self.min_target_frames {
            return Err("max_target_frames must be >= min_target_frames");
        }
        if self.initial_target_frames < self.min_target_frames
            || self.initial_target_frames > self.max_target_frames
        {
            return Err(
                "initial_target_frames must be within [min_target_frames, max_target_frames]",
            );
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct JitterStats {
    pub received: u64,
    pub duplicates: u64,
    pub late_dropped: u64,
    pub plc_frames: u64,
    pub emitted: u64,
    pub target_frames: usize,
    pub jitter_ms: f64,
    pub buffered_frames: usize,
    /// Additional counter (not present in .NET): a new packet collided with a different buffered sequence in the fixed ring.
    pub dropped_full: u64,
}

/// A frame returned by [`JitterBuffer::try_pop`]. Payload borrows from the buffer's internal payload store.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PoppedFrame<'a> {
    pub sequence: u32,
    pub timestamp: u32,
    /// `None` for PLC (missing sequence) markers; `Some(&[])` would be a genuine empty payload.
    pub payload: Option<&'a [u8]>,
    pub is_plc: bool,
    pub is_retransmit: bool,
    pub flags: MediaFlags,
}

impl PoppedFrame<'_> {
    /// Alias matching `JitterFrame.IsLost => IsPlc` in .NET.
    pub fn is_lost(&self) -> bool {
        self.is_plc
    }
}

/// Alias matching the .NET type name.
pub type JitterFrame<'a> = PoppedFrame<'a>;

#[derive(Clone, Copy)]
struct Slot {
    sequence: u32,
    timestamp: u32,
    flags: MediaFlags,
    arrival_ms: f64,
    payload_len: u16,
    valid: bool,
}

impl Slot {
    const EMPTY: Self = Self {
        sequence: 0,
        timestamp: 0,
        flags: 0,
        arrival_ms: 0.0,
        payload_len: 0,
        valid: false,
    };
}

/// Fixed-capacity ring-backed jitter buffer. All storage is allocated in `new`/`with_capacity`;
/// `offer` and `try_pop` never allocate.
pub struct JitterBuffer {
    options: JitterBufferOptions,
    capacity: usize,
    mask: usize,
    slots: Vec<Slot>,
    payloads: Vec<u8>,
    buffered_count: usize,
    started: bool,
    next_sequence: u32,
    start_sequence: u32,
    start_time_ms: f64,
    received: u64,
    duplicates: u64,
    late_dropped: u64,
    dropped_full: u64,
    plc_frames: u64,
    emitted: u64,
    jitter_ms: f64,
    last_arrival_ms: f64,
    last_sequence: u32,
    have_last: bool,
    target_frames: usize,
}

impl JitterBuffer {
    /// Creates a buffer with the default fixed capacity (256 frames). Panics on invalid options.
    pub fn new(options: JitterBufferOptions) -> Self {
        Self::with_capacity(options, DEFAULT_CAPACITY_FRAMES)
    }

    /// Creates a buffer with an explicit fixed capacity (power of two, at least 8 and >= max_target_frames).
    /// Panics on invalid options/capacity, matching the .NET constructor's argument validation.
    pub fn with_capacity(options: JitterBufferOptions, capacity: usize) -> Self {
        if let Err(message) = options.validate() {
            panic!("invalid JitterBufferOptions: {message}");
        }
        assert!(
            capacity.is_power_of_two(),
            "capacity must be a power of two"
        );
        assert!(capacity >= 8, "capacity must be at least 8 frames");
        assert!(
            capacity >= options.max_target_frames,
            "capacity must be >= max_target_frames ({})",
            options.max_target_frames
        );
        Self {
            options,
            capacity,
            mask: capacity - 1,
            slots: vec![Slot::EMPTY; capacity],
            payloads: vec![0u8; capacity * MAX_PAYLOAD_LEN],
            buffered_count: 0,
            started: false,
            next_sequence: 0,
            start_sequence: 0,
            start_time_ms: 0.0,
            received: 0,
            duplicates: 0,
            late_dropped: 0,
            dropped_full: 0,
            plc_frames: 0,
            emitted: 0,
            jitter_ms: 0.0,
            last_arrival_ms: 0.0,
            last_sequence: 0,
            have_last: false,
            target_frames: options.initial_target_frames,
        }
    }

    #[inline]
    fn sequence_before(a: u32, b: u32) -> bool {
        (a.wrapping_sub(b) as i32) < 0
    }

    #[inline]
    fn sequence_diff(a: u32, b: u32) -> i32 {
        a.wrapping_sub(b) as i32
    }

    /// Offers one received audio frame. `arrival_ms` is the injected arrival time (milliseconds).
    /// Returns false for duplicates, late packets (after playout started), oversized payloads,
    /// or ring overflow (a different buffered sequence occupies the slot).
    pub fn offer(
        &mut self,
        sequence: u32,
        timestamp: u32,
        flags: MediaFlags,
        payload: &[u8],
        arrival_ms: f64,
    ) -> bool {
        if payload.len() > MAX_PAYLOAD_LEN {
            return false;
        }
        if self.started && Self::sequence_before(sequence, self.next_sequence) {
            self.late_dropped += 1;
            return false;
        }
        let index = (sequence as usize) & self.mask;
        if self.slots[index].valid {
            if self.slots[index].sequence == sequence {
                self.duplicates += 1;
            } else {
                self.dropped_full += 1;
            }
            return false;
        }
        let start = index * MAX_PAYLOAD_LEN;
        self.payloads[start..start + payload.len()].copy_from_slice(payload);
        self.slots[index] = Slot {
            sequence,
            timestamp,
            flags,
            arrival_ms,
            payload_len: payload.len() as u16,
            valid: true,
        };
        self.buffered_count += 1;
        self.received += 1;
        self.update_jitter(sequence, arrival_ms);
        if !self.started {
            self.try_start(arrival_ms);
        }
        true
    }

    #[inline]
    fn update_jitter(&mut self, sequence: u32, arrival_ms: f64) {
        if !self.options.adaptive {
            return;
        }
        if self.have_last {
            let arrival_delta_ms = arrival_ms - self.last_arrival_ms;
            let media_delta_ms = Self::sequence_diff(sequence, self.last_sequence) as f64
                * self.options.frame_duration_ms as f64;
            let sample = (arrival_delta_ms - media_delta_ms).abs();
            self.jitter_ms += (sample - self.jitter_ms) / 16.0;
            let frame_ms = self.options.frame_duration_ms as f64;
            let desired_raw = ((2.0 * self.jitter_ms + frame_ms) / frame_ms).ceil() as i64;
            let desired = desired_raw.clamp(
                self.options.min_target_frames as i64,
                self.options.max_target_frames as i64,
            );
            if desired > self.target_frames as i64 {
                // Fast rise, capped at desired (Math.Min(desired, target + 2) in .NET).
                self.target_frames = ((self.target_frames + 2) as i64).min(desired) as usize;
            } else if desired + 1 < self.target_frames as i64 {
                // Slow decline: only when desired < target - 1.
                self.target_frames -= 1;
            }
        }
        self.have_last = true;
        self.last_arrival_ms = arrival_ms;
        self.last_sequence = sequence;
    }

    fn try_start(&mut self, now_ms: f64) {
        if self.buffered_count == 0 {
            return;
        }
        // Mirrors the .NET scan: raw u32 minimum (not wrap-aware) and its arrival time.
        let mut min_sequence = u32::MAX;
        let mut oldest_arrival_ms = 0.0;
        for slot in &self.slots {
            if slot.valid && slot.sequence < min_sequence {
                min_sequence = slot.sequence;
                oldest_arrival_ms = slot.arrival_ms;
            }
        }
        let target_ms = self.target_frames as f64 * self.options.frame_duration_ms as f64;
        let enough_packets = self.buffered_count >= self.target_frames;
        let waited_long_enough = (now_ms - oldest_arrival_ms) >= target_ms;
        if !enough_packets && !waited_long_enough {
            return;
        }
        self.started = true;
        self.next_sequence = min_sequence;
        self.start_sequence = min_sequence;
        self.start_time_ms = oldest_arrival_ms + target_ms;
    }

    /// Returns the next playable frame/PLC marker if its playout deadline has been reached.
    /// The returned payload borrows from this buffer until the frame is dropped; no allocation occurs.
    pub fn try_pop(&mut self, now_ms: f64) -> Option<PoppedFrame<'_>> {
        if !self.started {
            if self.buffered_count > 0 {
                self.try_start(now_ms);
            }
            if !self.started {
                return None;
            }
        }
        let due_ms = self.start_time_ms
            + Self::sequence_diff(self.next_sequence, self.start_sequence) as f64
                * self.options.frame_duration_ms as f64;
        if now_ms < due_ms {
            return None;
        }
        let sequence = self.next_sequence;
        let index = (sequence as usize) & self.mask;
        self.next_sequence = sequence.wrapping_add(1);
        self.emitted += 1;
        let slot = self.slots[index];
        if slot.valid && slot.sequence == sequence {
            self.slots[index].valid = false;
            self.buffered_count -= 1;
            let start = index * MAX_PAYLOAD_LEN;
            let payload = &self.payloads[start..start + slot.payload_len as usize];
            Some(PoppedFrame {
                sequence,
                timestamp: slot.timestamp,
                payload: Some(payload),
                is_plc: false,
                is_retransmit: (slot.flags & FLAG_RETRANSMIT) != 0,
                flags: slot.flags,
            })
        } else {
            self.plc_frames += 1;
            Some(PoppedFrame {
                sequence,
                timestamp: 0,
                payload: None,
                is_plc: true,
                is_retransmit: false,
                flags: 0,
            })
        }
    }

    /// NACK hint: writes missing sequences between `next_sequence` and the highest buffered sequence
    /// into `out` (up to `out.len()`), returning how many were written. Never allocates.
    pub fn missing_sequences(&self, out: &mut [u32]) -> usize {
        if !self.started || self.buffered_count == 0 || out.is_empty() {
            return 0;
        }
        let mut highest = 0u32;
        for slot in &self.slots {
            if slot.valid && slot.sequence > highest {
                highest = slot.sequence;
            }
        }
        let mut count = 0;
        let mut sequence = self.next_sequence;
        while Self::sequence_diff(highest, sequence) >= 0 && count < out.len() {
            let index = (sequence as usize) & self.mask;
            let present = self.slots[index].valid && self.slots[index].sequence == sequence;
            if !present {
                out[count] = sequence;
                count += 1;
            }
            sequence = sequence.wrapping_add(1);
        }
        count
    }

    /// Convenience allocating wrapper around [`Self::missing_sequences`] (default `max` in .NET is 32).
    pub fn get_missing_sequences(&self, max: usize) -> Vec<u32> {
        if max == 0 || !self.started || self.buffered_count == 0 {
            return Vec::new();
        }
        let mut highest = 0u32;
        for slot in &self.slots {
            if slot.valid && slot.sequence > highest {
                highest = slot.sequence;
            }
        }
        let mut missing = Vec::new();
        let mut sequence = self.next_sequence;
        while Self::sequence_diff(highest, sequence) >= 0 && missing.len() < max {
            let index = (sequence as usize) & self.mask;
            let present = self.slots[index].valid && self.slots[index].sequence == sequence;
            if !present {
                missing.push(sequence);
            }
            sequence = sequence.wrapping_add(1);
        }
        missing
    }

    /// Manual target override, clamped to [min_target_frames, max_target_frames].
    pub fn set_target(&mut self, frames: usize) {
        self.target_frames = frames.clamp(
            self.options.min_target_frames,
            self.options.max_target_frames,
        );
    }

    #[inline]
    pub fn target_frames(&self) -> usize {
        self.target_frames
    }

    #[inline]
    pub fn jitter_ms(&self) -> f64 {
        self.jitter_ms
    }

    #[inline]
    pub fn is_started(&self) -> bool {
        self.started
    }

    #[inline]
    pub fn buffered_frames(&self) -> usize {
        self.buffered_count
    }

    #[inline]
    pub fn capacity_frames(&self) -> usize {
        self.capacity
    }

    #[inline]
    pub fn options(&self) -> JitterBufferOptions {
        self.options
    }

    /// Thread-safe snapshot equivalent (single-threaded structure; just a copy of counters).
    #[inline]
    pub fn stats(&self) -> JitterStats {
        JitterStats {
            received: self.received,
            duplicates: self.duplicates,
            late_dropped: self.late_dropped,
            plc_frames: self.plc_frames,
            emitted: self.emitted,
            target_frames: self.target_frames,
            jitter_ms: self.jitter_ms,
            buffered_frames: self.buffered_count,
            dropped_full: self.dropped_full,
        }
    }
}

#[cfg(test)]
mod unit_tests {
    use super::*;

    #[test]
    fn default_options_match_dotnet() {
        let options = JitterBufferOptions::default();
        assert_eq!(options.frame_duration_ms, 10);
        assert_eq!(options.min_target_frames, 2);
        assert_eq!(options.max_target_frames, 12);
        assert_eq!(options.initial_target_frames, 3);
        assert!(options.adaptive);
        assert!(options.validate().is_ok());
    }

    #[test]
    fn invalid_options_are_rejected() {
        let options = JitterBufferOptions {
            frame_duration_ms: 0,
            ..Default::default()
        };
        assert!(options.validate().is_err());
        let options = JitterBufferOptions {
            min_target_frames: 0,
            ..Default::default()
        };
        assert!(options.validate().is_err());
        let options = JitterBufferOptions {
            min_target_frames: 5,
            max_target_frames: 4,
            initial_target_frames: 4,
            ..Default::default()
        };
        assert!(options.validate().is_err());
        let options = JitterBufferOptions {
            initial_target_frames: 1,
            ..Default::default()
        };
        assert!(options.validate().is_err());
    }
}
