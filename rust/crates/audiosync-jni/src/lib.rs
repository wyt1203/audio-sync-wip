#![deny(unsafe_code)]
//! AudioSync Android JNI receiver core (libaudiosync_core.so).
//!
//! The native half of the Android receiver lives here:
//!
//! * [ReceiverCore] receives UDP media datagrams, authenticates/decrypts them with AES-256-GCM
//!   and the 64-packet replay window from audiosync-crypto, feeds the adaptive jitter buffer
//!   from audiosync-jitter, and runs a 10 ms playout tick that pushes frames into a bounded queue.
//! * Opus decoding stays on Android (MediaCodec): [ReceiverCore::poll_frame] returns
//!   0x00 || opus_payload for real audio or a single 0x01 byte as a PLC request.
//! * [ffi] exports the JNI entry points for com.audiosync.receiver.NativeCore
//!   (nativeStart, nativeLocalPort, nativePoll, nativeStats, nativeStop).
//!
//! The crate is pure Rust (no C/Opus dependency) so it cross-compiles with a plain Android NDK
//! linker, and the core is host-testable without a JVM.

pub mod ffi;
mod receiver;

pub use receiver::{
    stats_index, Frame, ReceiverCore, FRAME_INTERVAL_MS, FRAME_KIND_OPUS, FRAME_KIND_PLC,
    MAX_QUEUED_FRAMES, TRAILING_PLC_LIMIT,
};
