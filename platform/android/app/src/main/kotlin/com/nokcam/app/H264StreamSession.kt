package com.nokcam.app

import android.content.Context
import android.media.MediaCodec
import android.media.MediaCodecInfo
import android.media.MediaFormat
import android.os.Handler
import android.os.Looper
import android.util.Log
import android.util.Size
import android.view.Surface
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
import org.json.JSONObject
import java.io.DataOutputStream
import java.io.OutputStream
import java.util.concurrent.LinkedBlockingQueue
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicBoolean

/**
 * Hardware H.264 stream over a plain HTTP channel (LAN or iroh P2P tunnel).
 * CameraX Preview writes frames directly into the hardware MediaCodec input Surface — no Bitmap or CPU copies.
 * Frame rotation is passed as header metadata to avoid spending GPU time rotating the texture.
 */
@androidx.annotation.OptIn(androidx.camera.camera2.interop.ExperimentalCamera2Interop::class)
object H264StreamSession {
    private const val TAG = "nokcam"
    private const val WIDTH = 1280
    private const val HEIGHT = 720
    private const val BITRATE = 1_000_000
    private const val FPS = 30

    @Volatile var active: Boolean = false
        private set
    @Volatile var sentFrames: Long = 0L
        private set
    @Volatile var droppedFrames: Long = 0L
        private set

    private val running = AtomicBoolean(false)
    private val sessionCounter = java.util.concurrent.atomic.AtomicLong(0L)
    @Volatile private var currentSessionId: Long = 0L
    private val frameQueue = LinkedBlockingQueue<ByteArray>(60)
    @Volatile private var encoder: MediaCodec? = null
    @Volatile private var inputSurface: Surface? = null
    @Volatile private var provider: ProcessCameraProvider? = null
    @Volatile private var preview: Preview? = null
    @Volatile private var audioRecord: android.media.AudioRecord? = null
    @Volatile private var audioEncoder: MediaCodec? = null
    @Volatile private var audioConfig: ByteArray? = null
    @Volatile private var sentAudioFrames: Long = 0L
    private var orientationListener: android.view.OrientationEventListener? = null
    private val lifecycleOwner = StreamLifecycleOwner()
    private val mainHandler = Handler(Looper.getMainLooper())

    @Volatile private var sensorRotationDegrees: Int = 90
    @Volatile private var codecString: String = "avc1.640028"

    private data class EncodedFrame(val data: ByteArray, val ptsUs: Long, val flags: Int)

