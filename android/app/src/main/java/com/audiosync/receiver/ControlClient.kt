package com.audiosync.receiver

import org.json.JSONArray
import org.json.JSONException
import org.json.JSONObject
import java.io.ByteArrayInputStream
import java.io.ByteArrayOutputStream
import java.io.Closeable
import java.io.File
import java.io.IOException
import java.io.InputStream
import java.io.OutputStream
import java.net.InetSocketAddress
import java.net.SocketTimeoutException
import java.nio.ByteBuffer
import java.nio.charset.CharacterCodingException
import java.nio.charset.CodingErrorAction
import java.nio.charset.StandardCharsets
import java.security.KeyFactory
import java.security.KeyPairGenerator
import java.security.KeyStore
import java.security.MessageDigest
import java.security.PrivateKey
import java.security.PublicKey
import java.security.SecureRandom
import java.security.Signature
import java.security.cert.CertificateException
import java.security.cert.CertificateFactory
import java.security.cert.X509Certificate
import java.security.spec.ECGenParameterSpec
import java.security.spec.PKCS8EncodedKeySpec
import java.text.SimpleDateFormat
import java.util.Base64
import java.util.Calendar
import java.util.Date
import java.util.Locale
import java.util.TimeZone
import java.util.UUID
import javax.net.ssl.KeyManagerFactory
import javax.net.ssl.SSLContext
import javax.net.ssl.SSLHandshakeException
import javax.net.ssl.SSLSocket
import javax.net.ssl.TrustManager
import javax.net.ssl.X509TrustManager

/**
 * Error returned by the AudioSync control plane, either locally detected or transported in an
 * error frame (type 9, fields error/message).
 */
class ControlException(val code: String, message: String, cause: Throwable? = null) : Exception(message, cause)

object ControlMessageType {
    const val REQUEST_CONNECTION = 1
    const val REQUEST_CONNECTION_RESULT = 2
    const val APPROVE = 3
    const val DENY = 4
    const val WATCH_APPROVAL = 5
    const val APPROVAL_EVENT = 6
    const val CREATE_SESSION = 7
    const val CREATE_SESSION_RESULT = 8
    const val ERROR = 9

    fun isValid(type: Int): Boolean = type in REQUEST_CONNECTION..ERROR
}

object ControlFeatures {
    const val CAN_RECEIVE_AUDIO = 1
    const val CAN_SEND_AUDIO = 2
}

/**
 * Length-prefixed control frame payload: 4-byte big-endian length + compact UTF-8 JSON.
 * Field names are camelCase, type is numeric 1..9, null fields are omitted.
 */
data class ControlMessage(
    val type: Int,
    val requestId: String? = null,
    val approvalId: String? = null,
    val deviceId: String? = null,
    val displayName: String? = null,
    val platform: String? = null,
    val requestedFeatures: Int? = null,
    val features: Int? = null,
    val status: String? = null,
    val expiresAtUnix: Long? = null,
    val pairingToken: String? = null,
    val sessionId: Long? = null,
    val sessionSecret: String? = null,
    val codec: String? = null,
    val frameMs: Int? = null,
    val pipelines: List<Int>? = null,
    val error: String? = null,
    val message: String? = null,
    val udpPort: Int? = null
)

object ControlFrameCodec {
    const val HEADER_SIZE = 4
    const val MAX_FRAME_BYTES = 1024 * 1024

    @JvmStatic
    @Throws(ControlException::class)
    fun encode(message: ControlMessage): ByteArray {
        val body = encodeBody(message)
        val frame = ByteArray(HEADER_SIZE + body.size)
        val length = body.size
        frame[0] = (length ushr 24).toByte()
        frame[1] = (length ushr 16).toByte()
        frame[2] = (length ushr 8).toByte()
        frame[3] = length.toByte()
        System.arraycopy(body, 0, frame, HEADER_SIZE, body.size)
        return frame
    }

    @JvmStatic
    @Throws(ControlException::class)
    fun encodeBody(message: ControlMessage): ByteArray {
        val bytes = toJson(message).toString().toByteArray(StandardCharsets.UTF_8)
        if (bytes.isEmpty() || bytes.size > MAX_FRAME_BYTES) {
            throw ControlException(
                "protocol_error",
                "control frame body length " + bytes.size + " is outside 1..=" + MAX_FRAME_BYTES
            )
        }
        return bytes
    }

    @JvmStatic
    @Throws(ControlException::class)
    fun toJson(message: ControlMessage): JSONObject {
        if (!ControlMessageType.isValid(message.type)) {
            throw ControlException("protocol_error", "unknown control message type " + message.type)
        }
        val obj = JSONObject()
        obj.put("type", message.type)
        message.requestId?.let { obj.put("requestId", it) }
        message.approvalId?.let { obj.put("approvalId", it) }
        message.deviceId?.let { obj.put("deviceId", it) }
        message.displayName?.let { obj.put("displayName", it) }
        message.platform?.let { obj.put("platform", it) }
        message.requestedFeatures?.let { obj.put("requestedFeatures", it) }
        message.features?.let { obj.put("features", it) }
        message.status?.let { obj.put("status", it) }
        message.expiresAtUnix?.let { obj.put("expiresAtUnix", it) }
        message.pairingToken?.let { obj.put("pairingToken", it) }
        message.sessionId?.let { obj.put("sessionId", it) }
        message.sessionSecret?.let { obj.put("sessionSecret", it) }
        message.codec?.let { obj.put("codec", it) }
        message.frameMs?.let { obj.put("frameMs", it) }
        message.pipelines?.let { list ->
            val array = JSONArray()
            for (pipeline in list) array.put(pipeline)
            obj.put("pipelines", array)
        }
        message.error?.let { obj.put("error", it) }
        message.message?.let { obj.put("message", it) }
        message.udpPort?.let { obj.put("udpPort", it) }
        return obj
    }

