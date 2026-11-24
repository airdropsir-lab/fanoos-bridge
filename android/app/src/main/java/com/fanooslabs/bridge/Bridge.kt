package com.fanooslabs.bridge

import android.app.PendingIntent
import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.content.Intent
import android.os.Handler
import android.os.Looper
import androidx.core.app.NotificationCompat
import androidx.core.app.NotificationManagerCompat
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.currentCoroutineContext
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import kotlinx.coroutines.withTimeoutOrNull
import okhttp3.OkHttpClient
import okhttp3.Request
import okhttp3.Response
import okhttp3.WebSocket
import okhttp3.WebSocketListener
import org.json.JSONObject
import java.security.MessageDigest
import java.security.cert.CertificateException
import java.security.cert.X509Certificate
import java.util.concurrent.TimeUnit
import javax.net.ssl.SSLContext
import javax.net.ssl.X509TrustManager

/**
 * Keeps one encrypted connection to the paired PC and reconnects when it drops.
 * Runs inside [BridgeService]; other components call [send].
 */
object Bridge {
    enum class State { UNPAIRED, PAIRING, CONNECTING, CONNECTED, DISCONNECTED }

    private enum class Outcome { SESSION_ENDED, REJECTED, UNREACHABLE }

    const val CLIP_NOTIF_ID = 2

    private val _state = MutableStateFlow(State.UNPAIRED)
    val state: StateFlow<State> = _state

    /** Last problem: "invalid_token", "unauthorized", "unreachable", "relay_nopeer", "relay_failed:..." or null. */
    private val _error = MutableStateFlow<String?>(null)
    val error: StateFlow<String?> = _error

    /** True while the session runs through a relay server (phone and PC on different networks). */
    private val _viaRelay = MutableStateFlow(false)
    val viaRelay: StateFlow<Boolean> = _viaRelay

