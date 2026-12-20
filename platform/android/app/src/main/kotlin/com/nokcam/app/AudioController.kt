package com.nokcam.app

import android.content.Context
import android.media.AudioAttributes
import android.media.AudioFormat
import android.media.AudioManager
import android.media.AudioTrack
import android.os.Handler
import android.os.Looper
import android.util.Log
import kotlin.math.sin

/** Siren and device audio: "quiet test" (<=5/15), volume restore, and 30 Hz keep-alive (spec, sec. 5.7). */
class AudioController(context: Context) {
    private val appContext = context.applicationContext
    private val audioManager = appContext.getSystemService(Context.AUDIO_SERVICE) as AudioManager
    private val handler = Handler(Looper.getMainLooper())
    private var voicePlayer: android.media.MediaPlayer? = null

    /** Plays a voice message from Telegram through the speaker or Bluetooth speaker (spec, sec. 5.5). */
    fun playVoiceFile(file: java.io.File) {
        try {
            voicePlayer?.release()
            voicePlayer = android.media.MediaPlayer().apply {
                setAudioAttributes(
                    AudioAttributes.Builder()
                        .setUsage(AudioAttributes.USAGE_MEDIA)
                        .setContentType(AudioAttributes.CONTENT_TYPE_SPEECH)
                        .build(),
                )
                setDataSource(file.absolutePath)
                setOnCompletionListener {
                    it.release()
                    if (voicePlayer === it) voicePlayer = null
                    file.delete()
                }
                setOnErrorListener { mp, _, _ ->
                    mp.release()
                    if (voicePlayer === mp) voicePlayer = null
                    file.delete()
                    true
                }
                prepare()
                start()
            }
        } catch (e: Exception) {
            Log.e("nokcam", "Не удалось проиграть голосовое сообщение", e)
        }
    }

    private var sirenTrack: AudioTrack? = null
    private var keepAliveTrack: AudioTrack? = null
    private var savedVolume: Int? = null
    private val stopSirenRunnable = Runnable { stopSiren() }

    /** Connected A2DP speaker (if any): siren and keep-alive play through it, otherwise through the phone speaker. */
    private fun bluetoothSpeaker(): android.media.AudioDeviceInfo? {
        if (android.os.Build.VERSION.SDK_INT < android.os.Build.VERSION_CODES.M) return null
        return try {
            audioManager.getDevices(AudioManager.GET_DEVICES_OUTPUTS)
                .firstOrNull { it.type == android.media.AudioDeviceInfo.TYPE_BLUETOOTH_A2DP }
        } catch (e: Exception) {
            Log.w("nokcam", "Не удалось получить список аудиоустройств", e)
            null
        }
    }

    private fun routeTrack(track: AudioTrack) {
        if (android.os.Build.VERSION.SDK_INT >= android.os.Build.VERSION_CODES.M) {
            val bt = bluetoothSpeaker()
            if (bt != null) {
                val ok = track.setPreferredDevice(bt)
                Log.i("nokcam", "Маршрутизация звука на Bluetooth-колонку: $ok")
            }
        }
    }

    /** Reroutes the active siren when a Bluetooth speaker is disconnected (to the phone speaker or back). */
    fun rerouteActiveTracks() {
        if (android.os.Build.VERSION.SDK_INT >= android.os.Build.VERSION_CODES.M) {
            val bt = bluetoothSpeaker()
            sirenTrack?.setPreferredDevice(bt)
            keepAliveTrack?.setPreferredDevice(bt)
        }
    }

    private val keepAliveRunnable = object : Runnable {
        override fun run() {
            playKeepAlivePulse()
            handler.postDelayed(this, KEEPALIVE_INTERVAL_MS)
        }
    }

    fun playSiren(durationMs: Long, testQuiet: Boolean) {
        try {
            stopSiren()
            val maxVol = audioManager.getStreamMaxVolume(AudioManager.STREAM_ALARM)
            savedVolume = audioManager.getStreamVolume(AudioManager.STREAM_ALARM)
            val targetVol = if (testQuiet) minOf(5, maxVol) else maxVol
            audioManager.setStreamVolume(AudioManager.STREAM_ALARM, targetVol, 0)

            val track = buildLoopingTrack(sirenSweepPcm(), AudioAttributes.USAGE_ALARM)
            routeTrack(track)
            track.play()
            sirenTrack = track
            handler.postDelayed(stopSirenRunnable, durationMs)
        } catch (e: Exception) {
            Log.e("nokcam", "Не удалось запустить сирену", e)
            restoreVolume()
        }
    }

    fun stopSiren() {
        handler.removeCallbacks(stopSirenRunnable)
        try {
            sirenTrack?.stop()
            sirenTrack?.release()
        } catch (e: Exception) {
            Log.w("nokcam", "Ошибка остановки сирены", e)
        }
        sirenTrack = null
        restoreVolume()
    }

