package com.fanooslabs.bridge

import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.ContentValues
import android.content.Context
import android.content.Intent
import android.net.Uri
import android.os.Build
import android.os.Environment
import android.provider.MediaStore
import android.provider.OpenableColumns
import android.util.Base64
import android.webkit.MimeTypeMap
import androidx.core.app.NotificationCompat
import androidx.core.app.NotificationManagerCompat
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.withTimeoutOrNull
import org.json.JSONObject
import java.io.File
import java.io.InputStream
import java.io.OutputStream
import java.util.UUID
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.atomic.AtomicInteger

/**
 * File transfer with the PC (see PROTOCOL.md): offer, base64 chunks with acks (window of 8), done.
 * Received files go to Downloads/Fanoos Bridge.
 */
object FileTransfer {
    private const val CHUNK = 128 * 1024
    private const val WINDOW = 8
    private const val CHANNEL = "files"
    private val notifIds = AtomicInteger(100)

    private class Incoming(
        val name: String,
        val mime: String,
        val size: Long,
        val uri: Uri?,
        val file: File?,
        val out: OutputStream,
        val notifId: Int,
    ) {
        var got = 0L
        var next = 0L
        var lastPct = -1
    }

    class Outgoing(val name: String, val size: Long, val input: InputStream)

    private val incoming = ConcurrentHashMap<String, Incoming>()
    private val acks = ConcurrentHashMap<String, Channel<Long>>()

    // ---------------------------------------------------------------- receiving

    fun onOffer(ctx: Context, m: JSONObject) {
        val id = m.optString("id")
        val name = safeName(m.optString("name"))
        val size = m.optLong("size")
        val mime = m.optString("mime").ifBlank { mimeOf(name) }
        val created = runCatching { create(ctx, name, mime) }.getOrNull()
        if (created == null) {
            send(JSONObject().put("type", "file_cancel").put("id", id))
            return
        }
        val inc = Incoming(name, mime, size, created.first, created.second, created.third, notifIds.incrementAndGet())
        incoming[id] = inc
        notify(ctx, inc.notifId, ctx.getString(R.string.file_receiving, name), 0, ongoing = true)
    }

    fun onChunk(ctx: Context, m: JSONObject) {
        val id = m.optString("id")
        val inc = incoming[id] ?: return
        val seq = m.optLong("seq")
        val ok = seq == inc.next && runCatching {
            val bytes = Base64.decode(m.optString("data"), Base64.NO_WRAP)
            inc.out.write(bytes)
            inc.got += bytes.size
        }.isSuccess
        if (!ok) {
            abort(ctx, id)
            send(JSONObject().put("type", "file_cancel").put("id", id))
            return
        }
        inc.next++
        send(JSONObject().put("type", "file_ack").put("id", id).put("seq", seq))
        val pct = if (inc.size > 0) (inc.got * 100 / inc.size).toInt() else 100
        if (pct / 5 != inc.lastPct / 5) {
            inc.lastPct = pct
            notify(ctx, inc.notifId, ctx.getString(R.string.file_receiving, inc.name), pct, ongoing = true)
        }
    }

