package com.nokcam.app

import android.content.Context
import android.graphics.Bitmap
import android.util.Log
import android.view.ViewGroup
import org.json.JSONObject
import org.webrtc.DefaultVideoDecoderFactory
import org.webrtc.DefaultVideoEncoderFactory
import org.webrtc.EglBase
import org.webrtc.IceCandidate
import org.webrtc.JavaI420Buffer
import org.webrtc.MediaConstraints
import org.webrtc.MediaStream
import org.webrtc.PeerConnection
import org.webrtc.PeerConnectionFactory
import org.webrtc.RtpReceiver
import org.webrtc.RtpTransceiver
import org.webrtc.SessionDescription
import org.webrtc.SurfaceViewRenderer
import org.webrtc.VideoFrame
import org.webrtc.VideoSource
import org.webrtc.VideoTrack
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicBoolean

/**
 * Аппаратный H.264-стриминг через WebRTC поверх канала LAN/P2P (ТЗ, п. 5.5 и 5.6).
 * Сигнализация — один запрос offer/answer по уже зашифрованному туннелю nokcam, без отдельного сервера.
 * При недоступности WebRTC приложение автоматически откатывается на MJPEG-поток.
 */
object WebRtcSession {
    private const val TAG = "nokcam"
    private val eglBase: EglBase by lazy { EglBase.create() }
    private val initialized = AtomicBoolean(false)
    private var factory: PeerConnectionFactory? = null

    @Volatile private var outPeer: PeerConnection? = null
    @Volatile private var outSource: VideoSource? = null
    @Volatile private var outAudioSource: org.webrtc.AudioSource? = null
    @Volatile private var viewerPeer: PeerConnection? = null
    @Volatile private var viewerRenderer: SurfaceViewRenderer? = null
    @Volatile private var viewerAudioTrack: org.webrtc.AudioTrack? = null
    @Volatile private var viewerMicTrack: org.webrtc.AudioTrack? = null
    @Volatile private var viewerMicSource: org.webrtc.AudioSource? = null
    @Volatile var viewerFramesReceived: Int = 0
        private set
    @Volatile var lastError: String = ""
        private set

    private fun ensureFactory(ctx: Context): PeerConnectionFactory {
        if (!initialized.get()) {
            PeerConnectionFactory.initialize(
                PeerConnectionFactory.InitializationOptions.builder(ctx.applicationContext)
                    // Прямые локальные IP вместо .local mDNS, который не резолвится между эмуляторами.
                    .setFieldTrials("WebRTC-DisableMdnsObfuscation/Enabled,")
                    .createInitializationOptions(),
            )
            initialized.set(true)
        }
        return factory ?: PeerConnectionFactory.builder()
            .setVideoEncoderFactory(DefaultVideoEncoderFactory(eglBase.eglBaseContext, true, true))
            .setVideoDecoderFactory(DefaultVideoDecoderFactory(eglBase.eglBaseContext))
            .createPeerConnectionFactory()
            .also { factory = it }
    }

    @Volatile private var customIceServers: List<PeerConnection.IceServer>? = null
    @Volatile private var forceRelayOnly = false

    /** Принудительно пускать медиа только через TURN (диагностика и изолированные сети). */
    fun setForceRelay(enabled: Boolean) {
        forceRelayOnly = enabled
    }

    private fun buildRtcConfig(): PeerConnection.RTCConfiguration =
        PeerConnection.RTCConfiguration(iceServers).apply {
            if (forceRelayOnly) {
                iceTransportsType = PeerConnection.IceTransportsType.RELAY
            }
        }

