package com.nokcam.app

import android.content.Context
import android.util.Log
import org.json.JSONArray
import org.json.JSONObject
import java.io.File

/**
 * Персистентная очередь событий камеры при обрыве связи с «мозгом» (ТЗ, 5.6).
 * Хранит до 20 последних событий с миниатюрами на диске и досылает их по восстановлении связи.
 */
object CameraOutbox {
    private const val TAG = "nokcam"
    private const val MAX_ITEMS = 20

    private fun dir(ctx: Context): File = File(ctx.filesDir, "camera_outbox").apply { mkdirs() }
    private fun indexFile(ctx: Context): File = File(dir(ctx), "pending.json")

    @Synchronized
    fun nextSeq(ctx: Context): Long {
        val prefs = ctx.getSharedPreferences(P2pTransport.PREFS, Context.MODE_PRIVATE)
        val next = prefs.getLong("event_seq", 0L) + 1L
        prefs.edit().putLong("event_seq", next).apply()
        return next
    }

    @Synchronized
    fun enqueue(ctx: Context, seq: Long, kind: String, thumbFile: File?) {
        try {
            val list = readAll(ctx)
            val thumbName = if (thumbFile != null && thumbFile.isFile) {
                val dest = File(dir(ctx), "thumb_$seq.jpg")
                thumbFile.copyTo(dest, overwrite = true)
                dest.absolutePath
            } else {
                ""
            }
            list.put(
                JSONObject()
                    .put("seq", seq)
                    .put("kind", kind)
                    .put("thumb", thumbName)
                    .put("created_at_ms", System.currentTimeMillis()),
            )
            while (list.length() > MAX_ITEMS) {
                val dropped = list.remove(0) as JSONObject
                File(dropped.optString("thumb")).takeIf { it.path.isNotEmpty() }?.delete()
                Log.w(TAG, "Очередь камеры переполнена (>20): вытеснено событие ${dropped.optLong("seq")}")
            }
            writeAll(ctx, list)
            Log.i(TAG, "Событие $seq ($kind) сохранено в очередь камеры (${list.length()}/${MAX_ITEMS})")
        } catch (e: Exception) {
            Log.e(TAG, "Не удалось сохранить событие $seq в очередь камеры", e)
        }
    }

    @Synchronized
    fun pendingCount(ctx: Context): Int = readAll(ctx).length()

    /** Досылает накопленные события по порядку. При сетевом сбое останавливается и ждёт следующего цикла. */
    @Synchronized
    fun flush(ctx: Context, sender: (seq: Long, kind: String, thumbPath: String) -> Boolean): Int {
        val list = readAll(ctx)
        if (list.length() == 0) return 0
        var sent = 0
        val remaining = JSONArray()
        for (i in 0 until list.length()) {
            val item = list.getJSONObject(i)
            val ok = try {
                sender(item.optLong("seq"), item.optString("kind"), item.optString("thumb"))
            } catch (e: Exception) {
                Log.w(TAG, "Ошибка досылки события ${item.optLong("seq")}", e)
                false
            }
            if (ok) {
                File(item.optString("thumb")).takeIf { it.path.isNotEmpty() }?.delete()
                sent++
            } else {
                for (j in i until list.length()) remaining.put(list.getJSONObject(j))
                break
            }
        }
        writeAll(ctx, remaining)
        if (sent > 0) Log.i(TAG, "Дослано событий с камеры: $sent, осталось: ${remaining.length()}")
        return sent
    }

    private fun readAll(ctx: Context): JSONArray {
        val f = indexFile(ctx)
        if (!f.isFile) return JSONArray()
        return try {
            JSONArray(f.readText(Charsets.UTF_8))
        } catch (e: Exception) {
            Log.w(TAG, "Повреждён индекс очереди камеры, начинаем заново", e)
            JSONArray()
        }
    }

    private fun writeAll(ctx: Context, arr: JSONArray) {
        val f = indexFile(ctx)
        val tmp = File(f.parentFile, "pending.json.tmp")
        tmp.writeText(arr.toString(), Charsets.UTF_8)
        if (!tmp.renameTo(f)) {
            f.writeText(arr.toString(), Charsets.UTF_8)
            tmp.delete()
        }
    }
}
