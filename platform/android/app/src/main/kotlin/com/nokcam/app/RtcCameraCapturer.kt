package com.nokcam.app

import android.content.Context
import android.content.res.Configuration
import android.graphics.Matrix
import android.os.Handler
import android.os.Looper
import android.util.Log
import android.util.Size
import android.view.OrientationEventListener
import android.view.Surface
import android.view.WindowManager
import androidx.camera.camera2.interop.Camera2CameraInfo
import androidx.camera.core.CameraSelector
import androidx.camera.core.Preview
import androidx.camera.core.resolutionselector.AspectRatioStrategy
import androidx.camera.core.resolutionselector.ResolutionSelector
import androidx.camera.core.resolutionselector.ResolutionStrategy
import androidx.camera.lifecycle.ProcessCameraProvider
import androidx.core.content.ContextCompat
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.LifecycleOwner
import androidx.lifecycle.LifecycleRegistry
import org.webrtc.CapturerObserver
import org.webrtc.SurfaceTextureHelper
import org.webrtc.TextureBufferImpl
import org.webrtc.VideoCapturer
import org.webrtc.VideoFrame
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicBoolean

/**
 * Hardware camera capture for WebRTC: CameraX Preview delivers frames directly into a SurfaceTextureHelper
 * GPU texture, bypassing Bitmaps and per-pixel CPU color conversion.
 * The CameraX -> SurfaceTextureHelper -> MediaCodec (H.264) pipeline runs on the GPU.
 */