    /** Writes the NOKH stream into the HTTP response until the client closes the socket. Must be called from a background thread. */
    @Synchronized
    fun streamTo(ctx: Context, output: OutputStream) {
        // A new viewer takes over the stream: the old session may not have noticed its socket closed yet.
        if (running.get()) {
            Log.i(TAG, "H.264: новый зритель перехватывает предыдущую сессию")
            stop()
            val deadline = System.currentTimeMillis() + 2_000L
            while (running.get() && System.currentTimeMillis() < deadline) {
                Thread.sleep(50)
            }
        }
        if (!running.compareAndSet(false, true)) {
            throw IllegalStateException("Не удалось перезапустить H.264-поток")
        }
        val mySessionId = sessionCounter.incrementAndGet()
        currentSessionId = mySessionId
        sentFrames = 0L
        droppedFrames = 0L
        sentAudioFrames = 0L
        audioConfig = null
        frameQueue.clear()
        active = true
        try {
            GuardEngine.startCamera()
            startEncoderAndCamera(ctx.applicationContext)
            val audioThread = startAudio(ctx.applicationContext, mySessionId)
            // Give the AAC codec up to 500 ms to emit AudioSpecificConfig for the stream header.
            val cfgDeadline = System.currentTimeMillis() + 500L
            while (audioConfig == null && audioThread != null && System.currentTimeMillis() < cfgDeadline) {
                Thread.sleep(25)
            }
            val out = DataOutputStream(output)
            writeHeader(out)
            val drainThread = Thread({ drainEncoder() }, "nokcam-h264-drain").apply { start() }
            var winStart = System.currentTimeMillis()
            var writeNs = 0L
            var dropsAtWinStart = 0L
            var calmWindows = 0
            var currentBitrate = BITRATE
            var sentRotation = sensorRotationDegrees
            try {
                while (running.get() && currentSessionId == mySessionId) {
                    if (sensorRotationDegrees != sentRotation) {
                        sentRotation = sensorRotationDegrees
                        writeConfigFrame(out)
                    }
                    val packet = frameQueue.poll(5, TimeUnit.SECONDS) ?: continue
                    if (packet.isEmpty()) break
                    val w0 = System.nanoTime()
                    out.write(packet)
                    out.flush()
                    writeNs += System.nanoTime() - w0
                    sentFrames++
                    val now = System.currentTimeMillis()
                    if (now - winStart >= 5_000L) {
                        val blockedPct = writeNs / ((now - winStart) * 10_000L)
                        val dropsDelta = droppedFrames - dropsAtWinStart
                        if (blockedPct > 45 || dropsDelta > 10) {
                            calmWindows = 0
                            if (currentBitrate > 550_000) {
                                currentBitrate = (currentBitrate - 200_000).coerceAtLeast(550_000)
                                updateEncoderBitrate(currentBitrate)
                                Log.i(TAG, "H.264 адаптация: битрейт снижен до ${currentBitrate / 1000} кбит/с (блокировка записи $blockedPct%, сбросов +$dropsDelta)")
                            }
                        } else if (blockedPct < 12 && dropsDelta == 0L) {
                            calmWindows++
                            if (calmWindows >= 3 && currentBitrate < 1_200_000) {
                                currentBitrate = (currentBitrate + 200_000).coerceAtMost(1_200_000)
                                updateEncoderBitrate(currentBitrate)
                                Log.i(TAG, "H.264 адаптация: битрейт повышен до ${currentBitrate / 1000} кбит/с (блокировка $blockedPct%)")
                            }
                        } else {
                            calmWindows = 0
                        }
                        winStart = now
                        writeNs = 0L
                        dropsAtWinStart = droppedFrames
                    }
                }
            } finally {
                drainThread.interrupt()
                audioThread?.interrupt()
            }
        } catch (e: InterruptedException) {
            Thread.currentThread().interrupt()
            Log.i(TAG, "H.264-поток прерван")
        } catch (e: Exception) {
            Log.i(TAG, "H.264-поток завершён: ${e.javaClass.simpleName}: ${e.message}")
        } finally {
            // A finished old session must not tear down a newly started one.
            if (currentSessionId == mySessionId) {
                active = false
                stopInternal()
            }
        }
    }

    private fun writeHeader(out: DataOutputStream) {
        out.write("NOKH".toByteArray(Charsets.US_ASCII))
        out.writeByte(1) // protocol version
        writeConfigFrame(out)
    }

    /** Type 1 (config) packet with the shared 14-byte header — also sent when the camera rotates live. */
    private fun writeConfigFrame(out: DataOutputStream) {
        val json = JSONObject()
            .put("codec", codecString)
            .put("width", WIDTH)
            .put("height", HEIGHT)
            .put("rotation", sensorRotationDegrees)
            .put("fps", FPS)
            .put("bitrate", BITRATE)
            .apply {
                val ac = audioConfig
                if (ac != null && ac.size >= 2) {
                    put("audio", JSONObject()
                        .put("codec", "mp4a.40.2")
                        .put("sampleRate", 48_000)
                        .put("channels", 1)
                        .put("config", org.json.JSONArray().put(ac[0].toInt() and 0xFF).put(ac[1].toInt() and 0xFF)))
                }
            }
            .toString()
            .toByteArray(Charsets.UTF_8)
        out.writeByte(1) // type: config
        out.writeByte(0) // flags
        out.writeLong(0L) // pts
        out.writeInt(json.size)
        out.write(json)
        out.flush()
    }

