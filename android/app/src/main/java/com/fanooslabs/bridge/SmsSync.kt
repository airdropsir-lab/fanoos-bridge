package com.fanooslabs.bridge

import android.Manifest
import android.content.Context
import android.content.pm.PackageManager
import android.net.Uri
import android.provider.ContactsContract
import android.provider.Telephony
import androidx.core.content.ContextCompat
import org.json.JSONArray
import org.json.JSONObject

/** Sends SMS history to the PC (read-only). Needs the READ_SMS permission. */
object SmsSync {
    private const val BATCH = 100
    private val names = HashMap<String, String>()

    fun hasPermission(ctx: Context) =
        ContextCompat.checkSelfPermission(ctx, Manifest.permission.READ_SMS) == PackageManager.PERMISSION_GRANTED

    private fun hasContacts(ctx: Context) =
        ContextCompat.checkSelfPermission(ctx, Manifest.permission.READ_CONTACTS) == PackageManager.PERMISSION_GRANTED

    /** Messages newer than the last ones we sent (first time: the latest 500). */
    @Synchronized
    fun sendNew(ctx: Context) {
        val since = Prefs.lastSmsDate
        send(ctx, since, if (since == 0L) 500 else 2000)
    }

    /** The latest [limit] messages, whether sent before or not (PC asked for a full sync). */
    @Synchronized
    fun sendRecent(ctx: Context, limit: Int) = send(ctx, 0L, limit.coerceIn(1, 5000))

    private fun send(ctx: Context, since: Long, limit: Int) {
        if (!hasPermission(ctx) || !Bridge.isConnected) return
        val proj = arrayOf(
            Telephony.Sms._ID, Telephony.Sms.THREAD_ID, Telephony.Sms.ADDRESS,
            Telephony.Sms.BODY, Telephony.Sms.DATE, Telephony.Sms.TYPE,
        )
        val cursor = runCatching {
            ctx.contentResolver.query(
                Telephony.Sms.CONTENT_URI, proj, "${Telephony.Sms.DATE} > ?", arrayOf(since.toString()),
                "${Telephony.Sms.DATE} DESC",
            )
        }.getOrNull() ?: return

        val withNames = hasContacts(ctx)
        var batch = JSONArray()
        var count = 0
        var newest = since
        var ok = true
        cursor.use { c ->
            while (c.moveToNext() && count < limit) {
                val type = c.getInt(5)
                if (type != Telephony.Sms.MESSAGE_TYPE_INBOX && type != Telephony.Sms.MESSAGE_TYPE_SENT) continue
                val address = c.getString(2).orEmpty()
                val date = c.getLong(4)
                newest = maxOf(newest, date)
                batch.put(
                    JSONObject()
                        .put("id", c.getLong(0))
                        .put("thread", c.getLong(1))
                        .put("address", address)
                        .put("name", if (withNames) contactName(ctx, address) else "")
                        .put("body", c.getString(3).orEmpty().take(4000))
                        .put("date", date)
                        .put("kind", type),
                )
                count++
                if (batch.length() >= BATCH) {
                    ok = ok && flush(batch, false)
                    batch = JSONArray()
                }
            }
        }
        ok = ok && flush(batch, true)
        if (ok && newest > Prefs.lastSmsDate) Prefs.lastSmsDate = newest
    }

    private fun flush(items: JSONArray, done: Boolean): Boolean {
        if (items.length() == 0 && !done) return true
        return Bridge.send(JSONObject().put("type", "sms_batch").put("items", items).put("done", done))
    }

    private fun contactName(ctx: Context, address: String): String {
        if (address.isBlank()) return ""
        names[address]?.let { return it }
        val name = runCatching {
            val uri = Uri.withAppendedPath(ContactsContract.PhoneLookup.CONTENT_FILTER_URI, Uri.encode(address))
            ctx.contentResolver.query(uri, arrayOf(ContactsContract.PhoneLookup.DISPLAY_NAME), null, null, null)?.use {
                if (it.moveToFirst()) it.getString(0) else null
            }
        }.getOrNull().orEmpty()
        names[address] = name
        return name
    }
}
