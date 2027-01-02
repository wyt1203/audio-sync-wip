package com.audiosync.receiver

import org.json.JSONObject
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertTrue
import org.junit.Assert.fail
import org.junit.Test
import java.io.ByteArrayInputStream
import java.io.ByteArrayOutputStream
import java.io.File
import java.security.MessageDigest
import java.security.Signature
import java.security.cert.CertificateException
import java.security.cert.CertificateFactory
import java.security.cert.X509Certificate
import java.util.Base64
import java.util.Locale
import java.util.UUID

class PairingUriTest {
    private val id = "0123456789abcdef".repeat(4) // 64 lowercase hex chars

    @Test
    fun parses_current_format() {
        val uri = "audiosync://pair?host=192.168.1.20&port=29161&id=" + id + "&t=abc_DEF-123&exp=4102444800"
        val parsed = PairingUri.parse("  " + uri + "\n")
        assertEquals("192.168.1.20", parsed.host)
        assertEquals(29161, parsed.port)
        assertEquals(id, parsed.deviceId)
        assertEquals(id, parsed.hostId)
        assertEquals("abc_DEF-123", parsed.token)
        assertEquals(4102444800L, parsed.expiresAtUnix)
        assertEquals(4102444800L, parsed.expiresAt)
        assertFalse(parsed.isExpired(1700000000L))
        assertFalse(parsed.isExpired(4102444799L))
        assertTrue(parsed.isExpired(4102444800L))
        assertTrue(parsed.isExpired(4102444801L))
        assertEquals(uri, parsed.toUri())
    }

    @Test
    fun normalizes_uppercase_device_id() {
        val upper = id.uppercase(Locale.US)
        val parsed = PairingUri.parse("audiosync://pair?host=127.0.0.1&port=29161&id=" + upper + "&t=tok&exp=999")
        assertEquals(id, parsed.deviceId)
        assertEquals(id, parsed.hostId)
    }

    @Test
    fun decodes_percent_encoded_query_values() {
        val uri = "audiosync://pair?host=media%2Dhost&port=29161&id=" + id + "&t=a%2Bb%2Fc%3Dd~e&exp=4102444800"
        val parsed = PairingUri.parse(uri)
        assertEquals("media-host", parsed.host)
        assertEquals("a+b/c=d~e", parsed.token)
    }

    @Test
    fun parses_ipv6_hosts_with_explicit_port() {
        val encoded = "audiosync://pair?host=%5Bfe80%3A%3A1%5D&port=29161&id=" + id + "&t=tok&exp=999"
        val p1 = PairingUri.parse(encoded)
        assertEquals("fe80::1", p1.host)
        assertEquals(29161, p1.port)
        val plain = "audiosync://pair?host=[fe80::1]&port=29161&id=" + id + "&t=tok&exp=999"
        val p2 = PairingUri.parse(plain)
        assertEquals("fe80::1", p2.host)
        assertEquals(29161, p2.port)
    }

    @Test
    fun parses_legacy_combined_host_and_port() {
        val legacy = "audiosync://pair?host=10.0.0.5:29161&id=" + id + "&t=tok&exp=123"
        val p1 = PairingUri.parse(legacy)
        assertEquals("10.0.0.5", p1.host)
        assertEquals(29161, p1.port)
        assertEquals(123L, p1.expiresAtUnix)

        val legacyIpv6 = "audiosync://pair?host=%5Bfe80%3A%3A1%5D%3A29161&id=" + id + "&t=tok&exp=123"
        val p2 = PairingUri.parse(legacyIpv6)
        assertEquals("fe80::1", p2.host)
        assertEquals(29161, p2.port)
    }

    @Test
    fun to_uri_roundtrips_ipv6_and_special_token_characters() {
        val original = PairingUri("fe80::1", 29161, id, "a+b/c=d", 4102444800L)
        val uri = original.toUri()
        assertTrue(uri.startsWith("audiosync://pair?"))
        assertTrue(uri.contains("host=[fe80::1]"))
        assertTrue(uri.contains("&port=29161&"))
        assertTrue(uri.contains("&t=a%2Bb%2Fc%3Dd&"))
        assertEquals(original, PairingUri.parse(uri))

        val ipv4 = PairingUri("192.168.0.10", 12345, id, "token", 42L)
        assertEquals(ipv4, PairingUri.parse(ipv4.toUri()))
    }