    private fun startEncoderAndCamera(ctx: Context) {
        val codec = MediaCodec.createEncoderByType(MediaFormat.MIMETYPE_VIDEO_AVC)
        // Some codecs (Snapdragon 865 on POCO F3) reject KEY_LATENCY or AVCProfileMain —
        // retry in steps, always keeping the bitrate and 16:9 resolution.
        val attempts = listOf(true, false)
        var configured = false
        for (withExtras in attempts) {
            try {
                val f = MediaFormat.createVideoFormat(MediaFormat.MIMETYPE_VIDEO_AVC, WIDTH, HEIGHT).apply {
                    setInteger(MediaFormat.KEY_COLOR_FORMAT, MediaCodecInfo.CodecCapabilities.COLOR_FormatSurface)
                    setInteger(MediaFormat.KEY_BIT_RATE, BITRATE)
                    // On Snapdragon 865, without an explicit VBR/CBR mode the codec ignores the limit and encodes at ~2.5 Mbps.
                    setInteger(MediaFormat.KEY_BITRATE_MODE, MediaCodecInfo.EncoderCapabilities.BITRATE_MODE_CBR)
                    setInteger(MediaFormat.KEY_FRAME_RATE, FPS)
                    setInteger(MediaFormat.KEY_I_FRAME_INTERVAL, 1)
                    if (withExtras) {
                        if (android.os.Build.VERSION.SDK_INT >= android.os.Build.VERSION_CODES.O) {
                            setInteger(MediaFormat.KEY_LATENCY, 1)
                            setInteger(MediaFormat.KEY_PRIORITY, 0)
                        }
                        setInteger(MediaFormat.KEY_PROFILE, MediaCodecInfo.CodecProfileLevel.AVCProfileMain)
                    }
                }
                codec.configure(f, null, null, MediaCodec.CONFIGURE_FLAG_ENCODE)
                configured = true
                break
            } catch (e: Exception) {
                Log.w(TAG, "H.264: конфигурация (extras=$withExtras) отклонена: ${e.message}")
            }
        }
        if (!configured) throw IllegalStateException("Аппаратный H.264-энкодер недоступен")
        val surface = codec.createInputSurface()
        codec.start()
        encoder = codec
        inputSurface = surface

        val latch = java.util.concurrent.CountDownLatch(1)
        var bindError: Exception? = null
        mainHandler.post {
            try {
                val future = ProcessCameraProvider.getInstance(ctx)
                future.addListener({
                    try {
                        val camProvider = future.get()
                        provider = camProvider
                        val targetSurface = inputSurface ?: throw IllegalStateException("Surface кодека закрыта")
                        bindPreview(camProvider, ctx, targetSurface)
                        latch.countDown()
                    } catch (e: Exception) {
                        bindError = e
                        latch.countDown()
                    }
                }, ContextCompat.getMainExecutor(ctx))
            } catch (e: Exception) {
                bindError = e
                latch.countDown()
            }
        }
        if (!latch.await(5, TimeUnit.SECONDS) || bindError != null) {
            throw IllegalStateException("Не удалось подключить камеру к H.264: ${bindError?.message ?: "таймаут"}")
        }
    }

    private fun bindPreview(camProvider: ProcessCameraProvider, ctx: Context, surface: Surface) {
        val id = GuardEngine.selectedCameraId()
        val found = id?.let { wanted ->
            camProvider.availableCameraInfos.firstOrNull { Camera2CameraInfo.from(it).cameraId == wanted }
        }
        val selector = if (found != null) {
            CameraSelector.Builder().addCameraFilter { listOf(found) }.build()
        } else {
            CameraSelector.DEFAULT_BACK_CAMERA
        }
        val resolutionSelector = ResolutionSelector.Builder()
            .setResolutionStrategy(
                ResolutionStrategy(
                    Size(WIDTH, HEIGHT),
                    ResolutionStrategy.FALLBACK_RULE_CLOSEST_LOWER_THEN_HIGHER,
                )
            )
            .setAspectRatioStrategy(AspectRatioStrategy.RATIO_16_9_FALLBACK_AUTO_STRATEGY)
            .build()
        val streamPreview = Preview.Builder()
            .setTargetRotation(currentDisplayRotation(ctx))
            .setResolutionSelector(resolutionSelector)
            .build()
        preview = streamPreview
        val listener = object : android.view.OrientationEventListener(ctx) {
            override fun onOrientationChanged(orientation: Int) {
                if (orientation == ORIENTATION_UNKNOWN) return
                val rot = when (orientation) {
                    in 45..134 -> Surface.ROTATION_270
                    in 135..224 -> Surface.ROTATION_180
                    in 225..314 -> Surface.ROTATION_90
                    else -> Surface.ROTATION_0
                }
                if (running.get() && preview?.targetRotation != rot) {
                    preview?.targetRotation = rot
                }
            }
        }
        orientationListener?.disable()
        orientationListener = listener
        if (listener.canDetectOrientation()) listener.enable()
        streamPreview.setSurfaceProvider(ContextCompat.getMainExecutor(ctx)) { request ->
            if (!running.get()) {
                request.willNotProvideSurface()
                return@setSurfaceProvider
            }
            request.setTransformationInfoListener(ContextCompat.getMainExecutor(ctx)) { info ->
                sensorRotationDegrees = info.rotationDegrees
            }
            request.provideSurface(surface, ContextCompat.getMainExecutor(ctx)) { result ->
                Log.i(TAG, "H.264 CameraX Surface закрыта: код=${result.resultCode}")
            }
        }
        lifecycleOwner.start()
        camProvider.bindToLifecycle(lifecycleOwner, selector, streamPreview)
        Log.i(TAG, "H.264 аппаратный захват запущен: ${WIDTH}x$HEIGHT, камера=${found?.let { Camera2CameraInfo.from(it).cameraId } ?: "back"}")
    }

