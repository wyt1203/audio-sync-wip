package com.audiosync.receiver

import android.media.AudioAttributes
import android.media.AudioFormat
import android.media.AudioTrack
import android.media.MediaCodec
import android.media.MediaFormat
import android.os.Build
import java.net.DatagramPacket
import java.net.DatagramSocket
import java.net.InetAddress
import java.net.InetSocketAddress
import java.net.SocketException
import java.net.SocketTimeoutException
import java.util.concurrent.atomic.AtomicLong
import java.util.concurrent.atomic.AtomicReference

/** Synchronous MediaCodec "audio/opus" decoder -> 16-bit PCM. No software Opus fallback is bundled. */
class OpusMediaCodecDecoder : AutoCloseable {
    private val codec: MediaCodec = MediaCodec.createDecoderByType("audio/opus")
    private val info = MediaCodec.BufferInfo()

    init {
        val format = MediaFormat.createAudioFormat("audio/opus", Protocol.SAMPLE_RATE, Protocol.CHANNELS)
        try {
            if (Build.VERSION.SDK_INT >= 24) {
                format.setInteger(MediaFormat.KEY_PCM_ENCODING, AudioFormat.ENCODING_PCM_16BIT)
            }
        } catch (ignored: Exception) {
        }
        codec.configure(format, null, null, 0)
        codec.start()
    }

    /** Decodes one raw Opus packet. Returns null on timeout/error (caller emits silence/PLC). */
    fun decode(packet: ByteArray): ShortArray? {
        val inIndex = codec.dequeueInputBuffer(10_000L)
        if (inIndex >= 0) {
            val input = codec.getInputBuffer(inIndex) ?: return null
            input.clear()
            input.put(packet)
            codec.queueInputBuffer(inIndex, 0, packet.size, System.nanoTime() / 1000L, 0)
        }
        val deadline = System.nanoTime() + 20_000_000L
        while (System.nanoTime() < deadline) {
            val outIndex = codec.dequeueOutputBuffer(info, 5_000L)
            if (outIndex >= 0) {
                val size = info.size.coerceAtLeast(0)
                val out = ByteArray(size)
                if (size > 0) {
                    val output = codec.getOutputBuffer(outIndex)
                    if (output != null) {
                        output.position(info.offset)
                        output.limit(info.offset + size)
                        output.get(out)
                    }
                }
                codec.releaseOutputBuffer(outIndex, false)
                if (out.isEmpty()) return ShortArray(0)
                val samples = ShortArray(out.size / 2)
                for (i in samples.indices) {
                    val lo = out[2 * i].toInt() and 0xFF
                    val hi = out[2 * i + 1].toInt() shl 8
                    samples[i] = (lo or hi).toShort()
                }
                return samples
            } else if (outIndex == MediaCodec.INFO_OUTPUT_FORMAT_CHANGED) {
                continue
            } else if (outIndex == MediaCodec.INFO_TRY_AGAIN_LATER) {
                continue
            }
        }
        return null
    }

    override fun close() {
        try {
            codec.stop()
        } catch (ignored: Exception) {
        }
        try {
            codec.release()
        } catch (ignored: Exception) {
        }
    }
}

/**
 * UDP receiver prototype: receive host->receiver datagrams, authenticate/decrypt, replay check,
 * reorder, MediaCodec Opus decode, AudioTrack 48 kHz stereo 16-bit output.
 */