    /** Задать STUN/TURN-серверы из JSON SystemConfig.ice_servers. */
    fun setIceServersJson(raw: String?) {
        if (raw.isNullOrBlank()) {
            customIceServers = null
            return
        }
        try {
            val arr = org.json.JSONArray(raw)
            val list = mutableListOf<PeerConnection.IceServer>()
            for (i in 0 until arr.length()) {
                val obj = arr.optJSONObject(i) ?: continue
                val urlsArr = obj.optJSONArray("urls") ?: continue
                val urls = (0 until urlsArr.length()).map { urlsArr.optString(it) }.filter { it.isNotBlank() }
                if (urls.isEmpty()) continue
                val user = obj.optString("username", "")
                val pass = obj.optString("credential", "")
                val builder = PeerConnection.IceServer.builder(urls)
                if (user.isNotBlank() && pass.isNotBlank()) {
                    builder.setUsername(user).setPassword(pass)
                }
                list.add(builder.createIceServer())
            }
            customIceServers = list
            Log.i(TAG, "WebRTC ICE-серверов настроено: ${list.size}")
        } catch (e: Exception) {
            Log.w(TAG, "Не удалось разобрать ice_servers: ${e.message}")
        }
    }

    private val iceServers: List<PeerConnection.IceServer>
        get() = customIceServers ?: listOf(
            PeerConnection.IceServer.builder("stun:stun.l.google.com:19302").createIceServer(),
            PeerConnection.IceServer.builder("stun:stun1.l.google.com:19302").createIceServer(),
        )

    /** Прогрев нативной фабрики WebRTC в фоне при старте приложения, чтобы не тормозить первый сеанс. */
    fun warmUp(ctx: Context) {
        Thread({ ensureFactory(ctx.applicationContext) }, "nokcam-webrtc-warmup").start()
    }

    private class SdpObserver(private val onDone: (SessionDescription?) -> Unit) : org.webrtc.SdpObserver {
        override fun onCreateSuccess(sdp: SessionDescription?) = Unit
        override fun onSetSuccess() { onDone(null) }
        override fun onCreateFailure(error: String?) { onDone(null) }
        override fun onSetFailure(error: String?) { onDone(null) }
    }

    private open class IceGate(private val latch: CountDownLatch) : PeerConnection.Observer {
        var onIceFailed: (() -> Unit)? = null
        @Volatile private var relaySeen = false
        private val requiresRelay: Boolean
            get() = forceRelayOnly || customIceServers?.isNotEmpty() == true

        override fun onIceGatheringChange(state: PeerConnection.IceGatheringState?) {
            if (state == PeerConnection.IceGatheringState.COMPLETE && (!requiresRelay || relaySeen)) {
                latch.countDown()
            }
        }
        override fun onSignalingChange(state: PeerConnection.SignalingState?) = Unit
        override fun onIceConnectionChange(state: PeerConnection.IceConnectionState?) {
            Log.i(TAG, "WebRTC ICE state: $state")
            if (state == PeerConnection.IceConnectionState.CONNECTED) {
                viewerIceConnected = true
                (peerForStats as? PeerConnection)?.let { logSelectedCandidate(it) }
            } else if (state == PeerConnection.IceConnectionState.DISCONNECTED || state == PeerConnection.IceConnectionState.FAILED) {
                viewerIceConnected = false
                if (state == PeerConnection.IceConnectionState.FAILED && viewerFramesReceived == 0) {
                    onIceFailed?.invoke()
                }
            }
        }
        override fun onIceConnectionReceivingChange(receiving: Boolean) = Unit
        override fun onIceCandidate(candidate: IceCandidate?) {
            if (candidate?.sdp?.contains("typ relay") == true) {
                relaySeen = true
                latch.countDown()
                Log.i(TAG, "WebRTC TURN-кандидат получен")
            }
        }
        override fun onIceCandidatesRemoved(candidates: Array<out IceCandidate>?) = Unit
        override fun onAddStream(stream: MediaStream?) = Unit
        override fun onRemoveStream(stream: MediaStream?) = Unit
        override fun onDataChannel(channel: org.webrtc.DataChannel?) = Unit
        override fun onRenegotiationNeeded() = Unit
        override fun onAddTrack(receiver: RtpReceiver?, mediaStreams: Array<out MediaStream>?) = Unit
    }

    @Volatile private var peerForStats: PeerConnection? = null
    @Volatile private var viewerIceConnected = false
    @Volatile var lastLocalCandidateType: String = ""
        private set
    fun isViewerConnected(): Boolean = viewerIceConnected
    fun hasViewerAudioTrack(): Boolean = viewerAudioTrack != null

