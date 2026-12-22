// The real network adapters against loopback servers: the WebSocket handshake and frames, and the HTTP exchange.
package com.schadewitz.orrery.companion.client

import com.sun.net.httpserver.HttpServer
import java.io.ByteArrayOutputStream
import java.io.InputStream
import java.net.InetAddress
import java.net.InetSocketAddress
import java.net.ServerSocket
import java.net.URI
import java.util.concurrent.CompletableFuture
import java.util.concurrent.TimeUnit
import javax.net.SocketFactory
import kotlin.concurrent.thread
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFailsWith
import kotlin.test.assertNull
import kotlin.test.assertTrue

class NetworkTest {
    /** One loopback "daemon" socket: [script] runs with the upgrade request's headers, the input and the output. */
    private fun server(script: (Map<String, String>, InputStream, java.io.OutputStream) -> Unit): Pair<PinnedOrigin, CompletableFuture<Unit>> {
        val listener = ServerSocket(0, 1, InetAddress.getLoopbackAddress())
        val done = CompletableFuture<Unit>()
        thread(isDaemon = true) {
            try {
                listener.use {
                    it.accept().use { socket ->
                        val request = Handshake.read(socket.getInputStream())
                        script(request.headers, socket.getInputStream(), socket.getOutputStream())
                    }
                }
                done.complete(Unit)
            } catch (failure: Throwable) {
                done.completeExceptionally(failure)
            }
        }
        return PinnedOrigin.parse("https://127.0.0.1:${listener.localPort}")!! to done
    }

    private fun accept(headers: Map<String, String>, protocol: String = WebSocketConnector.SOCKET_PROTOCOL): ByteArray =
        ("HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n" +
            "Sec-WebSocket-Accept: ${Handshake.accept(headers.getValue("sec-websocket-key"))}\r\n" +
            "Sec-WebSocket-Protocol: $protocol\r\n\r\n").toByteArray()

    /** A frame as the client wrote it: masked, unmasked here. */
    private fun clientFrame(input: InputStream): Pair<Int, ByteArray> {
        val first = input.read()
        val second = input.read()
        assertTrue(second and 0x80 != 0, "a client always masks")
        var length = second and 0x7f
        if (length == 126) length = (input.read() shl 8) or input.read()
        val mask = ByteArray(4) { input.read().toByte() }
        val payload = ByteArray(length) { (input.read() xor mask[it % 4].toInt()).toByte() }
        return (first and 0x0f) to payload
    }

    private val connector = WebSocketConnector(SocketFactory.getDefault(), timeoutMillis = 5_000)

    @Test
    fun handshakeFramesPingAndClose() {
        val (origin, done) =
            server { headers, input, output ->
                assertEquals("Bearer tok", headers["authorization"])
                assertEquals("orrery.v1", headers["sec-websocket-protocol"])
                assertEquals("13", headers["sec-websocket-version"])
                assertNull(headers["origin"], "no browser origin")
                output.write(accept(headers))
                val (opcode, watch) = clientFrame(input)
                assertEquals(WebSocket.OP_TEXT, opcode)
                assertTrue(watch.decodeToString().contains("\"method\":\"mobile.watch\""))
                // One message in two fragments, a ping between messages, then a close with 4401.
                output.write(byteArrayOf(0x01, 3) + "hel".toByteArray())
                output.write(byteArrayOf(0x80.toByte(), 2) + "lo".toByteArray())
                output.write(byteArrayOf(0x89.toByte(), 1, 7))
                output.write(Frames.encode(WebSocket.OP_TEXT, "x".repeat(300).toByteArray(), null))
                val (pong, payload) = clientFrame(input)
                assertEquals(WebSocket.OP_PONG, pong)
                assertEquals(listOf<Byte>(7), payload.toList())
                output.write(byteArrayOf(0x88.toByte(), 2, (4401 shr 8).toByte(), (4401 and 0xff).toByte()))
                val (close, code) = clientFrame(input)
                assertEquals(WebSocket.OP_CLOSE, close)
                assertEquals(2, code.size)
            }
        val socket = connector.connect(origin, "tok")
        socket.send(Json.bytes(RpcClient.requestEnvelope("w1", "mobile.watch", Json.obj())))
        assertEquals("hello", socket.receive().decodeToString())
        assertEquals("x".repeat(300), socket.receive().decodeToString())
        val closed = assertFailsWith<SocketClosed> { socket.receive() }
        assertEquals(4401, closed.code)
        assertEquals(SocketCloseMeaning.CREDENTIAL_INVALID, SocketCloseMeaning.of(closed.code))
        done.get(5, TimeUnit.SECONDS)
    }

