package com.fanooslabs.bridge

import android.Manifest
import android.annotation.SuppressLint
import android.content.Context
import android.content.pm.PackageManager
import android.media.AudioAttributes
import android.media.AudioFormat
import android.media.AudioPlaybackCaptureConfiguration
import android.media.AudioRecord
import android.media.MediaCodec
import android.media.MediaFormat
import android.media.projection.MediaProjection
import android.os.Build
import androidx.core.content.ContextCompat
import kotlin.concurrent.thread

/**
 * Phone sound (videos, music, games) to the PC while the screen is shared. Android 10+.
 * Uses the same screen-sharing permission; apps that forbid capture (some video apps)
 * stay silent on the PC. Calls are never captured: Android does not allow it.
 *
 * Packet: [1 byte type=2][1 byte flags: 1=config, 4=raw PCM][8 bytes pts µs][data].
 * Data is Opus (48 kHz stereo), or raw 16-bit PCM when the phone has no Opus encoder.
 */
object AudioMirror {
    private const val RATE = 48_000
    private const val CHANNELS = 2
    private const val FRAME_BYTES = 960 * CHANNELS * 2 // 20 ms

    /** Bumped on every start/stop so an old capture thread ends by itself. */
    @Volatile private var gen = 0
    private var active = false

    val supported get() = Build.VERSION.SDK_INT >= 29

    fun hasPermission(ctx: Context) =
        ContextCompat.checkSelfPermission(ctx, Manifest.permission.RECORD_AUDIO) == PackageManager.PERMISSION_GRANTED

    fun start(ctx: Context, projection: MediaProjection) {
        if (active || !supported || !Prefs.mirrorAudio || !hasPermission(ctx)) return
        active = true
        val my = ++gen
        thread(name = "mirror-audio", isDaemon = true) { runCatching { capture(projection, my) } }
    }

    fun stop() {
        active = false
        gen++
    }

    @SuppressLint("MissingPermission", "NewApi")
    private fun capture(projection: MediaProjection, my: Int) {
        fun running() = gen == my
        val config = AudioPlaybackCaptureConfiguration.Builder(projection)
            .addMatchingUsage(AudioAttributes.USAGE_MEDIA)
            .addMatchingUsage(AudioAttributes.USAGE_GAME)
            .addMatchingUsage(AudioAttributes.USAGE_UNKNOWN)
            .build()
        val format = AudioFormat.Builder()
            .setEncoding(AudioFormat.ENCODING_PCM_16BIT)
            .setSampleRate(RATE)
            .setChannelMask(AudioFormat.CHANNEL_IN_STEREO)
            .build()
        val minBuf = AudioRecord.getMinBufferSize(RATE, AudioFormat.CHANNEL_IN_STEREO, AudioFormat.ENCODING_PCM_16BIT)
        val rec = AudioRecord.Builder()
            .setAudioFormat(format)
            .setBufferSizeInBytes(maxOf(minBuf, FRAME_BYTES * 4))
            .setAudioPlaybackCaptureConfig(config)
            .build()
        val enc = runCatching {
            MediaCodec.createEncoderByType(MediaFormat.MIMETYPE_AUDIO_OPUS).apply {
                val f = MediaFormat.createAudioFormat(MediaFormat.MIMETYPE_AUDIO_OPUS, RATE, CHANNELS)
                f.setInteger(MediaFormat.KEY_BIT_RATE, 128_000)
                configure(f, null, null, MediaCodec.CONFIGURE_FLAG_ENCODE)
                start()
            }
        }.getOrNull()
        val pcm = ByteArray(FRAME_BYTES)
        val info = MediaCodec.BufferInfo()
        var samples = 0L
        try {
            rec.startRecording()
            while (running() && ScreenMirror.isRunning) {
                var got = 0
                while (got < pcm.size && running()) {
                    val n = rec.read(pcm, got, pcm.size - got)
                    if (n <= 0) break
                    got += n
                }
                if (got <= 0) continue
                val pts = samples * 1_000_000L / RATE
                samples += got / (CHANNELS * 2)
                if (enc == null) {
                    send(4, pts, pcm.copyOf(got))
                    continue
                }
                val inIdx = enc.dequeueInputBuffer(10_000)
                if (inIdx >= 0) {
                    enc.getInputBuffer(inIdx)?.apply { clear(); put(pcm, 0, got) }
                    enc.queueInputBuffer(inIdx, 0, got, pts, 0)
                }
                while (true) {
                    val outIdx = enc.dequeueOutputBuffer(info, 0)
                    if (outIdx < 0) break
                    val buf = enc.getOutputBuffer(outIdx)
                    if (buf != null && info.size > 0) {
                        val bytes = ByteArray(info.size)
                        buf.position(info.offset)
                        buf.get(bytes)
                        val isConfig = info.flags and MediaCodec.BUFFER_FLAG_CODEC_CONFIG != 0
                        send(if (isConfig) 1 else 0, info.presentationTimeUs, bytes)
                    }
                    enc.releaseOutputBuffer(outIdx, false)
                }
            }
        } finally {
            runCatching { rec.stop() }
            runCatching { rec.release() }
            runCatching { enc?.stop() }
            runCatching { enc?.release() }
        }
    }

    private fun send(flags: Int, pts: Long, data: ByteArray) {
        val out = ByteArray(10 + data.size)
        out[0] = 2
        out[1] = flags.toByte()
        for (i in 0 until 8) out[2 + i] = (pts ushr (56 - 8 * i)).toByte()
        System.arraycopy(data, 0, out, 10, data.size)
        Bridge.sendBinary(out, droppable = true)
    }
}