    @JvmStatic
    @Throws(ControlException::class)
    fun fromJson(obj: JSONObject): ControlMessage {
        try {
            if (!obj.has("type") || obj.isNull("type")) {
                throw ControlException("protocol_error", "control message is missing type")
            }
            val type = obj.getInt("type")
            if (!ControlMessageType.isValid(type)) {
                throw ControlException("protocol_error", "unknown control message type " + type)
            }
            val pipelines: List<Int>? = if (obj.has("pipelines") && !obj.isNull("pipelines")) {
                val array = obj.getJSONArray("pipelines")
                val values = ArrayList<Int>(array.length())
                for (i in 0 until array.length()) values.add(array.getInt(i))
                values
            } else {
                null
            }
            return ControlMessage(
                type = type,
                requestId = optStringOrNull(obj, "requestId"),
                approvalId = optStringOrNull(obj, "approvalId"),
                deviceId = optStringOrNull(obj, "deviceId"),
                displayName = optStringOrNull(obj, "displayName"),
                platform = optStringOrNull(obj, "platform"),
                requestedFeatures = optIntOrNull(obj, "requestedFeatures"),
                features = optIntOrNull(obj, "features"),
                status = optStringOrNull(obj, "status"),
                expiresAtUnix = optLongOrNull(obj, "expiresAtUnix"),
                pairingToken = optStringOrNull(obj, "pairingToken"),
                sessionId = optLongOrNull(obj, "sessionId"),
                sessionSecret = optStringOrNull(obj, "sessionSecret"),
                codec = optStringOrNull(obj, "codec"),
                frameMs = optIntOrNull(obj, "frameMs"),
                pipelines = pipelines,
                error = optStringOrNull(obj, "error"),
                message = optStringOrNull(obj, "message"),
                udpPort = optIntOrNull(obj, "udpPort")
            )
        } catch (e: ControlException) {
            throw e
        } catch (e: JSONException) {
            throw ControlException("protocol_error", "invalid control frame field: " + (e.message ?: "JSON error"), e)
        }
    }

    @JvmStatic
    @Throws(ControlException::class)
    fun decode(frame: ByteArray): ControlMessage {
        if (frame.size < HEADER_SIZE) {
            throw ControlException("protocol_error", "control frame header was truncated")
        }
        val length = readLength(frame)
        if (length == 0 || length > MAX_FRAME_BYTES) {
            throw ControlException(
                "protocol_error",
                "control frame length " + length + " is outside 1..=" + MAX_FRAME_BYTES
            )
        }
        if (frame.size != HEADER_SIZE + length) {
            throw ControlException(
                "protocol_error",
                "control frame body length mismatch: header " + length + ", actual " + (frame.size - HEADER_SIZE)
            )
        }
        return decodeBody(frame, HEADER_SIZE, length)
    }

    @JvmStatic
    @Throws(ControlException::class)
    fun writeFrame(output: OutputStream, message: ControlMessage) {
        try {
            output.write(encode(message))
            output.flush()
        } catch (e: ControlException) {
            throw e
        } catch (e: IOException) {
            throw ControlException("io_error", "failed to write control frame: " + (e.message ?: e.javaClass.simpleName), e)
        }
    }

    /** Reads one frame; returns null only on clean EOF at a frame boundary. */
    @JvmStatic
    @Throws(ControlException::class)
    fun readFrame(input: InputStream): ControlMessage? {
        val header = ByteArray(HEADER_SIZE)
        var read = 0
        while (read < HEADER_SIZE) {
            val count = try {
                input.read(header, read, HEADER_SIZE - read)
            } catch (e: IOException) {
                throw ControlException("io_error", "failed to read control frame header: " + (e.message ?: e.javaClass.simpleName), e)
            }
            if (count < 0) {
                if (read == 0) return null
                throw ControlException("protocol_error", "control frame header was truncated")
            }
            if (count == 0) continue
            read += count
        }
        val length = readLength(header)
        if (length == 0 || length > MAX_FRAME_BYTES) {
            throw ControlException(
                "protocol_error",
                "control frame length " + length + " is outside 1..=" + MAX_FRAME_BYTES
            )
        }
        val body = ByteArray(length)
        var got = 0
        while (got < length) {
            val count = try {
                input.read(body, got, length - got)
            } catch (e: IOException) {
                throw ControlException("io_error", "failed to read control frame body: " + (e.message ?: e.javaClass.simpleName), e)
            }
            if (count < 0) {
                throw ControlException("protocol_error", "control frame body was truncated")
            }
            if (count == 0) continue
            got += count
        }
        return decodeBody(body, 0, length)
    }

    private fun readLength(header: ByteArray): Int {
        return ((header[0].toInt() and 0xFF) shl 24) or
            ((header[1].toInt() and 0xFF) shl 16) or
            ((header[2].toInt() and 0xFF) shl 8) or
            (header[3].toInt() and 0xFF)
    }

    private fun decodeBody(bytes: ByteArray, offset: Int, length: Int): ControlMessage {
        val text = try {
            StandardCharsets.UTF_8.newDecoder()
                .onMalformedInput(CodingErrorAction.REPORT)
                .onUnmappableCharacter(CodingErrorAction.REPORT)
                .decode(ByteBuffer.wrap(bytes, offset, length))
                .toString()
        } catch (e: CharacterCodingException) {
            throw ControlException("protocol_error", "control frame body is not valid UTF-8", e)
        }
        val obj = try {
            JSONObject(text)
        } catch (e: JSONException) {
            throw ControlException("protocol_error", "invalid control frame JSON: " + (e.message ?: "JSON error"), e)
        }
        return fromJson(obj)
    }

    private fun optStringOrNull(obj: JSONObject, key: String): String? =
        if (!obj.has(key) || obj.isNull(key)) null else obj.getString(key)

    private fun optIntOrNull(obj: JSONObject, key: String): Int? =
        if (!obj.has(key) || obj.isNull(key)) null else obj.getInt(key)

    private fun optLongOrNull(obj: JSONObject, key: String): Long? =
        if (!obj.has(key) || obj.isNull(key)) null else obj.getLong(key)
}

