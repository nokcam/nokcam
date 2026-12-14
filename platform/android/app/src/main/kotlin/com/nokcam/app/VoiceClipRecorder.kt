package com.nokcam.app

import android.content.Context
import android.media.MediaRecorder
import android.util.Log
import java.io.File

/** Запись короткого голосового сообщения для удалённого воспроизведения на камере (ТЗ, п. 5.5). */
object VoiceClipRecorder {
    private const val TAG = "nokcam"
    private var recorder: MediaRecorder? = null
    private var outFile: File? = null
    private var startedAtMs = 0L

    fun start(ctx: Context): Boolean {
        cancel()
        return try {
            val file = File(ctx.cacheDir, "voice_out_${System.currentTimeMillis()}.m4a")
            val appCtx = ctx.applicationContext
            val rec = if (android.os.Build.VERSION.SDK_INT >= 31) MediaRecorder(appCtx) else {
                @Suppress("DEPRECATION")
                MediaRecorder()
            }.apply {
                setAudioSource(MediaRecorder.AudioSource.MIC)
                setOutputFormat(MediaRecorder.OutputFormat.MPEG_4)
                setAudioEncoder(MediaRecorder.AudioEncoder.AAC)
                setAudioSamplingRate(16_000)
                setAudioChannels(1)
                setAudioEncodingBitRate(32_000)
                setOutputFile(file.absolutePath)
                prepare()
                start()
            }
            recorder = rec
            outFile = file
            startedAtMs = System.currentTimeMillis()
            true
        } catch (e: Exception) {
            Log.w(TAG, "Не удалось начать запись голосового: ${e.message}", e)
            cancel()
            false
        }
    }

    /** Останавливает запись и возвращает файл, если клип длится хотя бы 0,4 с. */
    fun stop(): File? {
        val rec = recorder
        val file = outFile
        val duration = System.currentTimeMillis() - startedAtMs
        recorder = null
        outFile = null
        return try {
            if (rec != null) {
                if (duration >= 400) rec.stop() else rec.reset()
                rec.release()
            }
            if (duration >= 400 && file != null && file.length() > 200) file else {
                file?.delete()
                null
            }
        } catch (e: Exception) {
            Log.w(TAG, "Ошибка завершения записи голосового: ${e.message}", e)
            file?.delete()
            null
        }
    }

    fun cancel() {
        try { recorder?.reset(); recorder?.release() } catch (e: Exception) { Log.w(TAG, "Ошибка отмены записи", e) }
        recorder = null
        outFile?.delete()
        outFile = null
    }
}
