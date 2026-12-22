// The RPC envelope, the pinned origin, redirects and the mapping of every error to a local state.
package com.schadewitz.orrery.companion.client

import com.schadewitz.orrery.companion.wire.Decoded
import com.schadewitz.orrery.companion.wire.ErrorCode
import com.schadewitz.orrery.companion.wire.ErrorData
import com.schadewitz.orrery.companion.wire.Fixtures
import com.schadewitz.orrery.companion.wire.JsonValue
import com.schadewitz.orrery.companion.wire.JsonWriter
import com.schadewitz.orrery.companion.wire.Packet
import com.schadewitz.orrery.companion.wire.PacketKind
import com.schadewitz.orrery.companion.wire.SessionData
import com.schadewitz.orrery.companion.wire.WireRejection
import java.io.IOException
import java.net.URI
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFalse
import kotlin.test.assertIs
import kotlin.test.assertTrue

class RpcClientTest {
    private val origin = PinnedOrigin.parse("https://host.example")!!

    private fun client(handler: (Call) -> HttpReply) = RpcClient(origin, StubHttp(handler)) { "req-1" }

    @Test
    fun requestEnvelopeAndHeaders() {
        val http = StubHttp { StubHttp.ok(it, "{}") }
        RpcClient(origin, http) { "req-1" }.call("mobile.run", Json.obj("runId" to Json.str("r\"1")), "tok")
        val call = http.calls.single()
        assertEquals("https://host.example/rpc", call.request.uri.toString())
        assertEquals("Bearer tok", call.request.headers["Authorization"])
        assertEquals("application/json", call.request.headers["Content-Type"])
        assertEquals("""{"kind":"request","id":"req-1","method":"mobile.run","params":{"runId":"r\"1"}}""", call.request.body.decodeToString())
        assertFalse(call.request.uri.toString().contains("tok"), "the credential never travels in a URL")
        assertFalse(call.request.toString().contains("tok"), "nor in a log line")
    }

    @Test
    fun answersThatAreNotRead() {
        val cases: List<Pair<(Call) -> HttpReply, TransportFailure>> =
            listOf(
                { c: Call -> HttpReply(302, c.request.uri, ByteArray(0)) } to TransportFailure.RedirectRefused,
                { c: Call -> HttpReply(200, URI("https://elsewhere.example/rpc"), StubHttp.ok(c, "{}").body) } to TransportFailure.OriginMismatch,
                { c: Call -> HttpReply(200, c.request.uri, ByteArray(300_000) { ' '.code.toByte() }) } to TransportFailure.TooLarge,
                { c: Call -> HttpReply(200, c.request.uri, """{"kind":"response","kind":"response"}""".toByteArray()) } to
                    TransportFailure.Refused(WireRejection.DUPLICATE_KEY),
                { c: Call -> HttpReply(200, c.request.uri, """{"kind":"notification","method":"x"}""".toByteArray()) } to TransportFailure.MalformedEnvelope,
                { c: Call -> HttpReply(200, c.request.uri, """{"kind":"response","id":"other","ok":true,"result":{}}""".toByteArray()) } to
                    TransportFailure.MalformedEnvelope,
                { c: Call -> HttpReply(502, c.request.uri, "<html>".toByteArray()) } to TransportFailure.Http(502),
                { _: Call -> throw IOException("down") } to TransportFailure.Offline,
                { c: Call -> StubHttp.error(c, "AUTH_INVALID", status = 401, id = "0") } to TransportFailure.Server("AUTH_INVALID", false),
                { c: Call -> StubHttp.error(c, "MOBILE_RATE_LIMITED", retryable = true) } to TransportFailure.Server("MOBILE_RATE_LIMITED", true),
                { c: Call -> StubHttp.error(c, "AUTH_FORBIDDEN", id = "\"someone-else\"") } to TransportFailure.MalformedEnvelope,
            )
        for ((handler, expected) in cases) {
            val result = client(handler).call("mobile.session", Json.obj(), "t")
            assertEquals(RpcResult.Failed(expected), result)
        }
    }

