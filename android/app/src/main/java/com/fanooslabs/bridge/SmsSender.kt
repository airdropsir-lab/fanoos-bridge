package com.fanooslabs.bridge

import android.Manifest
import android.content.Context
import android.content.pm.PackageManager
import android.os.Build
import android.telephony.SmsManager
import androidx.core.content.ContextCompat
import org.json.JSONObject

/** Sends SMS that the user writes on the PC. Needs the SEND_SMS permission. */
object SmsSender {
    fun hasPermission(ctx: Context) =
        ContextCompat.checkSelfPermission(ctx, Manifest.permission.SEND_SMS) == PackageManager.PERMISSION_GRANTED

    fun send(ctx: Context, id: String, to: String, text: String) {
        val error = when {
            !hasPermission(ctx) -> "no_permission"
            to.isBlank() || text.isBlank() -> "empty"
            else -> runCatching {
                val sm = if (Build.VERSION.SDK_INT >= 31) {
                    ctx.getSystemService(SmsManager::class.java)
                } else {
                    @Suppress("DEPRECATION")
                    SmsManager.getDefault()
                }
                // Android stores messages sent by other apps in the SMS database itself,
                // so the sent message reaches the PC through the normal SMS sync.
                sm.sendMultipartTextMessage(to.trim(), null, sm.divideMessage(text), null, null)
            }.exceptionOrNull()?.let { it.javaClass.simpleName + ": " + (it.message ?: "") }
        }
        Bridge.send(
            JSONObject().put("type", "sms_sent").put("id", id).put("ok", error == null).put("error", error ?: ""),
        )
    }
}
