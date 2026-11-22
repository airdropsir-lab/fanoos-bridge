package com.fanooslabs.bridge

import android.app.Application
import android.app.NotificationChannel
import android.app.NotificationManager

class BridgeApp : Application() {
    override fun onCreate() {
        super.onCreate()
        Prefs.init(this)
        Bridge.init(this)
        val nm = getSystemService(NotificationManager::class.java)
        nm.createNotificationChannel(
            NotificationChannel(CHANNEL_STATUS, getString(R.string.channel_status), NotificationManager.IMPORTANCE_LOW).apply {
                setShowBadge(false)
            },
        )
        nm.createNotificationChannel(
            NotificationChannel(CHANNEL_CLIPBOARD, getString(R.string.channel_clipboard), NotificationManager.IMPORTANCE_DEFAULT),
        )
    }

    companion object {
        const val CHANNEL_STATUS = "status"
        const val CHANNEL_CLIPBOARD = "clipboard"
    }
}