    private fun logSelectedCandidate(pc: PeerConnection) {
        pc.getStats { report ->
            val stats = report.statsMap
            val pair = stats.values.firstOrNull { it.type == "candidate-pair" && it.members["state"] == "succeeded" }
            if (pair != null) {
                val local = stats[pair.members["localCandidateId"] as? String]?.members
                val remote = stats[pair.members["remoteCandidateId"] as? String]?.members
                lastLocalCandidateType = local?.get("candidateType") as? String ?: ""
                Log.i(TAG, "WebRTC активная пара: local=$lastLocalCandidateType (${local?.get("ip")}:${local?.get("port")}) -> remote=${remote?.get("candidateType")} (${remote?.get("ip")}:${remote?.get("port")})")
            }
        }
    }

    /** Камера: принять SDP offer от зрителя и вернуть answer с собранными ICE-кандидатами. */
    @Synchronized
    fun handleOffer(ctx: Context, offerSdp: String): String {
        val startedAt = System.currentTimeMillis()
        return try {
            stopOutgoing()
            if (offerSdp.isBlank()) {
                return JSONObject().put("ok", false).put("error", "Пустой SDP offer").toString()
            }
            val f = ensureFactory(ctx)
            Log.i(TAG, "WebRTC handleOffer: factory за ${System.currentTimeMillis() - startedAt} мс")
            val gate = CountDownLatch(1)
            val pc = f.createPeerConnection(buildRtcConfig(), IceGate(gate))
                ?: return JSONObject().put("ok", false).put("error", "Не удалось создать PeerConnection").toString()
            val source = f.createVideoSource(false)
            val track = f.createVideoTrack("nokcam-h264", source)
            pc.addTransceiver(track, RtpTransceiver.RtpTransceiverInit(RtpTransceiver.RtpTransceiverDirection.SEND_ONLY))
            // Односторонний звук: с микрофона камеры в динамик зрителя (если выдано разрешение RECORD_AUDIO).
            val micGranted = androidx.core.content.ContextCompat.checkSelfPermission(
                ctx, android.Manifest.permission.RECORD_AUDIO,
            ) == android.content.pm.PackageManager.PERMISSION_GRANTED
            if (micGranted) {
                try {
                    val audioSource = f.createAudioSource(MediaConstraints())
                    val audioTrack = f.createAudioTrack("nokcam-audio", audioSource)
                    pc.addTransceiver(audioTrack, RtpTransceiver.RtpTransceiverInit(RtpTransceiver.RtpTransceiverDirection.SEND_ONLY))
                    outAudioSource = audioSource
                } catch (e: Exception) {
                    Log.w(TAG, "Не удалось добавить звук в WebRTC: ${e.message}", e)
                }
            } else {
                Log.w(TAG, "WebRTC без звука: нет разрешения RECORD_AUDIO")
            }
            // Приём голоса зрителя («рупор» push-to-talk): звук выводится через динамик/Bluetooth-колонку камеры.
            if (micGranted) {
                pc.addTransceiver(
                    org.webrtc.MediaStreamTrack.MediaType.MEDIA_TYPE_AUDIO,
                    RtpTransceiver.RtpTransceiverInit(RtpTransceiver.RtpTransceiverDirection.RECV_ONLY),
                )
            }
            outPeer = pc
            outSource = source
            peerForStats = pc

            val offerLatch = CountDownLatch(1)
            var offerError: String? = null
            pc.setRemoteDescription(object : org.webrtc.SdpObserver {
                override fun onCreateSuccess(sdp: SessionDescription?) = Unit
                override fun onCreateFailure(error: String?) {
                    offerError = error
                    offerLatch.countDown()
                }
                override fun onSetSuccess() { offerLatch.countDown() }
                override fun onSetFailure(error: String?) {
                    offerError = error
                    offerLatch.countDown()
                }
            }, SessionDescription(SessionDescription.Type.OFFER, offerSdp))
            offerLatch.await(3, TimeUnit.SECONDS)
            if (offerError != null) {
                return JSONObject().put("ok", false).put("error", "setRemoteDescription: $offerError").toString()
            }
            Log.i(TAG, "WebRTC handleOffer: remote set за ${System.currentTimeMillis() - startedAt} мс")

            val answerLatch = CountDownLatch(1)
            var answerSdp = ""
            pc.createAnswer(object : org.webrtc.SdpObserver {
                override fun onCreateSuccess(sdp: SessionDescription?) {
                    if (sdp != null) {
                        answerSdp = sdp.description
                        pc.setLocalDescription(this, sdp)
                    } else {
                        Log.w(TAG, "WebRTC createAnswer вернул null")
                        answerLatch.countDown()
                    }
                }
                override fun onSetSuccess() { answerLatch.countDown() }
                override fun onCreateFailure(error: String?) {
                    Log.w(TAG, "WebRTC createAnswer ошибка: $error")
                    answerLatch.countDown()
                }
                override fun onSetFailure(error: String?) {
                    Log.w(TAG, "WebRTC setLocalDescription ошибка: $error")
                    answerLatch.countDown()
                }
            }, MediaConstraints())
            val answered = answerLatch.await(3, TimeUnit.SECONDS)
            val gathered = gate.await(4, TimeUnit.SECONDS)
            val local = pc.localDescription?.description ?: answerSdp
            Log.i(TAG, "WebRTC answer: answered=$answered gathered=$gathered sdpLen=${local.length}")
            if (local.isEmpty()) {
                JSONObject().put("ok", false).put("error", "Пустой SDP answer").toString()
            } else {
                lastError = ""
                Log.i(TAG, "WebRTC answer готов за ${System.currentTimeMillis() - startedAt} мс, offer=${offerSdp.length} answer=${local.length}")
                JSONObject().put("ok", true).put("type", "answer").put("sdp", local).toString()
            }
        } catch (e: Exception) {
            lastError = e.message ?: "webrtc error"
            Log.w(TAG, "Ошибка WebRTC offer", e)
            JSONObject().put("ok", false).put("error", lastError).toString()
        }
    }