    /** Every daemon code lands on the client-local state mobile.ts and local.json give it. */
    @Test
    fun errorMappingToLocalStates() {
        fun server(code: String, retryable: Boolean = false) = TransportFailure.Server(code, retryable).readFailure
        assertEquals(ErrorData(ErrorCode.REVOKED, false), server("AUTH_INVALID"))
        assertEquals(ErrorData(ErrorCode.REVOKED, false), server("AUTH_REQUIRED"))
        assertEquals(ErrorData(ErrorCode.DENIED, false), server("AUTH_FORBIDDEN"))
        assertEquals(ErrorData(ErrorCode.DENIED, false), server("RUN_NOT_FOUND"))
        assertEquals(ErrorData(ErrorCode.DENIED, false), server("ARTIFACT_MISSING"))
        assertEquals(ErrorData(ErrorCode.UNAVAILABLE, true), server("MOBILE_UNAVAILABLE", true))
        assertEquals(ErrorData(ErrorCode.UNAVAILABLE, true), server("MOBILE_RATE_LIMITED", true))
        assertEquals(ErrorData(ErrorCode.CAPABILITY_MISSING, false), server("PROTOCOL_METHOD"))
        assertEquals(ErrorData(ErrorCode.MALFORMED, false), server("PROTOCOL_MESSAGE"))
        assertEquals(ErrorData(ErrorCode.PROTOCOL_MISMATCH, false), server("PROTOCOL_VERSION"))
        assertEquals(ErrorData(ErrorCode.UNAVAILABLE, true), server("SOMETHING_NEW", true))
        assertEquals(ErrorData(ErrorCode.UNAVAILABLE, true), TransportFailure.Offline.readFailure)
        assertEquals(ErrorData(ErrorCode.REVOKED, false), TransportFailure.Http(401).readFailure)
        assertEquals(ErrorData(ErrorCode.DENIED, false), TransportFailure.Http(403).readFailure)
        assertEquals(ErrorData(ErrorCode.UNAVAILABLE, true), TransportFailure.Http(503).readFailure)
        assertEquals(ErrorData(ErrorCode.TOO_LARGE, false), TransportFailure.TooLarge.readFailure)
        assertEquals(ErrorData(ErrorCode.UNAVAILABLE, false), TransportFailure.OriginMismatch.readFailure)
        assertTrue(TransportFailure.Server("AUTH_INVALID", false).isCredentialInvalid)
        assertTrue(TransportFailure.Server("MOBILE_RATE_LIMITED", true).isRateLimited)
        assertFalse(TransportFailure.Server("MOBILE_UNAVAILABLE", true).isRateLimited)
    }

    /** The shared fixture packets, as the `result` of a response envelope, decode as they do alone. */
    @Test
    fun fixturePacketsDecodeInsideAnEnvelope() {
        for ((name, kind) in listOf("session" to PacketKind.SESSION, "runs" to PacketKind.RUNS, "attention" to PacketKind.ATTENTION, "artifact" to PacketKind.ARTIFACT)) {
            val result = JsonWriter.write(Fixtures.packets.getValue(name))
            val outcome = client { StubHttp.ok(it, result) }.read("mobile.$name", Json.obj(), "t", kind)
            val packet = assertIs<Decoded.Accepted<Packet>>(assertIs<ReadOutcome.Reply>(outcome).decoded).value
            assertEquals(kind, packet.kind)
        }
        val session = JsonWriter.write(Fixtures.packets.getValue("session"))
        val wrongKind = client { StubHttp.ok(it, session) }.read("mobile.runs", Json.obj(), "t", PacketKind.RUNS)
        assertEquals(ReadOutcome.Reply(Decoded.Rejected(WireRejection.UNEXPECTED_KIND)), wrongKind)
        val data = (client { StubHttp.ok(it, session) }.read("mobile.session", Json.obj(), "t", PacketKind.SESSION) as ReadOutcome.Reply).decoded
        assertIs<SessionData>((data as Decoded.Accepted).value.data)
    }

    /** A body the strict reader refuses is a refused reply, which the reducer records; not a transport failure. */
    @Test
    fun refusedBodiesAreRefusedReplies() {
        val outcome = client { HttpReply(200, it.request.uri, """{"kind":"response","id":"req-1","ok":true,"result":{"a":1,"a":2}}""".toByteArray()) }
            .read("mobile.session", Json.obj(), "t", PacketKind.SESSION)
        assertEquals(ReadOutcome.Reply(Decoded.Rejected(WireRejection.DUPLICATE_KEY)), outcome)
        // A packet at the contract's depth limit fits in an envelope one level deeper.
        val deep = (1..15).fold("0") { inner, _ -> "[$inner]" }
        val nested = client { StubHttp.ok(it, """{"x":$deep}""") }.call("mobile.session", Json.obj(), "t")
        assertIs<RpcResult.Ok>(nested)
        val tooDeep = client { StubHttp.ok(it, """{"x":[$deep]}""") }.call("mobile.session", Json.obj(), "t")
        assertEquals(RpcResult.Failed(TransportFailure.Refused(WireRejection.TOO_DEEP)), tooDeep)
        assertIs<JsonValue.Obj>((nested as RpcResult.Ok).result)
    }
}
