package com.fanooslabs.bridge

import android.graphics.Bitmap
import android.os.Bundle
import android.text.format.Formatter
import android.view.Gravity
import android.view.View
import android.widget.LinearLayout
import android.widget.TextView
import androidx.activity.result.contract.ActivityResultContracts
import androidx.appcompat.app.AppCompatActivity
import androidx.core.content.ContextCompat
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.lifecycleScope
import androidx.lifecycle.repeatOnLifecycle
import com.fanooslabs.bridge.databinding.ActivityWebShareBinding
import com.google.zxing.BarcodeFormat
import com.journeyapps.barcodescanner.BarcodeEncoder
import kotlinx.coroutines.flow.combine
import kotlinx.coroutines.launch

/** Starts the web share and shows its address, PIN and QR code. Sharing stops when this screen closes. */
class WebShareActivity : AppCompatActivity() {
    private lateinit var b: ActivityWebShareBinding

    private val pick = registerForActivityResult(ActivityResultContracts.OpenMultipleDocuments()) { uris ->
        if (!uris.isNullOrEmpty()) WebShare.addShared(applicationContext, uris)
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        b = ActivityWebShareBinding.inflate(layoutInflater)
        setContentView(b.root)
        b.btnBack.setOnClickListener { finish() }
        b.btnAdd.setOnClickListener { pick.launch(arrayOf("*/*")) }
        b.btnStop.setOnClickListener { finish() }
        b.limits.text = if (Pro.isPro) getString(R.string.web_limits_pro) else getString(R.string.web_limits_free)
        WebShare.start(this)
        lifecycleScope.launch {
            repeatOnLifecycle(Lifecycle.State.STARTED) {
                WebShare.status.combine(WebShare.sharedVersion) { s, _ -> s }.collect { render(it) }
            }
        }
    }

    override fun onDestroy() {
        if (isFinishing) WebShare.stop()
        super.onDestroy()
    }

    private var qrFor = ""

    private fun render(s: WebShare.Status) {
        if (!s.running) {
            b.address.text = getString(R.string.web_no_wifi)
            b.pin.visibility = View.GONE
            b.qr.visibility = View.GONE
            return
        }
        b.address.text = s.url
        b.pin.visibility = View.VISIBLE
        b.pin.text = getString(R.string.web_pin, s.pin)
        b.received.text = getString(R.string.web_received, s.received)
        val qrText = "${s.url}/?k=${s.pin}"
        if (qrFor != qrText) {
            qrFor = qrText
            runCatching {
                val bmp: Bitmap = BarcodeEncoder().encodeBitmap(qrText, BarcodeFormat.QR_CODE, 640, 640)
                b.qr.setImageBitmap(bmp)
                b.qr.visibility = View.VISIBLE
            }
        }
        b.list.removeAllViews()
        b.empty.visibility = if (WebShare.shared.isEmpty()) View.VISIBLE else View.GONE
        val pad = (12 * resources.displayMetrics.density).toInt()
        for (f in WebShare.shared) {
            val row = LinearLayout(this).apply {
                orientation = LinearLayout.HORIZONTAL
                gravity = Gravity.CENTER_VERTICAL
                setPadding(pad, pad / 2, pad, pad / 2)
            }
            val blocked = Pro.webBlocked(f.name, f.size)
            row.addView(
                TextView(this).apply {
                    text = f.name + " · " + Formatter.formatShortFileSize(context, f.size) +
                        (if (blocked != null) " · " + getString(R.string.web_pro_only) else "")
                    layoutParams = LinearLayout.LayoutParams(0, LinearLayout.LayoutParams.WRAP_CONTENT, 1f)
                    setTextColor(ContextCompat.getColor(context, if (blocked == null) R.color.text else R.color.muted))
                },
            )
            row.addView(
                TextView(this).apply {
                    text = "✕"
                    textSize = 18f
                    setPadding(pad, 0, 0, 0)
                    setTextColor(ContextCompat.getColor(context, R.color.danger))
                    setOnClickListener { WebShare.removeShared(f.id) }
                },
            )
            b.list.addView(row)
        }
    }
}
