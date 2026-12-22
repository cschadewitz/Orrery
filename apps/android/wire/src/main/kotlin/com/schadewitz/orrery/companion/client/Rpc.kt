// JSON-RPC over `POST /rpc`: one request envelope out, one response envelope back.
package com.schadewitz.orrery.companion.client

import com.schadewitz.orrery.companion.wire.Decoded
import com.schadewitz.orrery.companion.wire.ErrorCode
import com.schadewitz.orrery.companion.wire.ErrorData
import com.schadewitz.orrery.companion.wire.JsonValue
import com.schadewitz.orrery.companion.wire.JsonWriter
import com.schadewitz.orrery.companion.wire.Packet
import com.schadewitz.orrery.companion.wire.PacketDecoder
import com.schadewitz.orrery.companion.wire.PacketKind
import com.schadewitz.orrery.companion.wire.StrictJson
import com.schadewitz.orrery.companion.wire.WireLimits
import com.schadewitz.orrery.companion.wire.WireRejected
import com.schadewitz.orrery.companion.wire.WireRejection
import java.io.IOException
import java.net.URI
import java.util.UUID

/** One `POST`. The client fixes the headers: content type and the bearer. */
public class HttpRequest(public val uri: URI, public val headers: Map<String, String>, public val body: ByteArray) {
    /** Never the headers: one of them is the bearer. */
    override fun toString(): String = "HttpRequest($uri)"
}

/** What came back. [uri] is where it came from, when the exchange knows. */
public class HttpReply(public val status: Int, public val uri: URI?, public val body: ByteArray) {
    override fun toString(): String = "HttpReply(status=$status, bytes=${body.size})"
}

/**
 * Performs one HTTP exchange, blocking. It must not follow a redirect: a 3xx comes back as itself.
 * An [IOException] is a network failure; a [TransportException] is a failure the exchange itself
 * decided (a body over the cap, say).
 */
public fun interface HttpExchange {
    @Throws(IOException::class)
    public fun exchange(request: HttpRequest): HttpReply
}

/** A [TransportFailure] thrown by an [HttpExchange] or a socket. */
public class TransportException(public val failure: TransportFailure) : IOException(failure.toString())

/** Why a call produced no result. Fixed values: never a server message or a body. */
public sealed interface TransportFailure {
    /** No network, a timeout, a lost connection or a name that did not resolve. */
    public data object Offline : TransportFailure

    /** The server answered with a redirect, which is never followed. */
    public data object RedirectRefused : TransportFailure

    /** An answer came from somewhere other than the pinned origin. */
    public data object OriginMismatch : TransportFailure

    /** The answer was larger than any reply may be. */
    public data object TooLarge : TransportFailure

    /** The answer was not a response envelope for this request. */
    public data object MalformedEnvelope : TransportFailure

    /** An HTTP status with no usable envelope. */
    public data class Http(val status: Int) : TransportFailure

    /** The daemon's error envelope: its code and whether it says a retry can help. */
    public data class Server(val code: String, val retryable: Boolean) : TransportFailure

    /** The body was refused by the strict reader before anything read it. */
    public data class Refused(val reason: WireRejection) : TransportFailure

    public data object Cancelled : TransportFailure
}

/** The daemon's error codes a phone branches on (`MOBILE_ERROR_RETRYABLE` and the transport's). */
public object DaemonErrorCode {
    public const val AUTH_REQUIRED: String = "AUTH_REQUIRED"
    public const val AUTH_INVALID: String = "AUTH_INVALID"
    public const val AUTH_FORBIDDEN: String = "AUTH_FORBIDDEN"
    public const val PROTOCOL_MESSAGE: String = "PROTOCOL_MESSAGE"
    public const val PROTOCOL_METHOD: String = "PROTOCOL_METHOD"
    public const val PROTOCOL_VERSION: String = "PROTOCOL_VERSION"
    public const val RUN_NOT_FOUND: String = "RUN_NOT_FOUND"
    public const val ARTIFACT_MISSING: String = "ARTIFACT_MISSING"
    public const val MOBILE_UNAVAILABLE: String = "MOBILE_UNAVAILABLE"
    public const val MOBILE_RATE_LIMITED: String = "MOBILE_RATE_LIMITED"
}

/**
 * The client-local failure this is, as `local.json` in the shared fixtures names them and
 * `MOBILE_ERROR_RETRYABLE` in mobile.ts assigns them; the same table as the iPhone's.
 */
