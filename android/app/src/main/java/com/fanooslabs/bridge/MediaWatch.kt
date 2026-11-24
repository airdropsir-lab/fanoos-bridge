package com.fanooslabs.bridge

import android.content.ComponentName
import android.content.Context
import android.media.MediaMetadata
import android.media.session.MediaController
import android.media.session.MediaSessionManager
import android.media.session.PlaybackState
import org.json.JSONObject

/**
 * Tells the PC what is playing on the phone and handles play/pause/next/previous.
 * Uses the notification-access permission the app already has.
 */
object MediaWatch {
    private var manager: MediaSessionManager? = null
    private var controller: MediaController? = null
    private var appCtx: Context? = null
    private var last = ""

    private val callback = object : MediaController.Callback() {
        override fun onPlaybackStateChanged(state: PlaybackState?) = sendCurrent()
        override fun onMetadataChanged(metadata: MediaMetadata?) = sendCurrent()
        override fun onSessionDestroyed() = pick(manager?.let { activeSessions(it) }.orEmpty())
    }

    private val sessionsListener = MediaSessionManager.OnActiveSessionsChangedListener { list -> pick(list.orEmpty()) }

    private fun component(ctx: Context) = ComponentName(ctx, NotifListener::class.java)

    private fun activeSessions(m: MediaSessionManager): List<MediaController> =
        runCatching { m.getActiveSessions(component(appCtx!!)) }.getOrDefault(emptyList())

    fun start(ctx: Context) {
        if (manager != null) return
        appCtx = ctx.applicationContext
        val m = ctx.getSystemService(MediaSessionManager::class.java) ?: return
        runCatching { m.addOnActiveSessionsChangedListener(sessionsListener, component(ctx)) }.onFailure { return }
        manager = m
        pick(activeSessions(m))
    }

    fun stop() {
        manager?.runCatching { removeOnActiveSessionsChangedListener(sessionsListener) }
        controller?.unregisterCallback(callback)
        controller = null
        manager = null
    }

    /** Prefer the session that is playing; otherwise the most recent one. */
    private fun pick(list: List<MediaController>) {
        val best = list.firstOrNull { it.playbackState?.state == PlaybackState.STATE_PLAYING } ?: list.firstOrNull()
        if (best?.sessionToken != controller?.sessionToken) {
            controller?.unregisterCallback(callback)
            controller = best
            best?.registerCallback(callback)
        }
        sendCurrent()
    }

    fun sendCurrent(force: Boolean = false) {
        val c = controller
        val json = JSONObject().put("type", "media")
        if (c == null) {
            json.put("active", false)
        } else {
            val meta = c.metadata
            val state = c.playbackState?.state
            val app = runCatching {
                val pm = appCtx!!.packageManager
                pm.getApplicationLabel(pm.getApplicationInfo(c.packageName, 0)).toString()
            }.getOrDefault(c.packageName)
            json.put("active", meta != null || state != null)
                .put("playing", state == PlaybackState.STATE_PLAYING || state == PlaybackState.STATE_BUFFERING)
                .put("app", app)
                .put("title", meta?.getString(MediaMetadata.METADATA_KEY_TITLE).orEmpty())
                .put("artist", meta?.getString(MediaMetadata.METADATA_KEY_ARTIST).orEmpty())
        }
        val s = json.toString()
        if (!force && s == last) return
        last = s
        Bridge.send(json)
    }

    fun command(action: String) {
        val t = controller?.transportControls ?: return
        when (action) {
            "toggle" -> if (controller?.playbackState?.state == PlaybackState.STATE_PLAYING) t.pause() else t.play()
            "next" -> t.skipToNext()
            "previous" -> t.skipToPrevious()
        }
    }
}