    private lateinit var app: Context
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.IO)
    private val main = Handler(Looper.getMainLooper())
    private val kicks = Channel<Unit>(Channel.CONFLATED)
    private var loopJob: Job? = null

    @Volatile private var pendingPair: PairingUri? = null
    @Volatile private var live: WebSocket? = null
    @Volatile private var lastSeen = 0L

    /** Text the PC last put on our clipboard, so we don't send it straight back. */
    @Volatile var lastClipFromPc: String? = null

    private val offline = ArrayDeque<Pair<Long, String>>()
    private val clients = HashMap<String, OkHttpClient>()

    fun init(ctx: Context) {
        app = ctx.applicationContext
        _state.value = if (Prefs.isPaired) State.DISCONNECTED else State.UNPAIRED
    }

    fun start() {
        if (loopJob?.isActive == true) {
            kick()
            return
        }
        loopJob = scope.launch { runLoop() }
    }

    fun stop() {
        loopJob?.cancel()
        loopJob = null
        live?.cancel()
        live = null
        _state.value = if (Prefs.isPaired) State.DISCONNECTED else State.UNPAIRED
    }

    /** Try to reconnect now (network changed, app opened, ...). */
    fun kick() {
        kicks.trySend(Unit)
    }

    fun pair(p: PairingUri) {
        _error.value = null
        pendingPair = p
        live?.close(1000, "re-pairing")
        start()
        kick()
    }

    fun unpair() {
        Prefs.clearPairing()
        pendingPair = null
        live?.close(1000, "unpaired")
        live = null
        _state.value = State.UNPAIRED
    }

    val isConnected: Boolean get() = _state.value == State.CONNECTED && live != null
    val isPairing: Boolean get() = pendingPair != null

    /**
     * Sends a binary packet (screen sharing). `droppable` packets are skipped while the
     * connection is congested, so the picture stays live instead of lagging behind.
     */
    fun sendBinary(data: ByteArray, droppable: Boolean): Boolean {
        val ws = live ?: return false
        if (_state.value != State.CONNECTED) return false
        if (droppable && ws.queueSize() > 1_500_000) return false
        return ws.send(okio.ByteString.of(*data))
    }

    /** Sends a message. Notifications may be queued briefly while offline. */
    fun send(json: JSONObject, queueIfOffline: Boolean = false): Boolean {
        val ws = live
        if (ws != null && _state.value == State.CONNECTED) return ws.send(json.toString())
        if (queueIfOffline) synchronized(offline) {
            offline.addLast(System.currentTimeMillis() to json.toString())
            while (offline.size > 30) offline.removeFirst()
        }
        return false
    }

    // ---------------------------------------------------------------- loop

    private suspend fun runLoop() {
        var backoff = 2000L
        while (currentCoroutineContext().isActive) {
            val pair = pendingPair
            if (pair == null && !Prefs.isPaired) {
                _state.value = State.UNPAIRED
                kicks.receive()
                continue
            }
            _state.value = if (pair != null) State.PAIRING else State.CONNECTING
            val fp = pair?.fingerprint ?: Prefs.fingerprint
            val port = pair?.port ?: Prefs.port
            val hosts = pair?.hosts ?: Prefs.hosts

            // On mobile data the PC can't be on the same network: skip straight to the relay.
            val local = pair != null || onLocalNetwork()
            var outcome = if (local) tryHosts(hosts, port, fp, pair) else Outcome.UNREACHABLE
            if (outcome == Outcome.UNREACHABLE && local) {
                val found = Discovery.find(app, fp)
                if (found != null) {
                    if (pair == null) {
                        Prefs.rememberHost(found.first)
                        Prefs.port = found.second
                    }
                    outcome = tryHosts(listOf(found.first), found.second, fp, pair)
                }
            }
            // Not on the same network: go through a relay server (end-to-end encrypted).
            if (outcome == Outcome.UNREACHABLE && pair == null && Prefs.isPaired && Prefs.pcId.isNotEmpty()) {
                val tunnel = Relay.open(Relay.room(Prefs.pcId, Prefs.secret ?: ""))
                if (tunnel != null) {
                    try {
                        outcome = openSession("127.0.0.1", tunnel.port, fp, null, viaRelay = true)
                        if (outcome == Outcome.UNREACHABLE) _error.value = "relay_failed:session"
                    } finally {
                        tunnel.close()
                    }
                } else {
                    _error.value = Relay.lastError ?: "relay_failed:unknown"
                }
            }

            when (outcome) {
                Outcome.SESSION_ENDED -> backoff = 2000L
                Outcome.REJECTED -> if (pair != null) pendingPair = null
                Outcome.UNREACHABLE -> if (pair != null) {
                    pendingPair = null
                    _error.value = "unreachable"
                }
            }
            if (pendingPair == null && !Prefs.isPaired) continue

            _state.value = State.DISCONNECTED
            withTimeoutOrNull(backoff) { kicks.receive() }
            backoff = (backoff * 2).coerceAtMost(15_000L)
        }
    }

    private suspend fun tryHosts(hosts: List<String>, port: Int, fp: String, pair: PairingUri?): Outcome {
        for (host in hosts) {
            val r = openSession(host, port, fp, pair)
            if (r != Outcome.UNREACHABLE) return r
        }
        return Outcome.UNREACHABLE
    }

    private suspend fun openSession(
        host: String,
        port: Int,
        fp: String,
        pair: PairingUri?,
        viaRelay: Boolean = false,
    ): Outcome {
        val opened = CompletableDeferred<Boolean>()
        val ended = CompletableDeferred<Outcome>()
        var welcomed = false
        var rejected = false

        val first = if (pair != null) {
            JSONObject().put("type", "pair").put("v", 1).put("token", pair.token).put(
                "device",
                JSONObject().put("id", Prefs.deviceId).put("name", Prefs.deviceName).put("platform", "android"),
            )
        } else {
            JSONObject().put("type", "hello").put("v", 1).put("deviceId", Prefs.deviceId)
                .put("secret", Prefs.secret ?: "")
        }

        val listener = object : WebSocketListener() {
            override fun onOpen(webSocket: WebSocket, response: Response) {
                lastSeen = System.currentTimeMillis()
                webSocket.send(first.toString())
                opened.complete(true)
            }

            override fun onMessage(webSocket: WebSocket, text: String) {
                lastSeen = System.currentTimeMillis()
                val m = runCatching { JSONObject(text) }.getOrNull() ?: return
                when (m.optString("type")) {
                    "paired" -> {
                        val p = pair ?: return
                        Prefs.secret = m.getString("secret")
                        Prefs.pcName = m.optString("pcName", p.pcName)
                        Prefs.pcId = m.optString("pcId", p.pcId)
                        Prefs.fingerprint = p.fingerprint
                        Prefs.port = p.port
                        Prefs.hosts = listOf(host) + p.hosts
                        pendingPair = null
                        welcomed = true
                        _viaRelay.value = false
                        markConnected(webSocket)
                    }
                    "welcome" -> {
                        Prefs.pcName = m.optString("pcName", Prefs.pcName)
                        Prefs.pcId = m.optString("pcId", Prefs.pcId)
                        if (!viaRelay) Prefs.rememberHost(host)
                        welcomed = true
                        _viaRelay.value = viaRelay
                        markConnected(webSocket)
                    }
                    "error" -> {
                        val code = m.optString("code")
                        _error.value = code
                        rejected = true
                        if (code == "unauthorized") Prefs.clearPairing()
                        webSocket.close(1000, null)
                    }
                    "clipboard" -> onPcClipboard(m.optString("text"))
                    "sync_request" -> if (m.optBoolean("sms")) {
                        val limit = m.optInt("smsLimit", 500)
                        scope.launch { SmsSync.sendRecent(app, limit) }
                    }
                    "ping" -> webSocket.send("""{"type":"pong"}""")
                    "reply" -> {
                        val key = m.optString("key")
                        val ok = NotifListener.instance?.reply(key, m.optString("text")) ?: false
                        webSocket.send(JSONObject().put("type", "reply_result").put("key", key).put("ok", ok).toString())
                    }
                    "send_sms" -> scope.launch { SmsSender.send(app, m.optString("id"), m.optString("to"), m.optString("text")) }
                    "file_offer" -> FileTransfer.onOffer(app, m)
                    "file_chunk" -> FileTransfer.onChunk(app, m)
                    "file_ack" -> FileTransfer.onAck(m.optString("id"), m.optLong("seq"))
                    "file_done" -> FileTransfer.onDone(app, m.optString("id"))
                    "file_cancel" -> FileTransfer.onCancel(app, m.optString("id"))
                    "ring" -> Ringer.start(app)
                    "ring_stop" -> Ringer.stop()
                    "media_cmd" -> m.optString("action").let { a -> main.post { MediaWatch.command(a) } }
                    "call_reject" -> CallWatch.reject(app)
                    "mirror_start" -> ScreenMirror.request(app, m)
                    "mirror_stop" -> ScreenMirror.stop()
                    "input" -> main.post { ControlService.instance?.input(m) }
                }
            }

            override fun onClosing(webSocket: WebSocket, code: Int, reason: String) {
                webSocket.close(1000, null)
            }

            override fun onClosed(webSocket: WebSocket, code: Int, reason: String) = finish(webSocket)

            override fun onFailure(webSocket: WebSocket, t: Throwable, response: Response?) {
                opened.complete(false)
                finish(webSocket)
            }

            private fun finish(webSocket: WebSocket) {
                if (live === webSocket) live = null
                if (welcomed) {
                    FileTransfer.onDisconnected(app)
                    ScreenMirror.stop()
                }
                ended.complete(
                    when {
                        welcomed -> Outcome.SESSION_ENDED
                        rejected -> Outcome.REJECTED
                        else -> Outcome.UNREACHABLE
                    },
                )
            }
        }

        val req = Request.Builder().url("wss://$host:$port/ws").build()
        val ws = client(fp).newWebSocket(req, listener)
        try {
            if (withTimeoutOrNull(7000) { opened.await() } != true) {
                ws.cancel()
                return Outcome.UNREACHABLE
            }
            // Wait for welcome/paired, then keep the session alive until it ends.
            val heartbeat = scope.launch {
                delay(10_000)
                if (!welcomed) ws.cancel()
                var tick = 0
                while (isActive) {
                    delay(30_000)
                    if (System.currentTimeMillis() - lastSeen > 75_000) {
                        ws.cancel()
                        break
                    }
                    ws.send("""{"type":"ping"}""")
                    // On a relay, switch back to the faster direct link once the PC is reachable.
                    if (viaRelay && ++tick % 2 == 0 && lanReachable()) {
                        ws.close(1000, "lan available")
                        break
                    }
                }
            }
            val r = ended.await()
            heartbeat.cancel()
            return r
        } finally {
            if (!ended.isCompleted) ws.cancel()
        }
    }

    /** The phone switched network (Wi-Fi <-> mobile data): drop the old link and reconnect now. */
    fun onNetworkChanged() {
        live?.cancel()
        kick()
    }

    private fun onLocalNetwork(): Boolean {
        val cm = app.getSystemService(Context.CONNECTIVITY_SERVICE) as android.net.ConnectivityManager
        val caps = cm.getNetworkCapabilities(cm.activeNetwork) ?: return false
        return caps.hasTransport(android.net.NetworkCapabilities.TRANSPORT_WIFI) ||
            caps.hasTransport(android.net.NetworkCapabilities.TRANSPORT_ETHERNET)
    }

    private fun lanReachable(): Boolean = Prefs.hosts.take(3).any { h ->
        runCatching {
            java.net.Socket().use { it.connect(java.net.InetSocketAddress(h, Prefs.port), 800) }
            true
        }.getOrDefault(false)
    }

    private fun markConnected(ws: WebSocket) {
        live = ws
        _error.value = null
        _state.value = State.CONNECTED
        val cutoff = System.currentTimeMillis() - 10 * 60_000
        val queued = synchronized(offline) {
            val q = offline.filter { it.first >= cutoff }.map { it.second }
            offline.clear()
            q
        }
        queued.forEach { ws.send(it) }
        // Catch up: notifications still on the phone and SMS received while disconnected.
        scope.launch {
            delay(500)
            NotifListener.instance?.sendActive()
            main.post { MediaWatch.sendCurrent(force = true) }
            PhotoSync.syncNew(app)
            SmsSync.sendNew(app)
        }
    }

    private fun onPcClipboard(text: String) {
        if (text.isEmpty() || !Prefs.clipboardSync) return
        lastClipFromPc = text
        main.post {
            // Works on most phones; some block background clipboard writes, so a
            // notification with a "Copy" button is shown as well.
            runCatching {
                val cm = app.getSystemService(Context.CLIPBOARD_SERVICE) as ClipboardManager
                cm.setPrimaryClip(ClipData.newPlainText("PC", text))
            }
            showClipNotification(text)
        }
    }

    private fun showClipNotification(text: String) {
        val copy = PendingIntent.getActivity(
            app, 3,
            Intent(app, ClipboardSetActivity::class.java).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK),
            PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT,
        )
        val n = NotificationCompat.Builder(app, BridgeApp.CHANNEL_CLIPBOARD)
            .setSmallIcon(R.drawable.ic_stat)
            .setContentTitle(app.getString(R.string.clip_from_pc))
            .setContentText(text.take(200))
            .setStyle(NotificationCompat.BigTextStyle().bigText(text.take(1000)))
            .setContentIntent(copy)
            .addAction(0, app.getString(R.string.copy), copy)
            .setAutoCancel(true)
            .setSilent(true)
            .build()
        runCatching { NotificationManagerCompat.from(app).notify(CLIP_NOTIF_ID, n) }
    }

    // ---------------------------------------------------------------- TLS pinning

    private fun client(fp: String): OkHttpClient = synchronized(clients) {
        clients.getOrPut(fp) {
            val tm = PinnedTrustManager(fp)
            val ctx = SSLContext.getInstance("TLS").apply { init(null, arrayOf(tm), null) }
            OkHttpClient.Builder()
                .sslSocketFactory(ctx.socketFactory, tm)
                .hostnameVerifier { _, _ -> true } // identity is proven by the pinned fingerprint
                .connectTimeout(5, TimeUnit.SECONDS)
                .readTimeout(0, TimeUnit.SECONDS)
                .build()
        }
    }

    /** Accepts only the PC certificate whose SHA-256 matches the one from the QR code. */
    internal class PinnedTrustManager(private val fp: String) : X509TrustManager {
        override fun checkClientTrusted(chain: Array<X509Certificate>, authType: String) =
            throw CertificateException("client certificates are not used")

        override fun checkServerTrusted(chain: Array<X509Certificate>, authType: String) {
            val leaf = chain.firstOrNull() ?: throw CertificateException("no certificate")
            val digest = MessageDigest.getInstance("SHA-256").digest(leaf.encoded)
                .joinToString("") { "%02x".format(it) }
            if (!digest.equals(fp, ignoreCase = true)) throw CertificateException("fingerprint mismatch")
        }

        override fun getAcceptedIssuers(): Array<X509Certificate> = arrayOf()
    }
}