    private fun drainEncoder() {
        val codec = encoder ?: return
        val mySessionId = currentSessionId
        val info = MediaCodec.BufferInfo()
        var pendingConfig: ByteArray? = null
        var framesSinceLog = 0
        var bytesSinceLog = 0L
        var lastLogAt = System.currentTimeMillis()
        try {
            while (running.get() && currentSessionId == mySessionId) {
                val idx = codec.dequeueOutputBuffer(info, 10_000L)
                if (idx == MediaCodec.INFO_TRY_AGAIN_LATER) continue
                if (idx == MediaCodec.INFO_OUTPUT_FORMAT_CHANGED) {
                    Log.i(TAG, "H.264 формат выхода: ${codec.outputFormat}")
                    continue
                }
                if (idx < 0) continue
                val buf = codec.getOutputBuffer(idx) ?: run {
                    codec.releaseOutputBuffer(idx, false)
                    continue
                }
                if (info.size > 0) {
                    val bytes = ByteArray(info.size)
                    buf.position(info.offset)
                    buf.limit(info.offset + info.size)
                    buf.get(bytes)
                    val isConfig = (info.flags and MediaCodec.BUFFER_FLAG_CODEC_CONFIG) != 0
                    val isKey = (info.flags and MediaCodec.BUFFER_FLAG_KEY_FRAME) != 0
                    if (isConfig) {
                        pendingConfig = bytes
                        codecString = parseAvcCodecString(bytes) ?: codecString
                    } else {
                        // If the codec did not send SPS/PPS in a separate buffer, they are already inside the keyframe (Annex B).
                        val payload = if (isKey && pendingConfig != null && !containsSps(bytes)) {
                            pendingConfig!! + bytes
                        } else {
                            bytes
                        }
                        val flags = (if (isKey) 1 else 0) or (if (isKey && containsSps(payload)) 2 else 0)
                        enqueueFrame(EncodedFrame(payload, info.presentationTimeUs, flags), isKey)
                        framesSinceLog++
                        bytesSinceLog += payload.size
                    }
                }
                codec.releaseOutputBuffer(idx, false)
                val now = System.currentTimeMillis()
                if (now - lastLogAt >= 5_000L && framesSinceLog > 0) {
                    val kbps = bytesSinceLog * 8.0 / (now - lastLogAt)
                    Log.i(TAG, "H.264 статистика: ${framesSinceLog * 1000 / (now - lastLogAt)} к/с, ${kbps.toInt()} кбит/с, всего=$sentFrames, сброшено=$droppedFrames")
                    framesSinceLog = 0
                    bytesSinceLog = 0L
                    lastLogAt = now
                }
            }
        } catch (e: Exception) {
            if (running.get()) Log.w(TAG, "Ошибка чтения H.264-энкодера: ${e.message}", e)
        }
    }

    /** If the viewer cannot keep up, drop P-frames until the nearest keyframe instead of accumulating latency. */
    private fun enqueueFrame(frame: EncodedFrame, isKey: Boolean) {
        if (frameQueue.offer(encodePacket(frame))) return
        droppedFrames++
        if (isKey) {
            frameQueue.clear()
            frameQueue.offer(encodePacket(frame))
        } else if (frameQueue.size >= 10) {
            // Network is lagging by more than ~300 ms: clear the queue and request a fresh keyframe.
            frameQueue.clear()
            requestSyncFrame()
        }
    }

    private fun updateEncoderBitrate(bitrate: Int) {
        try {
            val params = android.os.Bundle().apply {
                putInt(MediaCodec.PARAMETER_KEY_VIDEO_BITRATE, bitrate)
            }
            encoder?.setParameters(params)
        } catch (e: Exception) {
            Log.w(TAG, "H.264: не удалось изменить битрейт: ${e.message}")
        }
    }

    private fun requestSyncFrame() {
        try {
            val params = android.os.Bundle().apply {
                putInt(MediaCodec.PARAMETER_KEY_REQUEST_SYNC_FRAME, 0)
            }
            encoder?.setParameters(params)
        } catch (e: Exception) {
            Log.w(TAG, "H.264: не удалось запросить ключевой кадр: ${e.message}")
        }
    }

