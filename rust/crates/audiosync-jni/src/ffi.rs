//! JNI entry points for com.audiosync.receiver.NativeCore.
//!
//! Kotlin declares the five functions as instance methods of the NativeCore object, so every
//! exported function receives the JNIEnv pointer and a jobject as its first two arguments.
//! Handles are non-zero u64 values stored in a global registry; a handle is only valid until
//! nativeStop removes it. Invalid handles are tolerated: nativeLocalPort returns 0, nativePoll
//! returns null, nativeStats returns eight zero longs and nativeStop does nothing.
//!
//! This is the only module allowed to use unsafe (crate root denies unsafe_code); the exported
//! functions use the safe jni 0.21 wrappers and catch unwinds so no panic can cross the FFI
//! boundary.

#![allow(unsafe_code)]

use crate::receiver::ReceiverCore;
use jni::objects::{JByteArray, JObject};
use jni::sys::{jbyteArray, jint, jlong, jlongArray};
use jni::JNIEnv;
use std::collections::HashMap;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::Duration;

const EXCEPTION_CLASS: &str = "java/lang/RuntimeException";
const STATS_LEN: usize = 8;

static NEXT_HANDLE: AtomicU64 = AtomicU64::new(1);
static REGISTRY: OnceLock<Mutex<HashMap<u64, Arc<ReceiverCore>>>> = OnceLock::new();

fn registry() -> &'static Mutex<HashMap<u64, Arc<ReceiverCore>>> {
    REGISTRY.get_or_init(|| Mutex::new(HashMap::new()))
}

fn lock_registry() -> MutexGuard<'static, HashMap<u64, Arc<ReceiverCore>>> {
    registry()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn next_handle() -> u64 {
    loop {
        let handle = NEXT_HANDLE.fetch_add(1, Ordering::Relaxed);
        if handle != 0 {
            return handle;
        }
    }
}

/// Registers a started core and returns its non-zero handle.
fn register_core(core: ReceiverCore) -> u64 {
    let mut map = lock_registry();
    let mut handle = next_handle();
    while map.contains_key(&handle) {
        handle = next_handle();
    }
    map.insert(handle, Arc::new(core));
    handle
}

fn lookup_core(handle: u64) -> Option<Arc<ReceiverCore>> {
    if handle == 0 {
        return None;
    }
    lock_registry().get(&handle).cloned()
}

fn unregister_core(handle: u64) -> Option<Arc<ReceiverCore>> {
    if handle == 0 {
        return None;
    }
    lock_registry().remove(&handle)
}

fn throw_runtime(env: &mut JNIEnv<'_>, message: &str) {
    let _ = env.throw_new(EXCEPTION_CLASS, message);
}

fn native_start(
    env: &mut JNIEnv<'_>,
    secret: JByteArray<'_>,
    session_id: jlong,
    port: jint,
) -> jlong {
    if secret.as_raw().is_null() {
        throw_runtime(env, "secret must not be null");
        return 0;
    }
    let secret_bytes = match env.convert_byte_array(&secret) {
        Ok(bytes) => bytes,
        Err(err) => {
            throw_runtime(env, &format!("read secret byte array: {err}"));
            return 0;
        }
    };
    if !(0..=u32::MAX as jlong).contains(&session_id) {
        throw_runtime(env, "sessionId must be in [0, 4294967295]");
        return 0;
    }
    if !(0..=u16::MAX as jint).contains(&port) {
        throw_runtime(env, "port must be in [0, 65535]");
        return 0;
    }
    match ReceiverCore::start(&secret_bytes, session_id as u32, port as u16) {
        Ok(core) => register_core(core) as jlong,
        Err(err) => {
            throw_runtime(env, &err);
            0
        }
    }
}

fn native_local_port(handle: jlong) -> jint {
    match lookup_core(handle as u64) {
        Some(core) => core.local_port() as jint,
        None => 0,
    }
}

fn native_poll(env: &JNIEnv<'_>, handle: jlong, timeout_ms: jint) -> jbyteArray {
    let Some(core) = lookup_core(handle as u64) else {
        return std::ptr::null_mut();
    };
    let timeout = Duration::from_millis(timeout_ms.max(0) as u64);
    let Some(frame) = core.poll_frame(timeout) else {
        return std::ptr::null_mut();
    };
    match env.byte_array_from_slice(&frame) {
        Ok(array) => array.into_raw(),
        Err(_) => std::ptr::null_mut(),
    }
}

fn stats_to_jlongs(stats: [u64; STATS_LEN]) -> [jlong; STATS_LEN] {
    stats.map(|value| value as jlong)
}

fn native_stats(env: &JNIEnv<'_>, handle: jlong) -> jlongArray {
    let stats = lookup_core(handle as u64)
        .map(|core| core.stats())
        .unwrap_or([0u64; STATS_LEN]);
    let values = stats_to_jlongs(stats);
    let Ok(array) = env.new_long_array(STATS_LEN as jint) else {
        return std::ptr::null_mut();
    };
    if env.set_long_array_region(&array, 0, &values).is_err() {
        return std::ptr::null_mut();
    }
    array.into_raw()
}

