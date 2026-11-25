package com.fanooslabs.bridge

import android.Manifest
import android.content.ClipboardManager
import android.content.Intent
import android.content.pm.PackageManager
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.os.PowerManager
import android.provider.Settings
import android.view.View
import android.widget.Toast
import androidx.activity.result.contract.ActivityResultContracts
import androidx.appcompat.app.AppCompatActivity
import androidx.core.app.NotificationManagerCompat
import androidx.core.content.ContextCompat
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.lifecycleScope
import androidx.lifecycle.repeatOnLifecycle
import com.fanooslabs.bridge.databinding.ActivityMainBinding
import com.google.android.material.dialog.MaterialAlertDialogBuilder
import com.journeyapps.barcodescanner.ScanContract
import com.journeyapps.barcodescanner.ScanOptions
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.flow.combine
import kotlinx.coroutines.launch
import org.json.JSONObject

class MainActivity : AppCompatActivity() {
    private lateinit var b: ActivityMainBinding

    private val scan = registerForActivityResult(ScanContract()) { r ->
        r.contents?.let { onScanned(it) }
    }
    private val askSms =
        registerForActivityResult(ActivityResultContracts.RequestMultiplePermissions()) {
            refreshChecks()
            if (SmsSync.hasPermission(this) && Prefs.isPaired) {
                BridgeService.start(this)
                lifecycleScope.launch(Dispatchers.IO) { SmsSync.sendNew(this@MainActivity) }
            }
        }
    private val askCalls =
        registerForActivityResult(ActivityResultContracts.RequestMultiplePermissions()) { refreshChecks() }
    private val askAudio =
        registerForActivityResult(ActivityResultContracts.RequestPermission()) { granted ->
            Prefs.mirrorAudio = granted
            b.swAudio.isChecked = granted
        }
    private val askPhotos =
        registerForActivityResult(ActivityResultContracts.RequestPermission()) { granted ->
            if (granted) enablePhotoSync() else b.swPhotos.isChecked = false
        }
    private val askPostNotifications =
        registerForActivityResult(ActivityResultContracts.RequestPermission()) { refreshChecks() }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        b = ActivityMainBinding.inflate(layoutInflater)
        setContentView(b.root)

        b.btnScan.setOnClickListener {
            scan.launch(
                ScanOptions()
                    .setDesiredBarcodeFormats(ScanOptions.QR_CODE)
                    .setPrompt(getString(R.string.scan_prompt))
                    .setBeepEnabled(false)
                    .setOrientationLocked(false),
            )
        }
        b.btnUnpair.setOnClickListener {
            MaterialAlertDialogBuilder(this)
                .setMessage(getString(R.string.unpair_confirm, Prefs.pcName))
                .setNegativeButton(R.string.cancel, null)
                .setPositiveButton(R.string.unpair) { _, _ -> Bridge.unpair() }
                .show()
        }
        b.btnNotifAccess.setOnClickListener {
            startActivity(Intent(Settings.ACTION_NOTIFICATION_LISTENER_SETTINGS))
        }
        b.btnBattery.setOnClickListener { askBatteryExemption() }
        b.btnPostNotif.setOnClickListener {
            if (Build.VERSION.SDK_INT >= 33) askPostNotifications.launch(Manifest.permission.POST_NOTIFICATIONS)
        }
        b.btnSms.setOnClickListener {
            askSms.launch(arrayOf(Manifest.permission.READ_SMS, Manifest.permission.SEND_SMS, Manifest.permission.READ_CONTACTS))
        }
        b.btnCalls.setOnClickListener { askCalls.launch(CallWatch.PERMISSIONS + Manifest.permission.READ_CONTACTS) }
        b.btnControl.setOnClickListener {
            runCatching { startActivity(Intent(Settings.ACTION_ACCESSIBILITY_SETTINGS)) }
        }
        b.btnFiles.setOnClickListener { startActivity(Intent(this, FilesActivity::class.java)) }
        b.btnAppInfo.setOnClickListener {
            startActivity(Intent(Settings.ACTION_APPLICATION_DETAILS_SETTINGS, Uri.parse("package:$packageName")))
        }

