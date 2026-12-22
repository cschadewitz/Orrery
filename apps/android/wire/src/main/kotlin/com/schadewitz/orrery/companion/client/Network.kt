// The real network: one HTTPS POST per call, and the `/socket` WebSocket that carries the watch.
package com.schadewitz.orrery.companion.client

import com.schadewitz.orrery.companion.wire.WireLimits
import java.io.ByteArrayOutputStream
import java.io.IOException
import java.io.InputStream
import java.io.OutputStream
import java.net.HttpURLConnection
import java.net.InetSocketAddress
import java.net.Socket
import java.net.SocketTimeoutException
import java.security.MessageDigest
import java.security.SecureRandom
import java.util.Base64
import javax.net.SocketFactory
import javax.net.ssl.HostnameVerifier
import javax.net.ssl.SSLSocket
import javax.net.ssl.SSLSocketFactory

/** The most a response body or a frame may be: the largest packet and its envelope. */
private const val MAX_BODY_BYTES = WireLimits.MAX_PACKET_BYTES + WireLimits.ENVELOPE_ALLOWANCE_BYTES

/**
 * [HttpExchange] over [HttpURLConnection], which is on every JVM and on Android: no redirect is
 * followed (a 3xx comes back as itself), no cache, and a body over the cap is refused while it is
 * read, before it is held whole. Server trust is the platform's default; nothing is overridden.
 */
public class UrlConnectionExchange(private val timeoutMillis: Int = 15_000) : HttpExchange {
    override fun exchange(request: HttpRequest): HttpReply {
        val connection = request.uri.toURL().openConnection() as HttpURLConnection
        try {
            connection.instanceFollowRedirects = false
            connection.useCaches = false
            connection.connectTimeout = timeoutMillis
            connection.readTimeout = timeoutMillis
            connection.requestMethod = "POST"
            connection.doOutput = true
            for ((name, value) in request.headers) connection.setRequestProperty(name, value)
            connection.setFixedLengthStreamingMode(request.body.size)
            connection.outputStream.use { it.write(request.body) }
            val status = connection.responseCode
            if (connection.contentLengthLong > MAX_BODY_BYTES) throw TransportException(TransportFailure.TooLarge)
            val stream: InputStream? = if (status >= 400) connection.errorStream else connection.inputStream
            val body = stream?.use { readCapped(it, MAX_BODY_BYTES) } ?: ByteArray(0)
            return HttpReply(status, connection.url.toURI(), body)
        } catch (_: java.net.URISyntaxException) {
            throw TransportException(TransportFailure.OriginMismatch)
        } finally {
            connection.disconnect()
        }
    }
}

/** Reads [input] to its end, refusing more than [max] bytes. */
internal fun readCapped(input: InputStream, max: Int): ByteArray {
    val out = ByteArrayOutputStream()
    val buffer = ByteArray(8192)
    while (true) {
        val read = input.read(buffer)
        if (read < 0) return out.toByteArray()
        if (out.size() + read > max) throw TransportException(TransportFailure.TooLarge)
        out.write(buffer, 0, read)
    }
}

/** The socket closed. [code] is the WebSocket close code when one was received. */
public class SocketClosed(public val code: Int?) : IOException("socket closed: $code")

/**
 * What the daemon's close codes mean to the phone (`MOBILE_CLOSE_CODES` in mobile.ts and the close
 * table in docs/daemon-security.md).
 */
public enum class SocketCloseMeaning {
    /** 4401: revoked, rotated by a renewal, or expired. Read again to learn which. */
    CREDENTIAL_INVALID,

    /** 4403: the credential is live but this device may no longer read. */
    FORBIDDEN,

    /** 4409: a newer socket of the same enrollment replaced this one. Not fought over. */
    SUPERSEDED,

    /** 1011 or anything else: the feed ended. Reconnect after the backoff, then reread. */
    ENDED,
    ;

    public companion object {
        public fun of(code: Int?): SocketCloseMeaning =
            when (code) {
                4401 -> CREDENTIAL_INVALID
                4403 -> FORBIDDEN
                4409 -> SUPERSEDED
                else -> ENDED
            }
    }
}

/** An open socket. Text frames only: the daemon sends nothing else. */
public interface SocketConnection {
    @Throws(IOException::class)
    public fun send(text: ByteArray)

    /** The next text frame. Throws [SocketClosed] when the connection ends. */
    @Throws(IOException::class)
    public fun receive(): ByteArray

    public fun close()
}

/** Opens sockets to the pinned origin with the bearer. Blocking. */
public fun interface SocketConnector {
    @Throws(IOException::class)
    public fun connect(origin: PinnedOrigin, bearer: String): SocketConnection
}

/**
 * A minimal RFC 6455 client to `wss://<origin>/socket`, over a plain socket so it needs no library: the bearer goes in the `Authorization` header (never in the URL or a subprotocol),
 * `orrery.v1` is offered and must be selected, no `Origin` is sent (the daemon refuses a browser
 * origin), a redirect is refused, and a message over the envelope limit closes the socket.
 *
 * With the default [factory], TLS is layered over the TCP connection. Its host name is checked by
 * the platform (`HTTPS` endpoint identification), and again by [hostnameVerifier] when one is given
 * (Android passes its default). A factory that is not an [SSLSocketFactory] is used only by the
 * tests, over loopback.
 */
