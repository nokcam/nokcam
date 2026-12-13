package com.nokcam.app

import android.content.Context
import android.os.Handler
import android.os.Looper
import android.util.Log
import androidx.camera.core.CameraSelector
import androidx.camera.core.ImageAnalysis
import androidx.camera.core.ImageCapture
import androidx.camera.core.Preview
import androidx.camera.core.UseCaseGroup
import androidx.camera.core.ViewPort
import androidx.camera.lifecycle.ProcessCameraProvider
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

/** Запись MP4 сегментами до 60 с через аппаратный кодировщик CameraX (ТЗ, п. 5.6). */
class VideoRecorder(
    private val context: Context,
    private val outputDir: File,
) {
    private val dateFormat = SimpleDateFormat("yyyyMMdd_HHmmss", Locale.US)
    private val mainHandler = Handler(Looper.getMainLooper())
    private var recording: Recording? = null
    private var emergencyMode = false
    private var onSegmentReady: ((File, Boolean) -> Unit)? = null
    private val rotateSegment = Runnable { finishSegment() }
    @Volatile var eventDurationSecs: Long = 15L
    @Volatile var recordingStartedAtMs: Long = 0L
        private set

    fun isRecording(): Boolean = recording != null

    fun bind(
        provider: ProcessCameraProvider,
        lifecycleOwner: LifecycleOwner,
        cameraSelector: CameraSelector,
        viewPort: ViewPort?,
        preview: Preview,
        imageCapture: ImageCapture,
        analysis: ImageAnalysis,
    ): androidx.camera.core.Camera {
        val recorder = Recorder.Builder()
            .setQualitySelector(
                QualitySelector.fromOrderedList(
                    listOf(Quality.SD, Quality.HD, Quality.FHD),
                    androidx.camera.video.FallbackStrategy.lowerQualityOrHigherThan(Quality.SD),
                )
            )
            .build()
        val videoCapture = VideoCapture.withOutput(recorder)
        val group = UseCaseGroup.Builder()
            .addUseCase(preview)
            .addUseCase(imageCapture)
            .addUseCase(analysis)
            .addUseCase(videoCapture)
            .apply { viewPort?.let { setViewPort(it) } }
            .build()
        provider.unbindAll()
        val camera = provider.bindToLifecycle(lifecycleOwner, cameraSelector, group)
        return camera
    }

    fun startEventRecording(
        videoCapture: VideoCapture<Recorder>,
        withAudio: Boolean,
        emergency: Boolean,
        listener: (File, Boolean) -> Unit,
    ) {
        onSegmentReady = listener
        if (emergency) emergencyMode = true
        if (recording != null) return
        outputDir.mkdirs()
        val file = File(outputDir, "seg_${dateFormat.format(Date())}.mp4")
        val options = FileOutputOptions.Builder(file).build()
        val pending = videoCapture.output.prepareRecording(context, options)
        if (withAudio && ContextCompat.checkSelfPermission(
                context,
                android.Manifest.permission.RECORD_AUDIO,
            ) == android.content.pm.PackageManager.PERMISSION_GRANTED
        ) {
            pending.withAudioEnabled()
        }
        recording = pending.start(ContextCompat.getMainExecutor(context)) { event ->
            when (event) {
                is VideoRecordEvent.Start -> {
                    Log.i("nokcam", "Начата запись сегмента ${file.name}")
                    recordingStartedAtMs = System.currentTimeMillis()
                    mainHandler.removeCallbacks(rotateSegment)
                    // Обычный ролик короткий (по умолчанию 15 с), аварийная запись режется по 60 с (ТЗ, п. 5.6).
                    val limitSecs = if (emergencyMode) SEGMENT_DURATION_SECS else eventDurationSecs
                    mainHandler.postDelayed(rotateSegment, limitSecs * 1000)
                }
                is VideoRecordEvent.Finalize -> {
                    mainHandler.removeCallbacks(rotateSegment)
                    recording = null
                    recordingStartedAtMs = 0L
                    if (event.hasError()) {
                        Log.e("nokcam", "Сегмент завершился с ошибкой ${event.error}: ${file.name}")
                    }
                    onSegmentReady?.invoke(file, !event.hasError())
                    if (emergencyMode) {
                        startEventRecording(videoCapture, withAudio, false, listener)
                    }
                }
                else -> Unit
            }
        }
    }

    private fun finishSegment() {
        recording?.stop()
    }

    fun stopEventRecording(keepEmergency: Boolean = false) {
        if (!keepEmergency) emergencyMode = false
        mainHandler.removeCallbacks(rotateSegment)
        recording?.stop()
    }

    fun stopAll() {
        emergencyMode = false
        mainHandler.removeCallbacks(rotateSegment)
        recording?.stop()
        recording = null
        recordingStartedAtMs = 0L
    }

    companion object {
        const val SEGMENT_DURATION_SECS = 60L
    }
}