@androidx.annotation.OptIn(androidx.camera.camera2.interop.ExperimentalCamera2Interop::class)
class RtcCameraCapturer(
    private val context: Context,
    private val preferredCameraId: String?,
) : VideoCapturer {
    private val tag = "nokcam"
    private val mainHandler = Handler(Looper.getMainLooper())
    private val lifecycleOwner = CapturerLifecycleOwner()
    private val running = AtomicBoolean(false)

    private var helper: SurfaceTextureHelper? = null
    private var observer: CapturerObserver? = null
    private var provider: ProcessCameraProvider? = null
    private var preview: Preview? = null
    private var surface: Surface? = null
    private var targetRotation: Int = Surface.ROTATION_0
    @Volatile private var sensorRotationDegrees: Int = 90
    private var capturedFrames = 0L

    private val orientationListener = object : OrientationEventListener(context) {
        override fun onOrientationChanged(orientation: Int) {
            if (orientation == ORIENTATION_UNKNOWN) return
            val rotation = when (orientation) {
                in 45..134 -> Surface.ROTATION_270
                in 135..224 -> Surface.ROTATION_180
                in 225..314 -> Surface.ROTATION_90
                else -> Surface.ROTATION_0
            }
            if (running.get() && rotation != targetRotation) {
                targetRotation = rotation
                preview?.targetRotation = rotation
            }
        }
    }

    override fun initialize(
        surfaceTextureHelper: SurfaceTextureHelper,
        applicationContext: Context,
        capturerObserver: CapturerObserver,
    ) {
        helper = surfaceTextureHelper
        observer = capturerObserver
        val future = ProcessCameraProvider.getInstance(applicationContext)
        future.addListener({
            try {
                provider = future.get()
            } catch (e: Exception) {
                Log.e(tag, "WebRTC: не удалось получить ProcessCameraProvider", e)
                capturerObserver.onCapturerStarted(false)
            }
        }, ContextCompat.getMainExecutor(applicationContext))
    }

    override fun startCapture(width: Int, height: Int, framerate: Int) {
        val texHelper = helper ?: run {
            observer?.onCapturerStarted(false)
            return
        }
        if (!running.compareAndSet(false, true)) return

        mainHandler.post {
            val camProvider = provider
            if (camProvider == null) {
                running.set(false)
                observer?.onCapturerStarted(false)
                return@post
            }
            var boundPreview: Preview? = null
            try {
                targetRotation = currentDisplayRotation()
                texHelper.stopListening()
                texHelper.startListening { frame ->
                    capturedFrames++
                    if (capturedFrames % 30L == 1L) {
                        Log.i(tag, "WebRTC захват: кадров от CameraX=$capturedFrames (${frame.buffer.width}x${frame.buffer.height})")
                    }
                    val tex = frame.buffer as? TextureBufferImpl
                    if (tex != null) {
                        // A -90-degree rotation around the center maps the landscape sensor into a portrait buffer without distortion.
                        val portrait = sensorRotationDegrees % 180 != 0
                        val rotated = tex.applyTransformMatrix(
                            rotationMatrix(0),
                            if (portrait) tex.height else tex.width,
                            if (portrait) tex.width else tex.height,
                        )
                        val out = VideoFrame(rotated, 0, frame.timestampNs)
                        observer?.onFrameCaptured(out)
                        out.release()
                    } else {
                        observer?.onFrameCaptured(frame)
                    }
                }

                val selector = buildSelector(camProvider)
                // CameraX expects the resolution in sensor coordinates (always landscape).
                val longSide = maxOf(width, height)
                val shortSide = minOf(width, height)
                val resolutionSelector = ResolutionSelector.Builder()
                    .setResolutionStrategy(
                        ResolutionStrategy(
                            Size(longSide, shortSide),
                            ResolutionStrategy.FALLBACK_RULE_CLOSEST_LOWER_THEN_HIGHER,
                        )
                    )
                    .setAspectRatioStrategy(AspectRatioStrategy.RATIO_16_9_FALLBACK_AUTO_STRATEGY)
                    .build()

                val rtcPreview = Preview.Builder()
                    .setTargetRotation(targetRotation)
                    .setResolutionSelector(resolutionSelector)
                    .build()
                boundPreview = rtcPreview
                preview = rtcPreview

                rtcPreview.setSurfaceProvider(ContextCompat.getMainExecutor(context)) { request ->
                    if (!running.get()) {
                        request.willNotProvideSurface()
                        return@setSurfaceProvider
                    }
                    texHelper.setTextureSize(request.resolution.width, request.resolution.height)
                    texHelper.surfaceTexture.setDefaultBufferSize(request.resolution.width, request.resolution.height)
                    request.setTransformationInfoListener(ContextCompat.getMainExecutor(context)) { info ->
                        sensorRotationDegrees = info.rotationDegrees
                    }
                    surface?.release()
                    val newSurface = Surface(texHelper.surfaceTexture)
                    surface = newSurface
                    request.provideSurface(newSurface, ContextCompat.getMainExecutor(context)) { result ->
                        Log.i(tag, "WebRTC CameraX Surface закрыт: код=${result.resultCode}")
                        if (surface === newSurface) surface = null
                        newSurface.release()
                    }
                }

                lifecycleOwner.start()
                camProvider.bindToLifecycle(lifecycleOwner, selector, rtcPreview)
                if (orientationListener.canDetectOrientation()) orientationListener.enable()
                observer?.onCapturerStarted(true)
                Log.i(tag, "WebRTC аппаратный захват запущен: ${longSide}x$shortSide, rotation=$targetRotation")
            } catch (e: Exception) {
                Log.e(tag, "WebRTC аппаратный захват недоступен: ${e.message}", e)
                running.set(false)
                boundPreview?.let {
                    try { camProvider.unbind(it) } catch (unbindErr: Exception) {
                        Log.w(tag, "WebRTC: ошибка отвязки после сбоя захвата", unbindErr)
                    }
                }
                observer?.onCapturerStarted(false)
            }
        }
    }

    private fun buildSelector(provider: ProcessCameraProvider): CameraSelector {
        val id = preferredCameraId ?: return CameraSelector.DEFAULT_BACK_CAMERA
        val found = provider.availableCameraInfos.firstOrNull {
            Camera2CameraInfo.from(it).cameraId == id
        }
        if (found != null) {
            return CameraSelector.Builder().addCameraFilter { listOf(found) }.build()
        }
        return CameraSelector.DEFAULT_BACK_CAMERA
    }

    private fun currentDisplayRotation(): Int {
        val wm = context.getSystemService(Context.WINDOW_SERVICE) as? WindowManager
        val rotation = try {
            if (android.os.Build.VERSION.SDK_INT >= android.os.Build.VERSION_CODES.R) {
                context.display?.rotation
            } else {
                null
            }
        } catch (e: UnsupportedOperationException) {
            // applicationContext is not bound to a display on Android 11+ — use the system WindowManager.
            null
        } ?: @Suppress("DEPRECATION") wm?.defaultDisplay?.rotation ?: Surface.ROTATION_0
        if (rotation == Surface.ROTATION_0 &&
            context.resources.configuration.orientation == Configuration.ORIENTATION_LANDSCAPE
        ) {
            return Surface.ROTATION_90
        }
        return rotation
    }

    private fun rotationMatrix(degrees: Int): Matrix = Matrix().apply {
        preTranslate(0.5f, 0.5f)
        preRotate(degrees.toFloat())
        preTranslate(-0.5f, -0.5f)
    }

    override fun stopCapture() {
        if (!running.getAndSet(false)) return
        val finish = Runnable {
            try {
                orientationListener.disable()
                lifecycleOwner.stop()
                preview?.let { provider?.unbind(it) }
                preview = null
                helper?.stopListening()
                surface?.release()
                surface = null
                observer?.onCapturerStopped()
                Log.i(tag, "WebRTC аппаратный захват остановлен")
            } catch (e: Exception) {
                Log.w(tag, "Ошибка остановки WebRTC-захвата: ${e.message}", e)
            }
        }
        if (Looper.myLooper() == Looper.getMainLooper()) {
            finish.run()
        } else {
            val latch = CountDownLatch(1)
            mainHandler.post {
                try { finish.run() } finally { latch.countDown() }
            }
            try {
                latch.await(2, TimeUnit.SECONDS)
            } catch (e: InterruptedException) {
                Thread.currentThread().interrupt()
                Log.w(tag, "Прерывание при остановке WebRTC-захвата", e)
            }
        }
    }

    override fun changeCaptureFormat(width: Int, height: Int, framerate: Int) {
        if (running.get()) {
            stopCapture()
            startCapture(width, height, framerate)
        }
    }

    override fun dispose() {
        stopCapture()
        if (Looper.myLooper() == Looper.getMainLooper()) lifecycleOwner.destroy()
        else mainHandler.post { lifecycleOwner.destroy() }
        helper = null
        observer = null
    }

    override fun isScreencast(): Boolean = false

    private class CapturerLifecycleOwner : LifecycleOwner {
        private var registry = LifecycleRegistry(this)
        override val lifecycle: Lifecycle get() = registry

        fun start() {
            if (registry.currentState == Lifecycle.State.DESTROYED) registry = LifecycleRegistry(this)
            registry.currentState = Lifecycle.State.RESUMED
        }

        fun stop() {
            if (registry.currentState != Lifecycle.State.DESTROYED) registry.currentState = Lifecycle.State.CREATED
        }

        fun destroy() {
            if (registry.currentState != Lifecycle.State.DESTROYED) {
                registry.currentState = Lifecycle.State.CREATED
                registry.currentState = Lifecycle.State.DESTROYED
            }
        }
    }
}