    /** Передача цветного кадра из превью CameraX в аппаратный H.264-кодировщик WebRTC. */
    fun pushFrame(bmp: Bitmap) {
        val source = outSource ?: return
        if (bmp.width <= 0 || bmp.height <= 0) return
        try {
            val w = bmp.width and -2
            val h = bmp.height and -2
            val pixels = IntArray(w * h)
            bmp.getPixels(pixels, 0, w, 0, 0, w, h)
            val buffer = JavaI420Buffer.allocate(w, h)
            val y = buffer.dataY
            val u = buffer.dataU
            val v = buffer.dataV
            val strideY = buffer.strideY
            val strideU = buffer.strideU
            val strideV = buffer.strideV
            for (row in 0 until h) {
                for (col in 0 until w) {
                    val c = pixels[row * w + col]
                    val r = (c shr 16) and 0xff
                    val g = (c shr 8) and 0xff
                    val b = c and 0xff
                    val lum = ((66 * r + 129 * g + 25 * b + 128) shr 8) + 16
                    y.put(row * strideY + col, lum.coerceIn(0, 255).toByte())
                    if ((row and 1) == 0 && (col and 1) == 0) {
                        val cb = ((-38 * r - 74 * g + 112 * b + 128) shr 8) + 128
                        val cr = ((112 * r - 94 * g - 18 * b + 128) shr 8) + 128
                        val uvIdx = (row / 2) * strideU + (col / 2)
                        u.put(uvIdx, cb.coerceIn(0, 255).toByte())
                        v.put(uvIdx, cr.coerceIn(0, 255).toByte())
                    }
                }
            }
            val frame = VideoFrame(buffer, 0, System.nanoTime())
            source.capturerObserver.onFrameCaptured(frame)
            frame.release()
            pushedFrames++
            if (pushedFrames % 30L == 1L) Log.i(TAG, "WebRTC передано кадров: $pushedFrames (${w}x$h)")
        } catch (e: Exception) {
            Log.w(TAG, "Ошибка передачи кадра в WebRTC: ${e.message}")
        }
    }

    fun isOutgoingActive(): Boolean = outPeer != null

    private val webrtcExecutor = java.util.concurrent.Executors.newSingleThreadExecutor()
    @Volatile private var pushedFrames = 0L

