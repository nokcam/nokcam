package com.nokcam.app

import android.media.AudioFormat
import android.media.AudioRecord
import android.media.MediaRecorder
import android.util.Log
import java.util.Calendar
import java.util.concurrent.atomic.AtomicBoolean
import kotlin.math.log10
import kotlin.math.sqrt

/**
 * Sound level meter for "night hearing" (spec, sec. 5.4).
 * Computes only the RMS volume level (dB); audio is never recorded or transmitted anywhere.
 */
class SoundLevelMonitor(private val onLevel: (Float, Int) -> Unit) {
    private val running = AtomicBoolean(false)
    private var thread: Thread? = null

    fun start() {
        if (!running.compareAndSet(false, true)) return
        thread = Thread({
            var recorder: AudioRecord? = null
            try {
                val rate = 16_000
                val minBuf = AudioRecord.getMinBufferSize(rate, AudioFormat.CHANNEL_IN_MONO, AudioFormat.ENCODING_PCM_16BIT)
                recorder = AudioRecord(
                    MediaRecorder.AudioSource.MIC,
                    rate,
                    AudioFormat.CHANNEL_IN_MONO,
                    AudioFormat.ENCODING_PCM_16BIT,
                    minBuf * 2,
                )
                recorder.startRecording()
                val buf = ShortArray(1600) // 100 ms window
                while (running.get()) {
                    val read = recorder.read(buf, 0, buf.size)
                    if (read > 0) {
                        var sum = 0.0
                        for (i in 0 until read) sum += buf[i] * buf[i]
                        val rms = sqrt(sum / read)
                        // Relative dB scale against 16-bit full scale (offset for household readability).
                        val db = (20.0 * log10((rms / 32768.0).coerceAtLeast(1e-6)) + 94.0).toFloat()
                        val hour = Calendar.getInstance().get(Calendar.HOUR_OF_DAY)
                        onLevel(db, hour)
                    } else {
                        Thread.sleep(50)
                    }
                }
            } catch (e: SecurityException) {
                Log.w("nokcam", "Нет разрешения на микрофон для ночного слуха", e)
            } catch (e: Exception) {
                Log.w("nokcam", "Сбой измерителя уровня звука", e)
            } finally {
                try {
                    recorder?.stop()
                    recorder?.release()
                } catch (e: Exception) {
                    Log.w("nokcam", "Ошибка освобождения микрофона", e)
                }
            }
        }, "nokcam-sound-level").also { it.start() }
    }

    fun stop() {
        if (!running.compareAndSet(true, false)) return
        thread?.join(1_000)
        thread = null
    }
}
