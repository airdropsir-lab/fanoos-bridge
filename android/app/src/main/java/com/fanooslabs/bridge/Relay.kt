package com.fanooslabs.bridge

import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.withTimeoutOrNull
import okhttp3.OkHttpClient
import okhttp3.Request
import okhttp3.Response
import okhttp3.WebSocket
import okhttp3.WebSocketListener
import okio.ByteString
import okio.ByteString.Companion.toByteString
import java.net.InetAddress
import java.net.ServerSocket
import java.net.Socket
import java.security.MessageDigest
import java.util.concurrent.LinkedBlockingQueue
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicInteger
import java.util.concurrent.atomic.AtomicReference
import javax.net.ssl.SSLContext
import kotlin.concurrent.thread

/**
 * Remote access when phone and PC are on different networks.
 *
 * The phone joins the PC's room on a relay server. The relay only forwards bytes; the
 * normal pinned-TLS session to the PC runs inside, so the relay cannot read anything.
 * To reuse the normal connection code unchanged, the tunnel is exposed as a local
 * 127.0.0.1 port that [Bridge] connects to like any PC address.
 */
object Relay {
    data class Server(val url: String, val pin: String?)

    /** Tried in parallel; the first one where the PC is waiting wins. */
    val SERVERS = listOf(
        Server("wss://relay.fanooslabs.com/v1/link", null),
        // Iranian relay: added once its address and certificate fingerprint are known.
    )

    private val EOF = ByteArray(0)

    /** Why the last [open] failed: "relay_nopeer" or "relay_failed:<reason>". */
    @Volatile var lastError: String? = null
    private val clients = HashMap<String, OkHttpClient>()

    fun sha256Hex(s: String): String =
        MessageDigest.getInstance("SHA-256").digest(s.toByteArray()).joinToString("") { "%02x".format(it) }

    /** Same derivation as the PC: sha256("fbridge-relay-v1|pcId|sha256(secret)"). */
    fun room(pcId: String, secret: String): String = sha256Hex("fbridge-relay-v1|$pcId|${sha256Hex(secret)}")

    class Tunnel internal constructor(val port: Int, val via: String, private val closer: () -> Unit) {
        fun close() = closer()
    }

    private class Attempt(val server: Server) {
        lateinit var ws: WebSocket
        val queue = LinkedBlockingQueue<ByteArray>()
    }

    /** Returns a local port piped to the PC through the fastest relay, or null. */
    suspend fun open(room: String): Tunnel? {
        lastError = null
        if (SERVERS.isEmpty()) return null
        val local = ServerSocket(0, 1, InetAddress.getByName("127.0.0.1"))
        val winner = CompletableDeferred<Attempt?>()
        val failures = AtomicInteger(0)
        val attempts = SERVERS.map { Attempt(it) }

        attempts.forEach { a ->
            val listener = object : WebSocketListener() {
                private var failed = false
                private fun fail(reason: String) {
                    if (failed) return
                    failed = true
                    lastError = reason
                    a.queue.put(EOF)
                    if (failures.incrementAndGet() == attempts.size) winner.complete(null)
                }

                override fun onMessage(webSocket: WebSocket, text: String) {
                    if (text.contains("\"ready\"")) {
                        if (!winner.complete(a)) webSocket.close(1000, null)
                    } else {
                        webSocket.close(1000, null)
                        fail(if (text.contains("nopeer")) "relay_nopeer" else "relay_failed:" + text.take(60))
                    }
                }

                override fun onMessage(webSocket: WebSocket, bytes: ByteString) {
                    a.queue.put(bytes.toByteArray())
                }

                override fun onClosing(webSocket: WebSocket, code: Int, reason: String) {
                    webSocket.close(1000, null)
                }

                override fun onClosed(webSocket: WebSocket, code: Int, reason: String) = fail("relay_failed:closed $code")
                override fun onFailure(webSocket: WebSocket, t: Throwable, response: Response?) =
                    fail("relay_failed:" + (response?.code?.let { "HTTP $it" } ?: t.javaClass.simpleName + " " + (t.message ?: "")).take(80))
            }
            val req = Request.Builder().url("${a.server.url}?room=$room&role=phone&v=1").build()
            a.ws = client(a.server.pin).newWebSocket(req, listener)
        }

        val w = withTimeoutOrNull(12_000) { winner.await() }
        if (w == null && lastError == null) lastError = "relay_failed:timeout"
        attempts.filter { it !== w }.forEach { it.ws.cancel() }
        if (w == null) {
            runCatching { local.close() }
            return null
        }

        val sock = AtomicReference<Socket?>(null)
        val close = {
            w.ws.cancel()
            w.queue.put(EOF)
            runCatching { local.close() }
            runCatching { sock.get()?.close() }
            Unit
        }
        thread(name = "relay-pipe", isDaemon = true) {
            try {
                local.soTimeout = 10_000
                val s = local.accept()
                runCatching { local.close() }
                s.tcpNoDelay = true
                sock.set(s)
                thread(name = "relay-down", isDaemon = true) {
                    try {
                        val out = s.getOutputStream()
                        while (true) {
                            val b = w.queue.take()
                            if (b === EOF) break
                            out.write(b)
                            out.flush()
                        }
                    } catch (_: Exception) {
                    } finally {
                        runCatching { s.close() }
                    }
                }
                val input = s.getInputStream()
                val buf = ByteArray(32 * 1024)
                while (true) {
                    val n = input.read(buf)
                    if (n < 0) break
                    if (!w.ws.send(buf.toByteString(0, n))) break
                }
            } catch (_: Exception) {
            } finally {
                close()
            }
        }
        val host = Regex("^wss?://([^/:]+)").find(w.server.url)?.groupValues?.get(1) ?: "relay"
        return Tunnel(local.localPort, host, close)
    }

    private fun client(pin: String?): OkHttpClient = synchronized(clients) {
        clients.getOrPut(pin ?: "") {
            val b = OkHttpClient.Builder()
                .connectTimeout(8, TimeUnit.SECONDS)
                .readTimeout(0, TimeUnit.SECONDS)
                .pingInterval(25, TimeUnit.SECONDS)
            if (pin != null) {
                val tm = Bridge.PinnedTrustManager(pin)
                val ctx = SSLContext.getInstance("TLS").apply { init(null, arrayOf(tm), null) }
                b.sslSocketFactory(ctx.socketFactory, tm).hostnameVerifier { _, _ -> true }
            }
            b.build()
        }
    }
}
