package com.nokcam.app

import android.app.ActivityManager
import android.content.Context
import android.util.Log
import org.json.JSONArray
import org.json.JSONObject
import java.io.BufferedInputStream
import java.io.ByteArrayOutputStream
import java.io.File
import java.io.FileInputStream
import java.io.FileOutputStream
import java.net.HttpURLConnection
import java.net.URL
import java.security.MessageDigest
import java.util.zip.GZIPInputStream

/** Download, integrity verification, and device suitability checks for AI models on the current device. */
object AiModelManager {
    private const val TAG = "nokcam"
    private const val PREFS = "nokcam"

    @Volatile var downloadInProgress: String? = null
        private set

    fun modelFile(ctx: Context, id: String): File =
        File(File(ctx.filesDir, "ai_models"), "$id.tflite")

    fun isDownloaded(ctx: Context, id: String): Boolean {
        val spec = AiModelCatalog.byId(id)
        val f = modelFile(ctx, id)
        return f.isFile && f.length() == spec.sizeBytes
    }

    fun selectedModelId(ctx: Context): String =
        ctx.getSharedPreferences(PREFS, Context.MODE_PRIVATE).getString("ai_model_id", "efficientdet_lite0")
            ?: "efficientdet_lite0"

    fun selectModel(ctx: Context, id: String): Boolean {
        val spec = AiModelCatalog.byId(id)
        if (!availability(ctx, spec).optBoolean("enabled")) return false
        ctx.getSharedPreferences(PREFS, Context.MODE_PRIVATE).edit().putString("ai_model_id", spec.id).apply()
        AiEventClassifier.reset()
        return true
    }

    fun ramMb(ctx: Context): Int {
        val am = ctx.getSystemService(Context.ACTIVITY_SERVICE) as ActivityManager
        val info = ActivityManager.MemoryInfo().also { am.getMemoryInfo(it) }
        return (info.totalMem / (1024 * 1024)).toInt()
    }

    fun availability(ctx: Context, spec: AiModelSpec): JSONObject {
        val ram = ramMb(ctx)
        val lite0Ms = ctx.getSharedPreferences(PREFS, Context.MODE_PRIVATE).getInt("ai_lite0_ms", 0)
        var reason: String? = null
        if (ram < spec.minRamMb) {
            reason = "Нужно от ${"%.1f".format(spec.minRamMb / 1024.0)} ГБ ОЗУ, на устройстве ${"%.1f".format(ram / 1024.0)} ГБ"
        } else if (lite0Ms > 0 && lite0Ms > spec.maxLite0Ms) {
            reason = "Процессор слишком медленный для надёжной работы этой модели (Lite0: $lite0Ms мс)"
        }
        return JSONObject()
            .put("enabled", reason == null)
            .put("reason", reason ?: "")
    }

    fun listForUi(ctx: Context): String {
        val arr = JSONArray()
        val selected = selectedModelId(ctx)
        for (spec in AiModelCatalog.models) {
            val av = availability(ctx, spec)
            arr.put(
                JSONObject()
                    .put("id", spec.id)
                    .put("title", spec.title)
                    .put("size_mb", String.format("%.1f", spec.sizeBytes / 1048576.0))
                    .put("summary_ru", spec.summaryRu)
                    .put("summary_en", spec.summaryEn)
                    .put("enabled", av.optBoolean("enabled"))
                    .put("reason", av.optString("reason"))
                    .put("downloaded", isDownloaded(ctx, spec.id))
                    .put("downloading", downloadInProgress == spec.id)
                    .put("selected", selected == spec.id),
            )
        }
        return arr.toString()
    }

