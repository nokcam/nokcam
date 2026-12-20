package com.nokcam.app

import android.content.Context
import android.os.Handler
import android.os.Looper
import android.util.Log
import androidx.camera.core.Camera
import androidx.camera.core.CameraSelector
import androidx.camera.core.ImageAnalysis
import androidx.camera.core.ImageCapture
import androidx.camera.core.Preview
import androidx.camera.core.UseCaseGroup
import androidx.camera.core.ViewPort
import androidx.camera.lifecycle.ProcessCameraProvider
import androidx.camera.video.FallbackStrategy
import androidx.camera.video.FileOutputOptions
import androidx.camera.video.Quality
import androidx.camera.video.QualitySelector
import androidx.camera.video.Recorder
import androidx.camera.video.Recording
import androidx.camera.video.VideoCapture
import androidx.camera.video.VideoRecordEvent
import androidx.core.content.ContextCompat
import androidx.lifecycle.LifecycleOwner
import java.io.File
import java.text.SimpleDateFormat
import java.util.Date
import java.util.Locale
import java.util.concurrent.Executors

/**
 * MP4 recording via the CameraX hardware encoder (spec, sec. 5.6):
 * - at rest, the ring buffer writes 15-second segments (fewer MediaCodec restarts on MIUI)
 *   and keeps the latest closed segment;
 * - on alert, the buffer is trimmed to ~8 s from the nearest keyframe and concatenated with the main clip
 *   (10/15/30 s) without re-encoding;
 * - emergency recording is split into 60-second segments.
 */