    /** Starts microphone capture and hardware AAC-LC 48 kHz mono encoding (type 3 packets in the NOKH stream). */
    private fun startAudio(ctx: Context, mySessionId: Long): Thread? {
        val granted = ContextCompat.checkSelfPermission(ctx, android.Manifest.permission.RECORD_AUDIO) ==
            android.content.pm.PackageManager.PERMISSION_GRANTED
        if (!granted) {
            Log.w(TAG, "H.264 без звука: нет разрешения RECORD_AUDIO")
            return null
        }
        return try {
            val sampleRate = 48_000
            val minBuf = android.media.AudioRecord.getMinBufferSize(
                sampleRate, android.media.AudioFormat.CHANNEL_IN_MONO, android.media.AudioFormat.ENCODING_PCM_16BIT,
            )
            val recorder = android.media.AudioRecord(
                android.media.MediaRecorder.AudioSource.MIC,
                sampleRate,
                android.media.AudioFormat.CHANNEL_IN_MONO,
                android.media.AudioFormat.ENCODING_PCM_16BIT,
                maxOf(minBuf * 2, 4096),
            )
            val format = MediaFormat.createAudioFormat(MediaFormat.MIMETYPE_AUDIO_AAC, sampleRate, 1).apply {
                setInteger(MediaFormat.KEY_BIT_RATE, 64_000)
                setInteger(MediaFormat.KEY_AAC_PROFILE, MediaCodecInfo.CodecProfileLevel.AACObjectLC)
                setInteger(MediaFormat.KEY_MAX_INPUT_SIZE, 4096)
            }
            val codec = MediaCodec.createEncoderByType(MediaFormat.MIMETYPE_AUDIO_AAC)
            codec.configure(format, null, null, MediaCodec.CONFIGURE_FLAG_ENCODE)
            recorder.startRecording()
            codec.start()
            audioRecord = recorder
            audioEncoder = codec
            Thread({
                val pcm = ByteArray(2048)
                val info = MediaCodec.BufferInfo()
                try {
                    while (running.get() && currentSessionId == mySessionId) {
                        val read = recorder.read(pcm, 0, pcm.size)
                        if (read > 0) {
                            val inIdx = codec.dequeueInputBuffer(10_000L)
                            if (inIdx >= 0) {
                                val inBuf = codec.getInputBuffer(inIdx)!!
                                inBuf.clear()
                                inBuf.put(pcm, 0, read)
                                codec.queueInputBuffer(inIdx, 0, read, System.nanoTime() / 1000L, 0)
                            }
                        }
                        var outIdx = codec.dequeueOutputBuffer(info, 0L)
                        while (outIdx >= 0) {
                            val outBuf = codec.getOutputBuffer(outIdx)
                            if (outBuf != null && info.size > 0) {
                                val bytes = ByteArray(info.size)
                                outBuf.position(info.offset)
                                outBuf.limit(info.offset + info.size)
                                outBuf.get(bytes)
                                if ((info.flags and MediaCodec.BUFFER_FLAG_CODEC_CONFIG) != 0) {
                                    audioConfig = bytes
                                } else {
                                    val packet = encodePacket(EncodedFrame(bytes, info.presentationTimeUs, 0), 3)
                                    if (frameQueue.offer(packet)) sentAudioFrames++
                                }
                            }
                            codec.releaseOutputBuffer(outIdx, false)
                            outIdx = codec.dequeueOutputBuffer(info, 0L)
                        }
                    }
                } catch (e: Exception) {
                    if (running.get()) Log.w(TAG, "H.264: ошибка AAC-захвата: ${e.message}", e)
                }
            }, "nokcam-h264-audio").apply { start() }
        } catch (e: Exception) {
            Log.w(TAG, "Не удалось запустить AAC-звук: ${e.message}", e)
            null
        }
    }

    private fun encodePacket(frame: EncodedFrame, type: Int = 2): ByteArray {
        val out = java.io.ByteArrayOutputStream(14 + frame.data.size)
        val data = DataOutputStream(out)
        data.writeByte(type) // 2 — H.264 video frame, 3 — AAC audio frame
        data.writeByte(frame.flags)
        data.writeLong(frame.ptsUs)
        data.writeInt(frame.data.size)
        data.write(frame.data)
        return out.toByteArray()
    }

