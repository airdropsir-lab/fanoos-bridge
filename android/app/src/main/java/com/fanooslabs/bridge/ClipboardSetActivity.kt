package com.fanooslabs.bridge

import android.content.ClipData
import android.content.ClipboardManager
import android.os.Bundle
import android.widget.Toast
import androidx.appcompat.app.AppCompatActivity
import androidx.core.app.NotificationManagerCompat

/**
 * Invisible screen opened from the "Text from PC" notification. Some phones block
 * clipboard writes from the background, so the copy is done here, in the foreground.
 */
class ClipboardSetActivity : AppCompatActivity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        val text = Bridge.lastClipFromPc
        if (!text.isNullOrEmpty()) {
            getSystemService(ClipboardManager::class.java).setPrimaryClip(ClipData.newPlainText("PC", text))
            Toast.makeText(this, R.string.copied_from_pc, Toast.LENGTH_SHORT).show()
        }
        NotificationManagerCompat.from(this).cancel(Bridge.CLIP_NOTIF_ID)
        finish()
    }
}