    /** Downloads a model (TAR, optionally gzipped), verifies SHA-256, and atomically saves the .tflite. */
    fun download(ctx: Context, id: String): JSONObject {
        if (downloadInProgress != null) {
            return JSONObject().put("ok", false).put("error", "Дождитесь окончания текущей загрузки")
        }
        val spec = AiModelCatalog.byId(id)
        val av = availability(ctx, spec)
        if (!av.optBoolean("enabled")) {
            return JSONObject().put("ok", false).put("error", av.optString("reason"))
        }
        downloadInProgress = spec.id
        return try {
            val dir = File(ctx.filesDir, "ai_models").apply { mkdirs() }
            val tmp = File(dir, "${spec.id}.part")
            // Try independent mirrors (own site -> GitHub Release -> Kaggle): blocking one region does not break setup.
            var lastError: Exception? = null
            var downloaded = false
            for (mirror in spec.downloadUrls) {
                var conn: HttpURLConnection? = null
                try {
                    conn = (URL(mirror).openConnection() as HttpURLConnection).apply {
                        connectTimeout = 15_000
                        readTimeout = 30_000
                        instanceFollowRedirects = true
                    }
                    val code = conn.responseCode
                    if (code !in 200..299) throw java.io.IOException("HTTP $code")
                    conn.inputStream.use { input ->
                        BufferedInputStream(input).use { buffered ->
                            buffered.mark(4)
                            val head = ByteArray(2)
                            buffered.read(head)
                            buffered.reset()
                            val stream = if (head[0] == 0x1F.toByte() && head[1] == 0x8B.toByte()) {
                                GZIPInputStream(buffered)
                            } else {
                                buffered
                            }
                            FileOutputStream(tmp).use { out -> stream.copyTo(out, 64 * 1024) }
                        }
                    }
                    downloaded = true
                    break
                } catch (e: Exception) {
                    lastError = e
                    Log.w(TAG, "Зеркало модели недоступно (${URL(mirror).host}): ${e.message}")
                } finally {
                    conn?.disconnect()
                }
            }
            if (!downloaded) throw (lastError ?: java.io.IOException("Все зеркала модели недоступны"))
            // Accept either a raw .tflite (site/GitHub mirror) or a TAR archive (Kaggle).
            val rawBytes = tmp.readBytes()
            val extracted = if (rawBytes.size.toLong() == spec.sizeBytes) {
                rawBytes
            } else {
                extractTfliteFromTar(tmp)
            }
            if (extracted.size.toLong() != spec.sizeBytes) {
                throw java.io.IOException("Размер модели ${extracted.size} != ${spec.sizeBytes}")
            }
            val digest = MessageDigest.getInstance("SHA-256").digest(extracted)
            val hex = digest.joinToString("") { "%02x".format(it) }
            if (!hex.equals(spec.sha256, ignoreCase = true)) {
                throw SecurityException("Контрольная сумма модели не совпала")
            }
            val dest = modelFile(ctx, spec.id)
            FileOutputStream(dest).use { it.write(extracted) }
            tmp.delete()
            // After installing Lite0, measure actual device speed for the Lite2/Lite4 tiers.
            if (spec.id == "efficientdet_lite0") {
                val ms = AiEventClassifier.benchmarkLite0(ctx, dest)
                if (ms > 0) {
                    ctx.getSharedPreferences(PREFS, Context.MODE_PRIVATE).edit().putInt("ai_lite0_ms", ms).apply()
                }
            }
            AiEventClassifier.reset()
            JSONObject().put("ok", true).put("id", spec.id)
        } catch (e: Exception) {
            Log.w(TAG, "Ошибка загрузки модели ${spec.id}: ${e.message}")
            JSONObject().put("ok", false).put("error", e.message ?: "Ошибка загрузки")
        } finally {
            downloadInProgress = null
        }
    }

    /** Minimal ustar reader: extracts the single .tflite from a Kaggle archive without third-party libraries. */
    private fun extractTfliteFromTar(file: File): ByteArray {
        FileInputStream(file).use { input ->
            val header = ByteArray(512)
            while (true) {
                var read = 0
                while (read < 512) {
                    val n = input.read(header, read, 512 - read)
                    if (n < 0) break
                    read += n
                }
                if (read < 512) break
                if (header.all { it == 0.toByte() }) break
                val name = header.copyOfRange(0, 100).toString(Charsets.UTF_8).substringBefore('\u0000')
                val sizeOctal = header.copyOfRange(124, 136).toString(Charsets.US_ASCII).substringBefore('\u0000').trim()
                val size = sizeOctal.toLongOrNull(8) ?: 0L
                if (name.endsWith(".tflite")) {
                    if (size <= 0 || size > 64 * 1024 * 1024) throw java.io.IOException("Некорректный размер в архиве")
                    val out = ByteArrayOutputStream(size.toInt())
                    val buf = ByteArray(64 * 1024)
                    var left = size
                    while (left > 0) {
                        val n = input.read(buf, 0, minOf(buf.size.toLong(), left).toInt())
                        if (n < 0) throw java.io.EOFException("Архив оборван")
                        out.write(buf, 0, n)
                        left -= n
                    }
                    return out.toByteArray()
                }
                var skip = (size + 511) / 512 * 512
                while (skip > 0) {
                    val n = input.skip(skip)
                    if (n <= 0) break
                    skip -= n
                }
            }
        }
        throw java.io.IOException("В архиве модели не найден .tflite")
    }
}
