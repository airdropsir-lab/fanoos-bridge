package com.fanooslabs.bridge

import android.app.Notification
import android.content.pm.PackageManager
import android.graphics.Bitmap
import android.service.notification.NotificationListenerService
import android.service.notification.StatusBarNotification
import android.util.Base64
import androidx.core.graphics.drawable.toBitmap
import org.json.JSONObject
import java.io.ByteArrayOutputStream

/** Forwards phone notifications to the PC. Needs "Notification access" from the user. */
class NotifListener : NotificationListenerService() {
    private val appNames = HashMap<String, String>()
    private val icons = HashMap<String, String?>()

    override fun onListenerConnected() {
        instance = this
        // May be refused when started from the background on newer Android; the app/boot start it too.
        runCatching { BridgeService.start(this) }
    }

    override fun onListenerDisconnected() {
        if (instance === this) instance = null
    }

    override fun onNotificationPosted(sbn: StatusBarNotification) = forward(sbn, queue = true)

    /** Re-sends notifications that are still on the phone (the PC ignores ones it already has). */
    fun sendActive() {
        val list = runCatching { activeNotifications }.getOrNull() ?: return
        list.sortedBy { it.postTime }.forEach { forward(it, queue = false) }
    }

    private fun forward(sbn: StatusBarNotification, queue: Boolean) {
        if (!Prefs.forwardNotifications || !Prefs.isPaired) return
        if (sbn.packageName == packageName) return
        val n = sbn.notification
        if (n.flags and Notification.FLAG_ONGOING_EVENT != 0) return
        if (n.flags and Notification.FLAG_GROUP_SUMMARY != 0) return
        if (n.category == Notification.CATEGORY_TRANSPORT || n.category == Notification.CATEGORY_PROGRESS) return

        val ex = n.extras
        val title = ex.getCharSequence(Notification.EXTRA_TITLE)?.toString().orEmpty()
        val text = (ex.getCharSequence(Notification.EXTRA_BIG_TEXT) ?: ex.getCharSequence(Notification.EXTRA_TEXT))
            ?.toString().orEmpty()
        val sub = ex.getCharSequence(Notification.EXTRA_SUB_TEXT)?.toString().orEmpty()
        if (title.isBlank() && text.isBlank()) return

        val json = JSONObject()
            .put("type", "notification")
            .put("key", sbn.key)
            .put("pkg", sbn.packageName)
            .put("appName", appName(sbn.packageName))
            .put("title", title.take(300))
            .put("text", text.take(4000))
            .put("subText", sub.take(200))
            .put("time", sbn.postTime)
        icon(sbn.packageName)?.let { json.put("icon", it) }
        Bridge.send(json, queueIfOffline = queue)
    }

    override fun onNotificationRemoved(sbn: StatusBarNotification) {
        if (!Prefs.isPaired || sbn.packageName == packageName) return
        Bridge.send(JSONObject().put("type", "notification_removed").put("key", sbn.key))
    }

    companion object {
        @Volatile var instance: NotifListener? = null
    }

    private fun appName(pkg: String): String = appNames.getOrPut(pkg) {
        try {
            packageManager.getApplicationLabel(packageManager.getApplicationInfo(pkg, 0)).toString()
        } catch (e: PackageManager.NameNotFoundException) {
            pkg
        }
    }

    private fun icon(pkg: String): String? = icons.getOrPut(pkg) {
        try {
            val bmp = packageManager.getApplicationIcon(pkg).toBitmap(64, 64, Bitmap.Config.ARGB_8888)
            val out = ByteArrayOutputStream()
            bmp.compress(Bitmap.CompressFormat.PNG, 100, out)
            Base64.encodeToString(out.toByteArray(), Base64.NO_WRAP)
        } catch (e: Exception) {
            null
        }
    }
}
