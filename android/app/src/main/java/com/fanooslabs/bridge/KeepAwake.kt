package com.fanooslabs.bridge

import android.content.Context
import android.graphics.PixelFormat
import android.os.PowerManager
import android.view.Gravity
import android.view.View
import android.view.WindowManager

/**
 * Keeps the phone screen on while it is shown on the PC (when the screen turns off,
 * Android stops sending the picture). Optionally dims the phone's own backlight: the
 * picture on the PC stays at full brightness because dimming does not change the pixels.
 */
object KeepAwake {
    private var wake: PowerManager.WakeLock? = null
    private var overlay: View? = null

    @Suppress("DEPRECATION")
    fun on(ctx: Context) {
        if (!Prefs.keepScreenOn) return
        if (wake == null) {
            val pm = ctx.getSystemService(PowerManager::class.java)
            wake = runCatching {
                pm.newWakeLock(
                    PowerManager.SCREEN_BRIGHT_WAKE_LOCK or PowerManager.ACQUIRE_CAUSES_WAKEUP,
                    "fanoos:mirror",
                ).apply {
                    setReferenceCounted(false)
                    acquire(4 * 60 * 60 * 1000L)
                }
            }.getOrNull()
        }
        showOverlay()
    }

    /** Called when the remote-control service connects while sharing is already running. */
    fun refresh() {
        overlay = null // any earlier overlay went away with the old service
        if (wake != null) showOverlay()
    }

    fun off() {
        wake?.runCatching { if (isHeld) release() }
        wake = null
        hideOverlay()
    }

    /**
     * A 1-pixel invisible window from the accessibility service: the most reliable way to
     * keep the screen on across phone brands, and the only way to dim it without root.
     */
    private fun showOverlay() {
        val svc = ControlService.instance ?: return
        if (overlay != null) return
        val wm = svc.getSystemService(WindowManager::class.java)
        val v = View(svc)
        val lp = WindowManager.LayoutParams(
            1, 1,
            WindowManager.LayoutParams.TYPE_ACCESSIBILITY_OVERLAY,
            WindowManager.LayoutParams.FLAG_NOT_FOCUSABLE or
                WindowManager.LayoutParams.FLAG_NOT_TOUCHABLE or
                WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON,
            PixelFormat.TRANSPARENT,
        ).apply {
            gravity = Gravity.TOP or Gravity.START
            if (Prefs.dimWhileMirroring) screenBrightness = 0.01f
        }
        if (runCatching { wm.addView(v, lp) }.isSuccess) overlay = v
    }

    private fun hideOverlay() {
        val v = overlay ?: return
        overlay = null
        runCatching { v.context.getSystemService(WindowManager::class.java).removeView(v) }
    }
}
