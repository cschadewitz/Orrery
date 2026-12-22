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

/** Shaped like a real registration token: an instance id, `:`, a base64url body; 157 and 155 characters. */
internal val TOKEN_A: FcmToken =
    FcmToken.of("fGx1-AbC_dEfGhIjKlMnOp:APA91bHkq3V_r8sT-uW0xYz1A2bC3dE4fG5hI6jK7lM8nO9pQ0rS1tU2vW3xY4zA5bC6dE7fG8hI9jK0lM1nO2pQ3rS4tU5vW6xY7zA8bC9dE0fG1hI2jK3lM4nO5pQ6rS7tU8")!!
internal val TOKEN_B: FcmToken =
    FcmToken.of("cZ9y-XwV_uTsRqPoNmLkJi:APA91bELm7_Nk6-Oj5Pi4Qh3Rg2Sf1Te0Ud9Vc8Wb7Xa6Yz5Zy4Ax3Bw2Cv1Du0Et9Fs8Gr7Hq6Ip5Jo4Kn3Lm2Ml1Nk0Oj9Pi8Qh7Rg6Sf5Te4Ud3Vc2Wb1Xa0Yz9Zy8Ax7")!!

/** The debug build's installed application id. */
internal val APP_ID: AndroidApplicationId = AndroidApplicationId.of("com.schadewitz.orrery.companion.debug")!!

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
    fun `the FCM params are the provider kind, the token and the application id, and nothing else`() {
        // MobilePushFcmRegisterParamsSchema (packages/protocol/src/mobile-push.ts), strict.
        val params = FcmRegistrationParams.register(TOKEN_A, APP_ID)
        assertEquals(
            """{"provider":"fcm","token":"${TOKEN_A.value}","topic":"com.schadewitz.orrery.companion.debug"}""",
            JsonWriter.write(params),
        )
        // MobilePushUnregisterParamsSchema: {}, strict.
        assertEquals("{}", JsonWriter.write(FcmRegistrationParams.unregister()))
    }

    @Test
    fun `a token is exactly what the daemon takes, and never printed`() {
        // FCM_REGISTRATION_TOKEN: ^[A-Za-z0-9_:-]{100,1024}$.
        assertEquals(157, TOKEN_A.value.length)
        assertNotNull(FcmToken.of("a".repeat(100)))
        assertNotNull(FcmToken.of("x".repeat(1024)))
        assertNotNull(FcmToken.of("AZaz09_:-".repeat(12)))
        val body = "a".repeat(99)
        for (bad in listOf(null, "", body, "x".repeat(1025), "$body ", "$body.", "$body/", "$body+", "$body=", "${body}\"", "$body\n", "${body}é")) {
            assertNull(FcmToken.of(bad), "accepted ${bad?.takeLast(2)}")
        }
        assertFalse(TOKEN_A.toString().contains(TOKEN_A.value))
        assertEquals(64, TOKEN_A.digest.length)
        assertTrue(TOKEN_A.digest != TOKEN_B.digest)
    }

    @Test
    fun `an application id is the daemon's AndroidApplicationId`() {
        // ^[A-Za-z][A-Za-z0-9_]*(\.[A-Za-z][A-Za-z0-9_]*)+$, at most 255.
        for (good in listOf("com.schadewitz.orrery.companion", "com.schadewitz.orrery.companion.debug", "a.b", "A_1.b_2", "a.b".padEnd(255, 'c'))) {
            assertNotNull(AndroidApplicationId.of(good), "refused $good")
        }
        val bad = listOf(null, "", "com", "com.", ".com", "com..x", "com.1x", "_com.x", "com.x-y", "com.x y", "com/x.y", "com.é", "a.b".padEnd(256, 'c'))
        for (id in bad) assertNull(AndroidApplicationId.of(id), "accepted $id")
    }

    @Test
    fun `the remembered state round-trips and holds no token`() {
        val state =
            PushLocalState(
                PushRegistration("enr_1", "cred_1", TOKEN_A.digest, "fcm", 1234),
                consent = AlertsConsent.OPTED_IN,
                pendingUnregister = "enr_0",
                pushStarted = true,
                cleanupPending = true,
            )
        val bytes = state.encode()
        assertEquals(state, PushLocalState.decode(bytes))
        assertEquals(state.copy(cleanupPending = false), PushLocalState.decode(state.copy(cleanupPending = false).encode()))
        // Version 2 kept no teardown: a started Firebase reads as owing one, so the next adopt finishes it first.
        assertEquals(
            PushLocalState(consent = AlertsConsent.OPTED_IN, pushStarted = true, cleanupPending = true),
            PushLocalState.decode("""{"v":2,"consent":"OPTED_IN","pushStarted":true}""".toByteArray()),
        )
        assertEquals(
            PushLocalState(consent = AlertsConsent.OPTED_IN),
            PushLocalState.decode("""{"v":2,"consent":"OPTED_IN","pushStarted":false}""".toByteArray()),
        )
        assertFalse(String(bytes).contains(TOKEN_A.value))
        for (consent in AlertsConsent.entries) assertEquals(consent, PushLocalState.decode(PushLocalState(consent = consent).encode()).consent)
        assertEquals(PushLocalState(), PushLocalState.decode(null))
        assertEquals(PushLocalState(), PushLocalState.decode("not json".toByteArray()))
        assertEquals(PushLocalState(), PushLocalState.decode("""{"v":4,"consent":"OPTED_IN"}""".toByteArray()))
        assertEquals(PushLocalState(), PushLocalState.decode("""{"v":2,"consent":"YES"}""".toByteArray()))
        assertEquals(
            PushLocalState(consent = AlertsConsent.DECLINED),
            PushLocalState.decode("""{"v":2,"consent":"DECLINED","registration":{"enrollmentId":"e"}}""".toByteArray()),
        )
        // Version 1 kept no choice: it reads as not asked, keeping only a registration to withdraw.
        assertEquals(PushLocalState(), PushLocalState.decode("""{"v":1,"askedForAlerts":true}""".toByteArray()))
        val v1 =
            PushLocalState.decode(
                """{"v":1,"askedForAlerts":true,"registration":{"enrollmentId":"e","credentialId":"c","tokenDigest":"d","provider":"fcm","registeredAtMillis":5}}"""
                    .toByteArray(),
            )
        assertEquals(PushLocalState(PushRegistration("e", "c", "d", "fcm", 5), pushStarted = true), v1)
    }
}