/** audiosync://pair?host=&port=&id=&t=&exp= (percent-decoded, IPv6 brackets, legacy host=addr:port). */
data class PairingUri(
    val host: String,
    val port: Int,
    val deviceId: String,
    val token: String,
    val expiresAtUnix: Long
) {
    /** Alias used by the TLS client: the host deviceId is the SPKI pin. */
    val hostId: String get() = deviceId
    val expiresAt: Long get() = expiresAtUnix

    fun isExpired(nowUnixSec: Long = System.currentTimeMillis() / 1000L): Boolean = nowUnixSec >= expiresAtUnix

    fun toUri(): String {
        validateHost(host)
        validatePort(port)
        validateDeviceId(deviceId)
        validateToken(token)
        if (expiresAtUnix <= 0) throw ControlException("invalid_input", "invalid pairing expiry")
        val uriHost = if (host.contains(':')) "[" + host + "]" else host
        return "audiosync://pair?host=" + percentEncode(uriHost) +
            "&port=" + port +
            "&id=" + deviceId +
            "&t=" + percentEncode(token) +
            "&exp=" + expiresAtUnix
    }

    companion object {
        private const val PREFIX = "audiosync://pair?"

        @JvmStatic
        @Throws(ControlException::class)
        fun parse(uri: String): PairingUri {
            val trimmed = uri.trim()
            if (!trimmed.startsWith(PREFIX)) {
                throw ControlException("invalid_input", "pairing URI must start with audiosync://pair?")
            }
            val rest = trimmed.substring(PREFIX.length)
            var host: String? = null
            var port: Int? = null
            var id: String? = null
            var token: String? = null
            var exp: Long? = null
            for (part in rest.split('&')) {
                if (part.isEmpty()) continue
                val eq = part.indexOf('=')
                if (eq < 0) throw ControlException("invalid_input", "invalid pairing query component")
                val key = percentDecode(part.substring(0, eq))
                val value = percentDecode(part.substring(eq + 1))
                when (key) {
                    "host" -> host = value
                    "port" -> port = value.toIntOrNull()?.takeIf { it in 1..65535 }
                        ?: throw ControlException("invalid_input", "invalid pairing port")
                    "id" -> id = value
                    "t" -> token = value
                    "exp" -> exp = value.toLongOrNull()
                        ?: throw ControlException("invalid_input", "invalid pairing expiry")
                    else -> {}
                }
            }
            var hostValue = host ?: throw ControlException("invalid_input", "pairing URI is missing host")
            val portValue: Int
            if (port != null) {
                portValue = port
            } else {
                val split = splitHostPort(hostValue)
                hostValue = split.first
                portValue = split.second
            }
            hostValue = stripBrackets(hostValue)
            val idValue = validateDeviceId(id ?: throw ControlException("invalid_input", "pairing URI is missing id"))
            val tokenValue = token ?: throw ControlException("invalid_input", "pairing URI is missing token")
            val expValue = exp ?: throw ControlException("invalid_input", "pairing URI is missing exp")
            validateHost(hostValue)
            validatePort(portValue)
            validateToken(tokenValue)
            if (expValue <= 0) throw ControlException("invalid_input", "invalid pairing expiry")
            return PairingUri(hostValue, portValue, idValue, tokenValue, expValue)
        }

        private fun validateHost(host: String) {
            if (host.trim().isEmpty()) throw ControlException("invalid_input", "invalid pairing host")
            for (ch in host) {
                if (ch.isWhitespace() || ch.isISOControl() || ch == '/' || ch == '?' || ch == '#') {
                    throw ControlException("invalid_input", "invalid pairing host")
                }
            }
        }

        private fun validatePort(port: Int) {
            if (port !in 1..65535) throw ControlException("invalid_input", "invalid pairing port")
        }

        private fun validateDeviceId(value: String): String {
            if (value.length != 64 || value.any { !it.isHexDigit() }) {
                throw ControlException("invalid_input", "deviceId must be 64 hexadecimal characters")
            }
            return value.lowercase(Locale.US)
        }

        private fun validateToken(token: String) {
            if (token.trim().isEmpty() || token.toByteArray(StandardCharsets.UTF_8).size > 512 || token.any { it.isWhitespace() }) {
                throw ControlException("invalid_input", "invalid pairing token")
            }
        }

        private fun Char.isHexDigit(): Boolean = this in '0'..'9' || this in 'a'..'f' || this in 'A'..'F'

        private fun stripBrackets(value: String): String {
            if (value.length >= 2 && value.startsWith("[") && value.endsWith("]")) {
                return value.substring(1, value.length - 1)
            }
            return value
        }

        private fun splitHostPort(value: String): Pair<String, Int> {
            val host: String
            val portText: String
            if (value.startsWith("[")) {
                val end = value.indexOf(']')
                if (end < 0) throw ControlException("invalid_input", "invalid IPv6 host")
                if (end + 1 >= value.length || value[end + 1] != ':') {
                    throw ControlException("invalid_input", "host must be addr:port")
                }
                host = value.substring(1, end)
                portText = value.substring(end + 2)
            } else {
                val colon = value.lastIndexOf(':')
                if (colon < 0) throw ControlException("invalid_input", "host must be addr:port")
                host = value.substring(0, colon)
                portText = value.substring(colon + 1)
            }
            if (host.isEmpty() || portText.isEmpty()) {
                throw ControlException("invalid_input", "host must be addr:port")
            }
            val port = portText.toIntOrNull()?.takeIf { it in 1..65535 }
                ?: throw ControlException("invalid_input", "invalid pairing port")
            return Pair(host, port)
        }

        private fun percentEncode(value: String): String {
            val hex = "0123456789ABCDEF"
            val out = StringBuilder(value.length)
            for (byte in value.toByteArray(StandardCharsets.UTF_8)) {
                val b = byte.toInt() and 0xFF
                val ch = b.toChar()
                if (ch in 'a'..'z' || ch in 'A'..'Z' || ch in '0'..'9' || ch == '-' || ch == '.' || ch == '_' || ch == '~' || ch == ':' || ch == '[' || ch == ']') {
                    out.append(ch)
                } else {
                    out.append('%')
                    out.append(hex[(b ushr 4) and 0x0F])
                    out.append(hex[b and 0x0F])
                }
            }
            return out.toString()
        }

        private fun percentDecode(value: String): String {
            val bytes = value.toByteArray(StandardCharsets.UTF_8)
            val out = ByteArrayOutputStream(bytes.size)
            var index = 0
            while (index < bytes.size) {
                if (bytes[index] == '%'.code.toByte()) {
                    if (index + 2 >= bytes.size) {
                        throw ControlException("invalid_input", "truncated percent encoding")
                    }
                    val hi = hexValue(bytes[index + 1])
                    val lo = hexValue(bytes[index + 2])
                    out.write((hi shl 4) or lo)
                    index += 3
                } else {
                    out.write(bytes[index].toInt() and 0xFF)
                    index++
                }
            }
            return try {
                StandardCharsets.UTF_8.newDecoder()
                    .onMalformedInput(CodingErrorAction.REPORT)
                    .onUnmappableCharacter(CodingErrorAction.REPORT)
                    .decode(ByteBuffer.wrap(out.toByteArray()))
                    .toString()
            } catch (e: CharacterCodingException) {
                throw ControlException("invalid_input", "pairing URI is not UTF-8")
            }
        }

        private fun hexValue(byte: Byte): Int {
            val ch = (byte.toInt() and 0xFF).toChar()
            return when (ch) {
                in '0'..'9' -> ch - '0'
                in 'a'..'f' -> ch - 'a' + 10
                in 'A'..'F' -> ch - 'A' + 10
                else -> throw ControlException("invalid_input", "invalid percent encoding")
            }
        }
    }
}

