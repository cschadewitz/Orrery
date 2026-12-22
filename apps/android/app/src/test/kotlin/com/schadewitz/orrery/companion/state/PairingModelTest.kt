// The Pairing screen's model when the screen goes away or Cancel is pressed while the credential is on its way.
package com.schadewitz.orrery.companion.state

import com.schadewitz.orrery.companion.client.CredentialVault
import com.schadewitz.orrery.companion.client.DeviceDescription
import com.schadewitz.orrery.companion.client.DeviceKey
import com.schadewitz.orrery.companion.client.DeviceKeyStore
import com.schadewitz.orrery.companion.client.HttpExchange
import com.schadewitz.orrery.companion.client.HttpReply
import com.schadewitz.orrery.companion.client.HttpRequest
import com.schadewitz.orrery.companion.client.InMemoryCredentialVault
import com.schadewitz.orrery.companion.client.JcaDeviceKey
import com.schadewitz.orrery.companion.client.StoredEnrollment
import com.schadewitz.orrery.companion.client.TransportClock
import java.security.KeyPairGenerator
import java.security.spec.ECGenParameterSpec
import java.time.Instant
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import kotlin.concurrent.thread
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertIs
import kotlin.test.assertNotNull
import kotlin.test.assertNull
import kotlin.test.assertTrue

class PairingModelTest {
    private val now = Instant.parse("2026-12-11T10:00:00Z").toEpochMilli()

    private val text =
        """{"v":1,"endpoint":"https://orrery-host.tail1234.ts.net","workspaceId":"ws-7f3a","pairingId":"pair_0123456789abcdef",""" +
            """"pairingToken":"orrery_pair_abcdefghijklmnopqrstuvwxyz0123456789","expiresAt":"2026-12-11T10:10:00.000Z"}"""

    private val clock =
        object : TransportClock {
            override fun wallMillis(): Long = now

            override fun monotonicMillis(): Long = 0

            override fun sleep(millis: Long) = Unit
        }

    private class SoftwareKeys : DeviceKeyStore {
        @Volatile var key: DeviceKey? = null

        override fun load(): DeviceKey? = key

        override fun create(): DeviceKey {
            val pair = KeyPairGenerator.getInstance("EC").apply { initialize(ECGenParameterSpec("secp256r1")) }.generateKeyPair()
            return JcaDeviceKey(pair.private, pair.public).also { key = it }
        }

        override fun delete() {
            key = null
        }
    }

    /** Claimed, then confirmed at once; the answer to the delivery proof is held until [release] opens. */
    private class Daemon : HttpExchange {
        val deliveryAsked = CountDownLatch(1)
        val release = CountDownLatch(1)

        override fun exchange(request: HttpRequest): HttpReply {
            val body = String(request.body)
            val id = Regex("\"id\":\"([^\"]+)\"").find(body)!!.groupValues[1]
            val result =
                when {
                    body.contains("\"devices.pairClaim\"") ->
                        """{"pairingId":"pair_0123456789abcdef","state":"claimed","expiresAt":"2026-12-11T10:10:00.000Z"}"""
                    !body.contains("\"proof\"") ->
                        """{"pairingId":"pair_0123456789abcdef","state":"confirmed","enrollmentId":"enr_0123456789abcdef",""" +
                            """"challenge":{"nonce":"${"N".repeat(40)}","expiresAt":"2026-12-11T10:10:00.000Z"},"expiresAt":"2026-12-11T10:10:00.000Z"}"""
                    else -> {
                        deliveryAsked.countDown()
                        assertTrue(release.await(5, TimeUnit.SECONDS))
                        """{"pairingId":"pair_0123456789abcdef","state":"paired","credential":{"token":"device-token","credentialId":"cred_1",""" +
                            """"enrollmentId":"enr_0123456789abcdef","workspaceId":"ws-7f3a","principalId":"human-a","policyRevision":"rev-1",""" +
                            """"expiresAt":"2027-01-10T10:00:00.000Z"}}"""
                    }
                }
            return HttpReply(200, request.uri, """{"kind":"response","id":"$id","ok":true,"result":$result}""".toByteArray())
        }
    }

    private inner class Harness(val vault: CredentialVault = InMemoryCredentialVault()) {
        val daemon = Daemon()
        val keys = SoftwareKeys()
        val paired = mutableListOf<StoredEnrollment>()
        private val runs = mutableListOf<Thread>()
        val model =
            PairingModel(
                http = daemon,
                keys = keys,
                vault = vault,
                device = DeviceDescription("Pixel", "0.1.0"),
                clock = clock,
                launch = { work -> synchronized(runs) { runs += thread { work.run() } } },
                onPaired = { synchronized(paired) { paired += it } },
            )

        fun finish() = synchronized(runs) { runs.toList() }.forEach { it.join(5_000) }
    }

    @Test
    fun pairsWhenNothingInterrupts() {
        val h = Harness()
        h.model.submit(text)
        assertTrue(h.daemon.deliveryAsked.await(5, TimeUnit.SECONDS))
        h.daemon.release.countDown()
        h.finish()
        assertNotNull(h.vault.load())
        assertEquals(1, h.paired.size)
    }

    @Test
    fun cancelWhileTheCredentialIsOnItsWayKeepsNothing() {
        val h = Harness()
        h.model.submit(text)
        assertTrue(h.daemon.deliveryAsked.await(5, TimeUnit.SECONDS))
        h.model.cancel()
        h.daemon.release.countDown()
        h.finish()
        assertNull(h.vault.load(), "no credential written")
        assertNull(h.keys.key, "no device key kept")
        assertTrue(h.paired.isEmpty(), "no onPaired")
        assertEquals(PairingUi.Ready(), h.model.ui.value)
    }

    @Test
    fun aClosedScreenKeepsNothingAndReportsNothing() {
        val h = Harness()
        h.model.submit(text)
        assertTrue(h.daemon.deliveryAsked.await(5, TimeUnit.SECONDS))
        h.model.close()
        h.daemon.release.countDown()
        h.finish()
        assertNull(h.vault.load())
        assertTrue(h.paired.isEmpty())
    }

    @Test
    fun aScreenClosedAfterTheCommitReportsNothing() {
        val saving = CountDownLatch(1)
        val release = CountDownLatch(1)
        val stored = InMemoryCredentialVault()
        val slow =
            object : CredentialVault by stored {
                override fun save(enrollment: StoredEnrollment) {
                    saving.countDown()
                    assertTrue(release.await(5, TimeUnit.SECONDS))
                    stored.save(enrollment)
                }
            }
        val h = Harness(slow)
        h.daemon.release.countDown()
        h.model.submit(text)
        assertTrue(saving.await(5, TimeUnit.SECONDS))
        val closing = thread { h.model.close() }
        closing.join(200)
        release.countDown()
        closing.join(5_000)
        h.finish()
        assertIs<StoredEnrollment>(stored.load(), "the commit won: the next launch finds the credential")
        assertTrue(h.paired.isEmpty(), "but the closed screen is not moved on")
    }

    @Test
    fun aClosedModelStartsNoPairing() {
        val h = Harness()
        h.model.close()
        h.model.submit(text)
        h.finish()
        assertEquals(PairingUi.Ready(), h.model.ui.value)
        assertEquals(1L, h.daemon.deliveryAsked.count)
    }
}
