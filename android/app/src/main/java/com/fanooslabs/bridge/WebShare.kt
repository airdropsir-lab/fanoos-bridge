package com.fanooslabs.bridge

import android.content.Context
import android.net.wifi.WifiManager
import android.net.Uri
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import org.json.JSONArray
import org.json.JSONObject
import java.io.BufferedInputStream
import java.io.BufferedOutputStream
import java.io.InputStream
import java.io.OutputStream
import java.net.Inet4Address
import java.net.NetworkInterface
import java.net.ServerSocket
import java.net.Socket
import java.net.URLDecoder
import java.net.URLEncoder
import java.security.SecureRandom
import java.util.UUID
import java.util.concurrent.CopyOnWriteArrayList
import java.util.zip.Deflater
import java.util.zip.ZipEntry
import java.util.zip.ZipOutputStream
import kotlin.concurrent.thread

/**
 * "No install" web sharing (like SuperBeam): the phone serves a small web page on the
 * local network. A browser on any computer opens the address, enters the PIN shown on
 * the phone, then downloads the files shared here and uploads files to the phone.
 */
object WebShare {
    data class Shared(val id: String, val name: String, val size: Long, val uri: Uri)

    data class Status(val running: Boolean = false, val url: String = "", val pin: String = "", val received: Int = 0)

    private const val PORT = 8765
    private val _status = MutableStateFlow(Status())
    val status: StateFlow<Status> = _status
    val shared = CopyOnWriteArrayList<Shared>()
    private val _sharedVersion = MutableStateFlow(0)
    val sharedVersion: StateFlow<Int> = _sharedVersion

    private var server: ServerSocket? = null
    private var appCtx: Context? = null
    private var pin = ""
    private var failures = 0
    private var lockedUntil = 0L
    private var pageBytes: ByteArray? = null
    private var wifiLock: WifiManager.WifiLock? = null

    fun start(ctx: Context) {
        if (server != null) return
        appCtx = ctx.applicationContext
        val ip = localIp() ?: return run { _status.value = Status() }
        val sock = runCatching { ServerSocket(PORT) }.recoverCatching { ServerSocket(0) }.getOrNull() ?: return
        server = sock
        pin = (SecureRandom().nextInt(900_000) + 100_000).toString()
        val port = sock.localPort
        _status.value = Status(true, "http://$ip:$port", pin, 0)
        holdWifi(true)
        thread(name = "web-share", isDaemon = true) {
            while (!sock.isClosed) {
                val c = runCatching { sock.accept() }.getOrNull() ?: break
                thread(isDaemon = true) { runCatching { handle(c) }; runCatching { c.close() } }
            }
        }
    }

    fun stop() {
        runCatching { server?.close() }
        server = null
        holdWifi(false)
        shared.clear()
        _sharedVersion.value++
        _status.value = Status()
    }

    fun addShared(ctx: Context, uris: List<Uri>) {
        for (u in uris) {
            val f = FileTransfer.open(ctx, u) ?: continue
            runCatching { f.input.close() }
            shared.add(Shared(UUID.randomUUID().toString().take(8), f.name, f.size, u))
        }
        _sharedVersion.value++
    }

    fun removeShared(id: String) {
        shared.removeAll { it.id == id }
        _sharedVersion.value++
    }

    /**
     * Phones put Wi-Fi to sleep between packets to save battery, which makes every request
     * from the browser wait. Keep Wi-Fi fully awake while the share screen is open.
     */
    @Suppress("DEPRECATION")
    private fun holdWifi(on: Boolean) {
        if (!on) {
            wifiLock?.runCatching { if (isHeld) release() }
            wifiLock = null
            return
        }
        val wm = appCtx?.applicationContext?.getSystemService(Context.WIFI_SERVICE) as? WifiManager ?: return
        val mode = if (android.os.Build.VERSION.SDK_INT >= 29) WifiManager.WIFI_MODE_FULL_LOW_LATENCY else WifiManager.WIFI_MODE_FULL_HIGH_PERF
        wifiLock = runCatching { wm.createWifiLock(mode, "fanoos:webshare").apply { setReferenceCounted(false); acquire() } }.getOrNull()
    }

