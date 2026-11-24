package com.fanooslabs.bridge

import android.app.DownloadManager
import android.content.Intent
import android.net.Uri
import android.os.Bundle
import android.text.format.DateUtils
import android.text.format.Formatter
import android.view.Gravity
import android.view.View
import android.widget.LinearLayout
import android.widget.TextView
import android.widget.Toast
import androidx.activity.result.contract.ActivityResultContracts
import androidx.appcompat.app.AppCompatActivity
import androidx.core.content.ContextCompat
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.lifecycleScope
import androidx.lifecycle.repeatOnLifecycle
import com.fanooslabs.bridge.databinding.ActivityFilesBinding
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.launch

/** Files screen: send files to the PC and see what was received and sent. */
class FilesActivity : AppCompatActivity() {
    private lateinit var b: ActivityFilesBinding

    private val pick = registerForActivityResult(ActivityResultContracts.OpenMultipleDocuments()) { uris ->
        if (uris.isNullOrEmpty()) return@registerForActivityResult
        if (!Bridge.isConnected) {
            Toast.makeText(this, R.string.not_connected, Toast.LENGTH_SHORT).show()
            return@registerForActivityResult
        }
        val app = applicationContext
        val files = uris.mapNotNull { FileTransfer.open(app, it) }
        scope.launch { files.forEach { FileTransfer.send(app, it) } }
        Toast.makeText(this, getString(R.string.file_started, Prefs.pcName), Toast.LENGTH_SHORT).show()
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        b = ActivityFilesBinding.inflate(layoutInflater)
        setContentView(b.root)
        TransferLog.load(this)
        b.btnBack.setOnClickListener { finish() }
        b.btnPick.setOnClickListener { pick.launch(arrayOf("*/*")) }
        b.btnFolder.setOnClickListener {
            runCatching { startActivity(Intent(DownloadManager.ACTION_VIEW_DOWNLOADS)) }
        }
        b.btnClear.setOnClickListener { TransferLog.clear(this) }
        b.btnWeb.setOnClickListener { startActivity(Intent(this, WebShareActivity::class.java)) }
        lifecycleScope.launch {
            repeatOnLifecycle(Lifecycle.State.STARTED) {
                TransferLog.entries.collect { render(it) }
            }
        }
    }

    private fun render(list: List<TransferLog.Entry>) {
        b.list.removeAllViews()
        b.empty.visibility = if (list.isEmpty()) View.VISIBLE else View.GONE
        b.btnClear.visibility = if (list.isEmpty()) View.GONE else View.VISIBLE
        val pad = (12 * resources.displayMetrics.density).toInt()
        for (e in list) {
            val row = LinearLayout(this).apply {
                orientation = LinearLayout.HORIZONTAL
                gravity = Gravity.CENTER_VERTICAL
                setPadding(pad, pad, pad, pad)
            }
            val icon = TextView(this).apply {
                text = when {
                    !e.ok -> "✗"
                    e.incoming -> "⬇"
                    else -> "⬆"
                }
                textSize = 20f
                setTextColor(ContextCompat.getColor(context, if (e.ok) R.color.amber else R.color.danger))
                setPadding(0, 0, pad, 0)
            }
            val texts = LinearLayout(this).apply {
                orientation = LinearLayout.VERTICAL
                layoutParams = LinearLayout.LayoutParams(0, LinearLayout.LayoutParams.WRAP_CONTENT, 1f)
            }
            texts.addView(
                TextView(this).apply {
                    text = e.name
                    maxLines = 1
                    ellipsize = android.text.TextUtils.TruncateAt.MIDDLE
                    setTextColor(ContextCompat.getColor(context, R.color.text))
                },
            )
            val dir = getString(if (e.incoming) R.string.files_from_pc else R.string.files_to_pc)
            texts.addView(
                TextView(this).apply {
                    text = listOf(
                        dir,
                        Formatter.formatShortFileSize(context, e.size),
                        DateUtils.getRelativeTimeSpanString(e.time).toString(),
                    ).joinToString(" · ")
                    textSize = 12f
                    setTextColor(ContextCompat.getColor(context, R.color.muted))
                },
            )
            row.addView(icon)
            row.addView(texts)
            if (e.ok && e.incoming && e.uri.isNotEmpty()) {
                row.isClickable = true
                row.setBackgroundResource(android.R.drawable.list_selector_background)
                row.setOnClickListener { open(e) }
            }
            b.list.addView(row)
        }
    }

    private fun open(e: TransferLog.Entry) {
        val i = Intent(Intent.ACTION_VIEW).setDataAndType(Uri.parse(e.uri), e.mime.ifEmpty { "*/*" })
            .addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
        runCatching { startActivity(Intent.createChooser(i, e.name)) }
            .onFailure { Toast.makeText(this, R.string.file_cannot_open, Toast.LENGTH_SHORT).show() }
    }

    companion object {
        private val scope = CoroutineScope(SupervisorJob() + Dispatchers.IO)
    }
}
