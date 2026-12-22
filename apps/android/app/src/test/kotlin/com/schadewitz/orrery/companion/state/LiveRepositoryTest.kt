// The connected path end to end on the JVM: the session driver, its stubbed daemon, and the reducer behind LiveRepository.
package com.schadewitz.orrery.companion.state

import com.schadewitz.orrery.companion.client.DeviceDescription
import com.schadewitz.orrery.companion.client.DeviceKey
import com.schadewitz.orrery.companion.client.DeviceKeyStore
import com.schadewitz.orrery.companion.client.DriverLoop
import com.schadewitz.orrery.companion.client.HttpExchange
import com.schadewitz.orrery.companion.client.HttpReply
import com.schadewitz.orrery.companion.client.InMemoryCredentialVault
import com.schadewitz.orrery.companion.client.JcaDeviceKey
import com.schadewitz.orrery.companion.client.PairingReason
import com.schadewitz.orrery.companion.client.SessionDriver
import com.schadewitz.orrery.companion.client.SessionTerminal
import com.schadewitz.orrery.companion.client.StoredEnrollment
import com.schadewitz.orrery.companion.client.TransportClock
import com.schadewitz.orrery.companion.wire.ConnectionState
import com.schadewitz.orrery.companion.wire.Delivery
import com.schadewitz.orrery.companion.wire.ReadResource
import java.io.IOException
import java.security.KeyPairGenerator
import java.security.spec.ECGenParameterSpec
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFalse
import kotlin.test.assertIs
import kotlin.test.assertNotNull
import kotlin.test.assertTrue

class LiveRepositoryTest {
    private val catalog = ScenarioTest.Contract.catalog
    private val trusted = FixturePlayback.trustedEnrollment(catalog)!!

    private val enrollment =
        StoredEnrollment(
            "https://host.example",
            trusted.workspaceId,
            trusted.principalId,
            trusted.enrollmentId,
            "cred_1",
            "device-token",
            "synthetic-policy-1",
            "2099-01-01T00:00:00.000Z",
            0,
        )

    /** Runs the driver's work at once, on the calling thread; timers wait. */
    private class InlineLoop : DriverLoop {
        val timers = mutableListOf<() -> Unit>()

        override fun post(action: () -> Unit) = action()

        override fun schedule(delayMillis: Long, action: () -> Unit): DriverLoop.Cancellable {
            timers += action
            return DriverLoop.Cancellable { timers.remove(action) }
        }
    }

    private class FixedClock(var wall: Long = 1_000_000) : TransportClock {
        var monotonic = 0L

        override fun wallMillis(): Long = wall

        override fun monotonicMillis(): Long = monotonic

        override fun sleep(millis: Long) {
            wall += millis
            monotonic += millis
        }
    }

    private val requestId = Regex("\"id\":\"([^\"]+)\"")
    private val requestMethod = Regex("\"method\":\"([^\"]+)\"")

    /** A daemon answering each `mobile.*` read with its canonical fixture packet. */
    private fun daemon(answer: (String) -> String? = { method -> catalog.bytes(method.removePrefix("mobile."))?.decodeToString() }): HttpExchange =
        HttpExchange { request ->
            val body = request.body.decodeToString()
            val id = requestId.find(body)!!.groupValues[1]
            val method = requestMethod.find(body)!!.groupValues[1]
            val result = answer(method) ?: throw IOException("no answer")
            val envelope =
                if (result.startsWith("ERROR:")) {
                    """{"kind":"response","id":"$id","ok":false,"error":{"code":"${result.removePrefix("ERROR:")}","message":"x"}}"""
                } else {
                    """{"kind":"response","id":"$id","ok":true,"result":$result}"""
                }
            HttpReply(200, request.uri, envelope.toByteArray())
        }

    private fun connect(http: HttpExchange, terminals: MutableList<SessionTerminal> = mutableListOf()): Pair<LiveRepository, SessionDriver> {
        val repository = LiveRepository(enrollment)
        val driver = SessionDriver(enrollment, repository, http, null, null, InlineLoop(), FixedClock(), onTerminal = { terminals += it })
        repository.driver = driver
        return repository to driver
    }