    @Test
    fun expired_uri_still_parses() {
        val parsed = PairingUri.parse("audiosync://pair?host=127.0.0.1&port=29161&id=" + id + "&t=old&exp=1")
        assertEquals(1L, parsed.expiresAtUnix)
        assertTrue(parsed.isExpired(1L))
        assertTrue(parsed.isExpired(9999999999L))
    }

    @Test
    fun rejects_invalid_pairing_uris() {
        val bad = listOf(
            "https://pair?host=127.0.0.1&port=29161&id=" + id + "&t=x&exp=5",
            "audiosync://pair?host=127.0.0.1&port=29161&id=1234&t=x&exp=5",
            "audiosync://pair?host=127.0.0.1&port=29161&id=" + "z".repeat(64) + "&t=x&exp=5",
            "audiosync://pair?host=127.0.0.1&port=0&id=" + id + "&t=x&exp=5",
            "audiosync://pair?host=127.0.0.1&port=65536&id=" + id + "&t=x&exp=5",
            "audiosync://pair?host=127.0.0.1&id=" + id + "&t=x&exp=5",
            "audiosync://pair?host=127.0.0.1:29161:bad&id=" + id + "&t=x&exp=5",
            "audiosync://pair?host=127.0.0.1&port=29161&id=" + id + "&t=x",
            "audiosync://pair?host=127.0.0.1&port=29161&id=" + id + "&t=x&exp=5&broken",
            "audiosync://pair?host=127.0.0.1&port=29161&id=" + id + "&t=bad%2&exp=5",
            "audiosync://pair?host=127.0.0.1&port=29161&id=" + id + "&t=bad%ZZ&exp=5",
            "audiosync://pair?host=127.0.0.1&port=29161&id=" + id + "&t=&exp=5",
            "audiosync://pair?host=127.0.0.1&port=29161&id=" + id + "&t=has%20space&exp=5",
            "audiosync://pair?host=127.0.0.1&port=29161&id=" + id + "&t=x&exp=0"
        )
        for (uri in bad) {
            try {
                PairingUri.parse(uri)
                fail("expected ControlException for URI: " + uri)
            } catch (e: ControlException) {
                assertEquals("invalid_input", e.code)
            }
        }
    }
}

class ControlFrameCodecTest {
    private val id = "ab".repeat(32)

    @Test
    fun encodes_big_endian_length_and_compact_camel_case_json() {
        val message = ControlMessage(
            type = ControlMessageType.REQUEST_CONNECTION,
            requestId = "req-1",
            deviceId = id,
            displayName = "Android Pixel",
            platform = "android",
            requestedFeatures = 1,
            pairingToken = "tok"
        )
        val frame = ControlFrameCodec.encode(message)
        val length = ((frame[0].toInt() and 0xFF) shl 24) or
            ((frame[1].toInt() and 0xFF) shl 16) or
            ((frame[2].toInt() and 0xFF) shl 8) or
            (frame[3].toInt() and 0xFF)
        assertEquals(frame.size - ControlFrameCodec.HEADER_SIZE, length)
        assertArrayEquals(
            byteArrayOf((length ushr 24).toByte(), (length ushr 16).toByte(), (length ushr 8).toByte(), length.toByte()),
            frame.copyOfRange(0, ControlFrameCodec.HEADER_SIZE)
        )

        val jsonText = String(frame, ControlFrameCodec.HEADER_SIZE, length, Charsets.UTF_8)
        assertFalse(jsonText.contains("\n"))
        assertFalse(jsonText.contains(": "))
        assertFalse(jsonText.contains(", "))
        val obj = JSONObject(jsonText)
        assertEquals(1, obj.getInt("type"))
        assertEquals("android", obj.getString("platform"))
        assertEquals(1, obj.getInt("requestedFeatures"))
        assertEquals("tok", obj.getString("pairingToken"))
        assertEquals(id, obj.getString("deviceId"))
        assertFalse(obj.has("approvalId"))
        assertFalse(obj.has("sessionSecret"))

        assertEquals(message, ControlFrameCodec.decode(frame))
    }

