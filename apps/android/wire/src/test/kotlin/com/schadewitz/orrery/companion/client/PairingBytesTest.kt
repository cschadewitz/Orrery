// The pairing payload, the pinned origin and the signed bytes, against the daemon's own vectors.
package com.schadewitz.orrery.companion.client

import com.schadewitz.orrery.companion.wire.Timestamps
import java.net.URI
import kotlin.test.Test
import kotlin.test.assertContentEquals
import kotlin.test.assertEquals
import kotlin.test.assertFalse
import kotlin.test.assertIs
import kotlin.test.assertNotNull
import kotlin.test.assertNull
import kotlin.test.assertTrue

class PairingBytesTest {
    /** Before the vectors' payload expiry (10:10). */
    private val now = Timestamps.parse("2026-12-11T10:00:00Z")!!.toEpochMilli()

    private fun parse(text: String, at: Long = now): PairingParse = PairingPayload.parse(text, at)

    @Test
    fun payloadsMatchTheDaemonSchema() {
        for (vector in Vectors.list("payloads")) {
            val name = Vectors.text(vector, "name")
            val accepted = parse(Vectors.text(vector, "text")) is PairingParse.Parsed
            assertEquals(Vectors.bool(vector, "valid"), accepted, "payload $name")
        }
    }

    @Test
    fun canonicalPayload() {
        val text = Vectors.text(Vectors.list("payloads")[0], "text")
        val payload = assertIs<PairingParse.Parsed>(parse("  $text\n")).payload
        assertEquals("pair_0123456789abcdef", payload.pairingId)
        assertEquals("ws-7f3a", payload.workspaceId)
        assertEquals(payload.endpoint.value, PinnedOrigin.parse(payload.endpoint.value)?.value)
        assertFalse(payload.toString().contains(payload.pairingToken), "the token is never printed")
        assertEquals(PairingParse.Refused(PairingPayloadError.EXPIRED), parse(text, payload.expiresAtMillis))
    }

    @Test
    fun refusalReasons() {
        fun with(vararg changes: Pair<String, String>): PairingParse {
            val members =
                linkedMapOf(
                    "v" to "1",
                    "endpoint" to "\"https://host.example\"",
                    "workspaceId" to "\"ws\"",
                    "pairingId" to "\"pair_0123456789\"",
                    "pairingToken" to "\"tok\"",
                    "expiresAt" to "\"2026-12-11T10:10:00.000Z\"",
                )
            for ((key, value) in changes) members[key] = value
            return parse(members.entries.joinToString(",", "{", "}") { "\"${it.key}\":${it.value}" })
        }
        assertIs<PairingParse.Parsed>(with())
        assertIs<PairingParse.Parsed>(with("v" to "1.0"), "z.literal(1) over JSON.parse")
        assertEquals(PairingParse.Refused(PairingPayloadError.UNSUPPORTED_VERSION), with("v" to "2"))
        assertEquals(PairingParse.Refused(PairingPayloadError.ENDPOINT_NOT_HTTPS), with("endpoint" to "\"http://127.0.0.1:7777\""))
        assertEquals(PairingParse.Refused(PairingPayloadError.EXPIRED), with("expiresAt" to "\"2026-12-11T09:59:59Z\""))
        assertEquals(PairingParse.Refused(PairingPayloadError.NOT_A_PAIRING_CODE), with("expiresAt" to "\"tomorrow\""))
        assertEquals(PairingParse.Refused(PairingPayloadError.NOT_A_PAIRING_CODE), with("workspaceId" to "1"))
        assertEquals(PairingParse.Refused(PairingPayloadError.NOT_A_PAIRING_CODE), parse("orrery://pair?token=x"))
        assertEquals(PairingParse.Refused(PairingPayloadError.NOT_A_PAIRING_CODE), parse(" ".repeat(10) + "{"))
        assertEquals(PairingParse.Refused(PairingPayloadError.NOT_A_PAIRING_CODE), parse("{\"v\":1,\"v\":1}"))
        assertEquals(PairingParse.Refused(PairingPayloadError.NOT_A_PAIRING_CODE), parse("x".repeat(PairingPayload.MAX_BYTES + 1)))
    }

    @Test
    fun originsMatchTheDaemonSchema() {
        for (vector in Vectors.list("endpoints")) {
            val value = Vectors.text(vector, "value")
            val daemonAccepts = Vectors.bool(vector, "valid")
            val phoneAccepts = PinnedOrigin.parse(value) != null
            if (phoneAccepts) assertTrue(daemonAccepts, "the phone accepts $value, which the daemon refuses")
            // The phone refuses only what it is documented to: http and IPv6 literals.
            if (daemonAccepts && value.startsWith("https://") && !value.contains("[")) {
                assertTrue(phoneAccepts, "the daemon accepts $value, which the phone refuses")
            }
        }
        assertNull(PinnedOrigin.parse("http://127.0.0.1:7777"), "never plain http on a phone")
        assertNull(PinnedOrigin.parse("https://010.0.0.7"))
        assertNull(PinnedOrigin.parse("https://1.2.3"))
        assertNull(PinnedOrigin.parse("https://a..b"))
    }

