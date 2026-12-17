package com.nokcam.app

import android.Manifest
import android.content.Context
import android.content.pm.PackageManager
import android.graphics.Bitmap
import android.util.Base64
import android.util.Log
import android.util.Size
import androidx.camera.camera2.interop.Camera2CameraInfo
import androidx.camera.core.CameraInfo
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
@androidx.annotation.OptIn(androidx.camera.camera2.interop.ExperimentalCamera2Interop::class)
class CameraController(
    private val context: Context,
    private val lifecycleOwner: LifecycleOwner,
    private val previewView: PreviewView,
    private val onMotionSnapshot: (String, File, File) -> Unit,
    private val onPreviewFrame: (String, Int) -> Unit,
    private val onNewAlert: (String) -> Unit,
) {
    private val analysisExecutor: ExecutorService = Executors.newSingleThreadExecutor()
    private var cameraProvider: ProcessCameraProvider? = null
    private var imageCapture: ImageCapture? = null
    private var videoCapture: androidx.camera.video.VideoCapture<androidx.camera.video.Recorder>? = null
    private var activeCamera: androidx.camera.core.Camera? = null
    private var previewUseCase: Preview? = null
    private var analysisUseCase: ImageAnalysis? = null
    @Volatile private var previewStreamEnabled = true
    @Volatile private var previewStreamBound = true
    private var lastBoundSelector: CameraSelector? = null
    private var torchOffRunnable: Runnable? = null
    private val mainHandler = android.os.Handler(android.os.Looper.getMainLooper())
    private val videoRecorder = VideoRecorder(context, File(context.filesDir, "events/videos"))
    private var motionLatched = false
    @Volatile var previewEnabled = false
    @Volatile var lastAnalysisAtMs = 0L
    @Volatile var recordAudioEnabled = false
    @Volatile var flashInDark = false
    @Volatile var eventClipSecs: Long = 15L
    @Volatile var torchDurationMs = 7_000L
    @Volatile var selectedCameraId: String? = null
    var onVideoReady: ((String, File) -> Unit)? = null
    private var lastPreviewAt = 0L
    private var lastColorBufferAtMs = 0L
    private var lastAnalyzedFrameNs = 0L
    private val colorFrameBuffer = ArrayDeque<ColorFrame>()
    private data class ColorFrame(val timestampMs: Long, val jpeg: ByteArray, val luma: Float)

    /** Фактически активная камера CameraX (а не только сохранённый в настройках ID). */
    fun currentCameraId(): String? =
        activeCamera?.cameraInfo?.let { Camera2CameraInfo.from(it).cameraId } ?: selectedCameraId
    private val dateFormat = SimpleDateFormat("yyyyMMdd_HHmmss", Locale.US)

    fun setRingBufferEnabled(enabled: Boolean) {
        videoRecorder.setRingBufferEnabled(enabled)
    }

    fun latestRingSegment(): File? = videoRecorder.latestRingSegment()

    fun startEmergencyForAlert(alertId: String) {
        // Если тревога подтверждена во время обычного ролика — переводим текущую запись в аварийную.
        videoRecorder.eventDurationSecs = eventClipSecs
        videoRecorder.startEventRecording(alertId, recordAudioEnabled, emergency = true) { id, file, ok ->
            if (ok) NativeBridge.markVideo(id, file.absolutePath)
        }
    }

    data class CameraOption(val id: String, val facing: Int, val hasFlash: Boolean)

    /** Список камер устройства (задняя / фронтальная / внешняя) для настроек. */
    fun listCameras(): List<CameraOption> {
        if (!hasPermission()) return emptyList()
        return try {
            ProcessCameraProvider.getInstance(context).get().availableCameraInfos.map { info ->
                CameraOption(Camera2CameraInfo.from(info).cameraId, info.lensFacing ?: -1, info.hasFlashUnit())
            }
        } catch (e: Exception) {
            Log.w("nokcam", "Не удалось получить список камер", e)
            emptyList()
        }
    }

    private fun selectorFor(provider: ProcessCameraProvider): CameraSelector {
        val id = selectedCameraId ?: return CameraSelector.DEFAULT_BACK_CAMERA
        val available = provider.availableCameraInfos
        val found = available.firstOrNull { Camera2CameraInfo.from(it).cameraId == id }
            ?: available.firstOrNull { it.lensFacing == CameraSelector.LENS_FACING_BACK }
            ?: available.firstOrNull()
        return if (found != null) {
            CameraSelector.Builder().addCameraFilter { listOf(found) }.build()
        } else {
            CameraSelector.DEFAULT_BACK_CAMERA
        }
    }

    fun setTorch(enabled: Boolean, durationMs: Long = 0L) {
        mainHandler.post {
            try {
                activeCamera?.cameraControl?.enableTorch(enabled)
                torchOffRunnable?.let { mainHandler.removeCallbacks(it) }
                if (enabled && durationMs > 0) {
                    val off = Runnable { activeCamera?.cameraControl?.enableTorch(false) }
                    torchOffRunnable = off
                    mainHandler.postDelayed(off, durationMs)
                }
            } catch (e: Exception) {
                Log.w("nokcam", "Не удалось переключить вспышку", e)
            }
        }
    }

    fun hasPermission(): Boolean =
        ContextCompat.checkSelfPermission(context, Manifest.permission.CAMERA) ==
            PackageManager.PERMISSION_GRANTED

    /** Состояние цифрового зума: ограничиваем 4×, чтобы картинка не превращалась в пиксельную кашу. */
    fun zoomInfo(): String {
        val zs = activeCamera?.cameraInfo?.zoomState?.value
            ?: return "{\"ok\":false}"
        val min = zs.minZoomRatio.coerceAtLeast(1f)
        val max = zs.maxZoomRatio.coerceAtMost(4f).coerceAtLeast(min)
        return org.json.JSONObject()
            .put("ok", true)
            .put("ratio", zs.zoomRatio.toDouble().coerceIn(min.toDouble(), max.toDouble()))
            .put("min", min.toDouble())
            .put("max", max.toDouble())
            .toString()
    }

    fun setZoom(ratio: Float): String {
        val info = try { org.json.JSONObject(zoomInfo()) } catch (e: Exception) { null }
        if (info == null || !info.optBoolean("ok")) return "{\"ok\":false}"
        val target = ratio.coerceIn(info.optDouble("min", 1.0).toFloat(), info.optDouble("max", 4.0).toFloat())
        mainHandler.post {
            try {
                activeCamera?.cameraControl?.setZoomRatio(target)
            } catch (e: Exception) {
                Log.w("nokcam", "Не удалось установить зум $target", e)
            }
        }
        return info.put("ratio", target.toDouble()).toString()
    }

    fun start() {
        if (!hasPermission()) return
        // Повторный вызов из перерисовки WebView не должен пересоздавать конвейер камеры.
        if (cameraProvider != null && activeCamera != null) return
        val future = ProcessCameraProvider.getInstance(context)
        future.addListener({
            try {
                val provider = future.get()
                cameraProvider = provider

                imageCapture = ImageCapture.Builder()
                    .setCaptureMode(ImageCapture.CAPTURE_MODE_MINIMIZE_LATENCY)
                    // 1280×960 достаточно для охранного снимка и отправляется в Telegram за доли секунды.
                    .setResolutionSelector(
                        androidx.camera.core.resolutionselector.ResolutionSelector.Builder()
                            .setResolutionStrategy(
                                androidx.camera.core.resolutionselector.ResolutionStrategy(
                                    Size(1280, 960),
                                    androidx.camera.core.resolutionselector.ResolutionStrategy.FALLBACK_RULE_CLOSEST_HIGHER_THEN_LOWER,
                                )
                            )
                            .build()
                    )
                    .build()

                val analysis = ImageAnalysis.Builder()
                    .setResolutionSelector(
                        androidx.camera.core.resolutionselector.ResolutionSelector.Builder()
                            .setResolutionStrategy(
                                androidx.camera.core.resolutionselector.ResolutionStrategy(
                                    // 640×360 нужен для цветного буфера момента события; детектор всё равно получает 160×90.
                                    Size(640, 360),
                                    androidx.camera.core.resolutionselector.ResolutionStrategy.FALLBACK_RULE_CLOSEST_HIGHER_THEN_LOWER,
                                )
                            )
                            .build()
                    )
                    .setBackpressureStrategy(ImageAnalysis.STRATEGY_KEEP_ONLY_LATEST)
                    .build()
                analysis.setAnalyzer(analysisExecutor, ::analyzeFrame)
                analysisUseCase = analysis
                activeCamera = bindPipeline(provider)
            } catch (e: Exception) {
                Log.e("nokcam", "Не удалось запустить камеру", e)
            }
        }, ContextCompat.getMainExecutor(context))
    }

    private fun bindPipeline(provider: ProcessCameraProvider): androidx.camera.core.Camera {
        val selector = selectorFor(provider)
        lastBoundSelector = selector
        val cam = videoRecorder.bind(
            provider = provider,
            lifecycleOwner = lifecycleOwner,
            cameraSelector = selector,
            viewPort = previewView.viewPort,
            // Preview привязываем отдельно от основной группы: тогда его отвязка за погашенным
            // экраном не перезапускает сессию детектора, снимков и видеозаписи.
            preview = null,
            imageCapture = imageCapture!!,
            analysis = analysisUseCase!!,
        )
        previewStreamBound = false
        applyPreviewBinding(provider, selector)
        return cam
    }

    private fun applyPreviewBinding(provider: ProcessCameraProvider, selector: CameraSelector) {
        if (previewStreamEnabled && !previewStreamBound) {
            try {
                val p = Preview.Builder().build().also {
                    it.setSurfaceProvider(previewView.surfaceProvider)
                }
                provider.bindToLifecycle(lifecycleOwner, selector, p)
                previewUseCase = p
                previewStreamBound = true
            } catch (e: Exception) {
                Log.w("nokcam", "Не удалось привязать видоискатель камеры", e)
            }
        } else if (!previewStreamEnabled && previewStreamBound) {
            try {
                previewUseCase?.let { provider.unbind(it) }
                previewUseCase = null
                previewStreamBound = false
            } catch (e: Exception) {
                Log.w("nokcam", "Не удалось отвязать видоискатель камеры", e)
            }
        }
    }

    /** Отвязывает видоискатель Preview за погашенным экраном/в фоне, оставляя детектор, снимки и запись. */
    fun setPreviewStreamEnabled(enabled: Boolean) {
        previewStreamEnabled = enabled
        mainHandler.post {
            val provider = cameraProvider ?: return@post
            if (activeCamera == null) return@post
            // Во время записи события не отвязываем Preview при погашении экрана: на части HAL
            // пересоздание сессии в этот момент обрывает сегменты Recorder (пустые 2-секундные файлы).
            if (!previewStreamEnabled && videoRecorder.hasActiveEvent()) {
                mainHandler.postDelayed({ setPreviewStreamEnabled(previewStreamEnabled) }, 2_000L)
                return@post
            }
            applyPreviewBinding(provider, lastBoundSelector ?: selectorFor(provider))
        }
    }

    /** При зависании потока возвращаем Preview в сессию: на части HAL отвязка Preview может останавливать кадры. */
    fun forcePreviewForRecovery() {
        previewStreamEnabled = true
        mainHandler.post {
            val provider = cameraProvider ?: return@post
            if (activeCamera == null) return@post
            applyPreviewBinding(provider, lastBoundSelector ?: selectorFor(provider))
        }
    }

    fun isPreviewBound(): Boolean = previewStreamBound

    fun setEmergencyRecording(active: Boolean) {
        videoRecorder.eventDurationSecs = eventClipSecs
        if (!active) {
            videoRecorder.stopEventRecording(keepEmergency = false)
        }
    }

    fun isRecording(): Boolean = videoRecorder.isRecording()

    /** Сохраняет последний цветной кадр из буфера для технического отчёта на хаб (например, LENS-01). */
    fun saveLatestBufferedFrame(): File? {
        val frame = synchronized(colorFrameBuffer) { colorFrameBuffer.lastOrNull() } ?: return null
        return try {
            val dir = File(context.filesDir, "events/snapshots").apply { mkdirs() }
            val file = File(dir, "tech_${dateFormat.format(Date(frame.timestampMs))}.jpg")
            file.writeBytes(frame.jpeg)
            MediaStamper.stampJpeg(file, currentPlaceName(), frame.timestampMs)
            file
        } catch (e: Exception) {
            Log.w("nokcam", "Не удалось сохранить кадр для техотчёта: ${e.message}")
            null
        }
    }

    fun isEmergencyRecording(): Boolean = videoRecorder.isEmergencyMode()

    fun recordingStartedAtMs(): Long = videoRecorder.recordingStartedAtMs

    fun stop() {
        videoRecorder.stopAll()
        try {
            cameraProvider?.unbindAll()
        } catch (e: Exception) {
            Log.w("nokcam", "Ошибка остановки камеры", e)
        }
        motionLatched = false
        activeCamera = null
        imageCapture = null
        videoCapture = null
        previewUseCase = null
        analysisUseCase = null
        lastBoundSelector = null
    }

    private fun analyzeFrame(proxy: ImageProxy) {
        val nowNs = System.nanoTime()
        // В покое анализируем до 10 кадров/с вместо 30: запись и кольцевой буфер идут аппаратно,
        // а при движении (motionLatched) или открытом превью обрабатываем каждый кадр без пропусков.
        if (!motionLatched && !previewEnabled && nowNs - lastAnalyzedFrameNs < IDLE_ANALYSIS_INTERVAL_NS) {
            proxy.close()
            return
        }
        lastAnalyzedFrameNs = nowNs
        lastAnalysisAtMs = System.currentTimeMillis()
        try {
            val rawGray = extractLuma(proxy) ?: return
            val rotation = proxy.imageInfo.rotationDegrees
            val gray = rotateLuma(rawGray, proxy.width, proxy.height, rotation)
            val width = if (rotation == 90 || rotation == 270) proxy.height else proxy.width
            val height = if (rotation == 90 || rotation == 270) proxy.width else proxy.height
            // Детектор в ядре всегда получает лёгкий кадр 160×90 независимо от разрешения анализа.
            val detectGray = downsampleLuma(gray, width, height, 160, 90)
            val detectW = minOf(160, width)
            val detectH = minOf(90, height)
            val hour = java.util.Calendar.getInstance().get(java.util.Calendar.HOUR_OF_DAY)
            val motion = NativeBridge.processGrayFrame(detectGray, detectW, detectH, hour)
            if (previewEnabled) {
                val now = System.currentTimeMillis()
                if (now - lastPreviewAt >= 200) {
                    lastPreviewAt = now
                    val jpeg = lumaToJpegBase64(detectGray, detectW, detectH)
                    if (jpeg != null) onPreviewFrame(jpeg, motion)
                }
            }
            val nowMs = System.currentTimeMillis()
            if (nowMs - lastColorBufferAtMs >= COLOR_BUFFER_INTERVAL_MS) {
                lastColorBufferAtMs = nowMs
                bufferColorFrame(proxy, rotation, nowMs)
            }
            if (motion == 2) {
                motionLatched = true
                val alertId = NativeBridge.takeLastAlertId() ?: return
                val isDark = try {
                    org.json.JSONObject(NativeBridge.statusJson()).optDouble("mean_luma", 255.0) < 30.0
                } catch (e: Exception) { false }
                if (isDark && flashInDark && activeCamera?.cameraInfo?.hasFlashUnit() == true) {
                    // Сначала подсвечиваем сцену на 400 мс, чтобы снимок и ролик были видимыми (ТЗ, п. 5.4).
                    setTorch(true, torchDurationMs)
                    mainHandler.postDelayed({
                        captureSnapshot(alertId)
                        startAlertRecording(alertId)
                        onNewAlert(alertId)
                    }, 400)
                } else {
                    // Даём 2.5 с, чтобы серия взмахов вошла в объектив (детектор может среагировать
                    // на первый край руки за секунды до основного движения), и берём кадр с пиком изменения.
                    mainHandler.postDelayed({
                        captureSnapshotFromBuffer(alertId)
                        onNewAlert(alertId)
                    }, 2_500L)
                    startAlertRecording(alertId)
                }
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

    private fun startAlertRecording(alertId: String) {
        videoRecorder.eventDurationSecs = eventClipSecs
        videoRecorder.startEventRecording(alertId, withAudio = recordAudioEnabled, emergency = false) { id, file, ok ->
            if (ok) {
                NativeBridge.markVideo(id, file.absolutePath)
                onVideoReady?.invoke(id, file)
            }
        }
    }

    private fun downsampleLuma(src: ByteArray, width: Int, height: Int, targetW: Int, targetH: Int): ByteArray {
        if (width <= targetW || height <= targetH) return src
        val out = ByteArray(targetW * targetH)
        for (y in 0 until targetH) {
            val sy = (y * height) / targetH
            for (x in 0 until targetW) {
                out[y * targetW + x] = src[sy * width + (x * width) / targetW]
            }
        }
        return out
    }

    /** Сохраняет цветной кадр из YUV_420_888 в кольцевой буфер последних секунд (для мгновенной тревоги). */
    private fun bufferColorFrame(proxy: ImageProxy, rotation: Int, nowMs: Long) {
        try {
            val nv21 = yuv420ToNv21(proxy)
            // Средняя яркость Y-плоскости с шагом 16 пикселей: нужна для выбора кадра с самим движением.
            var lumaSum = 0L
            var lumaCount = 0
            val yLimit = proxy.width * proxy.height
            var idx = 0
            while (idx < yLimit) {
                lumaSum += nv21[idx].toInt() and 0xFF
                lumaCount++
                idx += 16
            }
            val meanLuma = if (lumaCount > 0) lumaSum.toFloat() / lumaCount else 0f
            val rawJpeg = ByteArrayOutputStream()
            android.graphics.YuvImage(nv21, android.graphics.ImageFormat.NV21, proxy.width, proxy.height, null)
                .compressToJpeg(android.graphics.Rect(0, 0, proxy.width, proxy.height), 75, rawJpeg)
            val jpeg = rotateJpegBytes(rawJpeg.toByteArray(), rotation)
            synchronized(colorFrameBuffer) {
                colorFrameBuffer.addLast(ColorFrame(nowMs, jpeg, meanLuma))
                while (colorFrameBuffer.size > COLOR_BUFFER_MAX) colorFrameBuffer.removeFirst()
            }
        } catch (e: Exception) {
            Log.w("nokcam", "Не удалось сохранить кадр в цветной буфер: ${e.message}")
        }
    }

    private fun rotateJpegBytes(jpeg: ByteArray, rotation: Int): ByteArray {
        if (rotation == 0) return jpeg
        val src = android.graphics.BitmapFactory.decodeByteArray(jpeg, 0, jpeg.size) ?: return jpeg
        val matrix = android.graphics.Matrix().apply { postRotate(rotation.toFloat()) }
        val rotated = Bitmap.createBitmap(src, 0, 0, src.width, src.height, matrix, true)
        if (rotated != src) src.recycle()
        val out = ByteArrayOutputStream()
        rotated.compress(Bitmap.CompressFormat.JPEG, 82, out)
        rotated.recycle()
        return out.toByteArray()
    }

    /** Конвертирует плоскости YUV_420_888 с учётом rowStride/pixelStride в полу-плоский NV21. */
    private fun yuv420ToNv21(proxy: ImageProxy): ByteArray {
        val width = proxy.width
        val height = proxy.height
        val out = ByteArray(width * height * 3 / 2)
        val yPlane = proxy.planes[0]
        val uPlane = proxy.planes[1]
        val vPlane = proxy.planes[2]
        val yBuf = yPlane.buffer.duplicate()
        for (row in 0 until height) {
            yBuf.position(row * yPlane.rowStride)
            yBuf.get(out, row * width, width)
        }
        val chromaH = height / 2
        val chromaW = width / 2
        val vBuf = vPlane.buffer.duplicate()
        val uBuf = uPlane.buffer.duplicate()
        var pos = width * height
        val rowV = ByteArray(vPlane.rowStride)
        val rowU = ByteArray(uPlane.rowStride)
        for (row in 0 until chromaH) {
            vBuf.position(row * vPlane.rowStride)
            vBuf.get(rowV, 0, minOf(rowV.size, vBuf.remaining()))
            uBuf.position(row * uPlane.rowStride)
            uBuf.get(rowU, 0, minOf(rowU.size, uBuf.remaining()))
            for (col in 0 until chromaW) {
                out[pos++] = rowV[col * vPlane.pixelStride]
                out[pos++] = rowU[col * uPlane.pixelStride]
            }
        }
        return out
    }

    /** Отправляет кадр из буфера с максимальным изменением яркости (само движение), а полный снимок обновляет запись позже. */
    private fun captureSnapshotFromBuffer(alertId: String) {
        val now = System.currentTimeMillis()
        val frame = synchronized(colorFrameBuffer) {
            if (colorFrameBuffer.isEmpty()) {
                null
            } else {
                val sortedLuma = colorFrameBuffer.map { it.luma }.sorted()
                val medianLuma = sortedLuma[sortedLuma.size / 2]
                val last = colorFrameBuffer.lastOrNull()
                // Берём кадр с пиковым изменением яркости относительно фона буфера, а не слепо последний:
                // за 400 мс выдержки в буфере есть и пустые кадры до входа объекта, и сам объект.
                val peak = colorFrameBuffer.maxByOrNull { kotlin.math.abs(it.luma - medianLuma) }
                if (peak != null && kotlin.math.abs(peak.luma - medianLuma) >= 4f) peak else last
            }
        }
        if (frame == null || now - frame.timestampMs > 2_500L) {
            captureSnapshot(alertId)
            return
        }
        try {
            val dir = File(context.filesDir, "events/snapshots").apply { mkdirs() }
            val file = File(dir, "event_${dateFormat.format(Date(frame.timestampMs))}_pre.jpg")
            file.writeBytes(frame.jpeg)
            MediaStamper.stampJpeg(file, currentPlaceName(), frame.timestampMs)
            val thumb = makeLightThumb(file)
            onMotionSnapshot(alertId, file, thumb)
            // Полноразмерный takePicture во время записи заставляет HAL Xiaomi перестраивать сессию
            // и роняет видеосегменты в пустые файлы — делаем его после завершения ролика события.
            mainHandler.postDelayed({ captureHiResSnapshot(alertId) }, eventClipSecs * 1_000L + 2_000L)
        } catch (e: Exception) {
            Log.w("nokcam", "Ошибка сохранения кадра из буфера: ${e.message}")
            captureSnapshot(alertId)
        }
    }

    private fun captureHiResSnapshot(alertId: String) {
        val capture = imageCapture ?: return
        val dir = File(context.filesDir, "events/snapshots").apply { mkdirs() }
        val file = File(dir, "event_${dateFormat.format(Date())}_hi.jpg")
        capture.takePicture(
            ImageCapture.OutputFileOptions.Builder(file).build(),
            ContextCompat.getMainExecutor(context),
            object : ImageCapture.OnImageSavedCallback {
                override fun onImageSaved(output: ImageCapture.OutputFileResults) {
                    MediaStamper.stampJpeg(file, currentPlaceName())
                    NativeBridge.markSnapshot(alertId, file.absolutePath)
                }

                override fun onError(exception: ImageCaptureException) {
                    Log.w("nokcam", "Не удалось сохранить полный снимок после буфера: ${exception.message}")
                }
            },
        )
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

    /** Поворачивает плоский буфер яркости под ориентацию экрана (в портрете сенсор отдаёт кадр боком). */
    private fun rotateLuma(src: ByteArray, width: Int, height: Int, degrees: Int): ByteArray {
        if (degrees == 0 || width * height != src.size) return src
        val out = ByteArray(src.size)
        when (degrees) {
            90 -> for (y in 0 until height) for (x in 0 until width) out[x * height + (height - 1 - y)] = src[y * width + x]
            180 -> for (i in src.indices) out[src.size - 1 - i] = src[i]
            270 -> for (y in 0 until height) for (x in 0 until width) out[(width - 1 - x) * height + y] = src[y * width + x]
            else -> return src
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

    /** Лёгкий превью-кадр 480×360 (~25 КБ) для мгновенной отправки в Telegram на слабой сети. */
    private fun makeLightThumb(full: File): File {
        return try {
            val src = android.graphics.BitmapFactory.decodeFile(full.absolutePath) ?: return full
            val scale = 480f / src.width
            val thumbBmp = android.graphics.Bitmap.createScaledBitmap(
                src, 480, (src.height * scale).toInt().coerceAtLeast(1), true,
            )
            val outFile = File(full.parentFile, "thumb_${full.name}")
            outFile.outputStream().use { thumbBmp.compress(android.graphics.Bitmap.CompressFormat.JPEG, 72, it) }
            thumbBmp.recycle()
            src.recycle()
            outFile
        } catch (e: Exception) {
            Log.w("nokcam", "Не удалось создать лёгкий превью-кадр", e)
            full
        }
    }

    private fun currentPlaceName(): String =
        try {
            org.json.JSONObject(NativeBridge.homeStateJson()).optString("place_name", "Камера")
        } catch (e: Exception) { "Камера" }

    fun takeManualSnapshot(onSaved: (File) -> Unit) {
        // Камера могла только начать подниматься по команде startCamera(): ждём готовности до 4 с,
        // иначе снимок молча терялся при холодном старте.
        Thread {
            var capture = imageCapture
            val deadline = System.currentTimeMillis() + 4_000L
            while (capture == null && System.currentTimeMillis() < deadline) {
                Thread.sleep(200)
                capture = imageCapture
            }
            val ready = capture
            if (ready == null) {
                Log.w("nokcam", "Ручной снимок невозможен: камера не инициализировалась за 4 с")
                return@Thread
            }
            ContextCompat.getMainExecutor(context).execute {
                val dir = File(context.filesDir, "events/snapshots").apply { mkdirs() }
                val file = File(dir, "manual_${dateFormat.format(Date())}.jpg")
                ready.takePicture(
                    ImageCapture.OutputFileOptions.Builder(file).build(),
                    ContextCompat.getMainExecutor(context),
                    object : ImageCapture.OnImageSavedCallback {
                        override fun onImageSaved(output: ImageCapture.OutputFileResults) {
                            Thread { MediaStamper.stampJpeg(file, currentPlaceName()) }.start()
                            onSaved(file)
                        }
                        override fun onError(exception: ImageCaptureException) {
                            Log.e("nokcam", "Не удалось сохранить ручной снимок", exception)
                        }
                    },
                )
            }
        }.start()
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
                    MediaStamper.stampJpeg(file, currentPlaceName())
                    val thumb = makeLightThumb(file)
                    onMotionSnapshot(alertId, file, thumb)
                }

                override fun onError(exception: ImageCaptureException) {
                    Log.e("nokcam", "Не удалось сохранить снимок события", exception)
                }
            },
        )
    }

    companion object {
        private const val COLOR_BUFFER_INTERVAL_MS = 150L
        private const val COLOR_BUFFER_MAX = 16
        private const val IDLE_ANALYSIS_INTERVAL_NS = 100_000_000L
    }
}
