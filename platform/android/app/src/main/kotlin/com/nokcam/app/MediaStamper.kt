package com.nokcam.app

import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.graphics.Canvas
import android.graphics.Color
import android.graphics.Paint
import android.graphics.RectF
import android.util.Log
import java.io.File
import java.io.FileOutputStream
import java.text.SimpleDateFormat
import java.util.Date
import java.util.Locale

/**
 * Burns the date, time, and place name into a JPEG snapshot (spec, sec. 5.6):
 * the file remains self-explanatory outside the app and outside Telegram.
 */
object MediaStamper {
    private const val TAG = "nokcam"

    fun stampJpeg(file: File, place: String, timestampMs: Long = file.lastModified()) {
        if (!file.isFile || file.length() == 0L) return
        try {
            val bounds = BitmapFactory.Options().apply { inJustDecodeBounds = true }
            BitmapFactory.decodeFile(file.absolutePath, bounds)
            var sample = 1
            while (bounds.outWidth / (sample * 2) > 1920 || bounds.outHeight / (sample * 2) > 1920) sample *= 2
            val src = BitmapFactory.decodeFile(
                file.absolutePath,
                BitmapFactory.Options().apply { inSampleSize = sample },
            ) ?: return

            val bmp = src.copy(Bitmap.Config.ARGB_8888, true)
            src.recycle()
            val canvas = Canvas(bmp)
            val label = "${SimpleDateFormat("dd.MM.yyyy HH:mm:ss", Locale.getDefault()).format(Date(timestampMs))} · $place"
            val textSize = (bmp.width * 0.026f).coerceIn(16f, 40f)
            val pad = textSize * 0.55f
            val textPaint = Paint(Paint.ANTI_ALIAS_FLAG).apply {
                color = Color.WHITE
                this.textSize = textSize
                setShadowLayer(2f, 1f, 1f, Color.BLACK)
            }
            val textWidth = textPaint.measureText(label)
            val barHeight = textSize + pad * 2
            val bgPaint = Paint().apply { color = 0x99000000.toInt() }
            canvas.drawRect(RectF(0f, bmp.height - barHeight, textWidth + pad * 2, bmp.height.toFloat()), bgPaint)
            canvas.drawText(label, pad, bmp.height - pad - textPaint.descent(), textPaint)

            FileOutputStream(file).use { out ->
                bmp.compress(Bitmap.CompressFormat.JPEG, 90, out)
            }
            bmp.recycle()
        } catch (e: Exception) {
            Log.w(TAG, "Не удалось нанести метку на снимок ${file.name}: ${e.message}")
        }
    }
}
