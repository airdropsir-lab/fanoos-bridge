package com.fanooslabs.bridge

import android.content.Intent
import android.net.Uri
import android.os.Bundle
import android.widget.Toast
import androidx.appcompat.app.AppCompatActivity
import androidx.core.content.IntentCompat
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.launch

/** "Share → Send file to PC" from any app. Opens the files at once, then sends them in the background. */
class ShareFileActivity : AppCompatActivity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        val uris: List<Uri> = when (intent?.action) {
            Intent.ACTION_SEND -> listOfNotNull(IntentCompat.getParcelableExtra(intent, Intent.EXTRA_STREAM, Uri::class.java))
            Intent.ACTION_SEND_MULTIPLE ->
                IntentCompat.getParcelableArrayListExtra(intent, Intent.EXTRA_STREAM, Uri::class.java).orEmpty()
            else -> emptyList()
        }
        val msg = when {
            uris.isEmpty() -> R.string.file_none
            !Bridge.isConnected -> R.string.not_connected
            else -> {
                val files = uris.mapNotNull { FileTransfer.open(applicationContext, it) }
                val app = applicationContext
                scope.launch { files.forEach { FileTransfer.send(app, it) } }
                if (files.isEmpty()) R.string.file_none else R.string.file_started
            }
        }
        Toast.makeText(this, getString(msg, Prefs.pcName), Toast.LENGTH_SHORT).show()
        finish()
    }

    companion object {
        private val scope = CoroutineScope(SupervisorJob() + Dispatchers.IO)
    }
}