    @Test
    fun `a paired phone reads the session, runs and attention into the same reducer`() {
        val (repository, driver) = connect(daemon())
        assertNull(repository.state.value.session)
        driver.foreground()
        val state = repository.state.value
        assertFalse(state.synthetic, "live data is never labelled synthetic")
        assertNotNull(state.session)
        assertEquals(Access.OPEN, state.access)
        assertIs<Listing.Shown<*>>(state.runsListing())
        assertIs<Listing.Shown<*>>(state.attentionListing())
        assertEquals(ConnectionState.LIVE, state.connection?.state)
        assertTrue(state.outstanding.isEmpty(), "every read was answered on its ticket")
    }

    @Test
    fun `a hint marks a collection due and the next read clears it`() {
        val (repository, driver) = connect(daemon())
        driver.foreground()
        repository.notify(catalog.decode("live-expired") as Delivery.Notification)
        assertEquals(setOf(ReadResource.ATTENTION), repository.status().due)
        driver.retry()
        assertTrue(repository.status().due.isEmpty())
    }

    @Test
    fun `a revoked credential purges and ends the session`() {
        val terminals = mutableListOf<SessionTerminal>()
        val (repository, driver) = connect(daemon { "ERROR:AUTH_INVALID" }, terminals)
        driver.foreground()
        assertEquals(Access.REVOKED, repository.state.value.access)
        assertEquals(listOf(SessionTerminal.REVOKED), terminals)
    }

    @Test
    fun `another enrollment's session is blocked before display`() {
        val other = catalog.bytes("session")!!.decodeToString().replace(trusted.enrollmentId, "someone-else")
        val terminals = mutableListOf<SessionTerminal>()
        val (repository, driver) = connect(daemon { other }, terminals)
        driver.foreground()
        assertEquals(Access.IDENTITY_MISMATCH, repository.state.value.access)
        assertEquals(listOf(SessionTerminal.IDENTITY_MISMATCH), terminals)
    }

    @Test
    fun `the driver's milliseconds reach the reducer as whole seconds`() {
        val repository = LiveRepository(enrollment)
        repository.advance(1_500)
        repository.advance(600)
        assertEquals(2, repository.state.value.now)
    }

    // ------------------------------------------------------------------ pairing

    private class SoftwareKeys : DeviceKeyStore {
        var key: DeviceKey? = null

        override fun load(): DeviceKey? = key

        override fun create(): DeviceKey {
            val pair = KeyPairGenerator.getInstance("EC").apply { initialize(ECGenParameterSpec("secp256r1")) }.generateKeyPair()
            return JcaDeviceKey(pair.private, pair.public).also { key = it }
        }

        override fun delete() {
            key = null
        }
    }

    private fun model(http: HttpExchange, onPaired: (StoredEnrollment) -> Unit = {}) =
        PairingModel(http, SoftwareKeys(), InMemoryCredentialVault(), DeviceDescription("Test phone", "0.0.0"), FixedClock(), { it.run() }, PairingReason.REVOKED, onPaired)

    private val pairingText =
        """{"v":1,"endpoint":"https://host.example","workspaceId":"ws","pairingId":"pair_0123456789",""" +
            """"pairingToken":"tok","expiresAt":"2099-01-01T00:00:00.000Z"}"""

    @Test
    fun `pasted text that is not a pairing code says so and reads nothing`() {
        val model = model(HttpExchange { error("no call") })
        assertEquals(PairingUi.Ready(PairingReason.REVOKED), model.ui.value)
        model.submit("https://host.example/pair?token=x")
        assertEquals(PairingUi.Ready(problem = PairingProblem.NOT_A_PAIRING_CODE), model.ui.value)
        model.submit(pairingText.replace("https://", "http://"))
        assertEquals(PairingUi.Ready(problem = PairingProblem.NOT_HTTPS), model.ui.value)
    }

    @Test
    fun `an unreachable daemon ends pairing offline`() {
        val model = model(HttpExchange { throw IOException("down") })
        model.submit(pairingText)
        assertEquals(PairingUi.Ready(problem = PairingProblem.OFFLINE), model.ui.value)
    }

    @Test
    fun `a refused claim ends pairing refused`() {
        val model = model(daemon { "ERROR:AUTH_FORBIDDEN" })
        model.submit(pairingText)
        assertEquals(PairingUi.Ready(problem = PairingProblem.REFUSED), model.ui.value)
    }

    private fun assertNull(value: Any?) = kotlin.test.assertNull(value)
}