class AudioReceiver(
    private val hostText: String,
    private val port: Int,
    private val sessionId: Long,
    secret: ByteArray
) : ReceiverBackend {
    /** Legacy passphrase-derived secret constructor (SHA-256(passphrase)); kept for manual start. */
    constructor(hostText: String, port: Int, sessionId: Long, passphrase: String) : this(
        hostText,
        port,
        sessionId,
        Protocol.deriveSecret(passphrase)
    )

    init {
        require(secret.size == 32) { "session secret must be 32 bytes" }
    }

    data class Snapshot(
        val state: String,
        val lastError: String?,
        val decoderStatus: String,
        val datagrams: Long,
        val authenticated: Long,
        val authFailed: Long,
        val ignored: Long,
        val audioPackets: Long,
        val decodedFrames: Long,
        val plcFrames: Long,
        val lateDropped: Long,
        val duplicates: Long,
        val buffered: Int,
        val targetFrames: Int,
        val jitterMs: Double,
        val emitted: Long
    )

    @Volatile
    private var running = false

    @Volatile
    private var started = false

    @Volatile
    private var socket: DatagramSocket? = null

    @Volatile
    private var state: String = "idle"

    @Volatile
    private var lastError: String? = null

    @Volatile
    private var decoderStatus: String = "initializing"

    private val opener = MediaOpener(secret, sessionId)
    private val jitter = JitterBuffer()

    private val datagrams = AtomicLong()
    private val authenticated = AtomicLong()
    private val authFailed = AtomicLong()
    private val ignored = AtomicLong()
    private val audioPackets = AtomicLong()
    private val decodedFrames = AtomicLong()
    private val plcFrames = AtomicLong()
    private val lastErrorRef = AtomicReference<String?>()

    @Volatile
    private var udpThread: Thread? = null

    @Volatile
    private var playoutThread: Thread? = null

    @Synchronized
    override fun start() {
        if (started) return
        started = true
        running = true
        lastErrorRef.set(null)
        lastError = null
        state = "starting"
        udpThread = Thread({ udpLoop() }, "audiosync-udp").also { it.start() }
        playoutThread = Thread({ playoutLoop() }, "audiosync-playout").also { it.start() }
    }

    @Synchronized
    override fun stop() {
        if (!started) return
        running = false
        try {
            socket?.close()
        } catch (ignored: Exception) {
        }
        try {
            udpThread?.join(1500L)
        } catch (ignored: InterruptedException) {
        }
        try {
            playoutThread?.join(1500L)
        } catch (ignored: InterruptedException) {
        }
        started = false
        state = "stopped"
    }

    override fun snapshot(): Snapshot {
        val j = jitter.stats()
        return Snapshot(
            state = state,
            lastError = lastErrorRef.get() ?: lastError,
            decoderStatus = decoderStatus,
            datagrams = datagrams.get(),
            authenticated = authenticated.get(),
            authFailed = authFailed.get(),
            ignored = ignored.get(),
            audioPackets = audioPackets.get(),
            decodedFrames = decodedFrames.get(),
            plcFrames = plcFrames.get(),
            lateDropped = j.lateDropped,
            duplicates = j.duplicates,
            buffered = j.bufferedFrames,
            targetFrames = j.targetFrames,
            jitterMs = j.jitterMs,
            emitted = j.emitted
        )
    }

    private fun setError(message: String) {
        lastErrorRef.set(message)
        lastError = message
    }

    private fun udpLoop() {
        var sock: DatagramSocket? = null
        try {
            val host = hostText.trim()
            val filter: InetAddress? = if (host.isEmpty() || host == "0.0.0.0" || host == "*") {
                null
            } else {
                InetAddress.getByName(host)
            }
            val ds = DatagramSocket(null).apply {
                reuseAddress = true
                bind(InetSocketAddress(port))
                soTimeout = 500
                try {
                    receiveBufferSize = 1 shl 20
                } catch (ignored: Exception) {
                }
            }
            sock = ds
            socket = ds
            state = "listening on UDP " + port + (if (filter != null) " (source filter " + filter.hostAddress + ")" else " (any source)")
            val buffer = ByteArray(2048)
            while (running) {
                try {
                    val packet = DatagramPacket(buffer, buffer.size)
                    ds.receive(packet)
                    datagrams.incrementAndGet()
                    if (filter != null && packet.address != filter) {
                        ignored.incrementAndGet()
                        continue
                    }
                    val data = packet.data.copyOfRange(0, packet.length)
                    val opened = opener.tryOpen(data)
                    if (opened == null) {
                        authFailed.incrementAndGet()
                        continue
                    }
                    authenticated.incrementAndGet()
                    val header = opened.header
                    if (!header.isAudioOpus10ms || header.payloadLength != opened.payload.size) {
                        ignored.incrementAndGet()
                        continue
                    }
                    audioPackets.incrementAndGet()
                    jitter.offer(header.sequence, opened.payload, header.timestamp, header.flags, System.nanoTime())
                } catch (ignored: SocketTimeoutException) {
                } catch (e: SocketException) {
                    if (running) {
                        setError("UDP socket error: " + (e.message ?: e.javaClass.simpleName))
                        state = "error: UDP socket"
                    }
                    break
                }
            }
        } catch (e: Exception) {
            if (running) {
                setError("UDP start failed: " + (e.message ?: e.javaClass.simpleName))
                state = "error: UDP start"
            }
            running = false
        } finally {
            try {
                sock?.close()
            } catch (ignored: Exception) {
            }
        }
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

    private fun playoutLoop() {
        var track: AudioTrack? = null
        var decoder: OpusMediaCodecDecoder? = null
        try {
            val audioTrack = createAudioTrack()
            track = audioTrack
            audioTrack.play()
            decoder = try {
                OpusMediaCodecDecoder()
            } catch (ignored: Exception) {
                null
            }
            decoderStatus = if (decoder != null) "MediaCodec audio/opus" else "unavailable (silence fallback)"
            var consecutivePlc = 0
            val silence = ShortArray(Protocol.FRAME_SAMPLES)
            while (running) {
                if (jitter.bufferedFrames() == 0 && consecutivePlc >= MAX_TRAILING_PLC) {
                    Thread.sleep(2L)
                    continue
                }
                var popped = 0
                while (running && popped < 8) {
                    val frame = jitter.tryPop(System.nanoTime()) ?: break
                    val isPlc = frame.isPlc || frame.payload == null || frame.payload.isEmpty()
                    var pcm: ShortArray? = null
                    if (!isPlc) {
                        try {
                            pcm = decoder?.decode(frame.payload!!)
                        } catch (e: Exception) {
                            pcm = null
                            setError("decode error: " + (e.message ?: e.javaClass.simpleName))
                        }
                    }
                    if (pcm != null && pcm.isNotEmpty()) {
                        writeOrThrow(audioTrack, pcm)
                        decodedFrames.incrementAndGet()
                    } else {
                        writeOrThrow(audioTrack, silence)
                        plcFrames.incrementAndGet()
                    }
                    consecutivePlc = if (isPlc) consecutivePlc + 1 else 0
                    popped++
                }
                if (popped == 0) Thread.sleep(2L)
            }
        } catch (e: Exception) {
            if (running) {
                setError("playback failed: " + (e.message ?: e.javaClass.simpleName))
                state = "error: playback"
            }
            running = false
        } finally {
            try {
                track?.pause()
                track?.flush()
            } catch (ignored: Exception) {
            }
            try {
                track?.release()
            } catch (ignored: Exception) {
            }
            try {
                decoder?.close()
            } catch (ignored: Exception) {
            }
        }
    }

    companion object {
        private const val MAX_TRAILING_PLC = 10 // 100 ms, mirrors ListenerReceiver
    }
}
