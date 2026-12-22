// The FCM registration params, the registrar against a stub daemon, and the remembered state.
package com.schadewitz.orrery.companion.client

import com.schadewitz.orrery.companion.wire.JsonValue
import com.schadewitz.orrery.companion.wire.JsonWriter
import java.io.IOException
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFalse
import kotlin.test.assertNotNull
import kotlin.test.assertNull
import kotlin.test.assertTrue

internal fun pushEnrollment(credentialId: String = "cred_1", enrollmentId: String = "enr_1", bearer: String = "device-token"): StoredEnrollment =
    StoredEnrollment("https://host.example", "ws-1", "human-a", enrollmentId, credentialId, bearer, "rev-1", "2027-01-10T10:00:00.000Z", 0)

internal val TOKEN_A: FcmToken = FcmToken.of("fGx1-AbC_dEf:APA91bH-token_A.0123456789")!!
internal val TOKEN_B: FcmToken = FcmToken.of("fGx1-AbC_dEf:APA91bH-token_B.9876543210")!!

/** A daemon that takes push addresses: answers per method, counting calls. */
internal fun pushDaemon(register: (Call) -> HttpReply = { StubHttp.ok(it, """{"registered":true}""") }): StubHttp =
    StubHttp { call ->
        when (call.method) {
            PushRegistrar.REGISTER_METHOD -> register(call)
            PushRegistrar.UNREGISTER_METHOD -> StubHttp.ok(call, """{"unregistered":true}""")
            else -> error("unexpected ${call.method}")
        }
    }

class PushRegistrationTest {
    @Test
    fun `the FCM params are the provider kind and the token, and nothing else`() {
        val params = FcmRegistrationParams.register(TOKEN_A)
        assertEquals("""{"provider":"fcm","token":"${TOKEN_A.value}"}""", JsonWriter.write(params))
        assertEquals("{}", JsonWriter.write(FcmRegistrationParams.unregister()))
    }

    @Test
    fun `a token is FCM's alphabet within a bound, and never printed`() {
        assertNotNull(FcmToken.of("a"))
        assertNotNull(FcmToken.of("x".repeat(FcmToken.MAX_LENGTH)))
        for (bad in listOf(null, "", "x".repeat(FcmToken.MAX_LENGTH + 1), "has space", "quote\"", "new\nline", "é")) {
            assertNull(FcmToken.of(bad), "accepted ${bad?.take(10)}")
        }
        assertFalse(TOKEN_A.toString().contains(TOKEN_A.value))
        assertEquals(64, TOKEN_A.digest.length)
        assertTrue(TOKEN_A.digest != TOKEN_B.digest)
    }

    @Test
    fun `the remembered state round-trips and holds no token`() {
        val state = PushLocalState(PushRegistration("enr_1", "cred_1", TOKEN_A.digest, "fcm", 1234), askedForAlerts = true)
        val bytes = state.encode()
        assertEquals(state, PushLocalState.decode(bytes))
        assertFalse(String(bytes).contains(TOKEN_A.value))
        assertEquals(PushLocalState(), PushLocalState.decode(null))
        assertEquals(PushLocalState(), PushLocalState.decode("not json".toByteArray()))
        assertEquals(PushLocalState(), PushLocalState.decode("""{"v":2,"askedForAlerts":true}""".toByteArray()))
        assertEquals(PushLocalState(askedForAlerts = true), PushLocalState.decode("""{"v":1,"askedForAlerts":true,"registration":{"enrollmentId":"e"}}""".toByteArray()))
    }
}

class PushRegistrarTest {
    private val clock = ManualClock(wall = 1_000_000)
    private val store = InMemoryPushStateStore()

    private fun registrar(http: HttpExchange) = PushRegistrar(http, store, clock)

    @Test
    fun `registers with the device credential and remembers a digest`() {
        val http = pushDaemon()
        assertEquals(PushOutcome.Registered, registrar(http).register(TOKEN_A, pushEnrollment()))
        val call = http.calls.single()
        assertEquals("Bearer device-token", call.request.headers["Authorization"])
        assertEquals("fcm", call.param("provider"))
        assertEquals(TOKEN_A.value, call.param("token"))
        assertEquals(PushRegistration("enr_1", "cred_1", TOKEN_A.digest, "fcm", 1_000_000), store.load().registration)
    }

    @Test
    fun `an unchanged address is not sent again until the refresh interval passes`() {
        val http = pushDaemon()
        val registrar = registrar(http)
        assertEquals(PushOutcome.Registered, registrar.register(TOKEN_A, pushEnrollment()))
        clock.wall += PushRegistrar.REFRESH_MILLIS - 1
        assertEquals(PushOutcome.Unchanged, registrar.register(TOKEN_A, pushEnrollment()))
        clock.wall += 1
        assertEquals(PushOutcome.Registered, registrar.register(TOKEN_A, pushEnrollment()))
        assertEquals(2, http.calls.size)
    }

    @Test
    fun `a rotated token, a renewed credential or a clock gone backwards registers again`() {
        val http = pushDaemon()
        val registrar = registrar(http)
        registrar.register(TOKEN_A, pushEnrollment())
        assertEquals(PushOutcome.Registered, registrar.register(TOKEN_B, pushEnrollment()))
        assertEquals(PushOutcome.Registered, registrar.register(TOKEN_B, pushEnrollment(credentialId = "cred_2", bearer = "renewed")))
        assertEquals("Bearer renewed", http.calls.last().request.headers["Authorization"])
        clock.wall -= 10
        assertEquals(PushOutcome.Registered, registrar.register(TOKEN_B, pushEnrollment(credentialId = "cred_2", bearer = "renewed")))
        assertEquals(4, http.calls.size)
    }