public class WebSocketConnector(
    private val factory: SocketFactory = SSLSocketFactory.getDefault(),
    private val hostnameVerifier: HostnameVerifier? = null,
    private val timeoutMillis: Int = 15_000,
    private val random: SecureRandom = SecureRandom(),
) : SocketConnector {
    override fun connect(origin: PinnedOrigin, bearer: String): SocketConnection {
        // TCP first, with a timeout; TLS is then layered over it with the host name given
        // explicitly, so SNI and the certificate check both name the pinned host.
        val plain = SocketFactory.getDefault().createSocket()
        var socket: Socket = plain
        try {
            plain.connect(InetSocketAddress(origin.host, origin.effectivePort), timeoutMillis)
            plain.soTimeout = timeoutMillis
            plain.keepAlive = true
            socket = if (factory is SSLSocketFactory) factory.createSocket(plain, origin.host, origin.effectivePort, true) else plain
            if (socket is SSLSocket) {
                socket.sslParameters = socket.sslParameters.apply { endpointIdentificationAlgorithm = "HTTPS" }
                socket.startHandshake()
                if (hostnameVerifier != null && !hostnameVerifier.verify(origin.host, socket.session)) {
                    throw TransportException(TransportFailure.OriginMismatch)
                }
            }
            val keyBytes = ByteArray(16).also(random::nextBytes)
            val key = Base64.getEncoder().encodeToString(keyBytes)
            val hostHeader = origin.host + (origin.port?.let { ":$it" } ?: "")
            val request =
                "GET /socket HTTP/1.1\r\n" +
                    "Host: $hostHeader\r\n" +
                    "Upgrade: websocket\r\n" +
                    "Connection: Upgrade\r\n" +
                    "Sec-WebSocket-Key: $key\r\n" +
                    "Sec-WebSocket-Version: 13\r\n" +
                    "Sec-WebSocket-Protocol: $SOCKET_PROTOCOL\r\n" +
                    "Authorization: Bearer $bearer\r\n\r\n"
            val output = socket.getOutputStream()
            output.write(request.toByteArray(Charsets.ISO_8859_1))
            output.flush()
            val input = socket.getInputStream()
            val response = Handshake.read(input)
            Handshake.check(response, key)
            // The feed is idle for long stretches: no read timeout once it is open.
            socket.soTimeout = 0
            return WebSocket(socket, input, output, random)
        } catch (failure: IOException) {
            socket.close()
            plain.close()
            throw failure
        }
    }

    public companion object {
        /** The subprotocol the daemon selects (`SOCKET_PROTOCOL` in auth/transport.ts). */
        public const val SOCKET_PROTOCOL: String = "orrery.v1"
    }
}

/** The opening handshake's answer, read and checked. */
internal object Handshake {
    private const val MAX_HEADER_BYTES = 16 * 1024
    private const val GUID = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11"

    class Response(val status: Int, val headers: Map<String, String>)

    fun read(input: InputStream): Response {
        val bytes = ByteArrayOutputStream()
        var tail = 0
        while (true) {
            val b = input.read()
            if (b < 0) throw SocketClosed(null)
            bytes.write(b)
            if (bytes.size() > MAX_HEADER_BYTES) throw SocketClosed(null)
            tail = (tail shl 8) or b
            if (tail == 0x0d0a0d0a) break
        }
        val lines = String(bytes.toByteArray(), Charsets.ISO_8859_1).split("\r\n").filter { it.isNotEmpty() }
        val statusLine = lines.firstOrNull()?.split(' ') ?: throw SocketClosed(null)
        // A request line (read by the tests' loopback server) has no status: -1.
        val status = statusLine.getOrNull(1)?.toIntOrNull() ?: -1
        val headers =
            lines.drop(1).mapNotNull { line ->
                val colon = line.indexOf(':')
                if (colon <= 0) null else line.substring(0, colon).trim().lowercase() to line.substring(colon + 1).trim()
            }.toMap()
        return Response(status, headers)
    }

    /** A refusal before the handshake answers with the status `/rpc` gives: 401 is an invalid credential, 403 a forbidden one. */
    fun check(response: Response, key: String) {
        when (response.status) {
            101 -> Unit
            401 -> throw SocketClosed(4401)
            403 -> throw SocketClosed(4403)
            else -> throw SocketClosed(null)
        }
        if (response.headers["upgrade"]?.lowercase() != "websocket" || response.headers["sec-websocket-accept"] != accept(key)) {
            throw SocketClosed(null)
        }
        if (response.headers["sec-websocket-protocol"] != WebSocketConnector.SOCKET_PROTOCOL) throw SocketClosed(null)
    }

    fun accept(key: String): String =
        Base64.getEncoder().encodeToString(MessageDigest.getInstance("SHA-1").digest((key + GUID).toByteArray(Charsets.ISO_8859_1)))
}

