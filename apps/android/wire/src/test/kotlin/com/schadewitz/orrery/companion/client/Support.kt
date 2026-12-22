// Test doubles for the client: the daemon's vectors, a stub HTTP exchange, a manual clock and loop, software keys.
package com.schadewitz.orrery.companion.client

import com.schadewitz.orrery.companion.wire.JsonValue
import com.schadewitz.orrery.companion.wire.StrictJson
import java.io.File
import java.security.KeyFactory
import java.security.KeyPairGenerator
import java.security.Signature
import java.security.spec.ECGenParameterSpec
import java.security.spec.X509EncodedKeySpec
import java.util.Base64

/** apps/ios/OrreryKit/Tests/Vectors/pairing-vectors.json, read from the repository: never a copy. */
internal object Vectors {
    val root: JsonValue =
        StrictJson.parse(
            File(System.getProperty("orrery.pairing.vectors") ?: error("orrery.pairing.vectors is not set")).readBytes(),
            maxDepth = 8,
            maxBytes = 1 shl 20,
        )

    fun list(name: String): List<JsonValue> = (Json.member(root, name) as JsonValue.Arr).items

    fun text(value: JsonValue?, name: String): String = Json.string(Json.member(value, name)) ?: error("no $name")

    fun bool(value: JsonValue?, name: String): Boolean = Json.bool(Json.member(value, name)) ?: error("no $name")

    fun message(name: String): JsonValue = Json.member(Json.member(root, "messages"), name) ?: error("no $name")

    fun decode64(text: String): ByteArray = Base64.getDecoder().decode(text)

    /** Whether [signature] (DER) by the SPKI [publicKey] holds over [message]: what the daemon checks. */
    fun verifies(publicKey: ByteArray, message: ByteArray, signature: ByteArray): Boolean =
        Signature.getInstance("SHA256withECDSA").run {
            initVerify(KeyFactory.getInstance("EC").generatePublic(X509EncodedKeySpec(publicKey)))
            update(message)
            verify(signature)
        }
}

/** A clock that moves only when the test (or a sleep) moves it. */
internal class ManualClock(var wall: Long, var monotonic: Long = 0) : TransportClock {
    var slept = 0L

    override fun wallMillis(): Long = wall

    override fun monotonicMillis(): Long = monotonic

    override fun sleep(millis: Long) {
        slept += millis
        wall += millis
        monotonic += millis
    }
}

/** Software P-256 keys, which sign through the same JCA calls the Android Keystore's do. */
internal class SoftwareKeys : DeviceKeyStore {
    var key: DeviceKey? = null
    var created = 0
    var deleted = 0

    override fun load(): DeviceKey? = key

    override fun create(): DeviceKey {
        created++
        val pair = KeyPairGenerator.getInstance("EC").apply { initialize(ECGenParameterSpec("secp256r1")) }.generateKeyPair()
        return JcaDeviceKey(pair.private, pair.public).also { key = it }
    }

    override fun delete() {
        deleted++
        key = null
    }
}

/** One call the client made, read back. */
internal class Call(val request: HttpRequest) {
    val envelope: JsonValue = StrictJson.parse(request.body)
    val id: String get() = Json.string(Json.member(envelope, "id"))!!
    val method: String get() = Json.string(Json.member(envelope, "method"))!!
    val params: JsonValue? get() = Json.member(envelope, "params")

    fun param(name: String): String? = Json.string(Json.member(params, name))
}

/** An [HttpExchange] answered by [handler]; every call is kept. */
internal class StubHttp(private val handler: (Call) -> HttpReply) : HttpExchange {
    val calls = mutableListOf<Call>()

    override fun exchange(request: HttpRequest): HttpReply {
        val call = Call(request)
        synchronized(calls) { calls += call }
        return handler(call)
    }

    fun methods(): List<String> = synchronized(calls) { calls.map { it.method } }

    companion object {
        /** A response envelope with [result] given as JSON text. */
        fun ok(call: Call, result: String, status: Int = 200): HttpReply =
            HttpReply(status, call.request.uri, """{"kind":"response","id":"${call.id}","ok":true,"result":$result}""".toByteArray())

        fun error(call: Call, code: String, retryable: Boolean = false, status: Int = 200, id: String? = null): HttpReply =
            HttpReply(
                status,
                call.request.uri,
                ("""{"kind":"response","id":${id ?: "\"${call.id}\""},"ok":false,""" +
                    """"error":{"code":"$code","message":"fixed","details":{"retryable":$retryable}}}""").toByteArray(),
            )
    }
}