    /** Wi-Fi (or hotspot) address of the phone. */
    private fun localIp(): String? = runCatching {
        NetworkInterface.getNetworkInterfaces().toList()
            .filter { it.isUp && !it.isLoopback }
            .sortedBy { if (it.name.startsWith("wlan") || it.name.startsWith("ap") || it.name.startsWith("swlan")) 0 else 1 }
            .flatMap { it.inetAddresses.toList() }
            .firstOrNull { it is Inet4Address && it.isSiteLocalAddress }?.hostAddress
    }.getOrNull()

    // ---------------------------------------------------------------- HTTP

    private class Req(val method: String, val path: String, val query: Map<String, String>, val headers: Map<String, String>, val body: InputStream)

    private fun readRequest(input: BufferedInputStream): Req? {
        val head = StringBuilder()
        var last4 = 0
        while (head.length < 16_384) {
            val b = input.read()
            if (b < 0) return null
            head.append(b.toChar())
            last4 = (last4 shl 8) or b
            if (last4 == 0x0D0A0D0A) break
        }
        val lines = head.toString().split("\r\n")
        val parts = lines.first().split(" ")
        if (parts.size < 2) return null
        val target = parts[1]
        val path = target.substringBefore('?')
        val query = target.substringAfter('?', "").split('&').filter { it.contains('=') }.associate {
            URLDecoder.decode(it.substringBefore('='), "UTF-8") to URLDecoder.decode(it.substringAfter('='), "UTF-8")
        }
        val headers = lines.drop(1).filter { it.contains(':') }
            .associate { it.substringBefore(':').trim().lowercase() to it.substringAfter(':').trim() }
        return Req(parts[0], path, query, headers, input)
    }

    private fun authorized(r: Req): Boolean {
        val cookie = r.headers["cookie"].orEmpty().split(';').map { it.trim() }
            .firstOrNull { it.startsWith("fbk=") }?.removePrefix("fbk=")
        if (cookie == pin) return true
        val k = r.query["k"] ?: return false
        synchronized(this) {
            if (System.currentTimeMillis() < lockedUntil) return false
            if (k == pin) {
                failures = 0
                return true
            }
            if (++failures >= 10) {
                failures = 0
                lockedUntil = System.currentTimeMillis() + 60_000 // slow down PIN guessing
            }
        }
        return false
    }

    private fun handle(c: Socket) {
        c.soTimeout = 30_000
        // Send small replies at once (no Nagle delay) and write headers + body in one go.
        c.tcpNoDelay = true
        val input = BufferedInputStream(c.getInputStream(), 64 * 1024)
        val out = BufferedOutputStream(c.getOutputStream(), 64 * 1024)
        val r = readRequest(input) ?: return
        val ok = authorized(r)
        val cookie = if (ok && r.query["k"] == pin) "Set-Cookie: fbk=$pin; Path=/; HttpOnly; SameSite=Strict\r\n" else ""
        when {
            r.method == "GET" && (r.path == "/" || r.path == "/index.html") -> page(out, cookie)
            !ok -> json(out, 403, JSONObject().put("error", "pin"))
            r.method == "GET" && r.path == "/api/list" -> list(out, cookie)
            r.method == "GET" && r.path.startsWith("/dl/") -> download(out, r.path.removePrefix("/dl/"))
            r.method == "GET" && r.path == "/zip" -> zipAll(out)
            r.method == "POST" && r.path == "/up" -> upload(out, r)
            else -> json(out, 404, JSONObject().put("error", "not_found"))
        }
        out.flush()
    }

    private fun page(out: OutputStream, cookie: String) {
        val html = pageBytes ?: appCtx!!.assets.open("web/index.html").use { it.readBytes() }.also { pageBytes = it }
        out.write(
            ("HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: ${html.size}\r\n" +
                "Cache-Control: no-store\r\n${cookie}Connection: close\r\n\r\n").toByteArray(),
        )
        out.write(html)
    }

