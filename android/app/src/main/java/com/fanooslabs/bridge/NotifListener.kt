package com.fanooslabs.bridge

import android.app.Notification
import android.app.RemoteInput
import android.content.Intent
import android.os.Bundle
import android.content.pm.PackageManager
import android.graphics.Bitmap
import android.service.notification.NotificationListenerService
import android.service.notification.StatusBarNotification
import android.util.Base64
import androidx.core.graphics.drawable.toBitmap
import org.json.JSONObject
import java.io.ByteArrayOutputStream
import java.util.concurrent.ConcurrentHashMap

/** Forwards phone notifications to the PC. Needs "Notification access" from the user. */
class NotifListener : NotificationListenerService() {
    private val appNames = HashMap<String, String>()
    private val icons = HashMap<String, String?>()

    /** Direct-reply actions of notifications still on the phone, by notification key. */
    private val replyActions = ConcurrentHashMap<String, Notification.Action>()

    override fun onListenerConnected() {
        instance = this
        MediaWatch.start(this)
        // May be refused when started from the background on newer Android; the app/boot start it too.
        runCatching { BridgeService.start(this) }
    }

    override fun onListenerDisconnected() {
        if (instance === this) instance = null
        MediaWatch.stop()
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
        val reply = replyAction(n)
        if (reply != null) replyActions[sbn.key] = reply else replyActions.remove(sbn.key)
        json.put("canReply", reply != null)
        Bridge.send(json, queueIfOffline = queue)
    }

    private fun replyAction(n: Notification): Notification.Action? {
        fun ok(a: Notification.Action) = a.remoteInputs?.any { it.allowFreeFormInput } == true
        return n.actions?.firstOrNull { ok(it) }
            ?: Notification.WearableExtender(n).actions.firstOrNull { ok(it) }
    }

    /** Answers a notification from the PC through the app's own reply action. */
    fun reply(key: String, text: String): Boolean {
        val action = replyActions[key] ?: return false
        val inputs = action.remoteInputs ?: return false
        val results = Bundle().apply { inputs.forEach { putCharSequence(it.resultKey, text) } }
        val intent = Intent().addFlags(Intent.FLAG_RECEIVER_FOREGROUND)
        RemoteInput.addResultsToIntent(inputs, intent, results)
        return runCatching { action.actionIntent.send(this, 0, intent) }.isSuccess
    }

    override fun onNotificationRemoved(sbn: StatusBarNotification) {
        replyActions.remove(sbn.key)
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