/** One open WebSocket: masked text frames out; unmasked text frames in, reassembled; pings answered. */
internal class WebSocket(
    private val socket: Socket,
    private val input: InputStream,
    private val output: OutputStream,
    private val random: SecureRandom,
) : SocketConnection {
    @Volatile private var closed = false

    override fun send(text: ByteArray) = write(OP_TEXT, text)

    override fun receive(): ByteArray {
        val message = ByteArrayOutputStream()
        var inMessage = false
        while (true) {
            val frame =
                try {
                    Frames.read(input)
                } catch (_: SocketTimeoutException) {
                    fail(null)
                } catch (closedNow: SocketClosed) {
                    fail(closedNow.code)
                } catch (_: IOException) {
                    fail(null)
                }
            when (frame.opcode) {
                OP_PING -> write(OP_PONG, frame.payload)
                OP_PONG -> Unit
                OP_CLOSE -> {
                    val code = if (frame.payload.size >= 2) ((frame.payload[0].toInt() and 0xff) shl 8) or (frame.payload[1].toInt() and 0xff) else null
                    try {
                        write(OP_CLOSE, frame.payload.copyOf(minOf(2, frame.payload.size)))
                    } catch (_: IOException) {
                        // Already gone.
                    }
                    fail(code)
                }
                OP_TEXT, OP_CONTINUATION -> {
                    if ((frame.opcode == OP_TEXT) == inMessage) fail(PROTOCOL_ERROR)
                    inMessage = true
                    if (message.size() + frame.payload.size > MAX_BODY_BYTES) fail(TOO_BIG)
                    message.write(frame.payload)
                    if (frame.fin) return message.toByteArray()
                }
                // The daemon sends text only; a binary frame is not a frame of this protocol.
                else -> fail(UNSUPPORTED)
            }
        }
    }

    override fun close() {
        if (closed) return
        try {
            write(OP_CLOSE, byteArrayOf((NORMAL shr 8).toByte(), NORMAL.toByte()))
        } catch (_: IOException) {
            // Closing anyway.
        }
        closed = true
        socket.close()
    }

    private fun fail(code: Int?): Nothing {
        closed = true
        socket.close()
        throw SocketClosed(code)
    }

    @Synchronized
    private fun write(opcode: Int, payload: ByteArray) {
        if (closed) throw SocketClosed(null)
        output.write(Frames.encode(opcode, payload, ByteArray(4).also(random::nextBytes)))
        output.flush()
    }

    internal companion object {
        const val OP_CONTINUATION = 0x0
        const val OP_TEXT = 0x1
        const val OP_CLOSE = 0x8
        const val OP_PING = 0x9
        const val OP_PONG = 0xA
        const val NORMAL = 1000
        const val PROTOCOL_ERROR = 1002
        const val UNSUPPORTED = 1003
        const val TOO_BIG = 1009
    }
}

/** RFC 6455 frames: what the client writes (always masked) and what it reads (never masked). */
internal object Frames {
    class Frame(val fin: Boolean, val opcode: Int, val payload: ByteArray)

    fun encode(opcode: Int, payload: ByteArray, mask: ByteArray?): ByteArray {
        val out = ByteArrayOutputStream()
        out.write(0x80 or opcode)
        val maskBit = if (mask != null) 0x80 else 0
        when {
            payload.size < 126 -> out.write(maskBit or payload.size)
            payload.size <= 0xffff -> {
                out.write(maskBit or 126)
                out.write(payload.size shr 8)
                out.write(payload.size and 0xff)
            }
            else -> {
                out.write(maskBit or 127)
                for (shift in 56 downTo 0 step 8) out.write(((payload.size.toLong() shr shift) and 0xff).toInt())
            }
        }
        if (mask != null) {
            out.write(mask)
            out.write(ByteArray(payload.size) { (payload[it].toInt() xor mask[it % 4].toInt()).toByte() })
        } else {
            out.write(payload)
        }
        return out.toByteArray()
    }

    fun read(input: InputStream): Frame {
        val first = byte(input)
        val second = byte(input)
        if (first and 0x70 != 0) throw SocketClosed(WebSocket.PROTOCOL_ERROR)
        // A server never masks.
        if (second and 0x80 != 0) throw SocketClosed(WebSocket.PROTOCOL_ERROR)
        var length = (second and 0x7f).toLong()
        if (length == 126L) {
            length = ((byte(input) shl 8) or byte(input)).toLong()
        } else if (length == 127L) {
            length = 0
            repeat(8) { length = (length shl 8) or byte(input).toLong() }
        }
        if (length < 0 || length > MAX_BODY_BYTES) throw SocketClosed(WebSocket.TOO_BIG)
        val payload = ByteArray(length.toInt())
        var at = 0
        while (at < payload.size) {
            val read = input.read(payload, at, payload.size - at)
            if (read < 0) throw SocketClosed(null)
            at += read
        }
        return Frame(first and 0x80 != 0, first and 0x0f, payload)
    }

    private fun byte(input: InputStream): Int {
        val b = input.read()
        if (b < 0) throw SocketClosed(null)
        return b
    }
}