    @Synchronized
    fun stopOutgoing() {
        val pc = outPeer
        val src = outSource
        val audioSrc = outAudioSource
        outPeer = null
        outSource = null
        outAudioSource = null
        pushedFrames = 0L
        webrtcExecutor.execute {
            try { pc?.close() } catch (_: Exception) {}
            try { src?.dispose() } catch (_: Exception) {}
            try { audioSrc?.dispose() } catch (_: Exception) {}
        }
    }

    /** Зритель: создать offer, обменяться SDP через `exchange` и вывести поток на `SurfaceViewRenderer`. */
    fun startViewer(ctx: Context, container: ViewGroup, exchange: (String) -> JSONObject, onError: () -> Unit) {
        val main = android.os.Handler(android.os.Looper.getMainLooper())
        main.post {
            try {
                stopViewer()
                val f = ensureFactory(ctx)
                val renderer = SurfaceViewRenderer(ctx)
                renderer.init(eglBase.eglBaseContext, null)
                renderer.setMirror(false)
                renderer.setScalingType(org.webrtc.RendererCommon.ScalingType.SCALE_ASPECT_FIT)
                container.addView(renderer, ViewGroup.LayoutParams(-1, -1))
                viewerRenderer = renderer

                val gate = CountDownLatch(1)
                val attachedTracks = mutableSetOf<String>()
                val attachTrack: (org.webrtc.MediaStreamTrack?) -> Unit = { track ->
                    if (track != null && attachedTracks.add(track.id())) {
                        Log.i(TAG, "WebRTC трек у зрителя: kind=${track.kind()}")
                        if (track is VideoTrack) {
                            val countingSink = object : org.webrtc.VideoSink {
                                override fun onFrame(frame: VideoFrame?) {
                                    viewerFramesReceived++
                                    renderer.onFrame(frame)
                                }
                            }
                            main.post { track.addSink(countingSink) }
                        } else if (track is org.webrtc.AudioTrack) {
                            viewerAudioTrack = track
                            track.setEnabled(true)
                        }
                    }
                }
                val pc = f.createPeerConnection(buildRtcConfig(), object : IceGate(gate) {
                    init {
                        onIceFailed = {
                            main.post {
                                if (viewerRenderer != null && !viewerIceConnected && viewerFramesReceived == 0) {
                                    Log.w(TAG, "WebRTC ICE FAILED — мгновенный откат на MJPEG")
                                    stopViewer()
                                    onError()
                                }
                            }
                        }
                    }
                    override fun onAddTrack(receiver: RtpReceiver?, mediaStreams: Array<out MediaStream>?) {
                        attachTrack(receiver?.track())
                    }
                    override fun onAddStream(stream: MediaStream?) {
                        stream?.videoTracks?.forEach { attachTrack(it) }
                        stream?.audioTracks?.forEach { attachTrack(it) }
                    }
                }) ?: throw IllegalStateException("PeerConnection недоступен")
                pc.addTransceiver(
                    org.webrtc.MediaStreamTrack.MediaType.MEDIA_TYPE_VIDEO,
                    RtpTransceiver.RtpTransceiverInit(RtpTransceiver.RtpTransceiverDirection.RECV_ONLY),
                )
                pc.addTransceiver(
                    org.webrtc.MediaStreamTrack.MediaType.MEDIA_TYPE_AUDIO,
                    RtpTransceiver.RtpTransceiverInit(RtpTransceiver.RtpTransceiverDirection.RECV_ONLY),
                )
                val viewerCtx = ctx.applicationContext
                val micGranted = androidx.core.content.ContextCompat.checkSelfPermission(
                    viewerCtx, android.Manifest.permission.RECORD_AUDIO,
                ) == android.content.pm.PackageManager.PERMISSION_GRANTED
                if (micGranted) {
                    try {
                        val micSource = f.createAudioSource(MediaConstraints())
                        val micTrack = f.createAudioTrack("viewer-mic", micSource).apply { setEnabled(false) }
                        pc.addTransceiver(micTrack, RtpTransceiver.RtpTransceiverInit(RtpTransceiver.RtpTransceiverDirection.SEND_ONLY))
                        viewerMicSource = micSource
                        viewerMicTrack = micTrack
                    } catch (e: Exception) {
                        Log.w(TAG, "Не удалось создать микрофон для push-to-talk: ${e.message}", e)
                    }
                }
                viewerPeer = pc
                peerForStats = pc

                Thread {
                    try {
                        val offerLatch = CountDownLatch(1)
                        var offerSdp = ""
                        val constraints = MediaConstraints().apply {
                            mandatory.add(MediaConstraints.KeyValuePair("OfferToReceiveVideo", "true"))
                            mandatory.add(MediaConstraints.KeyValuePair("OfferToReceiveAudio", "true"))
                        }
                        pc.createOffer(object : org.webrtc.SdpObserver {
                            override fun onCreateSuccess(sdp: SessionDescription?) {
                                if (sdp != null) {
                                    offerSdp = sdp.description
                                    pc.setLocalDescription(this, sdp)
                                } else offerLatch.countDown()
                            }
                            override fun onSetSuccess() { offerLatch.countDown() }
                            override fun onCreateFailure(error: String?) { offerLatch.countDown() }
                            override fun onSetFailure(error: String?) { offerLatch.countDown() }
                        }, constraints)
                        offerLatch.await(3, TimeUnit.SECONDS)
                        gate.await(4, TimeUnit.SECONDS)
                        val localOffer = pc.localDescription?.description ?: offerSdp
                        val answer = exchange(JSONObject().put("type", "offer").put("sdp", localOffer).toString())
                        if (!answer.optBoolean("ok")) throw IllegalStateException(answer.optString("error"))
                        pc.setRemoteDescription(SdpObserver { }, SessionDescription(SessionDescription.Type.ANSWER, answer.optString("sdp")))
                        // В части сборок WebRTC колбэк onAddTrack не вызывается — забираем треки напрямую из ресиверов.
                        pc.receivers?.forEach { attachTrack(it.track()) }
                        // Если UDP не проходит через симметричный NAT 4G без TURN, ICE может висеть бесконечно.
                        // Через 9 с закрываем чёрный экран и откатываемся на MJPEG через P2P-туннель.
                        main.postDelayed({
                            if (viewerRenderer != null && !viewerIceConnected && viewerFramesReceived == 0) {
                                Log.w(TAG, "WebRTC ICE не подключился за 9 с — откат на MJPEG")
                                stopViewer()
                                onError()
                            }
                        }, 9_000L)
                    } catch (e: Exception) {
                        lastError = e.message ?: "viewer error"
                        Log.w(TAG, "WebRTC просмотр не удался, откат на MJPEG: $lastError")
                        main.post {
                            stopViewer()
                            onError()
                        }
                    }
                }.start()
            } catch (e: Exception) {
                lastError = e.message ?: "viewer init error"
                stopViewer()
                onError()
            }
        }
    }