    @Test
    fun all_message_types_roundtrip_and_unknown_type_is_rejected() {
        for (type in 1..9) {
            val message = ControlMessage(
                type = type,
                requestId = "req",
                approvalId = "approval",
                deviceId = id,
                displayName = "Android",
                platform = "android",
                requestedFeatures = 1,
                features = 3,
                status = "pending",
                expiresAtUnix = 1234500000L,
                pairingToken = "pair-token",
                sessionId = 0xCAFEBABEL,
                sessionSecret = Base64.getEncoder().encodeToString(ByteArray(32) { it.toByte() }),
                codec = "Opus",
                frameMs = 10,
                pipelines = listOf(1, 2),
                error = "some_error",
                message = "some message",
                udpPort = 29162
            )
            assertEquals(message, ControlFrameCodec.decode(ControlFrameCodec.encode(message)))
        }
        try {
            ControlFrameCodec.encode(ControlMessage(type = 10))
            fail("type 10 should be rejected")
        } catch (e: ControlException) {
            assertEquals("protocol_error", e.code)
        }
    }

    @Test
    fun writes_and_reads_multiple_frames_then_clean_eof() {
        val first = ControlMessage(
            type = ControlMessageType.WATCH_APPROVAL,
            requestId = "watch-1",
            approvalId = "approval-1"
        )
        val second = ControlMessage(
            type = ControlMessageType.CREATE_SESSION,
            requestId = "create-1",
            approvalId = "approval-1",
            codec = "Opus",
            frameMs = 10,
            pipelines = listOf(1, 2),
            udpPort = 29162
        )
        val out = ByteArrayOutputStream()
        ControlFrameCodec.writeFrame(out, first)
        ControlFrameCodec.writeFrame(out, second)
        val input = ByteArrayInputStream(out.toByteArray())
        assertEquals(first, ControlFrameCodec.readFrame(input))
        assertEquals(second, ControlFrameCodec.readFrame(input))
        assertEquals(null, ControlFrameCodec.readFrame(input))
    }

    @Test
    fun decodes_server_result_and_error_frames() {
        val errorBody = "{\"type\":9,\"requestId\":\"r1\",\"error\":\"invalid_pairing_token\",\"message\":\"A valid, unused pairing token is required.\"}"
        val errorFrame = frameOf(errorBody)
        val error = ControlFrameCodec.decode(errorFrame)
        assertEquals(ControlMessageType.ERROR, error.type)
        assertEquals("invalid_pairing_token", error.error)
        assertEquals("A valid, unused pairing token is required.", error.message)

        val resultBody = "{\"type\":8,\"requestId\":\"r2\",\"approvalId\":\"a1\",\"sessionId\":305419896,\"sessionSecret\":\"" +
            Base64.getEncoder().encodeToString(ByteArray(32) { 7 }) +
            "\",\"codec\":\"Opus\",\"frameMs\":10,\"pipelines\":[1,2],\"features\":1,\"udpPort\":29162,\"status\":\"approved\"}"
        val result = ControlFrameCodec.decode(frameOf(resultBody))
        assertEquals(ControlMessageType.CREATE_SESSION_RESULT, result.type)
        assertEquals(305419896L, result.sessionId)
        assertEquals(32, Base64.getDecoder().decode(result.sessionSecret).size)
        assertEquals(listOf(1, 2), result.pipelines)
        assertEquals(1, result.features)
        assertEquals(29162, result.udpPort)

        val pending = ControlFrameCodec.decode(frameOf("{\"type\":6,\"status\":\"pending\"}"))
        assertEquals("pending", pending.status)
        assertEquals(null, pending.features)
    }

    @Test
    fun rejects_malformed_frames() {
        assertDecodeFails(byteArrayOf(0, 0))
        assertDecodeFails(byteArrayOf(0, 0, 0, 0))
        assertDecodeFails(byteArrayOf(0x00, 0x10, 0x00, 0x01))
        assertDecodeFails(byteArrayOf(0, 0, 0, 5, 0x7B))
        assertDecodeFails(frameOf("{not json"))
        assertDecodeFails(frameOf("{\"type\":10}"))
        assertDecodeFails(frameOf("{\"status\":\"pending\"}"))
        try {
            ControlFrameCodec.readFrame(ByteArrayInputStream(byteArrayOf(0, 0, 0)))
            fail("truncated header should be rejected")
        } catch (e: ControlException) {
            assertEquals("protocol_error", e.code)
        }
    }

    @Test
    fun rejects_oversized_outgoing_body() {
        val huge = ControlMessage(type = ControlMessageType.ERROR, message = "x".repeat(ControlFrameCodec.MAX_FRAME_BYTES))
        try {
            ControlFrameCodec.encode(huge)
            fail("oversized frame should be rejected")
        } catch (e: ControlException) {
            assertEquals("protocol_error", e.code)
        }
    }

