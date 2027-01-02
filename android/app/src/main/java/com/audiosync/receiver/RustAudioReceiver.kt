package com.audiosync.receiver

import android.media.AudioAttributes
import android.media.AudioFormat
import android.media.AudioTrack
import java.util.concurrent.atomic.AtomicLong

/**
 * Rust-JNI backed receiver. The Rust core (libaudiosync_core.so) owns UDP receive, AES-256-GCM /
 * replay protection, jitter buffering and 10 ms frame/PLC pacing. This class polls frames from
 * NativeCore, decodes Opus packets with MediaCodec (audio/opus), and plays 48 kHz stereo 16-bit
 * PCM through AudioTrack.
 *
 * host is intentionally ignored: the native core binds 0.0.0.0:port. port may be 0 to let the OS
 * pick a port (see [localPort]); control-plane pairing passes the already-allocated UDP port.
 * Snapshot has the same fields as AudioReceiver.Snapshot so ReceiverService/UI remain compatible.
 */
class RustAudioReceiver(
    @Suppress("UNUSED_PARAMETER") host: String?,
    port: Int,
    sessionId: Long,
    secret: ByteArray
) : ReceiverBackend {
    private val configuredPort: Int = port
    private val sessionIdValue: Long = sessionId and 0xFFFFFFFFL
    private val secret: ByteArray = secret.copyOf()

    @Volatile
    private var boundPort: Int = port

    @Volatile
    private var started: Boolean = false

    @Volatile
    private var running: Boolean = false

    /** Native handle; 0 means no native core is registered/owned by this instance. */
    @Volatile
    private var handle: Long = 0L

    @Volatile
    private var state: String = "idle"

    @Volatile
    private var lastError: String? = null

    @Volatile
    private var decoderStatus: String = "initializing"

    @Volatile
    private var workerThread: Thread? = null

    @Volatile
    private var audioTrack: AudioTrack? = null

    @Volatile
    private var decoder: OpusMediaCodecDecoder? = null

    private val lifecycleLock = Any()

    private val decodedFrames = AtomicLong()
    private val localDecodeFailures = AtomicLong()

    // Latest nativeStats snapshot (refreshed by the playout thread every ~500 ms).
    @Volatile
    private var statDatagrams = 0L
    @Volatile
    private var statAuthenticated = 0L
    @Volatile
    private var statAuthFailed = 0L
    @Volatile
    private var statAudioPackets = 0L
    @Volatile
    private var statEmitted = 0L
    @Volatile
    private var statPlcFrames = 0L
    @Volatile
    private var statBuffered = 0
    @Volatile
    private var statTargetFrames = 0

    init {
        require(secret.size == 32) { "session secret must be 32 bytes" }
        require(configuredPort in 0..65535) { "port must be 0..65535" }
    }

    override val backendName: String get() = "rust"

    /** Actual UDP port bound by the Rust core (differs from configured port only for port=0). */
    val localPort: Int get() = boundPort

    /**
     * Starts the native core and playout thread. Idempotent while running. Failures (unavailable
     * JNI, nativeStart exception/invalid handle, AudioTrack/MediaCodec init, native poll/write)
     * set state="error", record lastError, release native resources/track/decoder, and never throw.
     */
    override fun start() {
        synchronized(lifecycleLock) {
            if (started || handle != 0L) return
            state = "starting"
            lastError = null
            decoderStatus = "initializing"
            if (!NativeCore.available) {
                state = "error"
                lastError = "Rust JNI core unavailable: libaudiosync_core.so was not loaded"
                return
            }
            val h: Long = try {
                NativeCore.start(secret, sessionIdValue, configuredPort)
            } catch (t: Throwable) {
                state = "error"
                lastError = "nativeStart failed: " + (t.message ?: t.javaClass.simpleName)
                return
            }
            if (h <= 0L) {
                state = "error"
                lastError = "nativeStart returned invalid handle " + h
                return
            }
            handle = h
            running = true
            started = true
            val actualPort = NativeCore.localPort(h)
            boundPort = if (actualPort > 0) actualPort else configuredPort
            val thread = Thread({ playoutLoop(h) }, "audiosync-rust-playout")
            workerThread = thread
            try {
                thread.start()
            } catch (t: Throwable) {
                running = false
                started = false
                handle = 0L
                workerThread = null
                state = "error"
                lastError = "failed to start playback thread: " + (t.message ?: t.javaClass.simpleName)
                NativeCore.stop(h)
            }
        }
    }

    /**
     * Stops the playout loop and native core, joins the worker thread, and lets the worker release
     * AudioTrack/MediaCodec. Idempotent. Does not overwrite an existing error state/lastError.
     */
    override fun stop() {
        val h: Long
        val thread: Thread?
        synchronized(lifecycleLock) {
            h = handle
            handle = 0L
            started = false
            running = false
            thread = workerThread
            workerThread = null
            if (h != 0L) refreshStats(h)
        }
        if (h != 0L) {
            NativeCore.stop(h)
        }
        // Wake a blocked AudioTrack.write quickly (the worker still owns/releases the track).
        try {
            audioTrack?.pause()
        } catch (ignored: Exception) {
        }
        try {
            audioTrack?.flush()
        } catch (ignored: Exception) {
        }
        if (thread != null && thread !== Thread.currentThread()) {
            try {
                thread.join(2000L)
            } catch (e: InterruptedException) {
                Thread.currentThread().interrupt()
            }
        }
        if (!state.startsWith("error") && (state == "starting" || state.startsWith("listening") || state == "running")) {
            state = "stopped"
        }
    }

    override fun snapshot(): AudioReceiver.Snapshot {
        val localFailures = localDecodeFailures.get()
        return AudioReceiver.Snapshot(
            state = state,
            lastError = lastError,
            decoderStatus = decoderStatus,
            datagrams = statDatagrams,
            authenticated = statAuthenticated,
            authFailed = statAuthFailed,
            ignored = 0L,
            audioPackets = statAudioPackets,
            decodedFrames = decodedFrames.get(),
            plcFrames = statPlcFrames + localFailures,
            lateDropped = 0L,
            duplicates = 0L,
            buffered = statBuffered,
            targetFrames = statTargetFrames,
            jitterMs = 0.0,
            emitted = statEmitted
        )
    }

    private fun playoutLoop(h: Long) {
        var track: AudioTrack? = null
        var dec: OpusMediaCodecDecoder? = null
        val silence = ShortArray(Protocol.FRAME_SAMPLES)
        try {
            val at = createAudioTrack()
            track = at
            audioTrack = at
            at.play()
            // Codec init failure is fatal for the Rust path: state=error + cleanup.
            val codec = OpusMediaCodecDecoder()
            dec = codec
            decoder = codec
            decoderStatus = "MediaCodec audio/opus"
            if (running && handle == h) {
                state = "listening on UDP " + boundPort + " (Rust JNI)"
            }
            var lastStatsNs = System.nanoTime()
            while (running && handle == h) {
                val frame = NativeCore.poll(h, POLL_TIMEOUT_MS)
                if (!running || handle != h) break
                if (frame != null && frame.isNotEmpty()) {
                    val kind = frame[0].toInt() and 0xFF
                    when (kind) {
                        0 -> {
                            val payload = if (frame.size > 1) frame.copyOfRange(1, frame.size) else ByteArray(0)
                            val pcm: ShortArray? = if (payload.isNotEmpty()) {
                                try {
                                    codec.decode(payload)
                                } catch (e: Exception) {
                                    setError("decode error: " + (e.message ?: e.javaClass.simpleName))
                                    null
                                }
                            } else {
                                null
                            }
                            if (pcm != null && pcm.isNotEmpty()) {
                                writeOrThrow(at, pcm)
                                decodedFrames.incrementAndGet()
                            } else {
                                writeOrThrow(at, silence)
                                localDecodeFailures.incrementAndGet()
                            }
                        }
                        1 -> writeOrThrow(at, silence)
                        else -> throw IllegalStateException("unknown native frame kind " + kind)
                    }
                }
                val nowNs = System.nanoTime()
                if (running && handle == h && nowNs - lastStatsNs >= STATS_INTERVAL_NS) {
                    refreshStats(h)
                    lastStatsNs = nowNs
                }
            }
        } catch (t: Throwable) {
            if (running) {
                state = "error"
                lastError = "playback failed: " + (t.message ?: t.javaClass.simpleName)
            }
            running = false
        } finally {
            running = false
            var claimNative = false
            synchronized(lifecycleLock) {
                if (handle == h) {
                    handle = 0L
                    started = false
                    workerThread = null
                    claimNative = true
                } else if (workerThread === Thread.currentThread()) {
                    workerThread = null
                }
            }
            if (claimNative) {
                refreshStats(h)
                NativeCore.stop(h)
                if (!state.startsWith("error")) state = "stopped"
            }
            try {
                track?.pause()
            } catch (ignored: Exception) {
            }
            try {
                track?.flush()
            } catch (ignored: Exception) {
            }
            try {
                track?.release()
            } catch (ignored: Exception) {
            }
            try {
                dec?.close()
            } catch (ignored: Exception) {
            }
            if (audioTrack === track) audioTrack = null
            if (decoder === dec) decoder = null
        }
    }

    private fun refreshStats(h: Long) {
        val s = NativeCore.stats(h)
        if (s.size < 8) return
        statDatagrams = s[0].coerceAtLeast(0L)
        statAuthenticated = s[1].coerceAtLeast(0L)
        statAuthFailed = s[2].coerceAtLeast(0L)
        statAudioPackets = s[3].coerceAtLeast(0L)
        statEmitted = s[4].coerceAtLeast(0L)
        statPlcFrames = s[5].coerceAtLeast(0L)
        statBuffered = s[6].coerceIn(0L, Int.MAX_VALUE.toLong()).toInt()
        statTargetFrames = s[7].coerceIn(0L, Int.MAX_VALUE.toLong()).toInt()
    }

    private fun setError(message: String) {
        lastError = message
    }

    private fun createAudioTrack(): AudioTrack {
        val minBuffer = AudioTrack.getMinBufferSize(
            Protocol.SAMPLE_RATE,
            AudioFormat.CHANNEL_OUT_STEREO,
            AudioFormat.ENCODING_PCM_16BIT
        )
        if (minBuffer <= 0) throw IllegalStateException("AudioTrack.getMinBufferSize failed: " + minBuffer)
        val bufferBytes = maxOf(minBuffer, Protocol.FRAME_BYTES * 8)
        return AudioTrack.Builder()
            .setAudioAttributes(
                AudioAttributes.Builder()
                    .setUsage(AudioAttributes.USAGE_MEDIA)
                    .setContentType(AudioAttributes.CONTENT_TYPE_MUSIC)
                    .build()
            )
            .setAudioFormat(
                AudioFormat.Builder()
                    .setEncoding(AudioFormat.ENCODING_PCM_16BIT)
                    .setSampleRate(Protocol.SAMPLE_RATE)
                    .setChannelMask(AudioFormat.CHANNEL_OUT_STEREO)
                    .build()
            )
            .setBufferSizeInBytes(bufferBytes)
            .setTransferMode(AudioTrack.MODE_STREAM)
            .build()
    }

    private fun writeOrThrow(track: AudioTrack, samples: ShortArray) {
        val written = track.write(samples, 0, samples.size, AudioTrack.WRITE_BLOCKING)
        if (written < 0) throw IllegalStateException("AudioTrack.write failed: " + written)
    }

    companion object {
        private const val POLL_TIMEOUT_MS = 100
        private const val STATS_INTERVAL_NS = 500_000_000L
    }
}
