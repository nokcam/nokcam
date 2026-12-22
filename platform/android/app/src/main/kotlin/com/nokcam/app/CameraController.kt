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
import androidx.camera.core.CameraState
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

/** CameraX camera wrapper: preview, luma frames to the core, and JPEG snapshots on motion (spec, sec. 5.3–5.6). */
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
    @Volatile private var previewStreamEnabled = false
    @Volatile private var previewStreamBound = false
    private var lastBoundSelector: CameraSelector? = null
    private var torchOffRunnable: Runnable? = null
    private val pendingRunnables = mutableListOf<Runnable>()
    private val mainHandler = android.os.Handler(android.os.Looper.getMainLooper())

    private fun postTracked(delayMs: Long, block: () -> Unit) {
        val task = object : Runnable {
            override fun run() {
                synchronized(pendingRunnables) { pendingRunnables.remove(this) }
                block()
            }
        }
        synchronized(pendingRunnables) { pendingRunnables.add(task) }
        mainHandler.postDelayed(task, delayMs)
    }

    @Volatile private var providerReinitRunning = false

    /**
     * Full CameraX escalation (spec, sec. 5.10 CAM-01): when the HAL wedges with
     * stream_config_error on every start and neither stop/start cycles nor lens switches
     * help, tear the whole provider down and re-create it. A wedged HAL session survives
     * use-case rebinding and only clears when the provider (and its camera thread) is
     * destroyed — this achieves that in-process instead of an app restart. Rate-limited
     * by the caller; runs off the main thread, [onDone] is delivered on the main thread.
     */
    fun reinitProvider(onDone: (Boolean) -> Unit) {
        if (providerReinitRunning) { mainHandler.post { onDone(false) }; return }
        providerReinitRunning = true
        val oldProvider = cameraProvider
        try {
            oldProvider?.unbindAll()
        } catch (e: Exception) {
            Log.w("nokcam", "unbindAll before provider shutdown failed", e)
        }
        Thread {
            var ok = false
            try {
                oldProvider?.shutdownAsync()?.get(4, java.util.concurrent.TimeUnit.SECONDS)
                val newProvider = ProcessCameraProvider.getInstance(context)
                    .get(4, java.util.concurrent.TimeUnit.SECONDS)
                cameraProvider = newProvider
                ok = true
            } catch (e: Exception) {
                Log.w("nokcam", "CameraX provider re-init failed", e)
            }
            providerReinitRunning = false
            mainHandler.post { onDone(ok) }
        }.apply { isDaemon = true; start() }
    }
    private val videoRecorder = VideoRecorder(context, File(context.filesDir, "events/videos"))
    private var motionLatched = false
    @Volatile var previewEnabled = false
    @Volatile var lastAnalysisAtMs = 0L
    @Volatile var recordAudioEnabled = false
    @Volatile var flashInDark = false
    @Volatile var eventClipSecs: Long = 15L
    @Volatile var torchDurationMs = 7_000L
    /** 0 = normal (10 fps idle), 1 = moderate thermal throttle (4 fps), 2 = severe (2 fps). */
    @Volatile var thermalThrottleLevel: Int = 0
    @Volatile var selectedCameraId: String? = null
    var onVideoReady: ((String, File) -> Unit)? = null
    /** Called with a human-readable description when the camera HAL reports an error or recovers. */
    var onCameraError: ((String?) -> Unit)? = null
    private var cameraErrorAttempts = 0
    private var cameraRetryRunnable: Runnable? = null
    private var cameraErrorNotified = false
    private var observedCamera: androidx.camera.core.Camera? = null
    private var lastPreviewAt = 0L
    private var lastColorBufferAtMs = 0L
    private var lastSelfCheckLogMs = 0L
    private var lastAnalyzedFrameNs = 0L
    private val colorFrameBuffer = ArrayDeque<ColorFrame>()
    private data class ColorFrame(val timestampMs: Long, val jpeg: ByteArray, val luma: Float, val rotation: Int)

    /** Currently active CameraX camera (not just the ID saved in settings). */
    fun currentCameraId(): String? =
        activeCamera?.cameraInfo?.let { Camera2CameraInfo.from(it).cameraId } ?: selectedCameraId
    private val dateFormat = SimpleDateFormat("yyyyMMdd_HHmmss", Locale.US)

    fun setRingBufferEnabled(enabled: Boolean) {
        videoRecorder.setRingBufferEnabled(enabled)
    }

    fun latestRingSegment(): File? = videoRecorder.latestRingSegment()

    fun startEmergencyForAlert(alertId: String) {
        // If the alert is confirmed during a regular clip, switch the current recording to emergency mode.
        videoRecorder.eventDurationSecs = eventClipSecs
        videoRecorder.startEventRecording(alertId, recordAudioEnabled, emergency = true) { id, file, ok ->
            if (ok) NativeBridge.markVideo(id, file.absolutePath)
        }
    }

    data class CameraOption(val id: String, val facing: Int, val hasFlash: Boolean)

    /** List of device cameras (back / front / external) for settings. */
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

    /** Digital zoom state: capped at 4x so the image does not turn into pixel mush. */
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
        // Repeated calls from WebView redraws must not recreate the camera pipeline.
        if (cameraProvider != null && activeCamera != null) return
        val future = ProcessCameraProvider.getInstance(context)
        future.addListener({
            try {
                val provider = future.get()
                cameraProvider = provider

                imageCapture = ImageCapture.Builder()
                    .setCaptureMode(ImageCapture.CAPTURE_MODE_MINIMIZE_LATENCY)
                    // 1280x960 is enough for a security snapshot and uploads to Telegram in a fraction of a second.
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
                                    // 640x360 is needed for the color buffer of the event moment; the detector still gets 160x90.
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
                cameraErrorAttempts = 0
                observeCameraState(activeCamera!!)
                DiagLog.event("camera_start")
            } catch (e: Exception) {
                Log.e("nokcam", "Не удалось запустить камеру", e)
                scheduleCameraRecovery("bind_exception: ${e.javaClass.simpleName}")
            }
        }, ContextCompat.getMainExecutor(context))
    }

    /** Observes HAL-level camera errors (CameraState) and retries with exponential backoff. */
    private fun observeCameraState(camera: androidx.camera.core.Camera) {
        observedCamera?.cameraInfo?.cameraState?.removeObservers(lifecycleOwner)
        observedCamera = camera
        camera.cameraInfo.cameraState.observe(lifecycleOwner) { state ->
            val errorCode = state.error?.code
            if (errorCode != null) {
                val code = when (errorCode) {
                    CameraState.ERROR_CAMERA_IN_USE -> "camera_in_use"
                    CameraState.ERROR_MAX_CAMERAS_IN_USE -> "max_cameras_in_use"
                    CameraState.ERROR_OTHER_RECOVERABLE_ERROR -> "recoverable_error"
                    CameraState.ERROR_CAMERA_DISABLED -> "camera_disabled"
                    CameraState.ERROR_CAMERA_FATAL_ERROR -> "fatal_error"
                    CameraState.ERROR_STREAM_CONFIG -> "stream_config_error"
                    CameraState.ERROR_CAMERA_REMOVED -> "camera_removed"
                    else -> "unknown($errorCode)"
                }
                scheduleCameraRecovery(code)
            } else if (state.type == CameraState.Type.OPEN && cameraErrorNotified) {
                cameraErrorAttempts = 0
                cameraErrorNotified = false
                lastCameraErrorCode = null
                onCameraError?.invoke(null)
            }
        }
    }

    @Volatile var lastCameraErrorCode: String? = null
        private set

    private fun scheduleCameraRecovery(reason: String) {
        lastCameraErrorCode = reason
        if (cameraRetryRunnable != null) return
        val delays = if (reason == "camera_disabled" || reason == "camera_in_use") {
            longArrayOf(15_000L, 30_000L, 60_000L, 120_000L)
        } else {
            longArrayOf(2_000L, 5_000L, 15_000L, 30_000L)
        }
        val delay = delays[cameraErrorAttempts.coerceAtMost(delays.lastIndex)]
        cameraErrorAttempts++
        Log.w("nokcam", "Сбой камеры ($reason) — повторная привязка через ${delay} мс (попытка $cameraErrorAttempts)")
        if (!cameraErrorNotified || cameraErrorAttempts == 1) {
            cameraErrorNotified = true
            onCameraError?.invoke(reason)
        }
        val task = Runnable {
            cameraRetryRunnable = null
            if (!hasPermission()) return@Runnable
            try {
                cameraProvider?.unbindAll()
                activeCamera = null
                previewUseCase = null
                previewStreamBound = false
                cameraProvider?.let { provider ->
                    activeCamera = bindPipeline(provider)
                    activeCamera?.let { observeCameraState(it) }
                }
            } catch (e: Exception) {
                Log.w("nokcam", "Повторная привязка камеры не удалась: ${e.message}")
                scheduleCameraRecovery("rebind_failed")
            }
        }
        cameraRetryRunnable = task
        mainHandler.postDelayed(task, delay)
    }

    private fun bindPipeline(provider: ProcessCameraProvider): androidx.camera.core.Camera {
        val selector = selectorFor(provider)
        lastBoundSelector = selector
        val cam = videoRecorder.bind(
            provider = provider,
            lifecycleOwner = lifecycleOwner,
            cameraSelector = selector,
            viewPort = previewView.viewPort,
            // Bind Preview separately from the main group so unbinding it with the screen off
            // does not restart the detector, snapshot, and video recording session.
            preview = null,
            imageCapture = imageCapture!!,
            analysis = analysisUseCase!!,
        )
        previewStreamBound = false
        // Starting or recovering the camera in the background (screen off) must not spin up
        // DefaultSurfaceProcessor on the hidden TextureView before GuardEngine can disable it.
        val pm = context.getSystemService(android.content.Context.POWER_SERVICE) as? android.os.PowerManager
        val interactive = if (android.os.Build.VERSION.SDK_INT >= android.os.Build.VERSION_CODES.KITKAT) {
            pm?.isInteractive != false
        } else true
        if (!interactive && !WebRtcSession.isOutgoingActive() && !H264StreamSession.active) {
            previewStreamEnabled = false
        }
        applyPreviewBinding(provider, selector)
        return cam
    }

    private var previewBindRetries = 0

    private fun applyPreviewBinding(provider: ProcessCameraProvider, selector: CameraSelector) {
        if (previewStreamEnabled && !previewStreamBound) {
            // Reusing a Preview instance after unbindAll() leaves its previous SurfaceRequest pending;
            // when GC collects that completer CameraX 1.6.2 crashes on CameraX-GL Thread.
            if (!previewView.isAttachedToWindow) {
                if (previewBindRetries < 5) {
                    previewBindRetries++
                    postTracked(300L) { applyPreviewBinding(provider, selector) }
                }
                return
            }
            previewBindRetries = 0
            try {
                val p = Preview.Builder()
                    .setResolutionSelector(
                        androidx.camera.core.resolutionselector.ResolutionSelector.Builder()
                            .setResolutionStrategy(
                                androidx.camera.core.resolutionselector.ResolutionStrategy(
                                    Size(1280, 720),
                                    androidx.camera.core.resolutionselector.ResolutionStrategy.FALLBACK_RULE_CLOSEST_HIGHER_THEN_LOWER,
                                )
                            )
                            .build()
                    )
                    .build()
                p.setSurfaceProvider(previewView.surfaceProvider)
                provider.bindToLifecycle(lifecycleOwner, selector, p)
                previewUseCase = p
                previewStreamBound = true
            } catch (e: Exception) {
                Log.w("nokcam", "Не удалось привязать видоискатель камеры", e)
            }
        } else if (!previewStreamEnabled && previewStreamBound) {
            previewBindRetries = 0
            try {
                // Deactivating Preview via setSurfaceProvider(null) closes its SurfaceRequest cleanly
                // without unbinding the use case. Unbinding Preview here raced with TextureView teardown
                // on screen-off and double-released SurfaceTexture inside DefaultSurfaceProcessor.
                previewUseCase?.setSurfaceProvider(null)
                previewStreamBound = false
            } catch (e: Exception) {
                Log.w("nokcam", "Не удалось отвязать видоискатель камеры", e)
            }
        }
    }

    /** Unbinds the Preview viewfinder when the screen is off or in the background, keeping detection, snapshots, and recording. */
    fun setPreviewStreamEnabled(enabled: Boolean) {
        previewStreamEnabled = enabled
        mainHandler.post {
            val provider = cameraProvider ?: return@post
            if (activeCamera == null) return@post
            // Do not unbind Preview on screen-off during event recording: on some HALs
            // recreating the session at this point truncates Recorder segments (empty 2-second files).
            if (!previewStreamEnabled && videoRecorder.hasActiveEvent()) {
                postTracked(2_000L) { setPreviewStreamEnabled(previewStreamEnabled) }
                return@post
            }
            applyPreviewBinding(provider, lastBoundSelector ?: selectorFor(provider))
        }
    }

    /** Rebinds Preview on stream stall: on some HALs unbinding Preview can stop frame delivery. */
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

    /** Saves the latest color frame from the buffer for a tech report to the hub (e.g. LENS-01). */
    fun saveLatestBufferedFrame(): File? {
        val frame = synchronized(colorFrameBuffer) { colorFrameBuffer.lastOrNull() } ?: return null
        return try {
            val dir = File(context.filesDir, "events/snapshots").apply { mkdirs() }
            val file = File(dir, "tech_${dateFormat.format(Date(frame.timestampMs))}.jpg")
            file.writeBytes(rotateJpegBytes(frame.jpeg, frame.rotation))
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
        DiagLog.event("camera_stop")
        lastCameraErrorCode = null
        synchronized(pendingRunnables) {
            pendingRunnables.forEach { mainHandler.removeCallbacks(it) }
            pendingRunnables.clear()
        }
        torchOffRunnable?.let { mainHandler.removeCallbacks(it) }
        torchOffRunnable = null
        cameraRetryRunnable?.let { mainHandler.removeCallbacks(it) }
        cameraRetryRunnable = null
        observedCamera?.cameraInfo?.cameraState?.removeObservers(lifecycleOwner)
        observedCamera = null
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
        val idleIntervalNs = when (thermalThrottleLevel) {
            1 -> 250_000_000L
            2 -> 500_000_000L
            else -> IDLE_ANALYSIS_INTERVAL_NS
        }
        // At rest, analyze at a reduced rate: recording and the ring buffer run in hardware.
        // During motion or an open preview, cap analysis at 15 fps — the 160x90 detector and
        // 150 ms color buffer gain nothing from 30 fps, while every extra frame costs a full YUV read.
        val minIntervalNs = if (motionLatched || previewEnabled) MIN_ACTIVE_ANALYSIS_INTERVAL_NS else idleIntervalNs
        if (nowNs - lastAnalyzedFrameNs < minIntervalNs) {
            proxy.close()
            return
        }
        lastAnalyzedFrameNs = nowNs
        lastAnalysisAtMs = System.currentTimeMillis()
        try {
            // Sample the detector grid straight from the Y plane: identical point mapping to
            // extractLuma -> rotateLuma -> downsampleLuma, without copying ~2 MB per frame —
            // the full-resolution copy dominated the analyzer thread at night (noisy dark
            // frames) and pushed the process over the OEM screen-off CPU kill threshold.
            val detectGray = extractLumaGrid(proxy, 160, 90) ?: return
            val detectW = 160
            val detectH = 90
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
            // At rest the pre-event frame only needs to be "recent", not 150 ms fresh: 500 ms
            // cuts the full-res JPEG compression (~11% of a core at night) by 70% while armed
            // and idle. During motion or an open preview keep the snappy 150 ms cadence.
            val colorIntervalMs = if (motionLatched || previewEnabled) COLOR_BUFFER_INTERVAL_MS else COLOR_BUFFER_IDLE_INTERVAL_MS
            if (nowMs - lastColorBufferAtMs >= colorIntervalMs) {
                lastColorBufferAtMs = nowMs
                bufferColorFrame(proxy, proxy.imageInfo.rotationDegrees, nowMs)
            }
            if (motion == 2) {
                motionLatched = true
                val alertId = NativeBridge.takeLastAlertId() ?: return
                try {
                    val st = org.json.JSONObject(NativeBridge.statusJson())
                    DiagLog.event(
                        "motion_self_check",
                        org.json.JSONObject()
                            .put("confirmed", true)
                            .put("changed_ratio", st.optDouble("changed_ratio", 0.0))
                            .put("residual_ratio", st.optDouble("last_residual_ratio", 0.0)),
                    )
                } catch (e: Exception) {
                    Log.w("nokcam", "Не удалось записать самопроверку тревоги: ${e.message}")
                }
                val isDark = try {
                    org.json.JSONObject(NativeBridge.statusJson()).optDouble("mean_luma", 255.0) < 30.0
                } catch (e: Exception) { false }
                if (isDark && flashInDark && activeCamera?.cameraInfo?.hasFlashUnit() == true) {
                    // Illuminate the scene for 400 ms first so the snapshot and clip are visible (spec, sec. 5.4).
                    setTorch(true, torchDurationMs)
                    postTracked(400L) {
                        captureSnapshot(alertId)
                        startAlertRecording(alertId)
                        onNewAlert(alertId)
                    }
                } else {
                    // Wait 2.5 s so a burst of motion enters the frame (the detector may trigger on
                    // the first edge of a hand seconds before the main motion), and pick the peak-change frame.
                    postTracked(2_500L) {
                        captureSnapshotFromBuffer(alertId)
                        onNewAlert(alertId)
                    }
                    startAlertRecording(alertId)
                }
            } else if (motion == 1) {
                motionLatched = true
            } else if (motion == 0) {
                motionLatched = false
                val nowWall = System.currentTimeMillis()
                if (nowWall - lastSelfCheckLogMs > 5_000L) {
                    try {
                        val st = org.json.JSONObject(NativeBridge.statusJson())
                        val reason = st.optString("last_rejection", "")
                        if (reason.isNotBlank()) {
                            lastSelfCheckLogMs = nowWall
                            DiagLog.event(
                                "motion_self_check",
                                org.json.JSONObject()
                                    .put("confirmed", false)
                                    .put("reason", reason)
                                    .put("changed_ratio", st.optDouble("changed_ratio", 0.0))
                                    .put("residual_ratio", st.optDouble("last_residual_ratio", 0.0)),
                            )
                        }
                    } catch (e: Exception) {
                        Log.w("nokcam", "Не удалось прочитать результат самопроверки: ${e.message}")
                    }
                }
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

    /** Saves a color frame from YUV_420_888 into the ring buffer of recent seconds (for instant alerts). */
    private fun bufferColorFrame(proxy: ImageProxy, rotation: Int, nowMs: Long) {
        try {
            val nv21 = yuv420ToNv21(proxy)
            // Mean luma of the Y plane sampled every 16 pixels: used to pick the frame with the actual motion.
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
            // Quality 55 keeps the pre-event frame fully usable for alerts while roughly
            // halving compress time on noisy night frames — the OEM screen-off CPU killer
            // (threshold ~4.5% of a core) makes this a reliability trade, not cosmetics.
            android.graphics.YuvImage(nv21, android.graphics.ImageFormat.NV21, proxy.width, proxy.height, null)
                .compressToJpeg(android.graphics.Rect(0, 0, proxy.width, proxy.height), 55, rawJpeg)
            // Keep the sensor-orientation JPEG in the buffer; decoding, rotating, and re-encoding
            // every 150 ms on the analyzer thread doubled its CPU cost. Rotate only the saved alert frame.
            synchronized(colorFrameBuffer) {
                colorFrameBuffer.addLast(ColorFrame(nowMs, rawJpeg.toByteArray(), meanLuma, rotation))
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

    /** Converts YUV_420_888 planes to semi-planar NV21, honoring rowStride/pixelStride. */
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
        // Fast path for standard semi-planar UV (NV12/NV21, pixelStride=2, tight rowStride=width):
        // one bulk copy of the interleaved chroma plane instead of per-pixel ByteBuffer reads.
        if (vPlane.pixelStride == 2 && uPlane.pixelStride == 2 && vPlane.rowStride == width &&
            vBuf.limit() >= chromaH * width
        ) {
            vBuf.position(0)
            vBuf.get(out, width * height, chromaH * width)
            return out
        }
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

    /** Sends the buffered frame with the largest luma change (the motion itself); the full snapshot updates the record later. */
    private fun captureSnapshotFromBuffer(alertId: String) {
        val now = System.currentTimeMillis()
        val frame = synchronized(colorFrameBuffer) {
            if (colorFrameBuffer.isEmpty()) {
                null
            } else {
                val sortedLuma = colorFrameBuffer.map { it.luma }.sorted()
                val medianLuma = sortedLuma[sortedLuma.size / 2]
                val last = colorFrameBuffer.lastOrNull()
                // Pick the frame with peak luma deviation from the buffer background, not blindly the last one:
                // during the 400 ms delay the buffer holds both empty frames before the subject enters and the subject itself.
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
            file.writeBytes(rotateJpegBytes(frame.jpeg, frame.rotation))
            MediaStamper.stampJpeg(file, currentPlaceName(), frame.timestampMs)
            val thumb = makeLightThumb(file)
            onMotionSnapshot(alertId, file, thumb)
            // A full-resolution takePicture during recording forces Xiaomi HALs to rebuild the session
            // and drops video segments to empty files — run it after the event clip finishes.
            postTracked(eventClipSecs * 1_000L + 2_000L) { captureHiResSnapshot(alertId) }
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

    /** In YUV_420_888 the first plane is already the black-and-white luma with no extra math. */
    /**
     * Samples a targetW x targetH luma grid directly from the Y plane, applying the same
     * nearest-neighbor mapping as rotateLuma + downsampleLuma did on the full-resolution copy.
     * Reads ~14k pixels instead of copying ~2 MB per frame.
     */
    private fun extractLumaGrid(proxy: ImageProxy, targetW: Int, targetH: Int): ByteArray? {
        val plane = proxy.planes.firstOrNull() ?: return null
        val buffer = plane.buffer
        val rowStride = plane.rowStride
        val pixelStride = plane.pixelStride
        val w = proxy.width
        val h = proxy.height
        val rot = proxy.imageInfo.rotationDegrees
        val rw = if (rot == 90 || rot == 270) h else w
        val rh = if (rot == 90 || rot == 270) w else h
        val out = ByteArray(targetW * targetH)
        var oi = 0
        for (gy in 0 until targetH) {
            val ry = (gy * rh) / targetH
            for (gx in 0 until targetW) {
                val rx = (gx * rw) / targetW
                val sx: Int
                val sy: Int
                when (rot) {
                    90 -> { sx = h - 1 - rx; sy = ry }
                    180 -> { sx = w - 1 - rx; sy = h - 1 - ry }
                    270 -> { sx = w - 1 - ry; sy = rx }
                    else -> { sx = rx; sy = ry }
                }
                out[oi++] = if (sx in 0 until w && sy in 0 until h) buffer.get(sy * rowStride + sx * pixelStride) else 0
            }
        }
        return out
    }

    /** Small 160x90 luma frame as JPEG for the wizard preview — cheap and works on Android 7. */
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

    /** Lightweight 480x360 preview frame (~25 KB) for instant Telegram delivery on weak networks. */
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
        // The camera may have just started opening via startCamera(): wait up to 4 s for readiness,
        // otherwise the snapshot was silently lost on a cold start.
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
        private const val COLOR_BUFFER_IDLE_INTERVAL_MS = 500L
        private const val COLOR_BUFFER_MAX = 16
        private const val IDLE_ANALYSIS_INTERVAL_NS = 100_000_000L
        private const val MIN_ACTIVE_ANALYSIS_INTERVAL_NS = 66_666_666L
    }
}