/**
 * ECDSA P-256 device identity with a hand-built self-signed X.509 v3 certificate
 * (CN=audiosync, SAN DNS audiosync, 365-day validity, serverAuth+clientAuth EKU,
 * BasicConstraints CA:false, KeyUsage digitalSignature). Pure JVM; no BouncyCastle.
 */
class DeviceIdentity private constructor(
    certificateDer: ByteArray,
    privateKeyPkcs8: ByteArray
) {
    val certificateDer: ByteArray = certificateDer.copyOf()
    val privateKeyPkcs8: ByteArray = privateKeyPkcs8.copyOf()
    private val cert: X509Certificate
    private val key: PrivateKey

    /** Lowercase hex SHA-256 of SPKI DER (cert.publicKey.encoded). */
    val deviceId: String

    init {
        val parsedCert = parseCertificate(this.certificateDer)
        try {
            parsedCert.checkValidity()
        } catch (e: Exception) {
            throw ControlException("certificate_error", "certificate is not currently valid: " + (e.message ?: e.javaClass.simpleName), e)
        }
        try {
            parsedCert.verify(parsedCert.publicKey)
        } catch (e: Exception) {
            throw ControlException("certificate_error", "self-signed certificate verification failed: " + (e.message ?: e.javaClass.simpleName), e)
        }
        val parsedKey = parsePrivateKey(this.privateKeyPkcs8)
        verifyKeyPair(parsedKey, parsedCert)
        cert = parsedCert
        key = parsedKey
        deviceId = sha256Hex(parsedCert.publicKey.encoded)
    }

    val certificate: X509Certificate get() = cert

    fun privateKey(): PrivateKey = key

    fun certificateBase64(): String = Base64.getEncoder().encodeToString(certificateDer)

    fun privateKeyBase64(): String = Base64.getEncoder().encodeToString(privateKeyPkcs8)

    fun sign(data: ByteArray): ByteArray {
        val signer = Signature.getInstance("SHA256withECDSA")
        signer.initSign(key)
        signer.update(data)
        return signer.sign()
    }

    fun exportJson(): String {
        val obj = JSONObject()
        obj.put("version", 1)
        obj.put("algorithm", "ECDSA P-256")
        obj.put("deviceId", deviceId)
        obj.put("certificateDer", certificateBase64())
        obj.put("privateKeyPkcs8", privateKeyBase64())
        return obj.toString()
    }

    companion object {
        private const val IDENTITY_FILE = "identity.json"
        private const val VALIDITY_MS = 365L * 24L * 60L * 60L * 1000L
        private const val BACKDATE_MS = 5L * 60L * 1000L

        @JvmStatic
        @Throws(ControlException::class)
        fun generate(): DeviceIdentity {
            try {
                val generator = KeyPairGenerator.getInstance("EC")
                generator.initialize(ECGenParameterSpec("secp256r1"), SecureRandom())
                val pair = generator.generateKeyPair()
                val privatePkcs8 = pair.private.encoded
                    ?: throw ControlException("certificate_error", "EC private key has no PKCS#8 encoding")
                val certificateDer = buildSelfSignedCertificate(pair.public, pair.private)
                return DeviceIdentity(certificateDer, privatePkcs8)
            } catch (e: ControlException) {
                throw e
            } catch (e: Exception) {
                throw ControlException("certificate_error", "failed to generate device identity: " + (e.message ?: e.javaClass.simpleName), e)
            }
        }

        @JvmStatic
        @Throws(ControlException::class)
        fun fromEncoded(certificateDer: ByteArray, privateKeyPkcs8: ByteArray): DeviceIdentity =
            DeviceIdentity(certificateDer, privateKeyPkcs8)

        @JvmStatic
        @Throws(ControlException::class)
        fun importJson(json: String): DeviceIdentity {
            try {
                val obj = JSONObject(json)
                val cert = Base64.getDecoder().decode(obj.getString("certificateDer"))
                val key = Base64.getDecoder().decode(obj.getString("privateKeyPkcs8"))
                val identity = fromEncoded(cert, key)
                if (obj.has("deviceId") && !obj.isNull("deviceId")) {
                    val stored = obj.getString("deviceId")
                    if (stored.isNotEmpty() && stored.lowercase(Locale.US) != identity.deviceId) {
                        throw ControlException("identity_error", "stored deviceId does not match certificate")
                    }
                }
                return identity
            } catch (e: ControlException) {
                throw e
            } catch (e: Exception) {
                throw ControlException("identity_error", "invalid device identity JSON: " + (e.message ?: e.javaClass.simpleName), e)
            }
        }

        /**
         * Loads directory/identity.json; on any read/parse/validity failure generates a fresh
         * identity, persists it and returns it (stable deviceId across launches).
         */
        @JvmStatic
        @Throws(ControlException::class)
        fun loadOrCreate(directory: File): DeviceIdentity {
            val file = File(directory, IDENTITY_FILE)
            if (file.isFile) {
                try {
                    return importJson(file.readText(StandardCharsets.UTF_8))
                } catch (ignored: Exception) {
                    // Corrupt or expired identity: regenerate below.
                }
            }
            val generated = generate()
            try {
                if (!directory.exists() && !directory.mkdirs() && !directory.isDirectory) {
                    throw IOException("cannot create identity directory " + directory.absolutePath)
                }
                file.writeText(generated.exportJson(), StandardCharsets.UTF_8)
            } catch (e: Exception) {
                throw ControlException("identity_error", "failed to persist device identity: " + (e.message ?: e.javaClass.simpleName), e)
            }
            return generated
        }

        private fun parseCertificate(der: ByteArray): X509Certificate {
            try {
                val factory = CertificateFactory.getInstance("X.509")
                val cert = factory.generateCertificate(ByteArrayInputStream(der)) as? X509Certificate
                    ?: throw ControlException("certificate_error", "could not parse X.509 certificate")
                return cert
            } catch (e: ControlException) {
                throw e
            } catch (e: CertificateException) {
                throw ControlException("certificate_error", "X.509 parse failed: " + (e.message ?: e.javaClass.simpleName), e)
            }
        }

        private fun parsePrivateKey(pkcs8: ByteArray): PrivateKey {
            try {
                val factory = KeyFactory.getInstance("EC")
                return factory.generatePrivate(PKCS8EncodedKeySpec(pkcs8))
            } catch (e: Exception) {
                throw ControlException("identity_error", "PKCS#8 private key parse failed: " + (e.message ?: e.javaClass.simpleName), e)
            }
        }

        private fun verifyKeyPair(privateKey: PrivateKey, cert: X509Certificate) {
            try {
                val probe = "audiosync-identity-check".toByteArray(StandardCharsets.UTF_8)
                val signer = Signature.getInstance("SHA256withECDSA")
                signer.initSign(privateKey)
                signer.update(probe)
                val signature = signer.sign()
                val verifier = Signature.getInstance("SHA256withECDSA")
                verifier.initVerify(cert.publicKey)
                verifier.update(probe)
                if (!verifier.verify(signature)) {
                    throw ControlException("identity_error", "private key does not match certificate")
                }
            } catch (e: ControlException) {
                throw e
            } catch (e: Exception) {
                throw ControlException("identity_error", "private key does not match certificate: " + (e.message ?: e.javaClass.simpleName), e)
            }
        }

        private fun sha256Hex(data: ByteArray): String {
            val digest = MessageDigest.getInstance("SHA-256").digest(data)
            return toHex(digest)
        }

        private fun buildSelfSignedCertificate(publicKey: PublicKey, privateKey: PrivateKey): ByteArray {
            val spki = publicKey.encoded
                ?: throw ControlException("certificate_error", "public key has no X.509 encoding")
            val now = System.currentTimeMillis()
            val tbs = buildTbsCertificate(spki, now)
            val signature = Signature.getInstance("SHA256withECDSA").run {
                initSign(privateKey)
                update(tbs)
                sign()
            }
            return Der.sequence(tbs, Der.sequence(Der.oid(OID_ECDSA_WITH_SHA256)), Der.bitString(signature, 0))
        }

        private fun buildTbsCertificate(spki: ByteArray, nowMillis: Long): ByteArray {
            val serial = ByteArray(16)
            SecureRandom().nextBytes(serial)
            serial[0] = (serial[0].toInt() and 0x7F).toByte()
            if (serial.all { it == 0.toByte() }) serial[serial.size - 1] = 1
            val name = Der.sequence(Der.set(Der.sequence(Der.oid(OID_COMMON_NAME), Der.utf8String("audiosync"))))
            val validity = Der.sequence(
                Der.time(nowMillis - BACKDATE_MS),
                Der.time(nowMillis + VALIDITY_MS)
            )
            val extensions = Der.sequence(
                Der.extension(OID_BASIC_CONSTRAINTS, true, Der.sequence()),
                Der.extension(OID_KEY_USAGE, true, Der.bitString(byteArrayOf(0x80.toByte()), 7)),
                Der.extension(
                    OID_EXTENDED_KEY_USAGE,
                    false,
                    Der.sequence(Der.oid(OID_SERVER_AUTH), Der.oid(OID_CLIENT_AUTH))
                ),
                Der.extension(
                    OID_SUBJECT_ALT_NAME,
                    false,
                    Der.sequence(Der.contextPrimitive(2, "audiosync".toByteArray(StandardCharsets.US_ASCII)))
                )
            )
            return Der.sequence(
                Der.contextConstructed(0, Der.integer(2)),
                Der.positiveInteger(serial),
                Der.sequence(Der.oid(OID_ECDSA_WITH_SHA256)),
                name,
                validity,
                name,
                spki,
                Der.contextConstructed(3, extensions)
            )
        }
    }
}

