package com.fanooslabs.bridge

import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.Context
import android.content.Intent
import android.hardware.display.DisplayManager
import android.hardware.display.VirtualDisplay
import android.media.MediaCodec
import android.media.MediaCodecInfo
import android.media.MediaFormat
import android.media.projection.MediaProjection
import android.media.projection.MediaProjectionManager
import android.os.Bundle
import android.os.Handler
import android.os.HandlerThread
import android.os.Looper
import android.util.DisplayMetrics
import android.view.Display
import android.view.Surface
import android.view.WindowManager
import androidx.core.app.NotificationCompat
import androidx.core.app.NotificationManagerCompat
import org.json.JSONObject
import java.nio.ByteBuffer
import kotlin.math.max
import kotlin.math.roundToInt

/**
 * Screen sharing: MediaProjection -> H.264 encoder -> binary WebSocket frames to the PC.
 * Packet: [1 byte type=1][1 byte flags: 1=config, 2=key][8 bytes pts µs, big endian][Annex-B data].
 * Key frames carry SPS/PPS in front, so each key frame can start decoding on its own.
 */
object ScreenMirror {
    private const val NOTIF_ID = 9
    private const val CHANNEL = "mirror"

    private val main = Handler(Looper.getMainLooper())
    private var appCtx: Context? = null
    private var projection: MediaProjection? = null
    private var display: VirtualDisplay? = null
    private var codec: MediaCodec? = null
    private var inputSurface: Surface? = null
    private var worker: HandlerThread? = null
    @Volatile private var running = false
    @Volatile private var needKey = false
    private var config: ByteArray? = null
    private var maxSize = 1280
    private var bitrate = 4_000_000
    private var rotation = -1

    val isRunning get() = running

    /** Screen permission still held from an earlier session (no new confirmation needed). */
    private val hasPermission get() = projection != null && display != null
    private val releaseLater = Runnable { release() }

    /** The PC asked to see the screen. Android requires the user to confirm on the phone. */
    fun request(ctx: Context, m: JSONObject) {
        appCtx = ctx.applicationContext
        maxSize = m.optInt("maxSize", 1280).coerceIn(480, 2560)
        bitrate = m.optInt("bitrate", 4_000_000).coerceIn(500_000, 20_000_000)
        if (running) {
            main.post { restartEncoder() }
            return
        }
        if (hasPermission) {
            // Permission kept from last time: start again without asking.
            main.post {
                main.removeCallbacks(releaseLater)
                running = true
                restartEncoder()
            }
            return
        }
        state("waiting")
        showRequest(ctx.applicationContext)
    }

