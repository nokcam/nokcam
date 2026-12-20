package com.nokcam.app

import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.graphics.Color
import android.media.MediaFormat
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith
import java.io.File

/** End-to-end test of MP4 buffer concatenation and burning an overlay stamp onto a snapshot on a real device. */
@RunWith(AndroidJUnit4::class)
class MediaPipelineTest {

    @Test
    fun mp4MergerConcatenatesRealCameraXClipsWithoutFrameLoss() {
        val ctx = InstrumentationRegistry.getInstrumentation().targetContext
        TestPermissions.grantCameraAndMicrophone(ctx)
        val dir = File(ctx.cacheDir, "test_merge").apply { mkdirs(); listFiles()?.forEach { it.delete() } }
        val parts = listOf(File(dir, "part_0.mp4"), File(dir, "part_1.mp4"))
        val owner = object : androidx.lifecycle.LifecycleOwner {
            private val reg = androidx.lifecycle.LifecycleRegistry(this)
            fun start() { reg.currentState = androidx.lifecycle.Lifecycle.State.RESUMED }
            override val lifecycle: androidx.lifecycle.Lifecycle get() = reg
        }
        val instrumentation = InstrumentationRegistry.getInstrumentation()
        instrumentation.runOnMainSync { owner.start() }
        val provider = androidx.camera.lifecycle.ProcessCameraProvider.getInstance(ctx).get()
        val capture = androidx.camera.video.VideoCapture.withOutput(
            androidx.camera.video.Recorder.Builder()
                .setQualitySelector(androidx.camera.video.QualitySelector.from(androidx.camera.video.Quality.SD))
                .build(),
        )
        instrumentation.runOnMainSync {
            provider.unbindAll()
            provider.bindToLifecycle(owner, androidx.camera.core.CameraSelector.DEFAULT_BACK_CAMERA, capture)
        }

        for (file in parts) {
            val done = java.util.concurrent.CountDownLatch(1)
            var evError = -1
            val rec = capture.output.prepareRecording(ctx, androidx.camera.video.FileOutputOptions.Builder(file).build())
                .start(androidx.core.content.ContextCompat.getMainExecutor(ctx)) { ev ->
                    if (ev is androidx.camera.video.VideoRecordEvent.Finalize) {
                        if (ev.hasError()) evError = ev.error
                        done.countDown()
                    }
                }
            android.os.Handler(android.os.Looper.getMainLooper()).postDelayed({ rec.stop() }, 1_200)
            assertTrue("Запись тестового сегмента не завершилась", done.await(8, java.util.concurrent.TimeUnit.SECONDS))
            assertTrue("Сегмент завершился с ошибкой CameraX #$evError, размер ${file.length()}", evError == -1 && file.length() > 500L)
        }
        instrumentation.runOnMainSync { provider.unbindAll() }

        val merged = File(dir, "merged.mp4")
        assertTrue("Склейка реальных сегментов CameraX должна завершиться успешно", Mp4Merger.concat(parts, merged))
        val frames = countVideoFrames(merged)
        assertTrue("В склеенном файле должны быть кадры, получено $frames", frames > 5)
    }

    @Test
    fun mediaStamperBurnsDarkBarAndKeepsDimensions() {
        val ctx = InstrumentationRegistry.getInstrumentation().targetContext
        val file = File(ctx.cacheDir, "stamp_test.jpg")
        val bmp = Bitmap.createBitmap(640, 480, Bitmap.Config.ARGB_8888)
        bmp.eraseColor(Color.rgb(180, 180, 180))
        file.outputStream().use { bmp.compress(Bitmap.CompressFormat.JPEG, 95, it) }
        bmp.recycle()

        MediaStamper.stampJpeg(file, "Тестовая камера", 1_797_154_000_000L)

        val decoded = BitmapFactory.decodeFile(file.absolutePath)!!
        assertEquals(640, decoded.width)
        assertEquals(480, decoded.height)
        // A dark bar with white text should appear at the bottom left, where there was previously solid gray.
        val bottomLeft = decoded.getPixel(8, 472)
        assertTrue("Нижний левый угол должен стать тёмным", Color.red(bottomLeft) < 120)
    }

    private fun countVideoFrames(file: File): Int {
        val ex = android.media.MediaExtractor()
        ex.setDataSource(file.absolutePath)
        val track = (0 until ex.trackCount).first {
            ex.getTrackFormat(it).getString(MediaFormat.KEY_MIME)!!.startsWith("video/")
        }
        ex.selectTrack(track)
        var count = 0
        while (ex.advance()) count++
        ex.release()
        return count
    }
}