class VideoRecorder(
    private val context: Context,
    private val outputDir: File,
) {
    private val dateFormat = SimpleDateFormat("yyyyMMdd_HHmmss", Locale.US)
    private val mainHandler = Handler(Looper.getMainLooper())
    private val ioExecutor = Executors.newSingleThreadExecutor()
    private val ringDir = File(context.cacheDir, "nokcam_ring")
    private var videoCapture: VideoCapture<Recorder>? = null
    private var recording: Recording? = null
    private var recordingIsRing = false
    private var stoppingRing: Recording? = null
    private var ringWanted = false
    private var emergencyMode = false
    private var activeAlertId: String? = null
    private var continuousEventActive = false
    private var continuousEventDeadlineMs = 0L
    private val continuousSegments = mutableListOf<File>()
    private var withAudioEnabled = false
    private var onSegmentReady: ((String, File, Boolean) -> Unit)? = null
    private val rotateSegment = Runnable { finishSegment() }
    @Volatile var eventDurationSecs: Long = 15L
    @Volatile var recordingStartedAtMs: Long = 0L
        private set

    fun isRecording(): Boolean = recording != null && !recordingIsRing

    fun isEmergencyMode(): Boolean = emergencyMode

    /** Event saving is in progress: the camera session must not be disturbed by rebinding Preview. */
    fun hasActiveEvent(): Boolean = continuousEventActive || activeAlertId != null

    fun bind(
        provider: ProcessCameraProvider,
        lifecycleOwner: LifecycleOwner,
        cameraSelector: CameraSelector,
        viewPort: ViewPort?,
        preview: Preview?,
        imageCapture: ImageCapture,
        analysis: ImageAnalysis,
    ): Camera {
        val recorder = Recorder.Builder()
            .setQualitySelector(
                QualitySelector.fromOrderedList(
                    listOf(Quality.SD, Quality.HD, Quality.FHD),
                    FallbackStrategy.lowerQualityOrHigherThan(Quality.SD),
                )
            )
            .build()
        val capture = VideoCapture.withOutput(recorder)
        videoCapture = capture
        val group = UseCaseGroup.Builder()
            .apply { preview?.let { addUseCase(it) } }
            .addUseCase(imageCapture)
            .addUseCase(analysis)
            .addUseCase(capture)
            .apply { viewPort?.let { setViewPort(it) } }
            .build()
        provider.unbindAll()
        return try {
            provider.bindToLifecycle(lifecycleOwner, cameraSelector, group)
        } catch (e: IllegalArgumentException) {
            // Weak camera HALs (e.g. 2 GB RAM tablets) cannot handle 4 streams at once —
            // disable the ring buffer and keep only preview, capture, and motion detection.
            Log.w("nokcam", "HAL камеры не поддерживает 4 потока (${e.message}) — отключаем кольцевой буфер")
            videoCapture = null
            provider.unbindAll()
            val basicGroup = UseCaseGroup.Builder()
                .apply { preview?.let { addUseCase(it) } }
                .addUseCase(imageCapture)
                .addUseCase(analysis)
                .apply { viewPort?.let { setViewPort(it) } }
                .build()
            provider.bindToLifecycle(lifecycleOwner, cameraSelector, basicGroup)
        }
    }

    @Synchronized
    fun setRingBufferEnabled(enabled: Boolean) {
        ringWanted = enabled
        if (enabled) {
            maybeStartRing()
        } else {
            if (continuousEventActive) finishContinuousEvent()
            mainHandler.post {
                if (recordingIsRing) {
                    recording?.stop()
                    recording = null
                    recordingIsRing = false
                }
            }
        }
    }

    private fun maybeStartRing() {
        val capture = videoCapture ?: return
        mainHandler.post {
            if (!ringWanted || recording != null) return@post
            ringDir.mkdirs()
            if (!continuousEventActive) trimRing()
            val file = File(ringDir, "pre_${System.currentTimeMillis()}.mp4")
            recordingIsRing = true
            val pending = capture.output.prepareRecording(context, FileOutputOptions.Builder(file).build())
            var myRecording: Recording? = null
            try {
                val started = pending.start(ContextCompat.getMainExecutor(context)) { event ->
                    when (event) {
                        is VideoRecordEvent.Start -> {
                            mainHandler.removeCallbacks(rotateSegment)
                            mainHandler.postDelayed(rotateSegment, RING_SEGMENT_MS)
                        }
                        is VideoRecordEvent.Finalize -> {
                            mainHandler.removeCallbacks(rotateSegment)
                            if (stoppingRing === myRecording) stoppingRing = null
                            if (recording === myRecording) {
                                recording = null
                                recordingIsRing = false
                            }
                            if (event.hasError()) {
                                file.delete()
                            } else if (continuousEventActive) {
                                continuousSegments.add(file)
                            } else {
                                trimRing()
                            }
                            if (continuousEventActive) {
                                if (System.currentTimeMillis() >= continuousEventDeadlineMs) {
                                    finishContinuousEvent()
                                }
                                // 150 ms pause: on MIUI MediaCodec is still being released after Finalize;
                                // an immediate restart produces an empty segment without a keyframe.
                                if (ringWanted) mainHandler.postDelayed({ maybeStartRing() }, 150L)
                            } else if (segmentStartPending && activeAlertId != null) {
                                // The ring buffer has fully stopped and the Recorder is free — start the alert clip.
                                startSegment(capture)
                            } else if (ringWanted) {
                                mainHandler.postDelayed({ maybeStartRing() }, 150L)
                            }
                        }
                        else -> Unit
                    }
                }
                myRecording = started
                recording = started
            } catch (e: IllegalStateException) {
                recordingIsRing = false
                Log.w("nokcam", "Кольцевая запись отложена — Recorder занят: ${e.message}")
                mainHandler.postDelayed({ maybeStartRing() }, 500)
            }
        }
    }

    private fun finishContinuousEvent() {
        continuousEventActive = false
        val alertId = activeAlertId
        activeAlertId = null
        val listener = onSegmentReady
        val segments = continuousSegments.toList()
        continuousSegments.clear()
        if (alertId == null || listener == null) return
        ioExecutor.execute {
            if (segments.isEmpty()) return@execute
            val merged = File(outputDir, "event_${dateFormat.format(Date())}_merged.mp4")
            if (Mp4Merger.concat(segments, merged, PRE_ROLL_TRIM_US)) {
                segments.forEach { it.delete() }
                Log.i("nokcam", "Непрерывный ролик события склеен без разрыва: ${merged.name} (${merged.length() / 1024} КБ)")
                listener(alertId, merged, true)
            } else {
                Log.w("nokcam", "Склейка непрерывного события не удалась, сохраняем последний сегмент")
                listener(alertId, segments.last(), true)
            }
        }
    }

    private fun trimRing() {
        val files = ringDir.listFiles { f -> f.extension == "mp4" }?.sortedBy { it.lastModified() } ?: return
        val excess = files.size - RING_KEEP_SEGMENTS
        if (excess > 0) files.take(excess).forEach { it.delete() }
    }

    /** Latest completed 15-second ring buffer segment for live viewing in Telegram. */
    fun latestRingSegment(): File? =
        ringDir.listFiles { f -> f.extension == "mp4" && f.length() > 20_000L }?.maxByOrNull { it.lastModified() }

    @Synchronized
    fun startEventRecording(
        alertId: String,
        withAudio: Boolean,
        emergency: Boolean,
        listener: (String, File, Boolean) -> Unit,
    ) {
        val capture = videoCapture ?: return
        if (!emergency && ringWanted) {
            // Continuous mode: keep the Recorder running and save the last closed buffer segment
            // (trimmed to ~8 s during concatenation) plus the current segment containing the event start.
            if (continuousEventActive) {
                onSegmentReady = listener
                activeAlertId = alertId
                return
            }
            continuousEventActive = true
            continuousEventDeadlineMs = System.currentTimeMillis() + eventDurationSecs * 1_000L
            activeAlertId = alertId
            onSegmentReady = listener
            outputDir.mkdirs()
            val pre = ringDir.listFiles { f -> f.extension == "mp4" }
                ?.sortedBy { it.lastModified() }
                ?.takeLast(1)
                .orEmpty()
            continuousSegments.clear()
            for (f in pre) {
                val dst = File(outputDir, "pre_${f.name}")
                if (f.renameTo(dst)) continuousSegments.add(dst)
            }
            recordingStartedAtMs = System.currentTimeMillis() - pre.size * PRE_ROLL_TRIM_MS
            Log.i("nokcam", "Непрерывная запись события $alertId: буфер ${pre.size} сегм., длительность $eventDurationSecs с")
            return
        }
        if (emergency) emergencyMode = true
        if (recording != null && !recordingIsRing) {
            onSegmentReady = listener
            activeAlertId = alertId
            return
        }
        ringWanted = false
        if (segmentStartPending) {
            activeAlertId = alertId
            onSegmentReady = listener
            return
        }
        segmentStartPending = true
        segmentRetries = 0
        mainHandler.post {
            if (recordingIsRing) {
                // Hold a reference to the ring recording until Finalize: otherwise CameraX returns
                // ERROR_RECORDING_GARBAGE_COLLECTED (10), and the new segment hits a still-busy Recorder.
                stoppingRing = recording
                recording?.stop()
                recording = null
                recordingIsRing = false
            }
            outputDir.mkdirs()
            activeAlertId = alertId
            withAudioEnabled = withAudio
            onSegmentReady = listener
            if (stoppingRing == null) {
                startSegment(capture)
            } else {
                // Fallback in case the ring buffer Finalize takes longer than 1.5 s.
                mainHandler.postDelayed({
                    if (segmentStartPending && recording == null) {
                        Log.w("nokcam", "Finalize кольцевого буфера задержался — запускаем сегмент тревоги по таймауту")
                        stoppingRing = null
                        startSegment(capture)
                    }
                }, 1_500L)
            }
        }
    }

    @Volatile private var segmentStartPending = false
    @Volatile private var segmentRetries = 0
    @Volatile private var consecutiveSegmentErrors = 0

    private fun startSegment(capture: VideoCapture<Recorder>) {
        val alertId = activeAlertId ?: run {
            segmentStartPending = false
            return
        }
        if (recording != null) {
            if (++segmentRetries > 16) {
                Log.e("nokcam", "CAM-02: Recorder не освободился за 4 с — сброс события $alertId")
                segmentStartPending = false
                activeAlertId = null
                return
            }
            mainHandler.postDelayed({ startSegment(capture) }, 250)
            return
        }
        val file = File(outputDir, "seg_${dateFormat.format(Date())}_${System.currentTimeMillis() % 1000}.mp4")
        val pending = capture.output.prepareRecording(context, FileOutputOptions.Builder(file).build())
        if (withAudioEnabled && ContextCompat.checkSelfPermission(
                context, android.Manifest.permission.RECORD_AUDIO,
            ) == android.content.pm.PackageManager.PERMISSION_GRANTED
        ) {
            pending.withAudioEnabled()
        }
        recordingIsRing = false
        var myRecording: Recording? = null
        try {
            val started = pending.start(ContextCompat.getMainExecutor(context)) { event ->
            when (event) {
                is VideoRecordEvent.Start -> {
                    Log.i("nokcam", "Начата запись сегмента ${file.name} (событие $alertId)")
                    segmentStartPending = false
                    segmentRetries = 0
                    consecutiveSegmentErrors = 0
                    recordingStartedAtMs = System.currentTimeMillis()
                    mainHandler.removeCallbacks(rotateSegment)
                    val limitSecs = if (emergencyMode) SEGMENT_DURATION_SECS else eventDurationSecs
                    mainHandler.postDelayed(rotateSegment, limitSecs * 1000)
                }
                is VideoRecordEvent.Finalize -> {
                    mainHandler.removeCallbacks(rotateSegment)
                    if (recording === myRecording) {
                        recording = null
                        recordingStartedAtMs = 0L
                    }
                    if (event.hasError()) {
                        consecutiveSegmentErrors++
                        Log.e("nokcam", "Сегмент завершился с ошибкой ${event.error} (#$consecutiveSegmentErrors): ${file.name}")
                        file.delete()
                    } else {
                        finalizeEventSegment(alertId, file)
                    }
                    if (consecutiveSegmentErrors >= 5) {
                        // Overheating/throttling guard: do not spin a failing encoder in a tight loop.
                        Log.e("nokcam", "CAM-02: Кодировщик нестабилен ($consecutiveSegmentErrors ошибок) — пауза записи на 5 минут")
                        consecutiveSegmentErrors = 0
                        emergencyMode = false
                        activeAlertId = null
                        if (ringWanted) mainHandler.postDelayed({ maybeStartRing() }, 60_000L)
                    } else if (emergencyMode && activeAlertId == alertId) {
                        val backoffMs = (1L shl (consecutiveSegmentErrors - 1).coerceAtMost(4)) * 2_000L
                        mainHandler.postDelayed({ startSegment(capture) }, backoffMs)
                    } else if (activeAlertId == alertId) {
                        activeAlertId = null
                        if (ringWanted) maybeStartRing()
                    }
                }
                else -> Unit
            }
        }
            myRecording = started
            recording = started
        } catch (e: IllegalStateException) {
            if (++segmentRetries > 8) {
                Log.e("nokcam", "CAM-02: Не удалось запустить запись сегмента $alertId после 8 попыток: ${e.message}")
                segmentStartPending = false
                activeAlertId = null
            } else {
                Log.w("nokcam", "Recorder ещё занят предыдущим сегментом, повтор через 500 мс: ${e.message}")
                mainHandler.postDelayed({ startSegment(capture) }, 500)
            }
        }
    }

    /** Prepends up to 3 recent ring buffer segments before the alert to the main clip. */
    private fun finalizeEventSegment(alertId: String, eventFile: File) {
        val listener = onSegmentReady ?: return
        ioExecutor.execute {
            val pre = ringDir.listFiles { f -> f.extension == "mp4" }
                ?.sortedBy { it.lastModified() }
                ?.takeLast(RING_KEEP_SEGMENTS)
                .orEmpty()
            if (pre.isEmpty()) {
                listener(alertId, eventFile, true)
                return@execute
            }
            val merged = File(outputDir, "event_${dateFormat.format(Date(eventFile.lastModified()))}_merged.mp4")
            if (Mp4Merger.concat(pre + eventFile, merged, PRE_ROLL_TRIM_US)) {
                eventFile.delete()
                pre.forEach { it.delete() }
                Log.i("nokcam", "Ролик с буфером до события склеен: ${merged.name} (${merged.length() / 1024} КБ)")
                listener(alertId, merged, true)
            } else {
                Log.w("nokcam", "Склейка буфера не удалась, сохранён основной ролик ${eventFile.name}")
                listener(alertId, eventFile, true)
            }
        }
    }

    private fun finishSegment() {
        recording?.stop()
    }

    fun stopEventRecording(keepEmergency: Boolean = false) {
        if (continuousEventActive) finishContinuousEvent()
        if (!keepEmergency) {
            emergencyMode = false
            activeAlertId = null
        }
        mainHandler.post {
            mainHandler.removeCallbacks(rotateSegment)
            recording?.stop()
        }
    }

    fun stopAll() {
        if (continuousEventActive) finishContinuousEvent()
        emergencyMode = false
        activeAlertId = null
        ringWanted = false
        mainHandler.post {
            mainHandler.removeCallbacks(rotateSegment)
            recording?.stop()
            recording = null
            videoCapture = null
            stoppingRing = null
            recordingIsRing = false
            recordingStartedAtMs = 0L
        }
    }

    companion object {
        const val SEGMENT_DURATION_SECS = 60L
        // 15-second segment at rest: 4x fewer MediaCodec restarts on MIUI (a source of empty segments),
        // and on alert Mp4Merger takes only the last ~8 s from the final keyframe.
        const val RING_SEGMENT_MS = 15_000L
        const val RING_KEEP_SEGMENTS = 2
        const val PRE_ROLL_TRIM_MS = 8_000L
        const val PRE_ROLL_TRIM_US = PRE_ROLL_TRIM_MS * 1_000L
    }
}
