package com.nokcam.app

import android.Manifest
import android.content.Context
import android.content.pm.PackageManager
import android.graphics.Bitmap
import android.util.Base64
import android.util.Log
import android.util.Size
import androidx.camera.core.CameraSelector
import androidx.camera.core.ImageAnalysis
import androidx.camera.core.ImageCapture
import androidx.camera.core.ImageCaptureException
import androidx.camera.core.ImageProxy
import androidx.camera.core.Preview
import androidx.camera.lifecycle.ProcessCameraProvider
import androidx.camera.view.PreviewView
import androidx.core.content.ContextCompat
import androidx.lifecycle.LifecycleOwner
import java.io.ByteArrayOutputStream
import java.io.File
import java.text.SimpleDateFormat
import java.util.Date
import java.util.Locale
import java.util.concurrent.ExecutorService
import java.util.concurrent.Executors

/** Прослойка камеры на CameraX: предпросмотр, кадры яркости в ядро и JPEG при движении (ТЗ, 5.3–5.6). */
class CameraController(
    private val context: Context,
    private val lifecycleOwner: LifecycleOwner,
    private val previewView: PreviewView,
    private val onMotionSnapshot: (String, File) -> Unit,
    private val onPreviewFrame: (String, Int) -> Unit,
    private val onNewAlert: (String) -> Unit,
) {
    private val analysisExecutor: ExecutorService = Executors.newSingleThreadExecutor()
    private var cameraProvider: ProcessCameraProvider? = null
    private var imageCapture: ImageCapture? = null
    private var videoCapture: androidx.camera.video.VideoCapture<androidx.camera.video.Recorder>? = null
    private val videoRecorder = VideoRecorder(context, File(context.filesDir, "events/videos"))
    private var motionLatched = false
    @Volatile var previewEnabled = false
    @Volatile var recordAudioEnabled = false
    private var lastPreviewAt = 0L
    private val dateFormat = SimpleDateFormat("yyyyMMdd_HHmmss", Locale.US)

    fun hasPermission(): Boolean =
        ContextCompat.checkSelfPermission(context, Manifest.permission.CAMERA) ==
            PackageManager.PERMISSION_GRANTED

    fun start() {
        if (!hasPermission()) return
        val future = ProcessCameraProvider.getInstance(context)
        future.addListener({
            try {
                val provider = future.get()
                cameraProvider = provider

                val preview = Preview.Builder().build().also {
                    it.setSurfaceProvider(previewView.surfaceProvider)
                }
                imageCapture = ImageCapture.Builder()
                    .setCaptureMode(ImageCapture.CAPTURE_MODE_MINIMIZE_LATENCY)
                    .build()

                val analysis = ImageAnalysis.Builder()
                    .setResolutionSelector(
                        androidx.camera.core.resolutionselector.ResolutionSelector.Builder()
                            .setResolutionStrategy(
                                androidx.camera.core.resolutionselector.ResolutionStrategy(
                                    Size(160, 90),
                                    androidx.camera.core.resolutionselector.ResolutionStrategy.FALLBACK_RULE_CLOSEST_LOWER_THEN_HIGHER,
                                )
                            )
                            .build()
                    )
                    .setBackpressureStrategy(ImageAnalysis.STRATEGY_KEEP_ONLY_LATEST)
                    .build()
                analysis.setAnalyzer(analysisExecutor, ::analyzeFrame)

                videoCapture = videoRecorder.bind(
                    provider = provider,
                    lifecycleOwner = lifecycleOwner,
                    cameraSelector = CameraSelector.DEFAULT_BACK_CAMERA,
                    viewPort = previewView.viewPort,
                    preview = preview,
                    imageCapture = imageCapture!!,
                    analysis = analysis,
                )
            } catch (e: Exception) {
                Log.e("nokcam", "Не удалось запустить камеру", e)
            }
        }, ContextCompat.getMainExecutor(context))
    }

    fun setEmergencyRecording(active: Boolean) {
        if (active) {
            videoCapture?.let { capture ->
                videoRecorder.startEventRecording(capture, withAudio = recordAudioEnabled, emergency = true) { _, _ -> }
            }
        } else {
            videoRecorder.stopEventRecording(keepEmergency = false)
        }
    }

    fun stop() {
        videoRecorder.stopAll()
        try {
            cameraProvider?.unbindAll()
        } catch (e: Exception) {
            Log.w("nokcam", "Ошибка остановки камеры", e)
        }
        motionLatched = false
    }

    private fun analyzeFrame(proxy: ImageProxy) {
        try {
            val gray = extractLuma(proxy) ?: return
            val hour = java.util.Calendar.getInstance().get(java.util.Calendar.HOUR_OF_DAY)
            val motion = NativeBridge.processGrayFrame(gray, proxy.width, proxy.height, hour)
            if (previewEnabled) {
                val now = System.currentTimeMillis()
                if (now - lastPreviewAt >= 200) {
                    lastPreviewAt = now
                    val jpeg = lumaToJpegBase64(gray, proxy.width, proxy.height)
                    if (jpeg != null) onPreviewFrame(jpeg, motion)
                }
            }
            if (motion == 2) {
                motionLatched = true
                val alertId = NativeBridge.takeLastAlertId() ?: return
                captureSnapshot(alertId)
                videoCapture?.let { capture ->
                    videoRecorder.startEventRecording(capture, withAudio = recordAudioEnabled, emergency = false) { _, _ -> }
                }
                onNewAlert(alertId)
            } else if (motion == 1) {
                motionLatched = true
            } else if (motion == 0) {
                motionLatched = false
            }
        } catch (e: Exception) {
            Log.e("nokcam", "Ошибка анализа кадра", e)
        } finally {
            proxy.close()
        }
    }

    /** В YUV_420_888 первый план — это и есть чёрно-белая яркость без лишних вычислений. */
    private fun extractLuma(proxy: ImageProxy): ByteArray? {
        val plane = proxy.planes.firstOrNull() ?: return null
        val buffer = plane.buffer
        val rowStride = plane.rowStride
        val pixelStride = plane.pixelStride
        val width = proxy.width
        val height = proxy.height
        val out = ByteArray(width * height)
        val row = ByteArray(rowStride)
        var pos = 0
        for (y in 0 until height) {
            buffer.position(y * rowStride)
            buffer.get(row, 0, minOf(rowStride, buffer.remaining()))
            if (pixelStride == 1) {
                System.arraycopy(row, 0, out, pos, width)
                pos += width
            } else {
                for (x in 0 until width) {
                    out[pos++] = row[x * pixelStride]
                }
            }
        }
        return out
    }

    /** Маленький кадр яркости 160×90 в JPEG для превью мастера — дёшево и работает на Android 7. */
    private fun lumaToJpegBase64(gray: ByteArray, width: Int, height: Int): String? = try {
        val pixels = IntArray(width * height)
        for (i in gray.indices) {
            val g = gray[i].toInt() and 0xFF
            pixels[i] = 0xFF000000.toInt() or (g shl 16) or (g shl 8) or g
        }
        val bitmap = Bitmap.createBitmap(pixels, width, height, Bitmap.Config.ARGB_8888)
        val out = ByteArrayOutputStream()
        bitmap.compress(Bitmap.CompressFormat.JPEG, 70, out)
        bitmap.recycle()
        Base64.encodeToString(out.toByteArray(), Base64.NO_WRAP)
    } catch (e: Exception) {
        Log.w("nokcam", "Не удалось закодировать кадр превью", e)
        null
    }

    private fun captureSnapshot(alertId: String) {
        val capture = imageCapture ?: return
        val dir = File(context.filesDir, "events/snapshots").apply { mkdirs() }
        val file = File(dir, "event_${dateFormat.format(Date())}.jpg")
        val options = ImageCapture.OutputFileOptions.Builder(file).build()
        capture.takePicture(
            options,
            ContextCompat.getMainExecutor(context),
            object : ImageCapture.OnImageSavedCallback {
                override fun onImageSaved(output: ImageCapture.OutputFileResults) {
                    onMotionSnapshot(alertId, file)
                }

                override fun onError(exception: ImageCaptureException) {
                    Log.e("nokcam", "Не удалось сохранить снимок события", exception)
                }
            },
        )
    }
}