    @Test
    fun originUris() {
        val origin = PinnedOrigin.parse("https://host.example")!!
        val withPort = PinnedOrigin.parse("https://host.example:8443")!!
        assertEquals("https://host.example:8443/rpc", withPort.rpcUri.toString())
        assertEquals("wss://host.example:8443/socket", withPort.socketUri.toString())
        assertEquals("wss://host.example/socket", origin.socketUri.toString())
        assertEquals(443, origin.effectivePort)
        assertTrue(origin.admits(URI("https://host.example/rpc")))
        assertTrue(origin.admits(URI("https://host.example:443/rpc")))
        assertFalse(origin.admits(URI("https://elsewhere.example/rpc")))
        assertFalse(origin.admits(URI("http://host.example/rpc")))
        assertFalse(withPort.admits(URI("https://host.example/rpc")))
        assertFalse(origin.admits(null))
    }

    @Test
    fun proofMessagesAreTheDaemonsBytes() {
        val claim = Vectors.message("claim")
        val claimBytes =
            assertNotNull(ProofMessage.claim(Vectors.text(claim, "pairingId"), Vectors.text(claim, "workspaceId"), Vectors.text(claim, "endpoint")))
        assertEquals(Vectors.text(claim, "hex"), claimBytes.hex())
        val delivery = Vectors.message("delivery")
        val deliveryBytes =
            assertNotNull(
                ProofMessage.delivery(
                    Vectors.text(delivery, "pairingId"),
                    Vectors.text(delivery, "enrollmentId"),
                    Vectors.text(delivery, "workspaceId"),
                    Vectors.text(delivery, "nonce"),
                ),
            )
        assertEquals(Vectors.text(delivery, "hex"), deliveryBytes.hex())
        val renewal = Vectors.message("renewal")
        val renewalBytes =
            assertNotNull(
                ProofMessage.renewal(
                    Vectors.text(renewal, "enrollmentId"),
                    Vectors.text(renewal, "workspaceId"),
                    Vectors.text(renewal, "credentialId"),
                    Vectors.text(renewal, "nonce"),
                ),
            )
        assertEquals(Vectors.text(renewal, "hex"), renewalBytes.hex())
        // The daemon's own signatures over these bytes verify with the platform's ECDSA: the
        // format (DER, SHA-256, SPKI) is the one this client signs in.
        val key = Vectors.decode64(Vectors.text(Json.member(Vectors.root, "messages"), "deviceKey"))
        for ((vector, bytes) in listOf(claim to claimBytes, delivery to deliveryBytes, renewal to renewalBytes)) {
            assertTrue(Vectors.verifies(key, bytes, Vectors.decode64(Vectors.text(vector, "proof"))))
        }
        assertNull(ProofMessage.claim("pair_0123456789", "ws\nother", "https://host.example"), "no value adds a line")
    }

    @Test
    fun codesAndFingerprintsAreTheDaemons() {
        for (vector in Vectors.list("codes")) {
            val key = Vectors.decode64(Vectors.text(vector, "deviceKey"))
            assertEquals(Vectors.text(vector, "code"), PairingCode.derive(key, Vectors.text(vector, "pairingId")))
            assertEquals(Vectors.text(vector, "fingerprint"), PairingCode.fingerprint(key))
        }
    }

    @Test
    fun aSoftwareKeySignsWhatTheDaemonVerifies() {
        val key = SoftwareKeys().create()
        val message = ProofMessage.claim("pair_0123456789", "ws", "https://host.example")!!
        assertTrue(Vectors.verifies(key.publicKeyDer, message, key.sign(message)))
        assertTrue(PairingCode.derive(key.publicKeyDer, "pair_0123456789").matches(Regex("[0-9]{6}")))
    }

    @Test
    fun storedEnrollmentRoundTripsAndNeverPrintsItsToken() {
        val stored = StoredEnrollment("https://host.example", "ws", "p", "enr_0123456789", "cred", "secret-token", "rev", "2026-12-11T10:00:00.000Z", 42)
        val back = assertNotNull(StoredEnrollment.decode(stored.encode()))
        assertEquals(stored, back)
        assertEquals(42, back.receivedAtMillis)
        assertFalse(stored.toString().contains("secret-token"))
        assertNull(StoredEnrollment.decode("{}".toByteArray()))
        assertNull(StoredEnrollment.decode(stored.encode().decodeToString().replace("https://host.example", "http://host.example").toByteArray()))
        assertContentEquals(stored.encode(), back.encode())
    }

    private fun ByteArray.hex(): String = joinToString("") { "%02x".format(it) }
}