    private fun restoreVolume() {
        savedVolume?.let {
            try {
                audioManager.setStreamVolume(AudioManager.STREAM_ALARM, it, 0)
            } catch (e: Exception) {
                Log.w("nokcam", "Не удалось вернуть громкость", e)
            }
        }
        savedVolume = null
    }

    /** Inaudible 30 Hz tone (-20 dB, 3 s) every 240 s to keep Bluetooth speakers from sleeping. */
    fun setSpeakerKeepAlive(enabled: Boolean) {
        handler.removeCallbacks(keepAliveRunnable)
        if (enabled) {
            handler.postDelayed(keepAliveRunnable, KEEPALIVE_INTERVAL_MS)
        } else {
            releaseKeepAliveTrack()
        }
    }

    private fun playKeepAlivePulse() {
        if (sirenTrack != null) return
        try {
            val pcm = keepAlivePcm()
            val track = buildStaticTrack(pcm, AudioAttributes.USAGE_MEDIA)
            track.setNotificationMarkerPosition(pcm.size)
            track.setPlaybackPositionUpdateListener(object : AudioTrack.OnPlaybackPositionUpdateListener {
                override fun onMarkerReached(t: AudioTrack?) {
                    releaseKeepAliveTrack()
                }

                override fun onPeriodicNotification(t: AudioTrack?) = Unit
            }, handler)
            routeTrack(track)
            track.play()
            keepAliveTrack = track
        } catch (e: Exception) {
            Log.w("nokcam", "Не удалось проиграть keep-alive импульс", e)
        }
    }

    private fun buildStaticTrack(pcm: ShortArray, usage: Int): AudioTrack {
        val track = AudioTrack.Builder()
            .setAudioAttributes(
                AudioAttributes.Builder()
                    .setUsage(usage)
                    .setContentType(AudioAttributes.CONTENT_TYPE_SONIFICATION)
                    .build(),
            )
            .setAudioFormat(pcmFormat())
            .setBufferSizeInBytes(pcm.size * 2)
            .setTransferMode(AudioTrack.MODE_STATIC)
            .build()
        track.write(pcm, 0, pcm.size)
        return track
    }

    private fun buildLoopingTrack(pcm: ShortArray, usage: Int): AudioTrack {
        val minBuf = AudioTrack.getMinBufferSize(SAMPLE_RATE, AudioFormat.CHANNEL_OUT_MONO, AudioFormat.ENCODING_PCM_16BIT)
        val track = AudioTrack.Builder()
            .setAudioAttributes(
                AudioAttributes.Builder()
                    .setUsage(usage)
                    .setContentType(AudioAttributes.CONTENT_TYPE_SONIFICATION)
                    .build(),
            )
            .setAudioFormat(pcmFormat())
            .setBufferSizeInBytes(maxOf(minBuf, pcm.size * 2))
            .setTransferMode(AudioTrack.MODE_STREAM)
            .build()
        track.setLoopPoints(0, pcm.size, -1)
        // Pre-fill the buffer on a separate thread to avoid blocking the UI.
        Thread {
            try {
                track.write(pcm, 0, pcm.size)
            } catch (e: Exception) {
                Log.w("nokcam", "Ошибка записи буфера сирены", e)
            }
        }.start()
        return track
    }

    private fun pcmFormat(): AudioFormat =
        AudioFormat.Builder()
            .setEncoding(AudioFormat.ENCODING_PCM_16BIT)
            .setSampleRate(SAMPLE_RATE)
            .setChannelMask(AudioFormat.CHANNEL_OUT_MONO)
            .build()

    private fun releaseKeepAliveTrack() {
        try {
            keepAliveTrack?.stop()
            keepAliveTrack?.release()
        } catch (e: Exception) {
            Log.w("nokcam", "Ошибка освобождения AudioTrack", e)
        }
        keepAliveTrack = null
    }

    private fun sirenSweepPcm(): ShortArray {
        val seconds = 2
        val count = SAMPLE_RATE * seconds
        return ShortArray(count) { i ->
            val t = i.toDouble() / SAMPLE_RATE
            val freq = if ((t % 1.0) < 0.5) 900.0 else 1350.0
            (sin(2.0 * Math.PI * freq * t) * 0.85 * Short.MAX_VALUE).toInt().toShort()
        }
    }

    private fun keepAlivePcm(): ShortArray {
        val count = SAMPLE_RATE * 3
        return ShortArray(count) { i ->
            val t = i.toDouble() / SAMPLE_RATE
            val fade = when {
                t < 0.5 -> t / 0.5
                t > 2.5 -> (3.0 - t) / 0.5
                else -> 1.0
            }
            (sin(2.0 * Math.PI * 30.0 * t) * 0.1 * fade * Short.MAX_VALUE).toInt().toShort()
        }
    }

    companion object {
        private const val SAMPLE_RATE = 8000
        private const val KEEPALIVE_INTERVAL_MS = 240_000L
    }
}
