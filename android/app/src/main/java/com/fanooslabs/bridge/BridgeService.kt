package com.fanooslabs.bridge

import android.app.Notification
import android.app.PendingIntent
import android.app.Service
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.content.pm.ServiceInfo
import android.database.ContentObserver
import android.net.ConnectivityManager
import android.net.Network
import android.os.BatteryManager
import android.os.Build
import android.os.Handler
import android.os.Looper
import android.provider.Telephony
import android.os.IBinder
import androidx.core.app.NotificationCompat
import androidx.core.app.NotificationManagerCompat
import androidx.core.app.ServiceCompat
import androidx.core.content.ContextCompat
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers.IO
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.flow.combine
import kotlinx.coroutines.launch
import org.json.JSONObject

/** Foreground service that keeps the connection to the PC alive. */
class BridgeService : Service() {
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.Main)
    private var lastBattery: Pair<Int, Boolean>? = null
    private var netCallback: ConnectivityManager.NetworkCallback? = null
    private var smsObserver: ContentObserver? = null
    private val handler = Handler(Looper.getMainLooper())
    private val smsChanged = Runnable { scope.launch(IO) { SmsSync.sendNew(this@BridgeService) } }
    private var photoObserver: ContentObserver? = null
    private val photosChanged = Runnable { scope.launch(IO) { PhotoSync.syncNew(this@BridgeService) } }

    private val batteryReceiver = object : BroadcastReceiver() {
        override fun onReceive(context: Context, intent: Intent) {
            val level = intent.getIntExtra(BatteryManager.EXTRA_LEVEL, -1)
            val scale = intent.getIntExtra(BatteryManager.EXTRA_SCALE, 100).coerceAtLeast(1)
            val status = intent.getIntExtra(BatteryManager.EXTRA_STATUS, -1)
            if (level < 0) return
            val pct = level * 100 / scale
            val charging = status == BatteryManager.BATTERY_STATUS_CHARGING || status == BatteryManager.BATTERY_STATUS_FULL
            val now = pct to charging
            if (now != lastBattery) {
                lastBattery = now
                sendBattery()
            }
        }
    }

    override fun onBind(intent: Intent?): IBinder? = null

    override fun onCreate() {
        super.onCreate()
        instance = this
        startInForeground(buildNotification(Bridge.state.value))
        ContextCompat.registerReceiver(
            this, batteryReceiver, IntentFilter(Intent.ACTION_BATTERY_CHANGED), ContextCompat.RECEIVER_NOT_EXPORTED,
        )
        watchNetwork()
        ensureSmsObserver()
        scope.launch {
            Bridge.state.combine(Bridge.error) { s, _ -> s }.collect { s ->
                if (s == Bridge.State.CONNECTED) sendBattery()
                if (s == Bridge.State.UNPAIRED && !Prefs.isPaired && !Bridge.isPairing) {
                    stopSelf()
                    return@collect
                }
                runCatching { NotificationManagerCompat.from(this@BridgeService).notify(NOTIF_ID, buildNotification(s)) }
            }
        }
        Bridge.start()
    }

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        ensureSmsObserver()
        ensurePhotoObserver()
        Bridge.start()
        return START_STICKY
    }

    override fun onDestroy() {
        runCatching { unregisterReceiver(batteryReceiver) }
        netCallback?.let { cb ->
            runCatching { getSystemService(ConnectivityManager::class.java).unregisterNetworkCallback(cb) }
        }
        smsObserver?.let { runCatching { contentResolver.unregisterContentObserver(it) } }
        photoObserver?.let { runCatching { contentResolver.unregisterContentObserver(it) } }
        handler.removeCallbacks(photosChanged)
        handler.removeCallbacks(smsChanged)
        scope.cancel()
        ScreenMirror.stop()
        if (instance === this) instance = null
        Bridge.stop()
        super.onDestroy()
    }

    private fun sendBattery() {
        val (level, charging) = lastBattery ?: return
        Bridge.send(JSONObject().put("type", "battery").put("level", level).put("charging", charging))
    }

    /** Sends new SMS to the PC as they arrive (once SMS access is granted). */
    private fun ensureSmsObserver() {
        if (smsObserver != null || !SmsSync.hasPermission(this)) return
        val obs = object : ContentObserver(handler) {
            override fun onChange(selfChange: Boolean) {
                handler.removeCallbacks(smsChanged)
                handler.postDelayed(smsChanged, 2000)
            }
        }
        runCatching { contentResolver.registerContentObserver(Telephony.Sms.CONTENT_URI, true, obs) }
            .onSuccess { smsObserver = obs }
    }

    /** Sends new photos to the PC when photo sync is on. */
    private fun ensurePhotoObserver() {
        if (photoObserver != null || !PhotoSync.hasPermission(this)) return
        val obs = object : ContentObserver(handler) {
            override fun onChange(selfChange: Boolean) {
                handler.removeCallbacks(photosChanged)
                handler.postDelayed(photosChanged, 3000)
            }
        }
        runCatching {
            contentResolver.registerContentObserver(android.provider.MediaStore.Images.Media.EXTERNAL_CONTENT_URI, true, obs)
        }.onSuccess { photoObserver = obs }
    }

    /** Reconnects as soon as the phone's default network changes (Wi-Fi <-> mobile data). */
    private fun watchNetwork() {
        val cm = getSystemService(ConnectivityManager::class.java)
        val cb = object : ConnectivityManager.NetworkCallback() {
            private var current: Network? = null
            override fun onAvailable(network: Network) {
                val previous = current
                current = network
                if (previous != null && previous != network) Bridge.onNetworkChanged() else Bridge.kick()
            }
        }
        runCatching { cm.registerDefaultNetworkCallback(cb) }.onSuccess { netCallback = cb }
    }

    private var projecting = false

    private fun startInForeground(n: Notification) {
        var type = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
            ServiceInfo.FOREGROUND_SERVICE_TYPE_CONNECTED_DEVICE
        } else {
            0
        }
        if (projecting && Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
            type = type or ServiceInfo.FOREGROUND_SERVICE_TYPE_MEDIA_PROJECTION
        }
        // Phone sound on the PC: Android 14+ only lets a "microphone" service record in the
        // background. That type can only be added while the app is on screen, so fall back
        // to the plain types if Android refuses.
        if (projecting && Build.VERSION.SDK_INT >= 30 && Prefs.mirrorAudio && AudioMirror.hasPermission(this)) {
            val withMic = type or ServiceInfo.FOREGROUND_SERVICE_TYPE_MICROPHONE
            if (runCatching { ServiceCompat.startForeground(this, NOTIF_ID, n, withMic) }.isSuccess) return
        }
        runCatching { ServiceCompat.startForeground(this, NOTIF_ID, n, type) }
    }

    /** Screen sharing needs the mediaProjection foreground-service type (Android 14+). */
    fun enableProjection() {
        projecting = true
        startInForeground(buildNotification(Bridge.state.value))
    }

    fun disableProjection() {
        if (!projecting) return
        projecting = false
        startInForeground(buildNotification(Bridge.state.value))
    }

    private fun buildNotification(s: Bridge.State): Notification {
        val open = PendingIntent.getActivity(
            this, 0, Intent(this, MainActivity::class.java), PendingIntent.FLAG_IMMUTABLE,
        )
        val sendClip = PendingIntent.getActivity(
            this, 1,
            Intent(this, ClipboardSendActivity::class.java).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK),
            PendingIntent.FLAG_IMMUTABLE,
        )
        val text = when (s) {
            Bridge.State.CONNECTED -> getString(
                if (Bridge.viaRelay.value) R.string.status_connected_remote else R.string.status_connected,
                Prefs.pcName,
            )
            Bridge.State.CONNECTING, Bridge.State.PAIRING -> getString(R.string.status_connecting)
            else -> getString(R.string.status_waiting, Prefs.pcName)
        }
        return NotificationCompat.Builder(this, BridgeApp.CHANNEL_STATUS)
            .setSmallIcon(R.drawable.ic_stat)
            .setContentTitle(getString(R.string.app_name))
            .setContentText(text)
            .setContentIntent(open)
            .setOngoing(true)
            .setSilent(true)
            .setPriority(NotificationCompat.PRIORITY_LOW)
            .addAction(0, getString(R.string.send_clipboard), sendClip)
            .build()
    }

    companion object {
        private const val NOTIF_ID = 1

        @Volatile var instance: BridgeService? = null

        fun start(ctx: Context) {
            if (!Prefs.isPaired) return
            ContextCompat.startForegroundService(ctx, Intent(ctx, BridgeService::class.java))
        }

        fun startForPairing(ctx: Context) {
            ContextCompat.startForegroundService(ctx, Intent(ctx, BridgeService::class.java))
        }
    }
}