    @Test
    fun anUpgradeRefusedWith401IsAnInvalidCredential() {
        val (origin, done) = server { _, _, output -> output.write("HTTP/1.1 401 Unauthorized\r\nContent-Length: 0\r\n\r\n".toByteArray()) }
        assertEquals(4401, assertFailsWith<SocketClosed> { connector.connect(origin, "tok") }.code)
        done.get(5, TimeUnit.SECONDS)
    }

    @Test
    fun aHandshakeWithoutTheSubprotocolOrTheRightAcceptIsRefused() {
        val (origin, done) = server { headers, _, output -> output.write(accept(headers, protocol = "orrery.bearer.tok")) }
        assertNull(assertFailsWith<SocketClosed> { connector.connect(origin, "tok") }.code)
        done.get(5, TimeUnit.SECONDS)
        val (other, finished) =
            server { _, _, output ->
                output.write("HTTP/1.1 101 OK\r\nUpgrade: websocket\r\nSec-WebSocket-Accept: wrong\r\nSec-WebSocket-Protocol: orrery.v1\r\n\r\n".toByteArray())
            }
        assertFailsWith<SocketClosed> { connector.connect(other, "tok") }
        finished.get(5, TimeUnit.SECONDS)
    }

    @Test
    fun binaryAndMaskedServerFramesEndTheSocket() {
        val (origin, done) =
            server { headers, _, output ->
                output.write(accept(headers))
                output.write(byteArrayOf(0x82.toByte(), 1, 0))
            }
        val socket = connector.connect(origin, "tok")
        assertEquals(WebSocket.UNSUPPORTED, assertFailsWith<SocketClosed> { socket.receive() }.code)
        done.get(5, TimeUnit.SECONDS)
        val (masked, finished) =
            server { headers, _, output ->
                output.write(accept(headers))
                output.write(Frames.encode(WebSocket.OP_TEXT, "hi".toByteArray(), byteArrayOf(1, 2, 3, 4)))
            }
        val second = connector.connect(masked, "tok")
        assertEquals(WebSocket.PROTOCOL_ERROR, assertFailsWith<SocketClosed> { second.receive() }.code)
        finished.get(5, TimeUnit.SECONDS)
    }

    @Test
    fun frameLengthsRoundTrip() {
        for (size in listOf(0, 125, 126, 65535, 65536)) {
            val payload = ByteArray(size) { (it % 251).toByte() }
            val frame = Frames.read(Frames.encode(WebSocket.OP_TEXT, payload, null).inputStream())
            assertTrue(frame.fin)
            assertEquals(size, frame.payload.size)
            assertTrue(frame.payload.contentEquals(payload))
        }
    }

    @Test
    fun theHttpExchangeNeverFollowsARedirectAndCapsTheBody() {
        val server = HttpServer.create(InetSocketAddress(InetAddress.getLoopbackAddress(), 0), 0)
        val seen = ByteArrayOutputStream()
        server.createContext("/rpc") { exchange ->
            exchange.requestBody.use { it.copyTo(seen) }
            assertEquals("Bearer tok", exchange.requestHeaders.getFirst("Authorization"))
            val body = """{"ok":true}""".toByteArray()
            exchange.sendResponseHeaders(200, body.size.toLong())
            exchange.responseBody.use { it.write(body) }
        }
        server.createContext("/moved") { exchange ->
            exchange.responseHeaders.add("Location", "/rpc")
            exchange.sendResponseHeaders(302, -1)
            exchange.close()
        }
        server.createContext("/huge") { exchange ->
            exchange.sendResponseHeaders(200, 0)
            exchange.responseBody.use { out -> repeat(300) { out.write(ByteArray(1024)) } }
        }
        server.start()
        try {
            val base = "http://127.0.0.1:${server.address.port}"
            val http = UrlConnectionExchange(timeoutMillis = 5_000)
            fun post(path: String) = http.exchange(HttpRequest(URI("$base$path"), mapOf("Authorization" to "Bearer tok"), "{}".toByteArray()))
            val ok = post("/rpc")
            assertEquals(200, ok.status)
            assertEquals("""{"ok":true}""", ok.body.decodeToString())
            assertEquals("{}", seen.toString(Charsets.UTF_8.name()))
            assertEquals(302, post("/moved").status, "a redirect comes back as itself")
            assertEquals(TransportFailure.TooLarge, assertFailsWith<TransportException> { post("/huge") }.failure)
        } finally {
            server.stop(0)
        }
    }
}
