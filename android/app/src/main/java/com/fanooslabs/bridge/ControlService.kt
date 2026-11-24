package com.fanooslabs.bridge

import android.accessibilityservice.AccessibilityService
import android.accessibilityservice.GestureDescription
import android.content.ComponentName
import android.content.Context
import android.graphics.Path
import android.os.Build
import android.os.Bundle
import android.provider.Settings
import android.util.DisplayMetrics
import android.view.WindowManager
import android.view.accessibility.AccessibilityEvent
import android.view.accessibility.AccessibilityNodeInfo
import org.json.JSONObject

/**
 * Remote control while the screen is shared: taps, swipes, keys and typing from the PC.
 * Works only when the user turned this on in Android's accessibility settings.
 */
class ControlService : AccessibilityService() {
    override fun onServiceConnected() {
        instance = this
        KeepAwake.refresh()
    }

    override fun onUnbind(intent: android.content.Intent?): Boolean {
        if (instance === this) instance = null
        return super.onUnbind(intent)
    }

    override fun onDestroy() {
        if (instance === this) instance = null
        super.onDestroy()
    }

    override fun onAccessibilityEvent(event: AccessibilityEvent?) {}
    override fun onInterrupt() {}

    private fun screen(): Pair<Float, Float> {
        val wm = getSystemService(WindowManager::class.java)
        if (Build.VERSION.SDK_INT >= 30) {
            val b = wm.maximumWindowMetrics.bounds
            return b.width().toFloat() to b.height().toFloat()
        }
        val m = DisplayMetrics()
        @Suppress("DEPRECATION")
        wm.defaultDisplay.getRealMetrics(m)
        return m.widthPixels.toFloat() to m.heightPixels.toFloat()
    }

    fun input(m: JSONObject) {
        if (!ScreenMirror.isRunning) return // only while the user is sharing the screen
        val (w, h) = screen()
        fun px(v: Double, size: Float) = (v.coerceIn(0.0, 1.0) * (size - 1)).toFloat()
        val x = px(m.optDouble("x"), w)
        val y = px(m.optDouble("y"), h)
        when (m.optString("kind")) {
            "tap" -> gesture(x, y, x, y, 40)
            "long" -> gesture(x, y, x, y, 700)
            "swipe" -> gesture(x, y, px(m.optDouble("x2"), w), px(m.optDouble("y2"), h), m.optLong("ms", 200).coerceIn(50, 2000))
            "key" -> key(m.optString("key"))
            "text" -> type(m.optString("text"))
        }
    }

    private fun gesture(x1: Float, y1: Float, x2: Float, y2: Float, ms: Long) {
        val path = Path().apply {
            moveTo(x1, y1)
            lineTo(x2, y2)
        }
        val g = GestureDescription.Builder().addStroke(GestureDescription.StrokeDescription(path, 0, ms)).build()
        dispatchGesture(g, null, null)
    }

    private fun key(k: String) {
        when (k) {
            "back" -> performGlobalAction(GLOBAL_ACTION_BACK)
            "home" -> performGlobalAction(GLOBAL_ACTION_HOME)
            "recents" -> performGlobalAction(GLOBAL_ACTION_RECENTS)
            "notifications" -> performGlobalAction(GLOBAL_ACTION_NOTIFICATIONS)
            "backspace" -> editFocused { it.dropLast(1) }
            "enter" -> {
                val node = focused() ?: return
                if (Build.VERSION.SDK_INT >= 30) {
                    node.performAction(AccessibilityNodeInfo.AccessibilityAction.ACTION_IME_ENTER.id)
                } else {
                    editFocused { it + "\n" }
                }
            }
        }
    }

    private fun type(text: String) {
        if (text.isNotEmpty()) editFocused { it + text }
    }

    private fun focused(): AccessibilityNodeInfo? = rootInActiveWindow?.findFocus(AccessibilityNodeInfo.FOCUS_INPUT)

    private fun editFocused(change: (String) -> String) {
        val node = focused() ?: return
        val current = if (Build.VERSION.SDK_INT >= 26 && node.isShowingHintText) "" else node.text?.toString().orEmpty()
        val args = Bundle().apply {
            putCharSequence(AccessibilityNodeInfo.ACTION_ARGUMENT_SET_TEXT_CHARSEQUENCE, change(current))
        }
        node.performAction(AccessibilityNodeInfo.ACTION_SET_TEXT, args)
    }

    companion object {
        @Volatile var instance: ControlService? = null

        fun isEnabled(ctx: Context): Boolean {
            val me = ComponentName(ctx, ControlService::class.java).flattenToString()
            val list = Settings.Secure.getString(ctx.contentResolver, Settings.Secure.ENABLED_ACCESSIBILITY_SERVICES).orEmpty()
            return list.split(':').any { it.equals(me, ignoreCase = true) }
        }
    }
}