    private fun frameOf(json: String): ByteArray {
        val body = json.toByteArray(Charsets.UTF_8)
        val frame = ByteArray(4 + body.size)
        frame[0] = (body.size ushr 24).toByte()
        frame[1] = (body.size ushr 16).toByte()
        frame[2] = (body.size ushr 8).toByte()
        frame[3] = body.size.toByte()
        System.arraycopy(body, 0, frame, 4, body.size)
        return frame
    }

    private fun assertDecodeFails(frame: ByteArray) {
        try {
            ControlFrameCodec.decode(frame)
            fail("expected ControlException for malformed frame")
        } catch (e: ControlException) {
            assertEquals("protocol_error", e.code)
        }
    }
}

class DeviceIdentityTest {
    @Test
    fun generates_parseable_self_signed_x509v3_certificate() {
        val identity = DeviceIdentity.generate()
        assertTrue(identity.deviceId.matches(Regex("[0-9a-f]{64}")))
        assertEquals(identity.deviceId, sha256Hex(identity.certificate.publicKey.encoded))
        assertArrayEquals(identity.certificateDer, identity.certificate.encoded)

        val cert = parse(identity.certificateDer)
        assertEquals(3, cert.version)
        cert.verify(cert.publicKey)
        cert.checkValidity()
        assertEquals("SHA256withECDSA", cert.sigAlgName)
        assertTrue(cert.subjectX500Principal.name.contains("CN=audiosync"))
        assertTrue(cert.issuerX500Principal.name.contains("CN=audiosync"))

        val sans = cert.subjectAlternativeNames
        assertNotNull(sans)
        val hasDnsSan = sans!!.any { entry ->
            entry.size >= 2 && (entry[0] as? Number)?.toInt() == 2 && entry[1] == "audiosync"
        }
        assertTrue("SAN DNS audiosync missing: " + sans, hasDnsSan)

        val eku = cert.extendedKeyUsage
        assertNotNull(eku)
        assertTrue(eku!!.contains("1.3.6.1.5.5.7.3.1")) // serverAuth
        assertTrue(eku.contains("1.3.6.1.5.5.7.3.2")) // clientAuth

        assertEquals(-1, cert.basicConstraints) // CA:false, pathLen absent
        assertNotNull(cert.getExtensionValue("2.5.29.19"))
        assertNotNull(cert.getExtensionValue("2.5.29.15"))
        assertNotNull(cert.getExtensionValue("2.5.29.37"))
        assertNotNull(cert.getExtensionValue("2.5.29.17"))
        val keyUsage: BooleanArray? = cert.getKeyUsage()
        assertNotNull(keyUsage)
        assertTrue(keyUsage!!.isNotEmpty())
        assertTrue(keyUsage[0]) // digitalSignature is bit 0

        val now = System.currentTimeMillis()
        assertTrue(cert.notBefore.time <= now)
        assertTrue(cert.notAfter.time > now)
        val span = cert.notAfter.time - cert.notBefore.time
        val yearMs = 365L * 24L * 60L * 60L * 1000L
        assertTrue("validity span too short: " + span, span >= yearMs)
        assertTrue("validity span too long: " + span, span <= yearMs + 10L * 60L * 1000L)
    }

    @Test
    fun export_import_roundtrip_preserves_identity() {
        val identity = DeviceIdentity.generate()
        val exported = identity.exportJson()
        val obj = JSONObject(exported)
        assertEquals(1, obj.getInt("version"))
        assertEquals(identity.deviceId, obj.getString("deviceId"))
        assertEquals(identity.certificateBase64(), obj.getString("certificateDer"))
        assertEquals(identity.privateKeyBase64(), obj.getString("privateKeyPkcs8"))
        assertEquals(identity.certificateBase64(), Base64.getEncoder().encodeToString(identity.certificateDer))

        val imported = DeviceIdentity.importJson(exported)
        assertEquals(identity.deviceId, imported.deviceId)
        assertArrayEquals(identity.certificateDer, imported.certificateDer)
        assertArrayEquals(identity.privateKeyPkcs8, imported.privateKeyPkcs8)
        val decodedCert = parse(imported.certificateDer)
        decodedCert.verify(imported.certificate.publicKey)

        val data = "roundtrip-probe".toByteArray(Charsets.UTF_8)
        val signature = imported.sign(data)
        val verifier = Signature.getInstance("SHA256withECDSA")
        verifier.initVerify(identity.certificate.publicKey)
        verifier.update(data)
        assertTrue(verifier.verify(signature))
    }