public val TransportFailure.readFailure: ErrorData
    get() =
        when (this) {
            TransportFailure.Offline, TransportFailure.Cancelled -> ErrorData(ErrorCode.UNAVAILABLE, retryable = true)
            TransportFailure.RedirectRefused, TransportFailure.OriginMismatch -> ErrorData(ErrorCode.UNAVAILABLE, retryable = false)
            TransportFailure.TooLarge -> ErrorData(ErrorCode.TOO_LARGE, retryable = false)
            TransportFailure.MalformedEnvelope -> ErrorData(ErrorCode.MALFORMED, retryable = false)
            is TransportFailure.Refused ->
                if (reason == WireRejection.TOO_LARGE) ErrorData(ErrorCode.TOO_LARGE, false) else ErrorData(ErrorCode.MALFORMED, false)
            is TransportFailure.Http ->
                when (status) {
                    401 -> ErrorData(ErrorCode.REVOKED, retryable = false)
                    403 -> ErrorData(ErrorCode.DENIED, retryable = false)
                    413 -> ErrorData(ErrorCode.TOO_LARGE, retryable = false)
                    429, in 500..599 -> ErrorData(ErrorCode.UNAVAILABLE, retryable = true)
                    else -> ErrorData(ErrorCode.UNAVAILABLE, retryable = false)
                }
            is TransportFailure.Server ->
                when (code) {
                    // The credential is gone or expired: discard protected content and pair again.
                    DaemonErrorCode.AUTH_REQUIRED, DaemonErrorCode.AUTH_INVALID -> ErrorData(ErrorCode.REVOKED, retryable = false)
                    // A run or artifact that does not exist answers the same as one outside the
                    // scope, so both are a denial and say nothing more.
                    DaemonErrorCode.AUTH_FORBIDDEN, DaemonErrorCode.RUN_NOT_FOUND, DaemonErrorCode.ARTIFACT_MISSING ->
                        ErrorData(ErrorCode.DENIED, retryable = false)
                    DaemonErrorCode.MOBILE_UNAVAILABLE, DaemonErrorCode.MOBILE_RATE_LIMITED -> ErrorData(ErrorCode.UNAVAILABLE, retryable = true)
                    DaemonErrorCode.PROTOCOL_METHOD -> ErrorData(ErrorCode.CAPABILITY_MISSING, retryable = false)
                    DaemonErrorCode.PROTOCOL_MESSAGE -> ErrorData(ErrorCode.MALFORMED, retryable = false)
                    DaemonErrorCode.PROTOCOL_VERSION -> ErrorData(ErrorCode.PROTOCOL_MISMATCH, retryable = false)
                    else -> ErrorData(ErrorCode.UNAVAILABLE, retryable)
                }
        }

/** The daemon asked this enrollment to slow down. */
public val TransportFailure.isRateLimited: Boolean
    get() = (this is TransportFailure.Server && code == DaemonErrorCode.MOBILE_RATE_LIMITED) || (this is TransportFailure.Http && status == 429)

/** The credential itself was refused: the phone must pair again. */
public val TransportFailure.isCredentialInvalid: Boolean get() = readFailure.code == ErrorCode.REVOKED

/** What one call gave: its `result`, already read by the strict reader, or why there is none. */
internal sealed interface RpcResult {
    data class Ok(val result: JsonValue) : RpcResult

    data class Failed(val failure: TransportFailure) : RpcResult
}