    private fun json(out: OutputStream, code: Int, body: JSONObject, cookie: String = "") {
        val bytes = body.toString().toByteArray()
        val reason = mapOf(200 to "OK", 403 to "Forbidden", 404 to "Not Found", 413 to "Too Large", 415 to "Unsupported", 500 to "Error")[code] ?: "OK"
        out.write(
            ("HTTP/1.1 $code $reason\r\nContent-Type: application/json\r\nContent-Length: ${bytes.size}\r\n" +
                "Cache-Control: no-store\r\n${cookie}Connection: close\r\n\r\n").toByteArray(),
        )
        out.write(bytes)
    }

    private fun list(out: OutputStream, cookie: String) {
        val files = JSONArray()
        shared.forEach { files.put(JSONObject().put("id", it.id).put("name", it.name).put("size", it.size)) }
        val body = JSONObject().put("files", files).put("zip", shared.count { Pro.webBlocked(it.name, it.size) == null }).put("phone", Prefs.deviceName).put("pro", Pro.isPro)
            .put("maxFree", Pro.FREE_WEB_MAX_BYTES).put("freeTypes", JSONArray(Pro.FREE_WEB_TYPES.toList()))
        json(out, 200, body, cookie)
    }

    private fun download(out: OutputStream, id: String) {
        val f = shared.firstOrNull { it.id == id } ?: return json(out, 404, JSONObject().put("error", "not_found"))
        Pro.webBlocked(f.name, f.size)?.let { return json(out, if (it == "size") 413 else 415, JSONObject().put("error", it)) }
        val input = appCtx!!.contentResolver.openInputStream(f.uri) ?: return json(out, 404, JSONObject().put("error", "gone"))
        val encoded = URLEncoder.encode(f.name, "UTF-8").replace("+", "%20")
        out.write(
            ("HTTP/1.1 200 OK\r\nContent-Type: ${FileTransfer.mimeFor(f.name)}\r\nContent-Length: ${f.size}\r\n" +
                "Content-Disposition: attachment; filename=\"file\"; filename*=UTF-8''$encoded\r\nConnection: close\r\n\r\n").toByteArray(),
        )
        input.use { it.copyTo(out, 256 * 1024) }
    }

    /** "Download all": every allowed file in one ZIP, streamed (no temp copy on the phone). */
    private fun zipAll(out: OutputStream) {
        val files = shared.filter { Pro.webBlocked(it.name, it.size) == null }
        if (files.isEmpty()) return json(out, 404, JSONObject().put("error", "empty"))
        val zipName = "Fanoos-Bridge-${Prefs.deviceName}.zip".replace(Regex("[\\\\/:*?\"<>|]"), "_")
        val encoded = URLEncoder.encode(zipName, "UTF-8").replace("+", "%20")
        out.write(
            ("HTTP/1.1 200 OK\r\nContent-Type: application/zip\r\n" +
                "Content-Disposition: attachment; filename=\"files.zip\"; filename*=UTF-8''$encoded\r\nConnection: close\r\n\r\n").toByteArray(),
        )
        val zip = ZipOutputStream(out)
        // Photos and videos are already compressed: storing is much faster on the phone.
        zip.setLevel(Deflater.NO_COMPRESSION)
        val used = HashSet<String>()
        for (f in files) {
            val input = runCatching { appCtx!!.contentResolver.openInputStream(f.uri) }.getOrNull() ?: continue
            var name = f.name
            var n = 1
            while (!used.add(name.lowercase())) {
                n++
                name = f.name.substringBeforeLast('.') + " ($n)" + (if (f.name.contains('.')) "." + f.name.substringAfterLast('.') else "")
            }
            zip.putNextEntry(ZipEntry(name))
            input.use { it.copyTo(zip, 256 * 1024) }
            zip.closeEntry()
        }
        zip.finish()
    }

    private fun upload(out: OutputStream, r: Req) {
        val name = r.query["name"].orEmpty().ifBlank { "file" }
        val length = r.headers["content-length"]?.toLongOrNull() ?: return json(out, 411, JSONObject().put("error", "length"))
        Pro.webBlocked(name, length)?.let { return json(out, if (it == "size") 413 else 415, JSONObject().put("error", it)) }
        val saved = FileTransfer.saveIncoming(appCtx!!, name, r.body, length)
        if (saved == null) return json(out, 500, JSONObject().put("error", "save"))
        _status.value = _status.value.copy(received = _status.value.received + 1)
        json(out, 200, JSONObject().put("ok", true))
    }
}