    /** Включить или выключить воспроизведение звука камеры на устройстве зрителя. */
    fun setViewerAudioEnabled(enabled: Boolean) {
        viewerAudioTrack?.setEnabled(enabled)
    }

    /** Push-to-talk: передавать голос зрителя на динамик камеры только при удержании кнопки. */
    fun setPushToTalk(active: Boolean) {
        viewerMicTrack?.setEnabled(active)
    }

    fun stopViewer() {
        viewerIceConnected = false
        lastLocalCandidateType = ""
        viewerAudioTrack = null
        viewerFramesReceived = 0
        val micTrack = viewerMicTrack
        val micSource = viewerMicSource
        viewerMicTrack = null
        viewerMicSource = null
        webrtcExecutor.execute {
            try { micTrack?.dispose() } catch (_: Exception) {}
            try { micSource?.dispose() } catch (_: Exception) {}
        }
        val pc = viewerPeer
        val renderer = viewerRenderer
        viewerPeer = null
        viewerRenderer = null
        val detach = { (renderer?.parent as? ViewGroup)?.removeView(renderer) }
        if (android.os.Looper.myLooper() == android.os.Looper.getMainLooper()) detach()
        else android.os.Handler(android.os.Looper.getMainLooper()).post { detach() }
        webrtcExecutor.execute {
            try { pc?.close() } catch (_: Exception) {}
            try { renderer?.release() } catch (_: Exception) {}
        }
    }
}
