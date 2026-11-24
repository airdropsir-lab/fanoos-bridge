package com.fanooslabs.bridge

import android.Manifest
import android.content.ContentUris
import android.content.Context
import android.content.pm.PackageManager
import android.os.Build
import android.provider.MediaStore
import androidx.core.content.ContextCompat
import java.util.concurrent.atomic.AtomicBoolean

/** Sends new photos to the PC automatically (saved in Downloads\Fanoos Bridge\Photos). */
object PhotoSync {
    private val busy = AtomicBoolean(false)

    val permission: String
        get() = if (Build.VERSION.SDK_INT >= 33) Manifest.permission.READ_MEDIA_IMAGES else Manifest.permission.READ_EXTERNAL_STORAGE

    fun hasPermission(ctx: Context) =
        ContextCompat.checkSelfPermission(ctx, permission) == PackageManager.PERMISSION_GRANTED

    /** Only photos taken after the option is turned on are sent. */
    fun markAllSeen(ctx: Context) {
        Prefs.lastPhotoId = newestId(ctx)
    }

    private fun newestId(ctx: Context): Long = runCatching {
        ctx.contentResolver.query(
            MediaStore.Images.Media.EXTERNAL_CONTENT_URI, arrayOf(MediaStore.Images.Media._ID),
            null, null, "${MediaStore.Images.Media._ID} DESC",
        )?.use { if (it.moveToFirst()) it.getLong(0) else 0L } ?: 0L
    }.getOrDefault(0L)

    /** Sends photos newer than the last one sent (at most 50 per run). */
    suspend fun syncNew(ctx: Context) {
        if (!Prefs.photoSync || !hasPermission(ctx) || !Bridge.isConnected) return
        if (!busy.compareAndSet(false, true)) return
        try {
            val ids = mutableListOf<Long>()
            ctx.contentResolver.query(
                MediaStore.Images.Media.EXTERNAL_CONTENT_URI, arrayOf(MediaStore.Images.Media._ID),
                "${MediaStore.Images.Media._ID} > ?", arrayOf(Prefs.lastPhotoId.toString()),
                "${MediaStore.Images.Media._ID} ASC",
            )?.use { c -> while (c.moveToNext() && ids.size < 50) ids.add(c.getLong(0)) }
            for (id in ids) {
                if (!Bridge.isConnected) break
                val uri = ContentUris.withAppendedId(MediaStore.Images.Media.EXTERNAL_CONTENT_URI, id)
                val file = FileTransfer.open(ctx, uri)
                if (file != null && !FileTransfer.send(ctx, file, folder = "Photos")) break
                Prefs.lastPhotoId = id
            }
        } finally {
            busy.set(false)
        }
    }
}
