package com.fanooslabs.bridge

import android.content.ClipboardManager
import android.content.Intent
import android.os.Bundle
import android.widget.Toast
import androidx.appcompat.app.AppCompatActivity
import org.json.JSONObject

/**
 * Invisible screen that sends text to the PC.
 * Android 10+ only lets the focused app read the clipboard, so the tile and the
 * notification button open this for a moment. It also receives "Share → Send to PC".
 */
class ClipboardSendActivity : AppCompatActivity() {
    private var done = false

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        if (intent?.action == Intent.ACTION_SEND) {
            val text = intent.getStringExtra(Intent.EXTRA_TEXT)
                ?: intent.getCharSequenceExtra(Intent.EXTRA_TEXT)?.toString()
            sendAndFinish(text)
        }
    }

    override fun onWindowFocusChanged(hasFocus: Boolean) {
        super.onWindowFocusChanged(hasFocus)
        if (!hasFocus || done) return
        val cm = getSystemService(ClipboardManager::class.java)
        val text = cm.primaryClip?.takeIf { it.itemCount > 0 }?.getItemAt(0)?.coerceToText(this)?.toString()
        sendAndFinish(text)
    }

    private fun sendAndFinish(text: String?) {
        if (done) return
        done = true
        val msg = when {
            text.isNullOrBlank() -> R.string.clipboard_empty
            !Bridge.isConnected -> R.string.not_connected
            Bridge.send(JSONObject().put("type", "clipboard").put("text", text.take(256 * 1024))) -> R.string.sent_to_pc
            else -> R.string.not_connected
        }
        Toast.makeText(this, getString(msg, Prefs.pcName), Toast.LENGTH_SHORT).show()
        finish()
    }
}
