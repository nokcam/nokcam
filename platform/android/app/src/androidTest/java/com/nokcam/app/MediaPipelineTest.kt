package com.nokcam.app

import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.graphics.Color
import android.media.MediaCodec
import android.media.MediaCodecInfo
import android.media.MediaFormat
import android.media.MediaMuxer
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith
import java.io.File

/** Живая проверка склейки MP4-буфера и вшивания метки на снимок на реальном устройстве. */
@RunWith(AndroidJUnit4::class)
class MediaPipelineTest {

    @Test
    fun mp4MergerConcatenatesThreeSegmentsWithoutFrameLoss() {
        val ctx = InstrumentationRegistry.getInstrumentation().targetContext
        val dir = File(ctx.cacheDir, "test_merge").apply { mkdirs(); listFiles()?.forEach { it.delete() } }
        val parts = (0 until 3).map { idx -> File(dir, "part_$idx.mp4") }
        parts.forEachIndexed { idx, file -> encodeSolidClip(file, hueColor(idx)) }

        val merged = File(dir, "merged.mp4")
        assertTrue("Склейка трёх сегментов должна завершиться успешно", Mp4Merger.concat(parts, merged))
        assertTrue(merged.length() > 10_000L)

        val frames = countVideoFrames(merged)
        assertTrue("Ожидали ~30 кадров в склеенном файле, получено $frames", frames in 24..36)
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
        // Внизу слева должна появиться тёмная полоса с белым текстом, раньше там был ровный серый цвет.
        val bottomLeft = decoded.getPixel(8, 472)
        assertTrue("Нижний левый угол должен стать тёмным", Color.red(bottomLeft) < 120)
    }

    private fun hueColor(idx: Int): Int = when (idx) {
        0 -> Color.rgb(60, 90, 140)
        1 -> Color.rgb(140, 90, 60)
        else -> Color.rgb(90, 140, 90)
    }

    /** Кодирует 10 кадров 10 fps (1 с) сплошного цвета через Surface + EGL (требование Qualcomm). */
    private fun encodeSolidClip(out: File, rgbColor: Int) {
        val w = 160
        val h = 120
        val format = MediaFormat.createVideoFormat(MediaFormat.MIMETYPE_VIDEO_AVC, w, h).apply {
            setInteger(MediaFormat.KEY_COLOR_FORMAT, MediaCodecInfo.CodecCapabilities.COLOR_FormatSurface)
            setInteger(MediaFormat.KEY_BIT_RATE, 300_000)
            setInteger(MediaFormat.KEY_FRAME_RATE, 10)
            setInteger(MediaFormat.KEY_I_FRAME_INTERVAL, 1)
        }
        val codec = MediaCodec.createEncoderByType(MediaFormat.MIMETYPE_VIDEO_AVC)
        codec.configure(format, null, null, MediaCodec.CONFIGURE_FLAG_ENCODE)
        val surface = codec.createInputSurface()

        val eglDisplay = android.opengl.EGL14.eglGetDisplay(android.opengl.EGL14.EGL_DEFAULT_DISPLAY)
        android.opengl.EGL14.eglInitialize(eglDisplay, null, 0, null, 0)
        val configs = arrayOfNulls<android.opengl.EGLConfig>(1)
        val numConfigs = IntArray(1)
        val attribList = intArrayOf(
            android.opengl.EGL14.EGL_RED_SIZE, 8,
            android.opengl.EGL14.EGL_GREEN_SIZE, 8,
            android.opengl.EGL14.EGL_BLUE_SIZE, 8,
            android.opengl.EGL14.EGL_RENDERABLE_TYPE, 4,
            android.opengl.EGL14.EGL_NONE,
        )
        android.opengl.EGL14.eglChooseConfig(eglDisplay, attribList, 0, configs, 0, 1, numConfigs, 0)
        val eglContext = android.opengl.EGL14.eglCreateContext(
            eglDisplay, configs[0], android.opengl.EGL14.EGL_NO_CONTEXT, intArrayOf(android.opengl.EGL14.EGL_CONTEXT_CLIENT_VERSION, 2, android.opengl.EGL14.EGL_NONE), 0,
        )
        val eglSurface = android.opengl.EGL14.eglCreateWindowSurface(
            eglDisplay, configs[0], surface, intArrayOf(android.opengl.EGL14.EGL_NONE), 0,
        )
        android.opengl.EGL14.eglMakeCurrent(eglDisplay, eglSurface, eglSurface, eglContext)
        android.opengl.GLES20.glViewport(0, 0, w, h)

        codec.start()
        val muxer = MediaMuxer(out.absolutePath, MediaMuxer.OutputFormat.MUXER_OUTPUT_MPEG_4)
        var track = -1
        var muxerStarted = false
        val info = MediaCodec.BufferInfo()

        try {
            for (i in 0..10) {
                if (i < 10) {
                    val r = Color.red(rgbColor) / 255f
                    val g = Color.green(rgbColor) / 255f
                    val b = Color.blue(rgbColor) / 255f
                    android.opengl.GLES20.glClearColor(r, g, b, 1f)
                    android.opengl.GLES20.glClear(android.opengl.GLES20.GL_COLOR_BUFFER_BIT)
                    android.opengl.EGLExt.eglPresentationTimeANDROID(eglDisplay, eglSurface, i * 100_000_000L)
                    android.opengl.EGL14.eglSwapBuffers(eglDisplay, eglSurface)
                } else {
                    codec.signalEndOfInputStream()
                }

                var outputDone = false
                var spins = 0
                while (!outputDone && spins++ < 200) {
                    val outIdx = codec.dequeueOutputBuffer(info, 10_000)
                    when {
                        outIdx == MediaCodec.INFO_TRY_AGAIN_LATER -> if (i == 10 && spins > 5) outputDone = true
                        outIdx == MediaCodec.INFO_OUTPUT_FORMAT_CHANGED -> {
                            track = muxer.addTrack(codec.outputFormat)
                            muxer.start()
                            muxerStarted = true
                        }
                        outIdx >= 0 -> {
                            val outBuf = codec.getOutputBuffer(outIdx)!!
                            if (info.flags and MediaCodec.BUFFER_FLAG_CODEC_CONFIG != 0) info.size = 0
                            if (info.size > 0 && muxerStarted) {
                                outBuf.position(info.offset)
                                outBuf.limit(info.offset + info.size)
                                muxer.writeSampleData(track, outBuf, info)
                            }
                            codec.releaseOutputBuffer(outIdx, false)
                            if (info.flags and MediaCodec.BUFFER_FLAG_END_OF_STREAM != 0) outputDone = true
                        }
                    }
                }
            }
        } finally {
            codec.stop()
            codec.release()
            surface.release()
            android.opengl.EGL14.eglDestroySurface(eglDisplay, eglSurface)
            android.opengl.EGL14.eglDestroyContext(eglDisplay, eglContext)
            android.opengl.EGL14.eglTerminate(eglDisplay)
            if (muxerStarted) muxer.stop()
            muxer.release()
        }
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
