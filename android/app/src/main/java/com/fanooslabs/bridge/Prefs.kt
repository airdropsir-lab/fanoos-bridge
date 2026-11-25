package com.fanooslabs.bridge

import android.content.Context
import android.content.SharedPreferences
import android.os.Build
import android.provider.Settings
import java.util.UUID

/** Pairing data and user options. */
object Prefs {
    private lateinit var sp: SharedPreferences
    private lateinit var appContext: Context

    fun init(ctx: Context) {
        appContext = ctx.applicationContext
        sp = ctx.getSharedPreferences("bridge", Context.MODE_PRIVATE)
        if (sp.getString("deviceId", null) == null) {
            sp.edit().putString("deviceId", UUID.randomUUID().toString()).apply()
        }
    }

    val deviceId: String get() = sp.getString("deviceId", "")!!

    val deviceName: String
        get() = Settings.Global.getString(appContext.contentResolver, "device_name")
            ?.takeIf { it.isNotBlank() }
            ?: "${Build.MANUFACTURER.replaceFirstChar { it.uppercase() }} ${Build.MODEL}"

    var secret: String?
        get() = sp.getString("secret", null)
        set(v) = sp.edit().putString("secret", v).apply()
    var pcName: String
        get() = sp.getString("pcName", "") ?: ""
        set(v) = sp.edit().putString("pcName", v).apply()
    var pcId: String
        get() = sp.getString("pcId", "") ?: ""
        set(v) = sp.edit().putString("pcId", v).apply()
    var fingerprint: String
        get() = sp.getString("fp", "") ?: ""
        set(v) = sp.edit().putString("fp", v).apply()
    var hosts: List<String>
        get() = (sp.getString("hosts", "") ?: "").split(',').filter { it.isNotBlank() }
        set(v) = sp.edit().putString("hosts", v.distinct().joinToString(",")).apply()
    var port: Int
        get() = sp.getInt("port", 47821)
        set(v) = sp.edit().putInt("port", v).apply()

    var forwardNotifications: Boolean
        get() = sp.getBoolean("forwardNotifs", true)
        set(v) = sp.edit().putBoolean("forwardNotifs", v).apply()
    var clipboardSync: Boolean
        get() = sp.getBoolean("clipSync", true)
        set(v) = sp.edit().putBoolean("clipSync", v).apply()

    /** Date of the newest SMS already sent to the PC. */
    var photoSync: Boolean
        get() = sp.getBoolean("photoSync", false)
        set(v) = sp.edit().putBoolean("photoSync", v).apply()

    /** MediaStore id of the newest photo already sent to the PC. */
    var lastPhotoId: Long
        get() = sp.getLong("lastPhotoId", 0L)
        set(v) = sp.edit().putLong("lastPhotoId", v).apply()

    /** Screen sharing: keep the phone screen on (it stops the picture when it turns off). */
    var keepScreenOn: Boolean
        get() = sp.getBoolean("keepScreenOn", true)
        set(v) = sp.edit().putBoolean("keepScreenOn", v).apply()

    /** Screen sharing: keep Android's permission so the PC can start again without asking. */
    var keepMirrorPermission: Boolean
        get() = sp.getBoolean("keepMirrorPerm", true)
        set(v) = sp.edit().putBoolean("keepMirrorPerm", v).apply()

    /** Screen sharing: dim the phone's own screen (needs remote control turned on). */
    var dimWhileMirroring: Boolean
        get() = sp.getBoolean("dimMirror", false)
        set(v) = sp.edit().putBoolean("dimMirror", v).apply()

    /** Screen sharing: play the phone's sound (videos, music) on the PC. */
    var mirrorAudio: Boolean
        get() = sp.getBoolean("mirrorAudio", false)
        set(v) = sp.edit().putBoolean("mirrorAudio", v).apply()

    var proUnlocked: Boolean
        get() = sp.getBoolean("pro", false)
        set(v) = sp.edit().putBoolean("pro", v).apply()

    var lastSmsDate: Long
        get() = sp.getLong("lastSmsDate", 0L)
        set(v) = sp.edit().putLong("lastSmsDate", v).apply()

    val isPaired: Boolean get() = !secret.isNullOrEmpty() && fingerprint.isNotEmpty()

    fun clearPairing() {
        sp.edit().remove("secret").remove("pcName").remove("pcId").remove("fp").remove("hosts").remove("lastSmsDate").apply()
    }

    /** Remembers the address that worked so it is tried first next time. */
    fun rememberHost(host: String) {
        hosts = listOf(host) + hosts.filter { it != host }
    }
}
