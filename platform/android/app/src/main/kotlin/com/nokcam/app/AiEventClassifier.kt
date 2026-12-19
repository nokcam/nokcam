package com.nokcam.app

import android.content.Context
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.os.Handler
import android.os.HandlerThread
import android.os.SystemClock
import android.util.Log
import org.tensorflow.lite.Interpreter
import java.io.File
import java.nio.ByteBuffer
import java.nio.ByteOrder
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit

/** Ленивый классификатор кадров событий: person / cat / dog / other. Фоном не работает, выгружается через 60 с. */
object AiEventClassifier {
    private const val TAG = "nokcam"
    private const val INPUT_SIZE = 320
    private const val IDLE_UNLOAD_MS = 60_000L
    private const val TIMEOUT_MS = 3_000L
    const val MIN_CONFIDENCE = 0.90f

    private val handler: Handler by lazy {
        val t = HandlerThread("nokcam-ai").apply { start() }
        Handler(t.looper)
    }

    @Volatile private var interpreter: Interpreter? = null
    @Volatile private var loadedModelId: String? = null
    private val unloadRunnable = Runnable { reset() }

    enum class Kind { PERSON, PET, OTHER, UNKNOWN }

    data class Result(val kind: Kind, val label: String, val confidence: Float, val latencyMs: Long)

    /** Прогревочный микробенчмарк Lite0 на пустом кадре для определения тира устройства. */
    fun benchmarkLite0(ctx: Context, file: File): Int {
        return try {
            val opts = Interpreter.Options().setNumThreads(2).setUseXNNPACK(true)
            Interpreter(file, opts).use { interp ->
                val input = ByteBuffer.allocateDirect(INPUT_SIZE * INPUT_SIZE * 3).order(ByteOrder.nativeOrder())
                val boxes = Array(1) { Array(25) { FloatArray(4) } }
                val classes = Array(1) { FloatArray(25) }
                val scores = Array(1) { FloatArray(25) }
                val count = FloatArray(1)
                val outputs = mapOf(0 to boxes, 1 to classes, 2 to scores, 3 to count)
                interp.runForMultipleInputsOutputs(arrayOf(input), outputs)
                val t0 = SystemClock.elapsedRealtime()
                repeat(3) { interp.runForMultipleInputsOutputs(arrayOf(input), outputs) }
                ((SystemClock.elapsedRealtime() - t0) / 3).toInt()
            }
        } catch (e: Exception) {
            Log.w(TAG, "Микробенчмарк модели не удался: ${e.message}")
            -1
        }
    }

    fun classifyJpeg(ctx: Context, jpeg: ByteArray): Result {
        val latch = CountDownLatch(1)
        var result = Result(Kind.UNKNOWN, "unknown", 0f, 0)
        handler.post {
            try {
                result = classifySync(ctx, jpeg)
            } catch (e: Exception) {
                Log.w(TAG, "Ошибка классификации кадра: ${e.message}")
            } finally {
                latch.countDown()
            }
        }
        if (!latch.await(TIMEOUT_MS, TimeUnit.MILLISECONDS)) {
            Log.w(TAG, "Таймаут ИИ-фильтра (${TIMEOUT_MS} мс) — fail-safe в обычную тревогу")
            return Result(Kind.UNKNOWN, "timeout", 0f, TIMEOUT_MS)
        }
        return result
    }

    private fun classifySync(ctx: Context, jpeg: ByteArray): Result {
        val t0 = SystemClock.elapsedRealtime()
        val bitmap = BitmapFactory.decodeByteArray(jpeg, 0, jpeg.size)
            ?: return Result(Kind.UNKNOWN, "decode_error", 0f, 0)
        val scaled = Bitmap.createScaledBitmap(bitmap, INPUT_SIZE, INPUT_SIZE, true)
        if (scaled !== bitmap) bitmap.recycle()
        val input = bitmapToUint8(scaled)
        scaled.recycle()

        val interp = acquire(ctx) ?: return Result(Kind.UNKNOWN, "model_missing", 0f, 0)
        val boxes = Array(1) { Array(25) { FloatArray(4) } }
        val classes = Array(1) { FloatArray(25) }
        val scores = Array(1) { FloatArray(25) }
        val count = FloatArray(1)
        interp.runForMultipleInputsOutputs(
            arrayOf(input),
            mapOf(0 to boxes, 1 to classes, 2 to scores, 3 to count),
        )
        val total = count[0].toInt().coerceIn(0, 25)
        var person = 0f
        var pet = 0f
        var petLabel = ""
        var bestOther = 0f
        for (i in 0 until total) {
            val score = scores[0][i]
            if (score < 0.35f) break
            when (classes[0][i].toInt()) {
                0 -> if (score > person) person = score
                15, 16 -> if (score > pet) {
                    pet = score
                    petLabel = if (classes[0][i].toInt() == 15) "cat" else "dog"
                }
                else -> if (score > bestOther) bestOther = score
            }
        }
        val ms = SystemClock.elapsedRealtime() - t0
        return when {
            person >= MIN_CONFIDENCE -> Result(Kind.PERSON, "person", person, ms)
            pet >= MIN_CONFIDENCE && person < 0.5f -> Result(Kind.PET, petLabel, pet, ms)
            bestOther >= MIN_CONFIDENCE && person < 0.5f && pet < 0.5f ->
                Result(Kind.OTHER, "object", bestOther, ms)
            else -> Result(Kind.OTHER, "uncertain", maxOf(person, pet, bestOther), ms)
        }
    }

    @Synchronized
    private fun acquire(ctx: Context): Interpreter? {
        val id = AiModelManager.selectedModelId(ctx)
        val existing = interpreter
        if (existing != null && loadedModelId == id) {
            scheduleUnload()
            return existing
        }
        reset()
        val file = AiModelManager.modelFile(ctx, id)
        if (!file.isFile) return null
        return try {
            val opts = Interpreter.Options().setNumThreads(2).setUseXNNPACK(true)
            Interpreter(file, opts).also {
                interpreter = it
                loadedModelId = id
                scheduleUnload()
            }
        } catch (e: Exception) {
            Log.w(TAG, "Не удалось загрузить модель $id: ${e.message}")
            null
        }
    }

    private fun scheduleUnload() {
        handler.removeCallbacks(unloadRunnable)
        handler.postDelayed(unloadRunnable, IDLE_UNLOAD_MS)
    }

    fun reset() {
        handler.removeCallbacks(unloadRunnable)
        try {
            interpreter?.close()
        } catch (e: Exception) {
            Log.w(TAG, "Ошибка закрытия интерпретатора: ${e.message}")
        }
        interpreter = null
        loadedModelId = null
    }

    private fun bitmapToUint8(bitmap: Bitmap): ByteBuffer {
        val pixels = IntArray(INPUT_SIZE * INPUT_SIZE)
        bitmap.getPixels(pixels, 0, INPUT_SIZE, 0, 0, INPUT_SIZE, INPUT_SIZE)
        val buf = ByteBuffer.allocateDirect(pixels.size * 3).order(ByteOrder.nativeOrder())
        for (p in pixels) {
            buf.put(((p shr 16) and 0xFF).toByte())
            buf.put(((p shr 8) and 0xFF).toByte())
            buf.put((p and 0xFF).toByte())
        }
        buf.rewind()
        return buf
    }
}
