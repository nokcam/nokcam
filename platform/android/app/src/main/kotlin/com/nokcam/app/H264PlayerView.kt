package com.nokcam.app

import android.content.Context
import android.graphics.Matrix
import android.graphics.SurfaceTexture
import android.media.AudioFormat
import android.media.AudioManager
import android.media.AudioTrack
import android.media.MediaCodec
import android.media.MediaFormat
import android.util.AttributeSet
import android.util.Log
import android.view.Surface
import android.view.TextureView
import android.widget.FrameLayout
import org.json.JSONObject
import java.io.DataInputStream
import java.net.HttpURLConnection
import java.net.URL
import java.util.concurrent.LinkedBlockingQueue
import java.util.concurrent.atomic.AtomicBoolean

/**
 * Native low-latency player for the NOKH stream (H.264 + AAC) over HTTP/LAN/P2P tunnel.
 * Runs on Android 7.0+ without WebView: video is decoded by hardware MediaCodec into a TextureView,
 * frame rotation is applied via the texture matrix, and audio plays on a separate thread via AudioTrack.
 * When falling behind real time, drops P-frames until the next keyframe instead of accumulating latency.
 */
class H264PlayerView @JvmOverloads constructor(
    context: Context,
    attrs: AttributeSet? = null,
) : FrameLayout(context, attrs), TextureView.SurfaceTextureListener {
    private val tag = "nokcam"
    val textureView: TextureView = TextureView(context)

    private val running = AtomicBoolean(false)
    @Volatile private var connection: HttpURLConnection? = null
    @Volatile private var videoCodec: MediaCodec? = null
    @Volatile private var audioCodec: MediaCodec? = null
    @Volatile private var audioTrack: AudioTrack? = null
    @Volatile private var rotationDegrees: Int = 0
    @Volatile private var videoWidth: Int = 0
    @Volatile private var videoHeight: Int = 0
    @Volatile private var muted: Boolean = false
    private val audioQueue = LinkedBlockingQueue<ByteArray>(8)
    @Volatile private var lastRenderedAtMs: Long = 0L

    var onFirstFrame: (() -> Unit)? = null
    var onError: ((String) -> Unit)? = null
    var onStats: ((fps: Int, kbps: Int, delayMs: Long, rotation: Int) -> Unit)? = null

    init {
        textureView.surfaceTextureListener = this
        addView(textureView, LayoutParams(-1, -1))
    }

    fun start(streamUrl: String) {
        if (!running.compareAndSet(false, true)) return
        Thread({ play(streamUrl) }, "nokcam-h264-player").start()
    }

    fun setMuted(value: Boolean) {
        muted = value
        audioTrack?.setVolume(if (value) 0f else 1f)
    }

    fun isMuted(): Boolean = muted

    /** Preserves the rotated frame's aspect ratio so the texture is not stretched horizontally or vertically. */
    override fun onMeasure(widthMeasureSpec: Int, heightMeasureSpec: Int) {
        val maxW = MeasureSpec.getSize(widthMeasureSpec)
        val maxH = MeasureSpec.getSize(heightMeasureSpec)
        val vw = videoWidth
        val vh = videoHeight
        if (vw <= 0 || vh <= 0 || maxW <= 0 || maxH <= 0) {
            super.onMeasure(widthMeasureSpec, heightMeasureSpec)
            return
        }
        val portrait = rotationDegrees % 180 != 0
        val ratio = if (portrait) vh.toFloat() / vw else vw.toFloat() / vh
        var w = maxW
        var h = (w / ratio).toInt()
        if (h > maxH) {
            h = maxH
            w = (h * ratio).toInt()
        }
        super.onMeasure(
            MeasureSpec.makeMeasureSpec(w.coerceAtLeast(1), MeasureSpec.EXACTLY),
            MeasureSpec.makeMeasureSpec(h.coerceAtLeast(1), MeasureSpec.EXACTLY),
        )
    }

    private fun play(streamUrl: String) {
        var firstFrameNotified = false
        var startWallMs = 0L
        var startPtsUs = 0L
        var waitingForKey = true
        try {
            val conn = (URL(streamUrl).openConnection() as HttpURLConnection).apply {
                connectTimeout = 5_000
                readTimeout = 15_000
                setRequestProperty("Connection", "close")
            }
            connection = conn
            if (conn.responseCode != 200) throw IllegalStateException("HTTP ${conn.responseCode}")
            val input = DataInputStream(conn.inputStream.buffered())
            val magic = ByteArray(4)
            input.readFully(magic)
            if (String(magic, Charsets.US_ASCII) != "NOKH") throw IllegalStateException("Неверный формат потока")
            if (input.readUnsignedByte() != 1) throw IllegalStateException("Неподдерживаемая версия NOKH")

            if (input.readUnsignedByte() != 1) throw IllegalStateException("Ожидался заголовок конфигурации")
            input.readUnsignedByte() // flags
            input.readLong() // pts
            val cfgLen = input.readInt()
            val cfgBytes = ByteArray(cfgLen)
            input.readFully(cfgBytes)
            val cfg = JSONObject(String(cfgBytes, Charsets.UTF_8))
            videoWidth = cfg.optInt("width", 1280)
            videoHeight = cfg.optInt("height", 720)
            rotationDegrees = cfg.optInt("rotation", 0)
            post {
                requestLayout()
                applyVideoTransform()
            }

            val videoFormat = MediaFormat.createVideoFormat(MediaFormat.MIMETYPE_VIDEO_AVC, videoWidth, videoHeight).apply {
                setInteger("low-latency", 1)
            }
            val vCodec = MediaCodec.createDecoderByType(MediaFormat.MIMETYPE_VIDEO_AVC)
            videoCodec = vCodec
            vCodec.configure(videoFormat, Surface(textureView.surfaceTexture), null, 0)
            vCodec.start()

            val audioCfg = cfg.optJSONObject("audio")
            var audioThread: Thread? = null
            if (audioCfg != null) {
                audioThread = startAudio(audioCfg)
            }

            var statFrames = 0
            var statBytes = 0L
            var statAt = System.currentTimeMillis()
            while (running.get()) {
                val type = input.readUnsignedByte()
                val flags = input.readUnsignedByte()
                val ptsUs = input.readLong()
                val len = input.readInt()
                if (len <= 0 || len > 4_000_000) throw IllegalStateException("Некорректный кадр: $len")
                val payload = ByteArray(len)
                input.readFully(payload)
                statBytes += len

                when (type) {
                    1 -> {
                        // Live config update (e.g. the camera was rotated during the stream).
                        val cfg = JSONObject(String(payload, Charsets.UTF_8))
                        val newRot = cfg.optInt("rotation", rotationDegrees)
                        if (newRot != rotationDegrees) {
                            rotationDegrees = newRot
                            post {
                                requestLayout()
                                applyVideoTransform()
                            }
                        }
                    }
                    2 -> {
                        val v = videoCodec ?: continue
                        val isKey = (flags and 1) != 0
                        if (startPtsUs == 0L) {
                            startPtsUs = ptsUs
                            startWallMs = System.currentTimeMillis()
                        }
                        // Drop P-frames only if the decoder is actually busy, not because of PTS clock drift.
                        var inputIdx = v.dequeueInputBuffer(0L)
                        if (inputIdx < 0) {
                            if (!isKey) {
                                waitingForKey = true
                                continue
                            }
                            inputIdx = v.dequeueInputBuffer(2_000L)
                        }
                        if (inputIdx < 0) {
                            if (isKey) waitingForKey = true
                            continue
                        }
                        if (waitingForKey && !isKey) {
                            v.queueInputBuffer(inputIdx, 0, 0, ptsUs, 0)
                            continue
                        }
                        waitingForKey = false
                        val buf = v.getInputBuffer(inputIdx)!!
                        buf.clear()
                        buf.put(payload)
                        v.queueInputBuffer(inputIdx, 0, len, ptsUs, 0)
                        drainVideo(v) {
                            statFrames++
                            lastRenderedAtMs = System.currentTimeMillis()
                            if (!firstFrameNotified) {
                                firstFrameNotified = true
                                post { onFirstFrame?.invoke() }
                            }
                        }
                    }
                    3 -> {
                        if (audioQueue.offer(payload)) {
                            // The audio queue is bounded: drop the oldest packet on overflow.
                        } else {
                            audioQueue.poll()
                            audioQueue.offer(payload)
                        }
                    }
                }
                val now = System.currentTimeMillis()
                if (now - statAt >= 1_000L) {
                    // If bytes are flowing but the decoder has produced no frames for 5 s, report a stall.
                    if (firstFrameNotified && statFrames == 0 && now - lastRenderedAtMs > 5_000L) {
                        throw IllegalStateException("Декодер не выводит кадры более 5 с")
                    }
                    val fps = (statFrames * 1000L / (now - statAt)).toInt()
                    val kbps = (statBytes * 8L / (now - statAt)).toInt()
                    val delayMs = if (startPtsUs > 0L) ((ptsUs - startPtsUs) - (now - startWallMs) * 1000L) / 1000L else 0L
                    post { onStats?.invoke(fps, kbps, delayMs, rotationDegrees) }
                    statFrames = 0
                    statBytes = 0L
                    statAt = now
                }
            }
            audioThread?.interrupt()
        } catch (e: Exception) {
            if (running.get()) {
                Log.w(tag, "H264Player ошибка: ${e.message}", e)
                post { onError?.invoke(e.message ?: "Ошибка воспроизведения") }
            }
        } finally {
            stopInternal()
        }
    }

    private fun startAudio(audioCfg: JSONObject): Thread? {
        return try {
            val sampleRate = audioCfg.optInt("sampleRate", 48_000)
            val channels = audioCfg.optInt("channels", 1)
            val csdArr = audioCfg.optJSONArray("config")
            val aFormat = MediaFormat.createAudioFormat(MediaFormat.MIMETYPE_AUDIO_AAC, sampleRate, channels)
            if (csdArr != null && csdArr.length() >= 2) {
                val csd = java.nio.ByteBuffer.allocate(csdArr.length())
                for (i in 0 until csdArr.length()) csd.put(csdArr.getInt(i).toByte())
                csd.flip()
                aFormat.setByteBuffer("csd-0", csd)
            }
            val aCodec = MediaCodec.createDecoderByType(MediaFormat.MIMETYPE_AUDIO_AAC)
            aCodec.configure(aFormat, null, null, 0)
            aCodec.start()
            audioCodec = aCodec
            val channelMask = if (channels == 1) AudioFormat.CHANNEL_OUT_MONO else AudioFormat.CHANNEL_OUT_STEREO
            val minBuf = AudioTrack.getMinBufferSize(sampleRate, channelMask, AudioFormat.ENCODING_PCM_16BIT)
            val track = AudioTrack(
                AudioManager.STREAM_MUSIC, sampleRate, channelMask,
                AudioFormat.ENCODING_PCM_16BIT, maxOf(minBuf * 2, 8192), AudioTrack.MODE_STREAM,
            )
            track.setVolume(if (muted) 0f else 1f)
            track.play()
            audioTrack = track
            audioQueue.clear()
            Thread({
                val info = MediaCodec.BufferInfo()
                try {
                    while (running.get()) {
                        val payload = audioQueue.poll(200, java.util.concurrent.TimeUnit.MILLISECONDS) ?: continue
                        val idx = aCodec.dequeueInputBuffer(5_000L)
                        if (idx >= 0) {
                            val buf = aCodec.getInputBuffer(idx)!!
                            buf.clear()
                            buf.put(payload)
                            aCodec.queueInputBuffer(idx, 0, payload.size, System.nanoTime() / 1000L, 0)
                        }
                        while (true) {
                            val out = aCodec.dequeueOutputBuffer(info, 0L)
                            if (out < 0) break
                            val outBuf = aCodec.getOutputBuffer(out)
                            val t = audioTrack
                            if (outBuf != null && t != null && info.size > 0) {
                                val pcm = ByteArray(info.size)
                                outBuf.position(info.offset)
                                outBuf.limit(info.offset + info.size)
                                outBuf.get(pcm)
                                t.write(pcm, 0, pcm.size)
                            }
                            aCodec.releaseOutputBuffer(out, false)
                        }
                    }
                } catch (e: Exception) {
                    if (running.get()) Log.w(tag, "H264Player: ошибка звука: ${e.message}")
                }
            }, "nokcam-h264-audio-play").apply { start() }
        } catch (e: Exception) {
            Log.w(tag, "H264Player: звук недоступен: ${e.message}", e)
            null
        }
    }

    private fun drainVideo(codec: MediaCodec, onFrame: () -> Unit) {
        val info = MediaCodec.BufferInfo()
        while (true) {
            val out = codec.dequeueOutputBuffer(info, 0L)
            if (out < 0) break
            codec.releaseOutputBuffer(out, true)
            if (info.size > 0) onFrame()
        }
    }

    private fun applyVideoTransform() {
        val vw = textureView.width.toFloat()
        val vh = textureView.height.toFloat()
        if (vw <= 0 || vh <= 0) return
        // TextureView stretches the 16:9 buffer onto the portrait 9:16 view before the matrix is applied.
        // Restore the rectangle's original aspect ratio before rotating so it matches the view afterwards.
        val matrix = Matrix()
        if (rotationDegrees % 180 != 0) {
            val ratio = vw / vh
            matrix.postScale(1f / ratio, ratio, vw / 2f, vh / 2f)
        }
        matrix.postRotate(rotationDegrees.toFloat(), vw / 2f, vh / 2f)
        textureView.setTransform(matrix)
    }

    override fun onSurfaceTextureAvailable(surface: SurfaceTexture, width: Int, height: Int) = Unit
    override fun onSurfaceTextureSizeChanged(surface: SurfaceTexture, width: Int, height: Int) {
        applyVideoTransform()
    }
    override fun onSurfaceTextureDestroyed(surface: SurfaceTexture): Boolean = false
    override fun onSurfaceTextureUpdated(surface: SurfaceTexture) = Unit

    fun release() {
        if (!running.getAndSet(false)) return
        stopInternal()
    }

    @Synchronized
    private fun stopInternal() {
        running.set(false)
        audioQueue.offer(ByteArray(0))
        try { connection?.disconnect() } catch (e: Exception) { Log.w(tag, "H264Player: ошибка disconnect", e) }
        connection = null
        try { videoCodec?.stop() } catch (e: Exception) { Log.w(tag, "H264Player: ошибка stop video", e) }
        try { videoCodec?.release() } catch (e: Exception) { Log.w(tag, "H264Player: ошибка release video", e) }
        videoCodec = null
        try { audioCodec?.stop() } catch (e: Exception) { Log.w(tag, "H264Player: ошибка stop audio", e) }
        try { audioCodec?.release() } catch (e: Exception) { Log.w(tag, "H264Player: ошибка release audio", e) }
        audioCodec = null
        try { audioTrack?.stop() } catch (e: Exception) { Log.w(tag, "H264Player: ошибка stop AudioTrack", e) }
        try { audioTrack?.release() } catch (e: Exception) { Log.w(tag, "H264Player: ошибка release AudioTrack", e) }
        audioTrack = null
    }
}