private const val OID_ECDSA_WITH_SHA256 = "1.2.840.10045.4.3.2"
private const val OID_COMMON_NAME = "2.5.4.3"
private const val OID_BASIC_CONSTRAINTS = "2.5.29.19"
private const val OID_KEY_USAGE = "2.5.29.15"
private const val OID_EXTENDED_KEY_USAGE = "2.5.29.37"
private const val OID_SUBJECT_ALT_NAME = "2.5.29.17"
private const val OID_SERVER_AUTH = "1.3.6.1.5.5.7.3.1"
private const val OID_CLIENT_AUTH = "1.3.6.1.5.5.7.3.2"

/** Minimal DER encoder sufficient for the self-signed certificate. */
private object Der {
    fun tlv(tag: Int, content: ByteArray): ByteArray {
        val len = length(content.size)
        val out = ByteArray(1 + len.size + content.size)
        out[0] = tag.toByte()
        System.arraycopy(len, 0, out, 1, len.size)
        System.arraycopy(content, 0, out, 1 + len.size, content.size)
        return out
    }

    fun sequence(vararg parts: ByteArray): ByteArray = tlv(0x30, concat(parts))

    fun set(part: ByteArray): ByteArray = tlv(0x31, part)

    fun integer(value: Int): ByteArray = tlv(0x02, byteArrayOf(value.toByte()))