class PushRegistrarTest {
    private val clock = ManualClock(wall = 1_000_000)
    private val store = InMemoryPushStateStore()

    private fun registrar(http: HttpExchange) = PushRegistrar(http, store, APP_ID, clock)

    @Test
    fun `registers with the device credential and remembers a digest`() {
        val http = pushDaemon()
        assertEquals(PushOutcome.Registered, registrar(http).register(TOKEN_A, pushEnrollment()))
        val call = http.calls.single()
        assertEquals("Bearer device-token", call.request.headers["Authorization"])
        assertEquals("fcm", call.param("provider"))
        assertEquals(TOKEN_A.value, call.param("token"))
        assertEquals("com.schadewitz.orrery.companion.debug", call.param("topic"))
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
            assertEquals(expected, PushRegistrar(pushDaemon(answer), local, APP_ID, clock).register(TOKEN_A, pushEnrollment()))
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
        // On disk before the registrar starts: it goes by what the store acknowledged from then on.
        store.save(PushLocalState(PushRegistration("enr_1", "cred_1", TOKEN_A.digest, "fcm", 1), consent = AlertsConsent.OPTED_IN))
        val registrar = registrar(StubHttp { throw IOException("offline") })
        assertFalse(registrar.unregister(pushEnrollment()))
        assertTrue(registrar.isRetired(pushEnrollment()))
        assertEquals(PushLocalState(consent = AlertsConsent.OPTED_IN), store.load())
    }

    @Test
    fun `withdraw removes the address without retiring, so a later register is sent`() {
        val http = pushDaemon()
        val registrar = registrar(http)
        registrar.register(TOKEN_A, pushEnrollment())
        assertEquals(Withdrawal.Done, registrar.withdraw(pushEnrollment()))
        assertEquals("{}", JsonWriter.write(http.calls.last().params!!))
        assertNull(store.load().registration)
        assertFalse(registrar.isRetired(pushEnrollment()))
        // Idempotent: withdrawing again asks the daemon again and is still done.
        assertEquals(Withdrawal.Done, registrar.withdraw(pushEnrollment()))
        // The same token again is sent, not answered locally as unchanged.
        assertEquals(PushOutcome.Registered, registrar.register(TOKEN_A, pushEnrollment()))
        assertEquals(
            listOf(PushRegistrar.REGISTER_METHOD, PushRegistrar.UNREGISTER_METHOD, PushRegistrar.UNREGISTER_METHOD, PushRegistrar.REGISTER_METHOD),
            http.methods(),
        )
    }

    @Test
    fun `withdraw is done when nothing can be left, and keeps the record when it may be`() {
        val cases =
            listOf<Pair<(Call) -> HttpReply, Withdrawal>>(
                { c: Call -> StubHttp.error(c, DaemonErrorCode.AUTH_INVALID) } to Withdrawal.Done,
                { c: Call -> StubHttp.error(c, DaemonErrorCode.PROTOCOL_METHOD) } to Withdrawal.Done,
                { _: Call -> throw IOException("offline") } to Withdrawal.Failed(true),
                { c: Call -> HttpReply(503, c.request.uri, ByteArray(0)) } to Withdrawal.Failed(true),
                { c: Call -> StubHttp.ok(c, "{}") } to Withdrawal.Failed(false),
            )
        for ((answer, expected) in cases) {
            val local = InMemoryPushStateStore(PushLocalState(PushRegistration("enr_1", "cred_1", "d", "fcm", 1)))
            assertEquals(expected, PushRegistrar(StubHttp(answer), local, APP_ID, clock).withdraw(pushEnrollment()))
            assertEquals(expected == Withdrawal.Done, local.load().registration == null)
        }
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