    @Test
    fun load_or_create_persists_identity_and_recovers_from_corruption() {
        val dir = File(System.getProperty("java.io.tmpdir") ?: ".", "audiosync-identity-test-" + UUID.randomUUID())
        try {
            assertTrue(dir.mkdirs())
            val first = DeviceIdentity.loadOrCreate(dir)
            val file = File(dir, "identity.json")
            assertTrue(file.isFile)
            val second = DeviceIdentity.loadOrCreate(dir)
            assertEquals(first.deviceId, second.deviceId)
            assertArrayEquals(first.certificateDer, second.certificateDer)
            assertArrayEquals(first.privateKeyPkcs8, second.privateKeyPkcs8)

            file.writeText("{not-valid-json", Charsets.UTF_8)
            val third = DeviceIdentity.loadOrCreate(dir)
            assertNotEquals(first.deviceId, third.deviceId)
            val reloaded = DeviceIdentity.importJson(file.readText(Charsets.UTF_8))
            assertEquals(third.deviceId, reloaded.deviceId)
            assertEquals(third.deviceId, DeviceIdentity.loadOrCreate(dir).deviceId)
        } finally {
            dir.deleteRecursively()
        }
    }

    @Test
    fun rejects_corrupt_or_mismatched_identity_material() {
        val first = DeviceIdentity.generate()
        val second = DeviceIdentity.generate()
        try {
            DeviceIdentity.importJson("{not json")
            fail("corrupt JSON should be rejected")
        } catch (e: ControlException) {
            assertEquals("identity_error", e.code)
        }
        try {
            DeviceIdentity.importJson("{\"certificateDer\":\"" + first.certificateBase64() +
                "\",\"privateKeyPkcs8\":\"" + second.privateKeyBase64() + "\"}")
            fail("mismatched key/cert should be rejected")
        } catch (e: ControlException) {
            assertTrue(e.code == "identity_error" || e.code == "certificate_error")
        }
        try {
            DeviceIdentity.importJson("{\"certificateDer\":\"AAAA\",\"privateKeyPkcs8\":\"AAAA\"}")
            fail("invalid DER should be rejected")
        } catch (e: ControlException) {
            assertTrue(e.code == "identity_error" || e.code == "certificate_error")
        }
    }

    @Test
    fun pin_trust_manager_accepts_matching_certificate_and_rejects_others() {
        val host = DeviceIdentity.generate()
        val other = DeviceIdentity.generate()
        val trust = SpkiPinTrustManager(host.deviceId)
        trust.checkServerTrusted(arrayOf(host.certificate), "UNKNOWN")
        assertEquals(0, trust.acceptedIssuers.size)
        try {
            trust.checkServerTrusted(arrayOf(other.certificate), "UNKNOWN")
            fail("certificate with a different SPKI must be rejected")
        } catch (e: CertificateException) {
            assertTrue(e.message!!.contains("SPKI pin mismatch"))
        }
        try {
            trust.checkClientTrusted(emptyArray(), "UNKNOWN")
            fail("empty chain must be rejected")
        } catch (e: CertificateException) {
            assertTrue(e.message!!.contains("empty"))
        }
        try {
            SpkiPinTrustManager("not-a-valid-pin")
            fail("invalid pin must be rejected")
        } catch (e: ControlException) {
            assertEquals("invalid_input", e.code)
        }
        // Uppercase pin input is normalized and accepted.
        SpkiPinTrustManager(host.deviceId.uppercase(Locale.US)).checkServerTrusted(arrayOf(host.certificate), "UNKNOWN")
    }

    private fun parse(der: ByteArray): X509Certificate {
        val factory = CertificateFactory.getInstance("X.509")
        return factory.generateCertificate(ByteArrayInputStream(der)) as X509Certificate
    }

    private fun sha256Hex(data: ByteArray): String {
        val bytes = MessageDigest.getInstance("SHA-256").digest(data)
        val sb = StringBuilder(bytes.size * 2)
        for (b in bytes) sb.append(String.format(Locale.US, "%02x", b.toInt() and 0xFF))
        return sb.toString()
    }
}