        b.swForward.isChecked = Prefs.forwardNotifications
        b.swForward.setOnCheckedChangeListener { _, on -> Prefs.forwardNotifications = on }
        b.swPhotos.isChecked = Prefs.photoSync
        b.swPhotos.setOnCheckedChangeListener { _, on ->
            when {
                !on -> Prefs.photoSync = false
                PhotoSync.hasPermission(this) -> enablePhotoSync()
                else -> askPhotos.launch(PhotoSync.permission)
            }
        }
        b.swAudio.isChecked = Prefs.mirrorAudio && AudioMirror.hasPermission(this)
        b.swAudio.setOnCheckedChangeListener { sw, on ->
            when {
                !on -> Prefs.mirrorAudio = false
                !AudioMirror.supported -> {
                    sw.isChecked = false
                    Toast.makeText(this, R.string.audio_unsupported, Toast.LENGTH_LONG).show()
                }
                AudioMirror.hasPermission(this) -> Prefs.mirrorAudio = true
                else -> askAudio.launch(android.Manifest.permission.RECORD_AUDIO)
            }
        }
        b.swAwake.isChecked = Prefs.keepScreenOn
        b.swAwake.setOnCheckedChangeListener { _, on ->
            Prefs.keepScreenOn = on
            if (!on) KeepAwake.off()
        }
        b.swKeepPerm.isChecked = Prefs.keepMirrorPermission
        b.swKeepPerm.setOnCheckedChangeListener { _, on ->
            Prefs.keepMirrorPermission = on
            if (!on && !ScreenMirror.isRunning) ScreenMirror.release()
        }
        b.swDim.isChecked = Prefs.dimWhileMirroring
        b.swDim.setOnCheckedChangeListener { _, on ->
            Prefs.dimWhileMirroring = on
            if (on && !ControlService.isEnabled(this)) {
                Toast.makeText(this, R.string.dim_needs_control, Toast.LENGTH_LONG).show()
            }
        }
        b.swClipboard.isChecked = Prefs.clipboardSync
        b.swClipboard.setOnCheckedChangeListener { _, on -> Prefs.clipboardSync = on }

        b.btnSendClip.setOnClickListener {
            val cm = getSystemService(ClipboardManager::class.java)
            val text = cm.primaryClip?.takeIf { it.itemCount > 0 }?.getItemAt(0)?.coerceToText(this)?.toString()
            val msg = when {
                text.isNullOrBlank() -> R.string.clipboard_empty
                Bridge.send(JSONObject().put("type", "clipboard").put("text", text)) -> R.string.sent_to_pc
                else -> R.string.not_connected
            }
            Toast.makeText(this, getString(msg, Prefs.pcName), Toast.LENGTH_SHORT).show()
        }

        lifecycleScope.launch {
            repeatOnLifecycle(Lifecycle.State.STARTED) {
                Bridge.state.combine(Bridge.error) { s, e -> s to e }.collect { (s, e) -> render(s, e) }
            }
        }

