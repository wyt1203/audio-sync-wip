package com.audiosync.receiver

import java.nio.ByteBuffer
import java.nio.ByteOrder
import java.security.MessageDigest
import javax.crypto.Cipher
import javax.crypto.Mac
import javax.crypto.spec.GCMParameterSpec
import javax.crypto.spec.SecretKeySpec

/**
 * AudioSync v1 wire constants / crypto helpers.
 * Must stay byte-compatible with src/AudioSync.Host/AudioProtocol.cs and
 * src/AudioSync.Core/Security/MediaProtector.cs in audio-sync-wip.
 */
object Protocol {
    const val DEFAULT_PORT = 29162
    const val DEFAULT_SESSION_ID = 0x4153594EL // "ASYN"
    const val DEFAULT_PASSPHRASE = "audiosync-demo-passphrase"
    const val HEADER_SIZE = 20
    const val TAG_SIZE = 16
    const val MAX_PAYLOAD = 1200
    const val VERSION = 1

    const val SAMPLE_RATE = 48000
    const val CHANNELS = 2
    const val FRAME_MS = 10
    const val SAMPLES_PER_CHANNEL = 480
    const val FRAME_SAMPLES = 960 // interleaved stereo samples per 10 ms frame
    const val FRAME_BYTES = 1920

    fun deriveSecret(passphrase: String): ByteArray =
        MessageDigest.getInstance("SHA-256").digest(passphrase.toByteArray(Charsets.UTF_8))

    fun sessionSalt(sessionId: Long): ByteArray =
        ByteBuffer.allocate(4).order(ByteOrder.BIG_ENDIAN).putInt(sessionId.toInt()).array()

    /** RFC 5869 HKDF-SHA256 (extract + expand), implemented with JDK Mac. */
    fun hkdfSha256(ikm: ByteArray, salt: ByteArray, info: ByteArray, length: Int = 32): ByteArray {
        require(length in 1..(255 * 32)) { "invalid HKDF output length" }
        val hmac = Mac.getInstance("HmacSHA256")
        hmac.init(SecretKeySpec(if (salt.isEmpty()) ByteArray(32) else salt, "HmacSHA256"))
        val prk = hmac.doFinal(ikm)
        hmac.init(SecretKeySpec(prk, "HmacSHA256"))
        val okm = ByteArray(length)
        var t = ByteArray(0)
        var generated = 0
        var counter = 1
        while (generated < length) {
            hmac.update(t)
            hmac.update(info)
            hmac.update(counter.toByte())
            t = hmac.doFinal()
            val take = minOf(t.size, length - generated)
            System.arraycopy(t, 0, okm, generated, take)
            generated += take
            counter = (counter + 1) and 0xFF
        }
        return okm
    }

    /** info = "audiosync/v1 media <senderRole>-><receiverRole>", salt = sessionId big-endian 4 bytes. */
    fun deriveMediaKey(secret: ByteArray, sessionId: Long, senderRole: String, receiverRole: String): ByteArray {
        val info = ("audiosync/v1 media " + senderRole + "->" + receiverRole).toByteArray(Charsets.UTF_8)
        return hkdfSha256(secret, sessionSalt(sessionId), info, 32)
    }

    /** 12-byte nonce = sessionId(4) || 0x00000000(4) || sequence(4), all big-endian. */
    fun buildNonce(sessionId: Long, sequence: Long): ByteArray =
        ByteBuffer.allocate(12).order(ByteOrder.BIG_ENDIAN)
            .putInt(sessionId.toInt()).putInt(0).putInt(sequence.toInt()).array()
}

data class MediaHeader(
    val type: Int,
    val flags: Int,
    val codec: Int,
    val frame: Int,
    val payloadLength: Int,
    val sessionId: Long,
    val pipelineId: Int,
    val streamId: Int,
    val sequence: Long,
    val timestamp: Long
) {
    val isAudioOpus10ms: Boolean get() = type == 0 && codec == 0 && frame == 1
}