    private fun containsSps(data: ByteArray): Boolean {
        for (i in 0 until data.size - 4) {
            if (data[i].toInt() == 0 && data[i + 1].toInt() == 0) {
                if ((data[i + 2].toInt() == 0 && data[i + 3].toInt() == 1 && (data[i + 4].toInt() and 0x1F) == 7) ||
                    (data[i + 2].toInt() == 1 && (data[i + 3].toInt() and 0x1F) == 7)
                ) return true
            }
        }
        return false
    }

    private fun parseAvcCodecString(data: ByteArray): String? {
        for (i in 0 until data.size - 6) {
            if (data[i].toInt() == 0 && data[i + 1].toInt() == 0) {
                val nalStart = if (data[i + 2].toInt() == 0 && data[i + 3].toInt() == 1) i + 4
                    else if (data[i + 2].toInt() == 1) i + 3
                    else -1
                if (nalStart > 0 && nalStart + 3 < data.size && (data[nalStart].toInt() and 0x1F) == 7) {
                    val p = data[nalStart + 1].toInt() and 0xFF
                    val c = data[nalStart + 2].toInt() and 0xFF
                    val l = data[nalStart + 3].toInt() and 0xFF
                    return "avc1.%02X%02X%02X".format(p, c, l)
                }
            }
        }
        return null
    }

    @Synchronized
    fun stop() {
        if (!running.getAndSet(false)) return
        stopInternal()
    }

    private fun stopInternal() {
        running.set(false)
        frameQueue.offer(ByteArray(0)) // wake up poll if the thread is still waiting
        val finish = Runnable {
            try { orientationListener?.disable() } catch (e: Exception) { Log.w(TAG, "H.264: ошибка disable ориентации", e) }
            orientationListener = null
            try { lifecycleOwner.stop() } catch (e: Exception) { Log.w(TAG, "H.264: ошибка остановки lifecycle", e) }
            preview?.let { p ->
                try { provider?.unbind(p) } catch (e: Exception) { Log.w(TAG, "H.264: ошибка отвязки Preview", e) }
            }
            preview = null
            provider = null
            try { inputSurface?.release() } catch (e: Exception) { Log.w(TAG, "H.264: ошибка release Surface", e) }
            inputSurface = null
            try { encoder?.stop() } catch (e: Exception) { Log.w(TAG, "H.264: ошибка stop кодека", e) }
            try { encoder?.release() } catch (e: Exception) { Log.w(TAG, "H.264: ошибка release кодека", e) }
            encoder = null
            try { audioRecord?.stop() } catch (e: Exception) { Log.w(TAG, "H.264: ошибка stop AudioRecord", e) }
            try { audioRecord?.release() } catch (e: Exception) { Log.w(TAG, "H.264: ошибка release AudioRecord", e) }
            audioRecord = null
            try { audioEncoder?.stop() } catch (e: Exception) { Log.w(TAG, "H.264: ошибка stop AAC", e) }
            try { audioEncoder?.release() } catch (e: Exception) { Log.w(TAG, "H.264: ошибка release AAC", e) }
            audioEncoder = null
            active = false
            Log.i(TAG, "H.264 аппаратный захват остановлен (видео=$sentFrames, звук=$sentAudioFrames, сброшено=$droppedFrames)")
        }
        if (Looper.myLooper() == Looper.getMainLooper()) finish.run() else mainHandler.post(finish)
    }

    private fun currentDisplayRotation(ctx: Context): Int {
        val wm = ctx.getSystemService(Context.WINDOW_SERVICE) as? android.view.WindowManager
        return try {
            if (android.os.Build.VERSION.SDK_INT >= android.os.Build.VERSION_CODES.R) {
                ctx.display?.rotation ?: @Suppress("DEPRECATION") wm?.defaultDisplay?.rotation ?: Surface.ROTATION_0
            } else {
                @Suppress("DEPRECATION") wm?.defaultDisplay?.rotation ?: Surface.ROTATION_0
            }
        } catch (e: UnsupportedOperationException) {
            @Suppress("DEPRECATION") wm?.defaultDisplay?.rotation ?: Surface.ROTATION_0
        }
    }

    private class StreamLifecycleOwner : LifecycleOwner {
        private var registry = LifecycleRegistry(this)
        override val lifecycle: Lifecycle get() = registry

        fun start() {
            if (registry.currentState == Lifecycle.State.DESTROYED) registry = LifecycleRegistry(this)
            registry.currentState = Lifecycle.State.RESUMED
        }

        fun stop() {
            if (registry.currentState != Lifecycle.State.DESTROYED) registry.currentState = Lifecycle.State.CREATED
        }
    }
}