        if (Build.VERSION.SDK_INT >= 33 &&
            ContextCompat.checkSelfPermission(this, Manifest.permission.POST_NOTIFICATIONS) != PackageManager.PERMISSION_GRANTED
        ) {
            askPostNotifications.launch(Manifest.permission.POST_NOTIFICATIONS)
        }
    }

    override fun onResume() {
        super.onResume()
        refreshChecks()
        if (Prefs.isPaired) {
            BridgeService.start(this)
            Bridge.kick()
        }
    }

    private fun enablePhotoSync() {
        if (!Prefs.photoSync) PhotoSync.markAllSeen(this)
        Prefs.photoSync = true
        b.swPhotos.isChecked = true
        BridgeService.start(this)
    }

    private fun onScanned(text: String) {
        val p = PairingUri.parse(text)
        if (p == null) {
            Toast.makeText(this, R.string.err_bad_qr, Toast.LENGTH_LONG).show()
            return
        }
        Bridge.pair(p)
        BridgeService.startForPairing(this)
    }

    private fun render(s: Bridge.State, err: String?) {
        b.statusTitle.text = when (s) {
            Bridge.State.UNPAIRED -> getString(R.string.status_unpaired)
            Bridge.State.PAIRING -> getString(R.string.status_pairing)
            Bridge.State.CONNECTING -> getString(R.string.status_connecting)
            Bridge.State.CONNECTED -> getString(
                if (Bridge.viaRelay.value) R.string.status_connected_remote else R.string.status_connected,
                Prefs.pcName,
            )
            Bridge.State.DISCONNECTED -> getString(R.string.status_waiting, Prefs.pcName)
        }
        b.statusDot.setBackgroundResource(
            if (s == Bridge.State.CONNECTED) R.drawable.dot_on else R.drawable.dot_off,
        )
        val errText = when (err) {
            "invalid_token" -> getString(R.string.err_token)
            "unauthorized" -> getString(R.string.err_unauthorized)
            "unreachable" -> getString(R.string.err_unreachable)
            "relay_nopeer" -> getString(R.string.err_relay_nopeer)
            else -> if (err != null && err.startsWith("relay_failed:")) {
                getString(R.string.err_relay_failed, err.removePrefix("relay_failed:"))
            } else {
                null
            }
        }
        b.statusDetail.text = errText ?: if (s == Bridge.State.UNPAIRED) getString(R.string.hint_unpaired) else ""
        b.statusDetail.visibility = if (b.statusDetail.text.isNullOrEmpty()) View.GONE else View.VISIBLE

        val paired = Prefs.isPaired
        b.btnUnpair.visibility = if (paired) View.VISIBLE else View.GONE
        b.btnFiles.visibility = if (paired) View.VISIBLE else View.GONE
        b.btnScan.text = getString(if (paired) R.string.scan_again else R.string.scan_pairing)
        b.optionsGroup.visibility = if (paired) View.VISIBLE else View.GONE
    }

    private fun refreshChecks() {
        val listenerOn = NotificationManagerCompat.getEnabledListenerPackages(this).contains(packageName)
        b.btnNotifAccess.visibility = if (listenerOn) View.GONE else View.VISIBLE
        b.okNotifAccess.visibility = if (listenerOn) View.VISIBLE else View.GONE
        b.restrictedHint.visibility = if (listenerOn) View.GONE else View.VISIBLE

        val pm = getSystemService(PowerManager::class.java)
        val batteryOk = pm.isIgnoringBatteryOptimizations(packageName)
        b.btnBattery.visibility = if (batteryOk) View.GONE else View.VISIBLE
        b.okBattery.visibility = if (batteryOk) View.VISIBLE else View.GONE

        val postOk = Build.VERSION.SDK_INT < 33 ||
            ContextCompat.checkSelfPermission(this, Manifest.permission.POST_NOTIFICATIONS) == PackageManager.PERMISSION_GRANTED
        b.rowPostNotif.visibility = if (Build.VERSION.SDK_INT >= 33) View.VISIBLE else View.GONE
        b.btnPostNotif.visibility = if (postOk) View.GONE else View.VISIBLE
        b.okPostNotif.visibility = if (postOk) View.VISIBLE else View.GONE

        val controlOk = ControlService.isEnabled(this)
        b.btnControl.visibility = if (controlOk) View.GONE else View.VISIBLE
        b.okControl.visibility = if (controlOk) View.VISIBLE else View.GONE

        val callsOk = CallWatch.hasPermission(this)
        b.btnCalls.visibility = if (callsOk) View.GONE else View.VISIBLE
        b.okCalls.visibility = if (callsOk) View.VISIBLE else View.GONE

        val smsOk = SmsSync.hasPermission(this) && SmsSender.hasPermission(this)
        b.btnSms.visibility = if (smsOk) View.GONE else View.VISIBLE
        b.okSms.visibility = if (smsOk) View.VISIBLE else View.GONE
    }

    @Suppress("BatteryLife")
    private fun askBatteryExemption() {
        val direct = Intent(Settings.ACTION_REQUEST_IGNORE_BATTERY_OPTIMIZATIONS, Uri.parse("package:$packageName"))
        try {
            startActivity(direct)
        } catch (e: Exception) {
            startActivity(Intent(Settings.ACTION_IGNORE_BATTERY_OPTIMIZATION_SETTINGS))
        }
    }
}