    fun positiveInteger(bytes: ByteArray): ByteArray {
        var start = 0
        while (start < bytes.size - 1 && bytes[start] == 0.toByte()) start++
        val trimmed = bytes.copyOfRange(start, bytes.size)
        val content = if ((trimmed[0].toInt() and 0x80) != 0) byteArrayOf(0) + trimmed else trimmed
        return tlv(0x02, content)
    }

    fun booleanTrue(): ByteArray = tlv(0x01, byteArrayOf(0xFF.toByte()))

    fun bitString(bytes: ByteArray, unusedBits: Int): ByteArray =
        tlv(0x03, byteArrayOf(unusedBits.toByte()) + bytes)

    fun octetString(bytes: ByteArray): ByteArray = tlv(0x04, bytes)

    fun utf8String(value: String): ByteArray = tlv(0x0C, value.toByteArray(StandardCharsets.UTF_8))

    fun oid(dotted: String): ByteArray {
        val arcs = dotted.split('.').map { it.toLong() }
        val body = ByteArrayOutputStream()
        body.write((arcs[0] * 40 + arcs[1]).toInt())
        for (i in 2 until arcs.size) {
            var value = arcs[i]
            if (value == 0L) {
                body.write(0)
                continue
            }
            val tmp = ArrayList<Int>()
            while (value > 0L) {
                tmp.add((value and 0x7F).toInt())
                value = value ushr 7
            }
            for (j in tmp.indices.reversed()) {
                body.write(tmp[j] or (if (j > 0) 0x80 else 0))
            }
        }
        return tlv(0x06, body.toByteArray())
    }

    fun time(millis: Long): ByteArray {
        val date = Date(millis)
        val year = Calendar.getInstance(TimeZone.getTimeZone("UTC")).run {
            timeInMillis = millis
            get(Calendar.YEAR)
        }
        val pattern: String
        val tag: Int
        if (year in 1950..2049) {
            pattern = "yyMMddHHmmss'Z'"
            tag = 0x17
        } else {
            pattern = "yyyyMMddHHmmss'Z'"
            tag = 0x18
        }
        val format = SimpleDateFormat(pattern, Locale.US)
        format.timeZone = TimeZone.getTimeZone("UTC")
        return tlv(tag, format.format(date).toByteArray(StandardCharsets.US_ASCII))
    }

    fun contextConstructed(tagNumber: Int, inner: ByteArray): ByteArray = tlv(0xA0 or tagNumber, inner)

    fun contextPrimitive(tagNumber: Int, content: ByteArray): ByteArray = tlv(0x80 or tagNumber, content)

    fun extension(oid: String, critical: Boolean, value: ByteArray): ByteArray {
        val parts = ArrayList<ByteArray>()
        parts.add(oid(oid))
        if (critical) parts.add(booleanTrue())
        parts.add(octetString(value))
        return sequence(*parts.toTypedArray())
    }

    private fun concat(parts: Array<out ByteArray>): ByteArray {
        var total = 0
        for (p in parts) total += p.size
        val out = ByteArray(total)
        var offset = 0
        for (p in parts) {
            System.arraycopy(p, 0, out, offset, p.size)
            offset += p.size
        }
        return out
    }

    private fun length(len: Int): ByteArray {
        if (len < 0x80) return byteArrayOf(len.toByte())
        if (len < 0x100) return byteArrayOf(0x81.toByte(), len.toByte())
        if (len < 0x10000) return byteArrayOf(0x82.toByte(), (len ushr 8).toByte(), len.toByte())
        if (len < 0x1000000) {
            return byteArrayOf(0x83.toByte(), (len ushr 16).toByte(), (len ushr 8).toByte(), len.toByte())
        }
        return byteArrayOf(0x84.toByte(), (len ushr 24).toByte(), (len ushr 16).toByte(), (len ushr 8).toByte(), len.toByte())
    }
}

private fun normalizeHostId(hostId: String): String {
    if (hostId.length != 64 || hostId.any { !(it in '0'..'9' || it in 'a'..'f' || it in 'A'..'F') }) {
        throw ControlException("invalid_input", "hostId must be 64 hexadecimal characters")
    }
    return hostId.lowercase(Locale.US)
}

/** Trust manager that accepts only a currently-valid certificate whose SPKI hashes to the pinned hostId. */
class SpkiPinTrustManager(hostId: String) : X509TrustManager {
    private val pinnedHostId: String = normalizeHostId(hostId)

    override fun checkClientTrusted(chain: Array<X509Certificate>?, authType: String?) {
        validate(chain)
    }

    override fun checkServerTrusted(chain: Array<X509Certificate>?, authType: String?) {
        validate(chain)
    }

    override fun getAcceptedIssuers(): Array<X509Certificate> = emptyArray()

    private fun validate(chain: Array<X509Certificate>?) {
        val cert = chain?.firstOrNull() ?: throw CertificateException("certificate chain is empty")
        try {
            cert.checkValidity()
        } catch (e: Exception) {
            throw CertificateException("certificate is outside its validity window: " + (e.message ?: e.javaClass.simpleName), e)
        }
        val actual = toHex(MessageDigest.getInstance("SHA-256").digest(cert.publicKey.encoded))
        if (!MessageDigest.isEqual(actual.toByteArray(StandardCharsets.US_ASCII), pinnedHostId.toByteArray(StandardCharsets.US_ASCII))) {
            throw CertificateException("SPKI pin mismatch: expected " + pinnedHostId + ", got " + actual)
        }
    }

}

data class ApprovalInfo(
    val approvalId: String,
    val status: String,
    val expiresAtUnix: Long?,
    val deviceId: String?,
    val displayName: String?,
    val requestedFeatures: Int?
)

