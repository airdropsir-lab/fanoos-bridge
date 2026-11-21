package com.fanooslabs.bridge

import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent

/** Reconnects to the PC after a reboot or an app update. */
class BootReceiver : BroadcastReceiver() {
    override fun onReceive(context: Context, intent: Intent) {
        when (intent.action) {
            Intent.ACTION_BOOT_COMPLETED, Intent.ACTION_MY_PACKAGE_REPLACED -> runCatching { BridgeService.start(context) }
        }
    }
}