    @Test
    fun `failures map to fixed outcomes and keep nothing`() {
        val cases =
            listOf<Pair<(Call) -> HttpReply, PushOutcome>>(
                { c: Call -> StubHttp.error(c, DaemonErrorCode.AUTH_INVALID) } to PushOutcome.Revoked,
                { c: Call -> StubHttp.error(c, DaemonErrorCode.AUTH_REQUIRED, status = 401) } to PushOutcome.Revoked,
                { c: Call -> StubHttp.error(c, DaemonErrorCode.PROTOCOL_METHOD) } to PushOutcome.Unsupported,
                { c: Call -> StubHttp.error(c, DaemonErrorCode.PROTOCOL_MESSAGE) } to PushOutcome.Unsupported,
                { c: Call -> StubHttp.error(c, DaemonErrorCode.AUTH_FORBIDDEN) } to PushOutcome.Unsupported,
                { c: Call -> StubHttp.error(c, DaemonErrorCode.MOBILE_UNAVAILABLE, retryable = false) } to PushOutcome.Unsupported,
                { c: Call -> StubHttp.error(c, DaemonErrorCode.MOBILE_UNAVAILABLE, retryable = true) } to PushOutcome.Failed(true),
                { c: Call -> StubHttp.error(c, DaemonErrorCode.MOBILE_RATE_LIMITED, retryable = true) } to PushOutcome.Failed(true),
                { c: Call -> HttpReply(503, c.request.uri, ByteArray(0)) } to PushOutcome.Failed(true),
                { c: Call -> HttpReply(429, c.request.uri, ByteArray(0)) } to PushOutcome.Failed(true),
                { _: Call -> throw IOException("offline") } to PushOutcome.Failed(true),
                { c: Call -> HttpReply(302, c.request.uri, ByteArray(0)) } to PushOutcome.Failed(false),
                { c: Call -> StubHttp.ok(c, """{"registered":false}""") } to PushOutcome.Failed(false),
                { c: Call -> StubHttp.ok(c, "{}") } to PushOutcome.Failed(false),
            )
        for ((answer, expected) in cases) {
            val local = InMemoryPushStateStore()
            assertEquals(expected, PushRegistrar(pushDaemon(answer), local, clock).register(TOKEN_A, pushEnrollment()))
            assertNull(local.load().registration)
        }
    }

    @Test
    fun `unregister retires the enrollment, clears its record and no register follows`() {
        val http = pushDaemon()
        val registrar = registrar(http)
        registrar.register(TOKEN_A, pushEnrollment())
        assertTrue(registrar.unregister(pushEnrollment()))
        assertEquals(listOf(PushRegistrar.REGISTER_METHOD, PushRegistrar.UNREGISTER_METHOD), http.methods())
        assertEquals("{}", JsonWriter.write(http.calls.last().params!!))
        assertNull(store.load().registration)
        assertTrue(registrar.isRetired(pushEnrollment()))
        assertEquals(PushOutcome.Stale, registrar.register(TOKEN_B, pushEnrollment(credentialId = "cred_9")))
        assertEquals(2, http.calls.size)
        // A new pairing is a new enrollment and registers.
        assertEquals(PushOutcome.Registered, registrar.register(TOKEN_B, pushEnrollment(enrollmentId = "enr_2")))
    }

    @Test
    fun `unregister is best effort, so offline still retires and clears`() {
        val registrar = registrar(StubHttp { throw IOException("offline") })
        store.save(PushLocalState(PushRegistration("enr_1", "cred_1", TOKEN_A.digest, "fcm", 1), askedForAlerts = true))
        assertFalse(registrar.unregister(pushEnrollment()))
        assertTrue(registrar.isRetired(pushEnrollment()))
        assertEquals(PushLocalState(askedForAlerts = true), store.load())
    }

    @Test
    fun `forget calls nothing and keeps a newer pairing's record`() {
        val http = pushDaemon()
        val registrar = registrar(http)
        registrar.register(TOKEN_A, pushEnrollment(enrollmentId = "enr_2"))
        registrar.forget(pushEnrollment(enrollmentId = "enr_1"))
        assertNotNull(store.load().registration)
        registrar.forget(pushEnrollment(enrollmentId = "enr_2"))
        assertNull(store.load().registration)
        assertEquals(1, http.calls.size)
        assertEquals(PushOutcome.Stale, registrar.register(TOKEN_A, pushEnrollment(enrollmentId = "enr_2")))
    }

    @Test
    fun `a retirement while the register is on the wire keeps nothing`() {
        lateinit var registrar: PushRegistrar
        val http = pushDaemon { call ->
            registrar.forget(pushEnrollment())
            StubHttp.ok(call, """{"registered":true}""")
        }
        registrar = registrar(http)
        assertEquals(PushOutcome.Stale, registrar.register(TOKEN_A, pushEnrollment()))
        assertNull(store.load().registration)
    }

    @Test
    fun `the credential never leaves in the params and the token never in a log line`() {
        val http = pushDaemon()
        registrar(http).register(TOKEN_A, pushEnrollment(bearer = "secret-bearer"))
        val body = String(http.calls.single().request.body)
        assertFalse(body.contains("secret-bearer"))
        assertFalse(http.calls.single().request.toString().contains("secret-bearer"))
        assertFalse(pushEnrollment(bearer = "secret-bearer").toString().contains("secret-bearer"))
        assertFalse((Json.member(http.calls.single().params, "token") as JsonValue.Str).value.isEmpty())
    }
}