fn native_stop(handle: jlong) {
    if let Some(core) = unregister_core(handle as u64) {
        core.stop();
    }
}

/// nativeStart(secret: ByteArray, sessionId: Long, port: Int): Long
///
/// Starts a ReceiverCore on 0.0.0.0:port and returns its handle. On failure (null/short secret,
/// invalid sessionId/port, bind error, ...) a java.lang.RuntimeException is thrown and 0 returned.
#[no_mangle]
pub extern "system" fn Java_com_audiosync_receiver_NativeCore_nativeStart<'local>(
    mut env: JNIEnv<'local>,
    _this: JObject<'local>,
    secret: JByteArray<'local>,
    session_id: jlong,
    port: jint,
) -> jlong {
    match catch_unwind(AssertUnwindSafe(|| {
        native_start(&mut env, secret, session_id, port)
    })) {
        Ok(handle) => handle,
        Err(_) => {
            throw_runtime(&mut env, "audiosync nativeStart failed unexpectedly");
            0
        }
    }
}

/// nativeLocalPort(handle: Long): Int
///
/// Returns the actual bound UDP port, or 0 for an unknown handle.
#[no_mangle]
pub extern "system" fn Java_com_audiosync_receiver_NativeCore_nativeLocalPort<'local>(
    _env: JNIEnv<'local>,
    _this: JObject<'local>,
    handle: jlong,
) -> jint {
    catch_unwind(AssertUnwindSafe(|| native_local_port(handle))).unwrap_or(0)
}

/// nativePoll(handle: Long, timeoutMs: Int): ByteArray?
///
/// Blocks up to timeoutMs (negative values behave like 0) for one frame. Returns null on timeout,
/// unknown handle, stopped core or allocation failure. Frame bytes: 0x00 || Opus payload, or a
/// single 0x01 byte for PLC.
#[no_mangle]
pub extern "system" fn Java_com_audiosync_receiver_NativeCore_nativePoll<'local>(
    env: JNIEnv<'local>,
    _this: JObject<'local>,
    handle: jlong,
    timeout_ms: jint,
) -> jbyteArray {
    match catch_unwind(AssertUnwindSafe(|| native_poll(&env, handle, timeout_ms))) {
        Ok(array) => array,
        Err(_) => std::ptr::null_mut(),
    }
}

/// nativeStats(handle: Long): LongArray
///
/// Returns 8 longs: [datagrams, authenticated, authFailed, audioPackets, emitted, plcFrames,
/// buffered, target]. Unknown handles return an 8-element all-zero array.
#[no_mangle]
pub extern "system" fn Java_com_audiosync_receiver_NativeCore_nativeStats<'local>(
    env: JNIEnv<'local>,
    _this: JObject<'local>,
    handle: jlong,
) -> jlongArray {
    match catch_unwind(AssertUnwindSafe(|| native_stats(&env, handle))) {
        Ok(array) => array,
        Err(_) => std::ptr::null_mut(),
    }
}

/// nativeStop(handle: Long)
///
/// Removes the handle from the registry and stops/joins its threads. Idempotent; unknown handles
/// are ignored.
#[no_mangle]
pub extern "system" fn Java_com_audiosync_receiver_NativeCore_nativeStop<'local>(
    _env: JNIEnv<'local>,
    _this: JObject<'local>,
    handle: jlong,
) {
    let _ = catch_unwind(AssertUnwindSafe(|| native_stop(handle)));
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECRET: [u8; 32] = [0x5A; 32];

    #[test]
    fn registry_register_lookup_remove_and_handle_validation() {
        let core = ReceiverCore::start(&SECRET, 7, 0).expect("start core");
        let port = core.local_port();
        let handle = register_core(core);
        assert_ne!(handle, 0);
        let raw_handle = handle as jlong;
        assert_eq!(native_local_port(raw_handle), i32::from(port));
        assert!(lookup_core(0).is_none());
        assert_eq!(native_local_port(0), 0);
        assert_eq!(native_local_port(-1), 0);

        let core = lookup_core(handle).expect("registered core");
        let stats = core.stats();
        assert_eq!(stats.len(), STATS_LEN);
        assert_eq!(stats[7], 3, "initial jitter target is 3 frames");
        let values = stats_to_jlongs(stats);
        assert_eq!(values[7], 3);
        assert_eq!(values[0], 0);

        let removed = unregister_core(handle).expect("removed core");
        removed.stop();
        assert!(lookup_core(handle).is_none());
        assert!(unregister_core(handle).is_none());
        assert_eq!(native_local_port(raw_handle), 0);
        // Stopping an unknown handle is a no-op.
        native_stop(raw_handle);
        native_stop(0);
        native_stop(-1);
    }

    #[test]
    fn stats_to_jlongs_preserves_fixed_order_and_width() {
        let stats = [1u64, 2, 3, 4, 5, 6, 7, 8];
        assert_eq!(stats_to_jlongs(stats), [1i64, 2, 3, 4, 5, 6, 7, 8]);
        let large = [u64::MAX, 0, 0, 0, 0, 0, 0, 0];
        assert_eq!(stats_to_jlongs(large)[0], -1i64);
    }
}
