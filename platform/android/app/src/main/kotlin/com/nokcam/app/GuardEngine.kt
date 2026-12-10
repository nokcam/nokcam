package com.nokcam.app

import android.annotation.SuppressLint
import android.content.Context
import android.os.Handler
import android.os.Looper
import android.util.Log
import android.webkit.WebView
import android.widget.FrameLayout
import androidx.camera.view.PreviewView
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.LifecycleOwner
import androidx.lifecycle.LifecycleRegistry
import java.io.File
import java.util.concurrent.Executors

/**
 * Общий движок охраны на уровне приложения: владеет камерой, сиреной и опросом Telegram.
 * Переживает закрытие MainActivity, чтобы охрана и сирена не зависели от открытого WebView.
 */
@SuppressLint("StaticFieldLeak")
object GuardEngine {
    private val mainHandler = Handler(Looper.getMainLooper())
    private val ioExecutor = Executors.newSingleThreadExecutor()
    private var appContext: Context? = null
    private var cameraController: CameraController? = null
    private var audioController: AudioController? = null
    private var serviceOwner: ServiceLifecycleOwner? = null
    private var previewView: PreviewView? = null
    private var webView: WebView? = null
    private var started = false
    private var pendingTelegramAlert: Pair<String, File>? = null

    private val loop = object : Runnable {
        override fun run() {
            try {
                tickCoreAndTelegram()
            } catch (e: Exception) {
                Log.e("nokcam", "Ошибка фонового цикла охраны", e)
            }
            mainHandler.postDelayed(this, 2_000)
        }
    }

    @Synchronized
    fun init(context: Context) {
        if (started) return
        val app = context.applicationContext
        appContext = app
        NativeBridge.initRuntime(File(app.filesDir, "events").absolutePath)

        val owner = ServiceLifecycleOwner().also { it.start() }
        serviceOwner = owner
        val pv = PreviewView(app).apply { visibility = android.view.View.GONE }
        previewView = pv
        val audio = AudioController(app)
        audioController = audio

        cameraController = CameraController(
            app,
            owner,
            pv,
            onMotionSnapshot = { alertId, file ->
                NativeBridge.markSnapshot(alertId, file.absolutePath)
                synchronized(this) { pendingTelegramAlert = alertId to file }
            },
            onPreviewFrame = { base64, motion ->
                mainHandler.post {
                    webView?.evaluateJavascript(
                        "window.onPreviewFrame && window.onPreviewFrame('$base64', $motion)",
                        null,
                    )
                }
            },
            onNewAlert = { alertId ->
                Log.i("nokcam", "Новая тревога в ядре: $alertId")
            },
        )
        started = true
        mainHandler.post(loop)
    }

    fun attachUi(activityContext: Context, root: FrameLayout, web: WebView) {
        init(activityContext)
        webView = web
        val pv = previewView ?: return
        if (pv.parent == null) {
            root.addView(pv, 0, FrameLayout.LayoutParams(-1, -1))
        }
    }

    fun detachUi(web: WebView) {
        if (webView === web) webView = null
        cameraController?.previewEnabled = false
    }

    fun startCamera() {
        initRequired()
        previewView?.visibility = android.view.View.VISIBLE
        cameraController?.start()
    }

    fun stopCamera() {
        previewView?.visibility = android.view.View.GONE
        cameraController?.stop()
    }

    fun hasCameraPermission(): Boolean {
        val ctx = appContext ?: return false
        return androidx.core.content.ContextCompat.checkSelfPermission(
            ctx,
            android.Manifest.permission.CAMERA,
        ) == android.content.pm.PackageManager.PERMISSION_GRANTED
    }

    fun setPreviewEnabled(enabled: Boolean) {
        cameraController?.previewEnabled = enabled
    }

    fun setEmergencyRecording(active: Boolean) {
        cameraController?.setEmergencyRecording(active)
    }

    fun playSiren(durationMs: Long, testQuiet: Boolean) {
        audioController?.playSiren(durationMs, testQuiet)
    }

    fun stopSiren() {
        audioController?.stopSiren()
    }

    private fun initRequired() {
        check(started) { "GuardEngine не инициализирован" }
    }

    private fun tickCoreAndTelegram() {
        val ctx = appContext ?: return
        // Досчёт отсчёта 60 с в ядре по абсолютному времени.
        NativeBridge.homeStateJson()
        val token = SecretStore(ctx).getToken() ?: return
        val prefs = ctx.getSharedPreferences("nokcam_tg", Context.MODE_PRIVATE)
        val ownerId = prefs.getLong("owner_chat_id", 0L)
        val offset = prefs.getLong("update_offset", 0L)

        ioExecutor.execute {
            try {
                val pending = synchronized(this) {
                    val p = pendingTelegramAlert
                    pendingTelegramAlert = null
                    p
                }
                if (pending != null && ownerId != 0L) {
                    val (alertId, file) = pending
                    val state = org.json.JSONObject(NativeBridge.homeStateJson())
                    val place = state.optString("place_name", "Камера")
                    val caption = "🚨 Движение · $place"
                    val sent = NativeBridge.sendTelegramAlert(token, ownerId, alertId, caption, file.absolutePath)
                    if (!sent) {
                        synchronized(this) { pendingTelegramAlert = pending }
                    }
                }

                val response = org.json.JSONObject(NativeBridge.pollTelegram(token, ownerId, offset))
                if (response.optBoolean("ok")) {
                    val newOwner = response.optLong("owner_chat_id", ownerId)
                    val nextOffset = response.optLong("next_offset", offset)
                    prefs.edit()
                        .putLong("owner_chat_id", newOwner)
                        .putLong("update_offset", nextOffset)
                        .apply()
                    val actions = response.optJSONArray("actions")
                    if (actions != null) {
                        for (i in 0 until actions.length()) {
                            val id = actions.optJSONObject(i)?.optString("emergency")
                            if (!id.isNullOrEmpty()) {
                                mainHandler.post { setEmergencyRecording(true) }
                            }
                        }
                    }
                }
            } catch (e: Exception) {
                Log.w("nokcam", "Сбой фонового опроса Telegram", e)
            }
        }
    }

    private class ServiceLifecycleOwner : LifecycleOwner {
        private val registry = LifecycleRegistry(this)

        @Suppress("DEPRECATION")
        fun start() {
            registry.currentState = Lifecycle.State.RESUMED
        }

        override val lifecycle: Lifecycle
            get() = registry
    }
}