/** Calls methods on the pinned origin with a bearer credential. Blocking: call it off the main thread. */
internal class RpcClient(
    val origin: PinnedOrigin,
    private val http: HttpExchange,
    private val makeId: () -> String = { UUID.randomUUID().toString() },
) {
    fun call(method: String, params: JsonValue, bearer: String): RpcResult {
        val id = makeId()
        val body = Json.bytes(requestEnvelope(id, method, params))
        val request =
            HttpRequest(
                origin.rpcUri,
                mapOf("Content-Type" to "application/json", "Accept" to "application/json", "Authorization" to "Bearer $bearer"),
                body,
            )
        val reply =
            try {
                http.exchange(request)
            } catch (failure: TransportException) {
                return RpcResult.Failed(failure.failure)
            } catch (_: InterruptedException) {
                Thread.currentThread().interrupt()
                return RpcResult.Failed(TransportFailure.Cancelled)
            } catch (_: IOException) {
                return RpcResult.Failed(TransportFailure.Offline)
            }
        return read(reply, id, origin)
    }

    /** A `mobile.*` read: the packet, or the refusal of its body, or why there is neither. */
    fun read(method: String, params: JsonValue, bearer: String, expected: PacketKind): ReadOutcome =
        when (val result = call(method, params, bearer)) {
            is RpcResult.Ok -> ReadOutcome.Reply(PacketDecoder.decodeResult(result.result, expected))
            is RpcResult.Failed ->
                when (val failure = result.failure) {
                    is TransportFailure.Refused -> ReadOutcome.Reply(Decoded.Rejected(failure.reason))
                    else -> ReadOutcome.Failed(failure)
                }
        }

    companion object {
        /** The most a response body or a socket frame may be. */
        const val MAX_BODY_BYTES: Int = WireLimits.MAX_PACKET_BYTES + WireLimits.ENVELOPE_ALLOWANCE_BYTES

        fun requestEnvelope(id: String, method: String, params: JsonValue): JsonValue =
            Json.obj("kind" to Json.str("request"), "id" to Json.str(id), "method" to Json.str(method), "params" to params)

        /** A response or notification envelope, strictly: one level deeper and an envelope's bytes larger than a packet. */
        fun envelope(bytes: ByteArray): JsonValue = StrictJson.parse(bytes, maxDepth = WireLimits.MAX_DEPTH + 1, maxBytes = MAX_BODY_BYTES)

        fun read(reply: HttpReply, id: String, origin: PinnedOrigin): RpcResult {
            if (reply.status in 300..399) return RpcResult.Failed(TransportFailure.RedirectRefused)
            if (reply.uri != null && !origin.admits(reply.uri)) return RpcResult.Failed(TransportFailure.OriginMismatch)
            if (reply.body.size > MAX_BODY_BYTES) return RpcResult.Failed(TransportFailure.TooLarge)
            val envelope =
                try {
                    envelope(reply.body)
                } catch (refused: WireRejected) {
                    if (refused.reason == WireRejection.TOO_LARGE) return RpcResult.Failed(TransportFailure.TooLarge)
                    return RpcResult.Failed(if (reply.status == 200) TransportFailure.Refused(refused.reason) else TransportFailure.Http(reply.status))
                }
            val notUsable = if (reply.status == 200) TransportFailure.MalformedEnvelope else TransportFailure.Http(reply.status)
            val ok = Json.bool(Json.member(envelope, "ok"))
            if (Json.string(Json.member(envelope, "kind")) != "response" || ok == null) return RpcResult.Failed(notUsable)
            val answered = Json.member(envelope, "id")
            val sameId = Json.string(answered) == id
            if (ok) {
                val result = Json.member(envelope, "result")
                if (reply.status != 200 || !sameId || result == null) return RpcResult.Failed(TransportFailure.MalformedEnvelope)
                return RpcResult.Ok(result)
            }
            // A refusal made before the envelope was read answers with id 0.
            val zero = (answered as? JsonValue.Num)?.token == "0"
            val error = Json.member(envelope, "error")
            val code = Json.string(Json.member(error, "code"))
            if (!(sameId || zero) || code == null) return RpcResult.Failed(notUsable)
            val retryable = Json.bool(Json.member(Json.member(error, "details"), "retryable")) ?: false
            return RpcResult.Failed(TransportFailure.Server(code, retryable))
        }
    }
}

/** What one `mobile.*` read gave the session: a reply for the reducer, or a transport failure. */
internal sealed interface ReadOutcome {
    data class Reply(val decoded: Decoded<Packet>) : ReadOutcome

    data class Failed(val failure: TransportFailure) : ReadOutcome
}

/** Small helpers over the strict reader's values, for request bodies the phone builds and answers it reads. */
internal object Json {
    fun obj(vararg members: Pair<String, JsonValue>): JsonValue = JsonValue.Obj(linkedMapOf(*members))

    fun str(text: String): JsonValue = JsonValue.Str(text)

    fun bytes(value: JsonValue): ByteArray = JsonWriter.write(value).toByteArray(Charsets.UTF_8)

    fun member(value: JsonValue?, name: String): JsonValue? = (value as? JsonValue.Obj)?.members?.get(name)

    fun string(value: JsonValue?): String? = (value as? JsonValue.Str)?.value

    fun bool(value: JsonValue?): Boolean? = (value as? JsonValue.Bool)?.value
}