data class ApprovalOutcome(
    val status: String,
    val features: Int,
    val expiresAtUnix: Long?
)

data class SessionGrant(
    val sessionId: Long,
    val sessionSecret: ByteArray,
    val features: Int,
    val codec: String,
    val frameMs: Int,
    val pipelines: List<Int>,
    val udpPort: Int?,
    val approvalId: String?
)

/**
 * TLS 1.3 control-plane client with mutual auth:
 * - client key/cert from DeviceIdentity via an in-memory PKCS12 KeyStore + KeyManagerFactory;
 * - custom SPKI-pin trust manager (certificate validity + SHA-256(publicKey.encoded) == hostId);
 * - hostname verification disabled because authentication is the SPKI pin.
 * Android 10+ (API 29+) is required for TLS 1.3 on the platform SSLSocket.
 */
class ControlTlsClient(
    private val host: String,
    private val controlPort: Int,
    hostId: String,
    private val identity: DeviceIdentity,
    private val connectTimeoutMs: Int = 10_000,
    private val readTimeoutMs: Int = 15_000
) : Closeable {
    private val pinnedHostId: String = normalizeHostId(hostId)
    @Volatile
    private var socket: SSLSocket? = null
    @Volatile
    private var input: InputStream? = null
    @Volatile
    private var output: OutputStream? = null

    @Synchronized
    @Throws(ControlException::class)
    fun connect() {
        if (socket != null) return
        if (host.isBlank()) throw ControlException("invalid_input", "host is empty")
        if (controlPort !in 1..65535) throw ControlException("invalid_input", "invalid control port")
        val context = try {
            createSslContext()
        } catch (e: ControlException) {
            throw e
        } catch (e: Exception) {
            throw ControlException("tls_init_error", "failed to initialize TLS client: " + (e.message ?: e.javaClass.simpleName), e)
        }
        val raw = try {
            context.socketFactory.createSocket() as SSLSocket
        } catch (e: Exception) {
            throw ControlException("tls_init_error", "failed to create SSLSocket: " + (e.message ?: e.javaClass.simpleName), e)
        }
        try {
            val params = raw.sslParameters
            params.endpointIdentificationAlgorithm = ""
            raw.sslParameters = params
            raw.soTimeout = readTimeoutMs
            raw.tcpNoDelay = true
            raw.connect(InetSocketAddress(host, controlPort), connectTimeoutMs)
        } catch (e: Exception) {
            closeQuietly(raw)
            throw ControlException("connect_failed", "failed to connect to " + host + ":" + controlPort + ": " + (e.message ?: e.javaClass.simpleName), e)
        }
        try {
            raw.enabledProtocols = arrayOf("TLSv1.3")
        } catch (e: Exception) {
            closeQuietly(raw)
            throw ControlException(
                "tls13_unavailable",
                "TLS 1.3 is required; Android 10+ (API 29+) with TLS 1.3 support is needed（需要 Android 10+ / TLS 1.3）",
                e
            )
        }
        try {
            raw.startHandshake()
        } catch (e: SSLHandshakeException) {
            closeQuietly(raw)
            throw ControlException("tls_handshake_failed", "TLS 1.3 handshake failed: " + (e.message ?: e.javaClass.simpleName), e)
        } catch (e: IOException) {
            closeQuietly(raw)
            throw ControlException("tls_handshake_failed", "TLS 1.3 handshake failed: " + (e.message ?: e.javaClass.simpleName), e)
        }
        val negotiated = try {
            raw.session.protocol
        } catch (e: Exception) {
            null
        }
        if (negotiated != "TLSv1.3") {
            closeQuietly(raw)
            throw ControlException(
                "tls13_unavailable",
                "TLS 1.3 is required but negotiated protocol was " + (negotiated ?: "unknown") + "（需要 Android 10+ / TLS 1.3）"
            )
        }
        socket = raw
        input = raw.inputStream
        output = raw.outputStream
    }

    private fun createSslContext(): SSLContext {
        // In-memory PKCS12 KeyStore carrying our private key + self-signed certificate chain.
        val password = "audiosync".toCharArray()
        val keyStore = KeyStore.getInstance("PKCS12")
        keyStore.load(null, null)
        keyStore.setKeyEntry("client", identity.privateKey(), password, arrayOf(identity.certificate))
        val keyManagerFactory = KeyManagerFactory.getInstance(KeyManagerFactory.getDefaultAlgorithm())
        keyManagerFactory.init(keyStore, password)
        val trustManager = SpkiPinTrustManager(pinnedHostId)
        val context = SSLContext.getInstance("TLS")
        context.init(keyManagerFactory.keyManagers, arrayOf<TrustManager>(trustManager), SecureRandom())
        return context
    }

    @Synchronized
    @Throws(ControlException::class)
    fun writeFrame(message: ControlMessage) {
        val out = output ?: throw ControlException("not_connected", "control client is not connected")
        ControlFrameCodec.writeFrame(out, message)
    }

    @Synchronized
    @Throws(ControlException::class)
    fun readFrame(): ControlMessage? {
        val inp = input ?: throw ControlException("not_connected", "control client is not connected")
        try {
            return ControlFrameCodec.readFrame(inp)
        } catch (e: ControlException) {
            if (e.cause is SocketTimeoutException) {
                throw ControlException("timeout", "timed out waiting for a control frame", e)
            }
            throw e
        }
    }

    @Throws(ControlException::class)
    fun requestConnection(displayName: String, pairingToken: String? = null): ApprovalInfo {
        val name = displayName.trim()
        if (name.isEmpty() || name.codePointCount(0, name.length) > 128 || name.any { it.isISOControl() }) {
            throw ControlException("invalid_input", "displayName must be 1..128 chars without control characters")
        }
        val requestId = UUID.randomUUID().toString()
        val message = ControlMessage(
            type = ControlMessageType.REQUEST_CONNECTION,
            requestId = requestId,
            deviceId = identity.deviceId,
            displayName = name,
            platform = "android",
            requestedFeatures = ControlFeatures.CAN_RECEIVE_AUDIO,
            pairingToken = pairingToken?.takeIf { it.isNotEmpty() }
        )
        writeFrame(message)
        val response = readFrame() ?: throw ControlException("connection_closed", "host closed the connection before responding")
        throwIfError(response)
        if (response.type != ControlMessageType.REQUEST_CONNECTION_RESULT) {
            throw ControlException("protocol_error", "expected RequestConnectionResult (2), got " + response.type)
        }
        if (response.requestId != null && response.requestId != requestId) {
            throw ControlException("protocol_error", "RequestConnectionResult requestId mismatch")
        }
        val approvalId = response.approvalId?.takeIf { it.isNotEmpty() }
            ?: throw ControlException("protocol_error", "RequestConnectionResult is missing approvalId")
        return ApprovalInfo(
            approvalId = approvalId,
            status = response.status ?: "pending",
            expiresAtUnix = response.expiresAtUnix,
            deviceId = response.deviceId,
            displayName = response.displayName,
            requestedFeatures = response.requestedFeatures
        )
    }

    /**
     * Sends WatchApproval and reads ApprovalEvent frames until status != pending (approved /
     * denied / expired). Error frames throw ControlException.
     */
    @Throws(ControlException::class)
    fun watchApproval(approvalId: String, onEvent: (ApprovalOutcome) -> Unit = {}): ApprovalOutcome {
        val requestId = UUID.randomUUID().toString()
        writeFrame(
            ControlMessage(
                type = ControlMessageType.WATCH_APPROVAL,
                requestId = requestId,
                approvalId = approvalId
            )
        )
        while (true) {
            val response = readFrame()
                ?: throw ControlException("connection_closed", "host closed the connection while waiting for approval")
            throwIfError(response)
            if (response.type != ControlMessageType.APPROVAL_EVENT) {
                throw ControlException("protocol_error", "expected ApprovalEvent (6), got " + response.type)
            }
            if (response.requestId != null && response.requestId != requestId) {
                throw ControlException("protocol_error", "ApprovalEvent requestId mismatch")
            }
            if (response.approvalId != null && response.approvalId != approvalId) {
                throw ControlException("protocol_error", "ApprovalEvent approvalId mismatch")
            }
            val status = response.status ?: throw ControlException("protocol_error", "ApprovalEvent is missing status")
            val outcome = ApprovalOutcome(status, response.features ?: 0, response.expiresAtUnix)
            onEvent(outcome)
            if (status != "pending") return outcome
        }
    }

    @Throws(ControlException::class)
    fun createSession(approvalId: String, udpPort: Int, frameMs: Int = 10): SessionGrant {
        if (udpPort !in 1..65535) throw ControlException("invalid_input", "udpPort must be 1..65535")
        val requestId = UUID.randomUUID().toString()
        writeFrame(
            ControlMessage(
                type = ControlMessageType.CREATE_SESSION,
                requestId = requestId,
                approvalId = approvalId,
                codec = "Opus",
                frameMs = frameMs,
                pipelines = listOf(1, 2),
                udpPort = udpPort
            )
        )
        val response = readFrame() ?: throw ControlException("connection_closed", "host closed the connection before session creation")
        throwIfError(response)
        if (response.type != ControlMessageType.CREATE_SESSION_RESULT) {
            throw ControlException("protocol_error", "expected CreateSessionResult (8), got " + response.type)
        }
        if (response.requestId != null && response.requestId != requestId) {
            throw ControlException("protocol_error", "CreateSessionResult requestId mismatch")
        }
        val sessionId = response.sessionId
            ?: throw ControlException("protocol_error", "CreateSessionResult is missing sessionId")
        if (sessionId == 0L || sessionId !in 1L..0xFFFFFFFFL) {
            throw ControlException("protocol_error", "invalid sessionId " + sessionId)
        }
        val secretText = response.sessionSecret
            ?: throw ControlException("protocol_error", "CreateSessionResult is missing sessionSecret")
        val secret = try {
            Base64.getDecoder().decode(secretText)
        } catch (e: IllegalArgumentException) {
            throw ControlException("protocol_error", "sessionSecret is not valid standard base64", e)
        }
        if (secret.size != 32) {
            throw ControlException("protocol_error", "sessionSecret must be 32 bytes, got " + secret.size)
        }
        val features = response.features
            ?: throw ControlException("protocol_error", "CreateSessionResult is missing features")
        if ((features and ControlFeatures.CAN_RECEIVE_AUDIO) == 0) {
            throw ControlException("feature_not_granted", "host did not grant CanReceiveAudio")
        }
        val codec = response.codec ?: "Opus"
        if (!codec.equals("Opus", ignoreCase = true)) {
            throw ControlException("unsupported_codec", "unsupported codec: " + codec)
        }
        val grantedFrameMs = response.frameMs ?: frameMs
        if (grantedFrameMs != 10) {
            throw ControlException("unsupported_frame_ms", "Android receiver requires 10 ms Opus frames, host granted " + grantedFrameMs + " ms")
        }
        return SessionGrant(
            sessionId = sessionId,
            sessionSecret = secret,
            features = features,
            codec = codec,
            frameMs = grantedFrameMs,
            pipelines = response.pipelines ?: listOf(1, 2),
            udpPort = response.udpPort,
            approvalId = response.approvalId ?: approvalId
        )
    }

    private fun throwIfError(message: ControlMessage) {
        if (message.type == ControlMessageType.ERROR) {
            throw ControlException(message.error ?: "control_error", message.message ?: "host returned an error frame")
        }
    }

    override fun close() {
        val current = socket
        socket = null
        input = null
        output = null
        if (current != null) closeQuietly(current)
    }

    private fun closeQuietly(s: SSLSocket?) {
        try {
            s?.close()
        } catch (ignored: Exception) {
        }
    }
}

private fun toHex(bytes: ByteArray): String {
    val hex = "0123456789abcdef"
    val out = CharArray(bytes.size * 2)
    for (i in bytes.indices) {
        val b = bytes[i].toInt() and 0xFF
        out[i * 2] = hex[(b ushr 4) and 0x0F]
        out[i * 2 + 1] = hex[b and 0x0F]
    }
    return String(out)
}
