package com.nokcam.app

import android.content.Context
import android.os.Handler
import android.os.Looper
import android.util.Base64
import android.util.Log
import org.json.JSONObject
import java.io.File
import java.util.concurrent.Executors

/**
 * Live megaphone without a server and without depending on WebRTC ICE/TURN (spec, 5.5).
 * While the owner holds the button, voice is captured in 2-second chunks and sent
 * to the camera over the encrypted P2P tunnel (or LAN), where it plays back in order.
 */
object P2pMegaphone {
    private const val TAG = "nokcam"
    private const val CHUNK_MS = 2_000L

    private val ioExecutor = Executors.newSingleThreadExecutor()
    private val mainHandler = Handler(Looper.getMainLooper())

    @Volatile var activeDeviceId: String? = null
        private set

    @Volatile private var running = false
    private var appContext: Context? = null
    private var targetDevice: JSONObject? = null

    private val chunkRunnable = object : Runnable {
        override fun run() {
            if (!running) return
            cutAndSend()
            mainHandler.postDelayed(this, CHUNK_MS)
        }
    }

    @Synchronized
    fun start(ctx: Context, device: JSONObject): Boolean {
        stop(sendLast = false)
        if (!VoiceClipRecorder.start(ctx)) return false
        appContext = ctx.applicationContext
        targetDevice = device
        activeDeviceId = device.optString("id")
        running = true
        mainHandler.postDelayed(chunkRunnable, CHUNK_MS)
        Log.i(TAG, "Мегафон P2P: запись голоса для ${device.optString("name")}")
        return true
    }

    @Synchronized
    fun stop(sendLast: Boolean) {
        if (!running) return
        running = false
        mainHandler.removeCallbacks(chunkRunnable)
        val ctx = appContext
        val device = targetDevice
        val file = VoiceClipRecorder.stop()
        if (sendLast && ctx != null && device != null && file != null) {
            ioExecutor.execute { sendFile(ctx, device, file) }
        } else {
            file?.delete()
        }
        activeDeviceId = null
    }

    /** Called on the main thread: closes the current chunk, immediately opens the next one, and sends in the background. */
    private fun cutAndSend() {
        val ctx = appContext ?: return
        val device = targetDevice ?: return
        val file = VoiceClipRecorder.stop()
        if (!VoiceClipRecorder.start(ctx)) {
            running = false
            mainHandler.removeCallbacks(chunkRunnable)
            activeDeviceId = null
        }
        if (file != null) {
            ioExecutor.execute { sendFile(ctx, device, file) }
        }
    }

    private fun sendFile(ctx: Context, device: JSONObject, file: File) {
        try {
            val b64 = Base64.encodeToString(file.readBytes(), Base64.NO_WRAP)
            val res = LanCameraClient.callCamera(
                ctx, device, "/remote/voice",
                JSONObject().put("audio_b64", b64),
                LanHubServer.sharedSecret,
            )
            if (!res.optBoolean("ok")) {
                Log.w(TAG, "Мегафон P2P: камера не приняла фрагмент: ${res.optString("error")}")
            }
        } catch (e: Exception) {
            Log.w(TAG, "Мегафон P2P: ошибка отправки фрагмента: ${e.message}", e)
        } finally {
            file.delete()
        }
    }
}