object MediaHeaderParser {
    /** Fixed 20-byte big-endian header; mirrors MediaHeader.TryParse in C#. */
    fun parse(bytes: ByteArray): MediaHeader? {
        if (bytes.size < Protocol.HEADER_SIZE) return null
        val b0 = bytes[0].toInt() and 0xFF
        val version = (b0 ushr 6) and 0x03
        if (version != Protocol.VERSION) return null
        val type = (b0 ushr 4) and 0x03
        if (type > 4) return null
        val flags = b0 and 0x0F
        val b1 = bytes[1].toInt() and 0xFF
        val codec = (b1 ushr 4) and 0x0F
        if (codec > 1) return null
        val frame = b1 and 0x0F
        if (frame > 3) return null
        val bb = ByteBuffer.wrap(bytes, 0, Protocol.HEADER_SIZE).order(ByteOrder.BIG_ENDIAN)
        val payloadLength = bb.getShort(2).toInt() and 0xFFFF
        if (payloadLength > Protocol.MAX_PAYLOAD) return null
        return MediaHeader(
            type = type,
            flags = flags,
            codec = codec,
            frame = frame,
            payloadLength = payloadLength,
            sessionId = bb.getInt(4).toLong() and 0xFFFFFFFFL,
            pipelineId = bb.getShort(8).toInt() and 0xFFFF,
            streamId = bb.getShort(10).toInt() and 0xFFFF,
            sequence = bb.getInt(12).toLong() and 0xFFFFFFFFL,
            timestamp = bb.getInt(16).toLong() and 0xFFFFFFFFL
        )
    }
}

/** 64-packet sliding anti-replay window, same semantics as C# ReplayWindow. */
class ReplayWindow(private val size: Int = 64) {
    private var initialized = false
    private var highest = 0L
    private var bitmap = 0L

    @Synchronized
    fun tryAccept(sequence: Long): Boolean {
        val seq = sequence and 0xFFFFFFFFL
        if (!initialized) {
            initialized = true
            highest = seq
            bitmap = 1L
            return true
        }
        if (seq == highest) return false
        if (seq > highest) {
            val shift = seq - highest
            bitmap = if (shift >= 64) 1L else ((bitmap shl shift.toInt()) or 1L)
            highest = seq
            return true
        }
        val diff = highest - seq
        if (diff >= size) return false
        val mask = 1L shl diff.toInt()
        if ((bitmap and mask) != 0L) return false
        bitmap = bitmap or mask
        return true
    }

    @Synchronized
    fun reset() {
        initialized = false
        highest = 0L
        bitmap = 0L
    }
}

data class OpenedMedia(val header: MediaHeader, val payload: ByteArray)

/**
 * Opens host->receiver datagrams: header parse, exact length, AES-256-GCM (AAD=header,
 * tag trailing 16B), then replay window. Replay state is updated only after auth succeeds.
 */
class MediaOpener(secret: ByteArray, private val sessionId: Long) {
    /** HostSender derives sendKey with senderRole=host, receiverRole=receiver. */
    private val rxKey = Protocol.deriveMediaKey(secret, sessionId, "host", "receiver")

    /** Derived for completeness / future microphone uplink (receiver -> host). */
    val txKey: ByteArray = Protocol.deriveMediaKey(secret, sessionId, "receiver", "host")
    private val replay = ReplayWindow(64)

    fun tryOpen(datagram: ByteArray): OpenedMedia? {
        if (datagram.size < Protocol.HEADER_SIZE + Protocol.TAG_SIZE) return null
        val header = MediaHeaderParser.parse(datagram) ?: return null
        if (header.sessionId != sessionId) return null
        if (datagram.size != Protocol.HEADER_SIZE + header.payloadLength + Protocol.TAG_SIZE) return null
        val payload = try {
            val nonce = Protocol.buildNonce(sessionId, header.sequence)
            val cipher = Cipher.getInstance("AES/GCM/NoPadding")
            cipher.init(
                Cipher.DECRYPT_MODE,
                SecretKeySpec(rxKey, "AES"),
                GCMParameterSpec(Protocol.TAG_SIZE * 8, nonce)
            )
            cipher.updateAAD(datagram, 0, Protocol.HEADER_SIZE)
            cipher.doFinal(datagram, Protocol.HEADER_SIZE, header.payloadLength + Protocol.TAG_SIZE)
        } catch (e: Exception) {
            return null
        }
        if (payload.size != header.payloadLength) return null
        if (!replay.tryAccept(header.sequence)) return null
        return OpenedMedia(header, payload)
    }
}