    private fun showRequest(ctx: Context) {
        val nm = ctx.getSystemService(NotificationManager::class.java)
        if (nm.getNotificationChannel(CHANNEL) == null) {
            nm.createNotificationChannel(
                NotificationChannel(CHANNEL, ctx.getString(R.string.mirror_channel), NotificationManager.IMPORTANCE_HIGH),
            )
        }
        val open = PendingIntent.getActivity(
            ctx, 11, Intent(ctx, MirrorActivity::class.java).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK),
            PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT,
        )
        val n = NotificationCompat.Builder(ctx, CHANNEL)
            .setSmallIcon(R.drawable.ic_stat)
            .setContentTitle(ctx.getString(R.string.mirror_request_title, Prefs.pcName))
            .setContentText(ctx.getString(R.string.mirror_request_text))
            .setContentIntent(open)
            .setPriority(NotificationCompat.PRIORITY_HIGH)
            .setAutoCancel(true)
            .build()
        runCatching { NotificationManagerCompat.from(ctx).notify(NOTIF_ID, n) }
    }

    /** Called by [MirrorActivity] once the user allowed screen capture. */
    fun onConsent(ctx: Context, resultCode: Int, data: Intent) {
        appCtx = ctx.applicationContext
        NotificationManagerCompat.from(ctx).cancel(NOTIF_ID)
        // Android 14+: a mediaProjection foreground service must be running first.
        BridgeService.instance?.enableProjection()
        main.postDelayed({
            val mpm = ctx.getSystemService(MediaProjectionManager::class.java)
            val p = runCatching { mpm.getMediaProjection(resultCode, data) }.getOrNull()
            if (p == null) {
                state("denied")
                return@postDelayed
            }
            projection = p
            p.registerCallback(object : MediaProjection.Callback() {
                // The user (or Android) ended screen sharing: drop the kept permission too.
                override fun onStop() = main.post { release() }.let { }
            }, main)
            running = true
            restartEncoder()
            ctx.getSystemService(DisplayManager::class.java).registerDisplayListener(displayListener, main)
        }, 150)
    }

    fun onDenied() = state("denied")

    private val displayListener = object : DisplayManager.DisplayListener {
        override fun onDisplayAdded(id: Int) {}
        override fun onDisplayRemoved(id: Int) {}
        override fun onDisplayChanged(id: Int) {
            if (id == Display.DEFAULT_DISPLAY && running && currentRotation() != rotation) restartEncoder()
        }
    }

    private fun currentRotation(): Int {
        val dm = appCtx!!.getSystemService(DisplayManager::class.java)
        return dm.getDisplay(Display.DEFAULT_DISPLAY)?.rotation ?: 0
    }

    private fun screenSize(): Pair<Int, Int> {
        val ctx = appCtx!!
        val wm = ctx.getSystemService(WindowManager::class.java)
        if (android.os.Build.VERSION.SDK_INT >= 30) {
            val b = wm.maximumWindowMetrics.bounds
            return b.width() to b.height()
        }
        val m = DisplayMetrics()
        @Suppress("DEPRECATION")
        wm.defaultDisplay.getRealMetrics(m)
        return m.widthPixels to m.heightPixels
    }

    /** (Re)creates the encoder for the current screen size and orientation. */
    private fun restartEncoder() {
        val p = projection ?: return
        stopEncoder()
        rotation = currentRotation()
        val (sw, sh) = screenSize()
        val scale = minOf(1.0, maxSize.toDouble() / max(sw, sh))
        // Encoders want sizes that are multiples of 16.
        val w = ((sw * scale) / 16).roundToInt().coerceAtLeast(1) * 16
        val h = ((sh * scale) / 16).roundToInt().coerceAtLeast(1) * 16
        fun format(lowLatency: Boolean) = MediaFormat.createVideoFormat(MediaFormat.MIMETYPE_VIDEO_AVC, w, h).apply {
            setInteger(MediaFormat.KEY_COLOR_FORMAT, MediaCodecInfo.CodecCapabilities.COLOR_FormatSurface)
            setInteger(MediaFormat.KEY_BIT_RATE, bitrate)
            setInteger(MediaFormat.KEY_FRAME_RATE, 30)
            setInteger(MediaFormat.KEY_I_FRAME_INTERVAL, 2)
            setLong(MediaFormat.KEY_REPEAT_PREVIOUS_FRAME_AFTER, 100_000)
            setInteger(MediaFormat.KEY_PRIORITY, 0) // real time
            if (lowLatency) {
                // Baseline profile has no B-frames, so the PC can show every frame the
                // moment it arrives instead of buffering several for reordering.
                setInteger(MediaFormat.KEY_PROFILE, MediaCodecInfo.CodecProfileLevel.AVCProfileBaseline)
                setInteger(MediaFormat.KEY_LEVEL, MediaCodecInfo.CodecProfileLevel.AVCLevel41)
                if (android.os.Build.VERSION.SDK_INT >= 29) {
                    setInteger(MediaFormat.KEY_MAX_B_FRAMES, 0)
                    setFloat("max-fps-to-encoder", 60f)
                }
                if (android.os.Build.VERSION.SDK_INT >= 30) setInteger(MediaFormat.KEY_LATENCY, 1)
            }
        }
        fun encoder(f: MediaFormat) = MediaCodec.createEncoderByType(MediaFormat.MIMETYPE_VIDEO_AVC).apply {
            configure(f, null, null, MediaCodec.CONFIGURE_FLAG_ENCODE)
        }
        // Some encoders reject the low-latency keys: fall back to plain settings.
        val c = runCatching { encoder(format(true)) }.recoverCatching { encoder(format(false)) }.getOrElse {
            state("stopped")
            stop()
            return
        }
        val surface = c.createInputSurface()
        c.start()
        codec = c
        inputSurface = surface
        config = null
        val dpi = appCtx!!.resources.displayMetrics.densityDpi
        val vd = display
        if (vd == null) {
            display = p.createVirtualDisplay(
                "fanoos-mirror", w, h, dpi, DisplayManager.VIRTUAL_DISPLAY_FLAG_AUTO_MIRROR, surface, null, null,
            )
        } else {
            // Android 14 allows only one virtual display per projection: reuse it.
            vd.resize(w, h, dpi)
            vd.surface = surface
        }
        val t = HandlerThread("mirror-encoder").also { it.start() }
        worker = t
        Handler(t.looper).post { drain(c) }
        KeepAwake.on(appCtx!!)
        AudioMirror.start(appCtx!!, p)
        state("started", w, h)
    }

    private fun drain(c: MediaCodec) {
        val info = MediaCodec.BufferInfo()
        while (running && codec === c) {
            val idx = runCatching { c.dequeueOutputBuffer(info, 100_000) }.getOrElse { return }
            if (idx < 0) continue
            val buf: ByteBuffer? = runCatching { c.getOutputBuffer(idx) }.getOrNull()
            if (buf != null && info.size > 0) {
                val bytes = ByteArray(info.size)
                buf.position(info.offset)
                buf.get(bytes, 0, info.size)
                val isConfig = info.flags and MediaCodec.BUFFER_FLAG_CODEC_CONFIG != 0
                val isKey = info.flags and MediaCodec.BUFFER_FLAG_KEY_FRAME != 0
                if (isConfig) {
                    config = bytes
                } else {
                    val payload = if (isKey && config != null) config!! + bytes else bytes
                    val sent = Bridge.sendBinary(packet(if (isKey) 2 else 0, info.presentationTimeUs, payload), droppable = !isKey)
                    if (!sent) needKey = true
                    if (needKey && !isKey) requestKeyFrame(c)
                    if (isKey && sent) needKey = false
                }
            }
            runCatching { c.releaseOutputBuffer(idx, false) }
        }
    }

    private fun requestKeyFrame(c: MediaCodec) {
        runCatching { c.setParameters(Bundle().apply { putInt(MediaCodec.PARAMETER_KEY_REQUEST_SYNC_FRAME, 0) }) }
    }

    private fun packet(flags: Int, pts: Long, data: ByteArray): ByteArray {
        val out = ByteArray(10 + data.size)
        out[0] = 1
        out[1] = flags.toByte()
        for (i in 0 until 8) out[2 + i] = (pts ushr (56 - 8 * i)).toByte()
        System.arraycopy(data, 0, out, 10, data.size)
        return out
    }

    private fun stopEncoder() {
        val c = codec
        codec = null
        worker?.quitSafely()
        worker = null
        c?.runCatching { stop() }
        c?.runCatching { release() }
        inputSurface?.release()
        inputSurface = null
    }

    /**
     * The PC closed the screen view (or the connection dropped). If the user chose to keep
     * the permission, only the encoder stops and the next request starts without asking;
     * otherwise everything is released.
     */
    fun stop() = main.post {
        if (!Prefs.keepMirrorPermission || !hasPermission) return@post release()
        if (!running) return@post
        running = false
        AudioMirror.stop()
        stopEncoder()
        runCatching { display?.surface = null }
        KeepAwake.off()
        state("stopped")
        // Not used for a while (e.g. the PC stayed disconnected): give the permission back.
        main.removeCallbacks(releaseLater)
        main.postDelayed(releaseLater, if (Bridge.isConnected) KEEP_CONNECTED_MS else KEEP_OFFLINE_MS)
    }

    /** Ends screen sharing completely; the next request asks the user again. */
    fun release() {
        if (Looper.myLooper() != Looper.getMainLooper()) {
            main.post { release() }
            return
        }
        main.removeCallbacks(releaseLater)
        if (!running && projection == null) return
        val wasRunning = running
        running = false
        AudioMirror.stop()
        KeepAwake.off()
        appCtx?.getSystemService(DisplayManager::class.java)?.runCatching { unregisterDisplayListener(displayListener) }
        stopEncoder()
        display?.release()
        display = null
        projection?.runCatching { stop() }
        projection = null
        BridgeService.instance?.disableProjection()
        if (wasRunning) state("stopped")
    }

    private const val KEEP_CONNECTED_MS = 6 * 60 * 60 * 1000L
    private const val KEEP_OFFLINE_MS = 15 * 60 * 1000L

    private fun state(s: String, w: Int = 0, h: Int = 0) {
        Bridge.send(
            JSONObject().put("type", "mirror_state").put("state", s).put("width", w).put("height", h)
                .put("control", ControlService.instance != null),
        )
    }
}
