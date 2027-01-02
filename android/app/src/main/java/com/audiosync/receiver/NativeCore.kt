package com.audiosync.receiver

/**
 * JNI bridge to the Rust receiver core (crate audiosync-jni, library libaudiosync_core.so).
 *
 * The external methods are instance methods of this Kotlin object, matching the Rust JNI exports
 * Java_com_audiosync_receiver_NativeCore_nativeStart / nativeLocalPort / nativePoll / nativeStats /
 * nativeStop. Library loading is best-effort: if libaudiosync_core.so is absent for the current
 * ABI (or loading fails for any reason), available stays false and ReceiverService falls back to
 * the pure-Kotlin AudioReceiver instead of crashing.
 */
object NativeCore {
    val available: Boolean = try {
        System.loadLibrary("audiosync_core")
        true
    } catch (t: Throwable) {
        false
    }

    /** Returns a non-zero handle on success; failures throw a Java RuntimeException from JNI. */
    external fun nativeStart(secret: ByteArray, sessionId: Long, port: Int): Long

    /** Actual bound UDP port for handle, or 0 for an invalid handle. */
    external fun nativeLocalPort(handle: Long): Int

    /**
     * Polls one frame: [kind(1B)] + payload. kind 0 = Opus payload, kind 1 = PLC (no payload).
     * Returns null on timeout. Rust JNI must not be called with an invalid/stopped handle.
     */
    external fun nativePoll(handle: Long, timeoutMs: Int): ByteArray?

    /**
     * Returns 8 values: [datagrams, authenticated, authFailed, audioPackets, emitted, plcFrames,
     * buffered, target]. Invalid handles yield an all-zero array (or null, handled by [stats]).
     */
    external fun nativeStats(handle: Long): LongArray

    /** Stops/removes the handle. Idempotent; invalid handles are ignored by the native side. */
    external fun nativeStop(handle: Long)

    // ---- Exception-safe wrappers used by RustAudioReceiver ----

    @Throws(IllegalStateException::class, IllegalArgumentException::class, RuntimeException::class)
    fun start(secret: ByteArray, sessionId: Long, port: Int): Long {
        if (!available) {
            throw IllegalStateException("NativeCore unavailable: libaudiosync_core.so was not loaded")
        }
        if (secret.size != 32) {
            throw IllegalArgumentException("session secret must be 32 bytes")
        }
        if (port !in 0..65535) {
            throw IllegalArgumentException("port must be 0..65535")
        }
        return nativeStart(secret.copyOf(), sessionId and 0xFFFFFFFFL, port)
    }

    fun localPort(handle: Long): Int {
        if (!available || handle <= 0L) return 0
        return try {
            nativeLocalPort(handle)
        } catch (t: Throwable) {
            0
        }
    }

    /**
     * Poll wrapper: returns null on timeout and throws IllegalStateException for JNI failures so
     * the receiver loop can surface state="error"/lastError and clean up.
     */
    @Throws(IllegalStateException::class)
    fun poll(handle: Long, timeoutMs: Int): ByteArray? {
        if (!available) {
            throw IllegalStateException("NativeCore unavailable: libaudiosync_core.so was not loaded")
        }
        if (handle <= 0L) return null
        return try {
            nativePoll(handle, timeoutMs.coerceAtLeast(0))
        } catch (t: Throwable) {
            throw IllegalStateException("nativePoll failed: " + (t.message ?: t.javaClass.simpleName), t)
        }
    }

    /** Stats wrapper: never throws; returns an 8-element array (zeros when unavailable/invalid). */
    fun stats(handle: Long): LongArray {
        if (!available || handle <= 0L) return LongArray(8)
        val raw: LongArray? = try {
            nativeStats(handle)
        } catch (t: Throwable) {
            null
        }
        return if (raw != null && raw.size >= 8) raw.copyOf(8) else LongArray(8)
    }

    /** Stop wrapper: idempotent and exception-safe. */
    fun stop(handle: Long) {
        if (!available || handle <= 0L) return
        try {
            nativeStop(handle)
        } catch (ignored: Throwable) {
        }
    }
}