    fun onDone(ctx: Context, id: String) {
        val inc = incoming.remove(id) ?: return
        runCatching { inc.out.close() }
        if (inc.got != inc.size) {
            cleanup(ctx, inc)
            log(ctx, inc.name, inc.size, incoming = true, ok = false)
            notify(ctx, inc.notifId, ctx.getString(R.string.file_failed, inc.name), -1, ongoing = false)
            return
        }
        log(ctx, inc.name, inc.size, incoming = true, ok = true, uri = inc.uri?.toString().orEmpty(), mime = inc.mime)
        if (inc.uri != null && Build.VERSION.SDK_INT >= 29) {
            runCatching {
                ctx.contentResolver.update(
                    inc.uri,
                    ContentValues().apply { put(MediaStore.MediaColumns.IS_PENDING, 0) },
                    null,
                    null,
                )
            }
        }
        val open = inc.uri?.let { uri ->
            PendingIntent.getActivity(
                ctx, inc.notifId,
                Intent(Intent.ACTION_VIEW).setDataAndType(uri, inc.mime)
                    .addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION or Intent.FLAG_ACTIVITY_NEW_TASK),
                PendingIntent.FLAG_IMMUTABLE,
            )
        }
        notify(ctx, inc.notifId, ctx.getString(R.string.file_received, inc.name), -1, ongoing = false, open = open)
    }

    fun onCancel(ctx: Context, id: String) {
        acks.remove(id)?.close()
        abort(ctx, id)
    }

    fun onAck(id: String, seq: Long) {
        acks[id]?.trySend(seq)
    }

    /** The connection dropped: unfinished transfers can't continue. */
    fun onDisconnected(ctx: Context) {
        incoming.keys.toList().forEach { abort(ctx, it) }
        acks.values.forEach { it.close() }
        acks.clear()
    }

    private fun abort(ctx: Context, id: String) {
        val inc = incoming.remove(id) ?: return
        runCatching { inc.out.close() }
        cleanup(ctx, inc)
        log(ctx, inc.name, inc.size, incoming = true, ok = false)
        notify(ctx, inc.notifId, ctx.getString(R.string.file_failed, inc.name), -1, ongoing = false)
    }

    private fun log(ctx: Context, name: String, size: Long, incoming: Boolean, ok: Boolean, uri: String = "", mime: String = "") =
        TransferLog.add(ctx, TransferLog.Entry(name, size, incoming, ok, System.currentTimeMillis(), uri, mime))

    private fun cleanup(ctx: Context, inc: Incoming) {
        inc.uri?.let { runCatching { ctx.contentResolver.delete(it, null, null) } }
        inc.file?.delete()
    }

    /** Downloads/Fanoos Bridge (Android 10+), or the app's own download folder on older phones. */
    private fun create(ctx: Context, name: String, mime: String): Triple<Uri?, File?, OutputStream>? {
        if (Build.VERSION.SDK_INT >= 29) {
            val values = ContentValues().apply {
                put(MediaStore.MediaColumns.DISPLAY_NAME, name)
                put(MediaStore.MediaColumns.MIME_TYPE, mime)
                put(MediaStore.MediaColumns.RELATIVE_PATH, Environment.DIRECTORY_DOWNLOADS + "/Fanoos Bridge")
                put(MediaStore.MediaColumns.IS_PENDING, 1)
            }
            val uri = ctx.contentResolver.insert(MediaStore.Downloads.EXTERNAL_CONTENT_URI, values) ?: return null
            val out = ctx.contentResolver.openOutputStream(uri) ?: return null
            return Triple(uri, null, out.buffered(256 * 1024))
        }
        val dir = File(ctx.getExternalFilesDir(Environment.DIRECTORY_DOWNLOADS), "Fanoos Bridge").apply { mkdirs() }
        var f = File(dir, name)
        var n = 1
        while (f.exists()) f = File(dir, name.substringBeforeLast('.', name) + " (${n++})" +
            (if (name.contains('.')) "." + name.substringAfterLast('.') else ""))
        return Triple(null, f, f.outputStream().buffered(256 * 1024))
    }

    /** Saves a stream (e.g. a browser upload) into Downloads/Fanoos Bridge. Returns the saved URI text. */
    fun saveIncoming(ctx: Context, rawName: String, input: InputStream, length: Long): String? {
        val name = safeName(rawName)
        val mime = mimeOf(name)
        val created = runCatching { create(ctx, name, mime) }.getOrNull() ?: return null
        val (uri, file, out) = created
        var copied = 0L
        val ok = runCatching {
            out.use { o ->
                val buf = ByteArray(256 * 1024)
                while (copied < length) {
                    val n = input.read(buf, 0, minOf(buf.size.toLong(), length - copied).toInt())
                    if (n < 0) break
                    o.write(buf, 0, n)
                    copied += n
                }
            }
            copied == length
        }.getOrDefault(false)
        if (!ok) {
            uri?.let { runCatching { ctx.contentResolver.delete(it, null, null) } }
            file?.delete()
            log(ctx, name, length, incoming = true, ok = false)
            return null
        }
        if (uri != null && Build.VERSION.SDK_INT >= 29) {
            runCatching {
                ctx.contentResolver.update(uri, ContentValues().apply { put(MediaStore.MediaColumns.IS_PENDING, 0) }, null, null)
            }
        }
        log(ctx, name, length, incoming = true, ok = true, uri = uri?.toString().orEmpty(), mime = mime)
        return uri?.toString() ?: file?.absolutePath
    }

    fun mimeFor(name: String) = mimeOf(name)

    // ---------------------------------------------------------------- sending

    /** Opens the shared files right away (the share permission ends with the share screen). */
    fun open(ctx: Context, uri: Uri): Outgoing? = runCatching {
        var name = "file"
        var size = -1L
        ctx.contentResolver.query(uri, arrayOf(OpenableColumns.DISPLAY_NAME, OpenableColumns.SIZE), null, null, null)
            ?.use { c ->
                if (c.moveToFirst()) {
                    c.getString(0)?.let { name = it }
                    if (!c.isNull(1)) size = c.getLong(1)
                }
            }
        if (size < 0) size = ctx.contentResolver.openAssetFileDescriptor(uri, "r")?.use { it.length } ?: -1
        val input = ctx.contentResolver.openInputStream(uri) ?: return null
        if (size < 0) return null
        Outgoing(safeName(name), size, input)
    }.getOrNull()

    suspend fun send(ctx: Context, file: Outgoing, folder: String = ""): Boolean {
        val id = UUID.randomUUID().toString()
        val notifId = notifIds.incrementAndGet()
        val ch = Channel<Long>(Channel.UNLIMITED)
        acks[id] = ch
        val ok = try {
            stream(ctx, id, file, ch, notifId, folder)
        } catch (e: Exception) {
            false
        } finally {
            acks.remove(id)
            runCatching { file.input.close() }
        }
        if (!ok) send(JSONObject().put("type", "file_cancel").put("id", id))
        log(ctx, file.name, file.size, incoming = false, ok = ok)
        notify(
            ctx, notifId,
            ctx.getString(if (ok) R.string.file_sent else R.string.file_failed, file.name),
            -1, ongoing = false,
        )
        return ok
    }

    private suspend fun stream(
        ctx: Context,
        id: String,
        f: Outgoing,
        acks: Channel<Long>,
        notifId: Int,
        folder: String,
    ): Boolean {
        val offer = JSONObject().put("type", "file_offer").put("id", id).put("name", f.name)
            .put("size", f.size).put("mime", mimeOf(f.name))
        if (folder.isNotEmpty()) offer.put("folder", folder)
        if (!send(offer)) return false
        notify(ctx, notifId, ctx.getString(R.string.file_sending, f.name), 0, ongoing = true)
        val buf = ByteArray(CHUNK)
        var seq = 0L
        var acked = 0L
        var sent = 0L
        var eof = f.size == 0L
        var lastPct = 0
        while (true) {
            while (!eof && seq - acked < WINDOW) {
                var filled = 0
                while (filled < CHUNK) {
                    val n = f.input.read(buf, filled, CHUNK - filled)
                    if (n < 0) break
                    filled += n
                }
                if (filled == 0) {
                    eof = true
                    break
                }
                val data = Base64.encodeToString(buf, 0, filled, Base64.NO_WRAP)
                if (!send(JSONObject().put("type", "file_chunk").put("id", id).put("seq", seq).put("data", data))) {
                    return false
                }
                seq++
                sent += filled
                if (filled < CHUNK) eof = true
            }
            if (eof && acked == seq) break
            val s = withTimeoutOrNull(45_000) { acks.receive() } ?: return false
            acked = maxOf(acked, s + 1)
            val pct = if (f.size > 0) (minOf(acked * CHUNK, sent) * 100 / f.size).toInt() else 100
            if (pct / 5 != lastPct / 5) {
                lastPct = pct
                notify(ctx, notifId, ctx.getString(R.string.file_sending, f.name), pct, ongoing = true)
            }
        }
        return send(JSONObject().put("type", "file_done").put("id", id))
    }

    // ---------------------------------------------------------------- helpers

    private fun send(json: JSONObject) = Bridge.send(json)

    fun safeName(name: String): String {
        val base = name.substringAfterLast('/').substringAfterLast('\\')
            .map { if ("<>:\"|?*".contains(it) || it.isISOControl()) '_' else it }.joinToString("")
            .trim().trim('.').take(150)
        return base.ifEmpty { "file" }
    }

    private fun mimeOf(name: String): String =
        MimeTypeMap.getSingleton().getMimeTypeFromExtension(name.substringAfterLast('.', "").lowercase())
            ?: "application/octet-stream"

    private fun notify(ctx: Context, id: Int, title: String, pct: Int, ongoing: Boolean, open: PendingIntent? = null) {
        val nm = ctx.getSystemService(NotificationManager::class.java)
        if (Build.VERSION.SDK_INT >= 26 && nm.getNotificationChannel(CHANNEL) == null) {
            nm.createNotificationChannel(
                NotificationChannel(CHANNEL, ctx.getString(R.string.channel_files), NotificationManager.IMPORTANCE_LOW),
            )
        }
        val b = NotificationCompat.Builder(ctx, CHANNEL)
            .setSmallIcon(R.drawable.ic_stat)
            .setContentTitle(title)
            .setOngoing(ongoing)
            .setOnlyAlertOnce(true)
            .setAutoCancel(!ongoing)
        if (pct >= 0) b.setProgress(100, pct, false)
        if (open != null) b.setContentIntent(open).setContentText(ctx.getString(R.string.file_tap_to_open))
        runCatching { NotificationManagerCompat.from(ctx).notify(id, b.build()) }
    }
}
