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
 * App-wide guard engine: owns the camera, siren, and Telegram polling.
 * Survives MainActivity closure so guard and siren do not depend on an open WebView.
 */
@SuppressLint("StaticFieldLeak")
object GuardEngine {
    private val mainHandler = Handler(Looper.getMainLooper())
    private val ioExecutor = Executors.newSingleThreadExecutor()
    // Dedicated thread for Telegram long polling: waiting up to 15 s on getUpdates must not delay alerts and P2P on ioExecutor.
    private val tgExecutor = Executors.newSingleThreadExecutor()
    // Isolated from tgExecutor so a slow Telegram long poll never starves the VPS heartbeat.
    private val vpsSyncExecutor = Executors.newSingleThreadExecutor()
    private var appContext: Context? = null
    private var cameraController: CameraController? = null
    private var audioController: AudioController? = null
    private var serviceOwner: ServiceLifecycleOwner? = null
    private var previewView: PreviewView? = null
    private var webView: WebView? = null
    private var started = false
    private data class UnsentAlert(val id: String, val path: String, val thumb: String)
    @Volatile private var fatalTgUntil = 0L
    private val soundMonitor = SoundLevelMonitor { db, hour ->
        val spike = NativeBridge.processSoundLevel(db, hour)
        if (spike) {
            // Rustle at night: light up the scene with the flashlight for 7 s so the detector can see motion.
            setTorch(true, 7_000L)
        }
    }
    private var cameraRunning = false
    @Volatile private var cameraStartedAtMs = 0L
    @Volatile private var cameraStallCount = 0
    @Volatile private var lastLensSwitchAtMs = 0L
    @Volatile private var cameraStallNotified = false
    @Volatile private var configErrorLoopSinceMs = 0L
    @Volatile private var lastProviderReinitAtMs = 0L
    @Volatile private var recordAudioWanted = false
    private var motionMonitor: MotionSensorMonitor? = null
    @Volatile private var cachedTgIp: String? = null
    @Volatile private var cachedTgIpAt = 0L
    @Volatile private var lastTgOkAt = 0L
    @Volatile private var lastTgError: String? = null

    // Latest preview frame for the live view session (spec, sec. 5.5).
    @Volatile private var latestLiveJpeg: ByteArray? = null
    @Volatile private var latestLiveAtMs = 0L
    @Volatile private var liveSessionActive = false
    @Volatile private var localPreviewWanted = false
    @Volatile private var uiForeground = true
    @Volatile private var homePreviewActive = false
    @Volatile private var localMjpegActive = false
    @Volatile private var smoothLoopRunning = false
    private val p2pCheckRunning = java.util.concurrent.atomic.AtomicBoolean(false)
    private val tgPollInFlight = java.util.concurrent.atomic.AtomicBoolean(false)
    private val previewExecutor = Executors.newSingleThreadExecutor()
    @Volatile private var lowPowerTier = false
    @Volatile private var lastNetworkChangeAtMs = 0L
    private var networkCallback: android.net.ConnectivityManager.NetworkCallback? = null
    /// Standby: a disarmed device keeps its listener alive but closes the camera until explicitly needed.
    @Volatile private var lastRemoteCameraUseMs = 0L

    fun noteRemoteCameraUse() { lastRemoteCameraUseMs = System.currentTimeMillis() }
    private fun recentRemoteCameraUse(): Boolean =
        System.currentTimeMillis() - lastRemoteCameraUseMs < 45_000L

    fun latestLiveFrame(): Pair<ByteArray, Long>? {
        val bytes = latestLiveJpeg ?: return null
        return bytes to latestLiveAtMs
    }

    fun onLiveSessionChanged(active: Boolean) {
        liveSessionActive = active
        if (!active && !homePreviewActive) latestLiveJpeg = null
        applyPreviewEnabled()
        updatePreviewStreamBinding()
        updateSmoothLoop()
    }

    /** Smooth color home-screen preview via MJPEG: 20 fps on normal hardware, 6 fps on low-end. */
    fun isHomePreviewActive(): Boolean = homePreviewActive

    fun setHomePreviewActive(active: Boolean) {
        homePreviewActive = active
        if (active) startCamera()
        updateSmoothLoop()
    }

    /** Local WebView MJPEG stream is paused when the screen is off or the app is minimized. */
    fun setLocalMjpegActive(active: Boolean) {
        localMjpegActive = active
        updateSmoothLoop()
    }

    // Local preview is needed only when the Activity is in the foreground with the screen on.
    // Otherwise Bitmap reads and 20 fps JPEG compression keep running behind the turned-off screen.
    private fun isHomePreviewNeeded(): Boolean = homePreviewActive && uiForeground && isScreenInteractive()

    private fun updateSmoothLoop() {
        // With WebRTC or H.264 hardware capture, frames come straight from CameraX without reading Bitmaps on the UI thread.
        val hardwareActive = WebRtcSession.isHardwareCaptureActive() || H264StreamSession.active
        val rtcNeedsCpuFallback = WebRtcSession.isOutgoingActive() && !hardwareActive
        val shouldRun = (isHomePreviewNeeded() || liveSessionActive || rtcNeedsCpuFallback) && hasCameraPermission()
        if (!shouldRun || smoothLoopRunning) return
        smoothLoopRunning = true
        previewExecutor.execute {
            try {
                while (isHomePreviewNeeded() || liveSessionActive ||
                    (WebRtcSession.isOutgoingActive() && !WebRtcSession.isHardwareCaptureActive())
                ) {
                    // Behind a turned-off screen in the background there is no local viewfinder to sample.
                    // Only an explicit outgoing WebRTC session may still need CPU frames from previewView.
                    if (!isScreenInteractive() && !uiForeground && !WebRtcSession.isOutgoingActive()) {
                        Thread.sleep(250)
                        continue
                    }
                    val start = System.currentTimeMillis()
                    val webrtc = WebRtcSession.isOutgoingActive() && !WebRtcSession.isHardwareCaptureActive()
                    try {
                        val task = java.util.concurrent.FutureTask<android.graphics.Bitmap?> { previewView?.bitmap }
                        mainHandler.post(task)
                        val bmp = task.get(500, java.util.concurrent.TimeUnit.MILLISECONDS)
                        if (bmp != null && bmp.width > 0 && bmp.height > 0) {
                            val maxW = if (webrtc) 480 else if (lowPowerTier) 320 else 640
                            val scaled = if (bmp.width > maxW) {
                                val h = (bmp.height * maxW.toFloat() / bmp.width).toInt()
                                android.graphics.Bitmap.createScaledBitmap(bmp, maxW, h, true)
                            } else bmp
                            if (webrtc) WebRtcSession.pushFrame(scaled)
                            val out = java.io.ByteArrayOutputStream()
                            scaled.compress(android.graphics.Bitmap.CompressFormat.JPEG, if (lowPowerTier) 62 else 74, out)
                            latestLiveJpeg = out.toByteArray()
                            latestLiveAtMs = System.currentTimeMillis()
                            if (scaled !== bmp) scaled.recycle()
                        }
                    } catch (e: java.util.concurrent.TimeoutException) {
                        // Camera has not delivered the first frame since start yet — retry on the next tick.
                    } catch (e: Exception) {
                        Log.w("nokcam", "Не удалось снять кадр превью", e)
                    }
                    val budget = if (webrtc) 100L else if (lowPowerTier) 160L else 50L
                    val elapsed = System.currentTimeMillis() - start
                    if (elapsed < budget) Thread.sleep(budget - elapsed)
                }
            } catch (e: InterruptedException) {
                Thread.currentThread().interrupt()
            } finally {
                smoothLoopRunning = false
                if (!liveSessionActive && !homePreviewActive) latestLiveJpeg = null
            }
        }
    }

    fun ensureTelegramIpPublic() = ensureTelegramIp()

    @Volatile var lastClockCheckAt = 0L
        private set
    @Volatile var clockSkewMs = 0L
        private set

    /** Checks device clock against the server's Date header (spec, sec. 3.3 and 5.10 TIME-01). */
    private fun checkClockSkew(ctx: Context) {
        try {
            val conn = java.net.URL("https://api.telegram.org").openConnection() as java.net.HttpURLConnection
            conn.requestMethod = "HEAD"
            conn.connectTimeout = 5_000
            conn.readTimeout = 5_000
            val before = System.currentTimeMillis()
            conn.responseCode
            val serverDate = conn.getHeaderField("Date") ?: return
            conn.disconnect()
            val fmt = java.text.SimpleDateFormat("EEE, dd MMM yyyy HH:mm:ss z", java.util.Locale.US)
            val serverMs = fmt.parse(serverDate)?.time ?: return
            clockSkewMs = serverMs - (before + System.currentTimeMillis()) / 2
            if (kotlin.math.abs(clockSkewMs) > 60_000L) {
                Log.w("nokcam", "TIME-01: часы устройства расходятся с сетью на ${clockSkewMs / 1000} с")
            }
        } catch (e: Exception) {
            Log.w("nokcam", "TIME: не удалось сверить часы: ${e.message}")
        }
    }

    /** Resolve api.telegram.org via the Android API: Rust's system getaddrinfo fails after Wi-Fi reconnects. */
    private fun ensureTelegramIp() {
        val now = System.currentTimeMillis()
        if (cachedTgIp != null && now - cachedTgIpAt < 5 * 60_000L) return
        try {
            val ips = java.net.InetAddress.getAllByName("api.telegram.org")
                .filterIsInstance<java.net.Inet4Address>()
                .mapNotNull { it.hostAddress }
            if (ips.isNotEmpty()) {
                val joined = ips.joinToString(",")
                cachedTgIp = joined
                cachedTgIpAt = now
                Log.i("nokcam", "IPv4-адреса Telegram от Android: $joined")
                NativeBridge.setTelegramResolvedIp(joined)
            }
        } catch (e: java.io.IOException) {
            Log.w("nokcam", "Android DNS для api.telegram.org не сработал: ${e.message}")
        }
    }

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
        DiagLog.init(context)
        if (started) return
        val app = context.applicationContext
        appContext = app
        // Restore persisted deep-sleep state before GuardService acquires locks or starts the camera.
        lowBatterySleep = app.getSharedPreferences("nokcam_power", Context.MODE_PRIVATE)
            .getBoolean("low_battery_sleep", false)
        val am = app.getSystemService(Context.ACTIVITY_SERVICE) as android.app.ActivityManager
        val memInfo = android.app.ActivityManager.MemoryInfo().also { am.getMemoryInfo(it) }
        lowPowerTier = am.isLowRamDevice || memInfo.totalMem < 3_000_000_000L
        val hasCamPerm = androidx.core.content.ContextCompat.checkSelfPermission(
            app, android.Manifest.permission.CAMERA,
        ) == android.content.pm.PackageManager.PERMISSION_GRANTED
        // Query flash availability via CameraManager instead of blocking the main thread on CameraX startup.
        val flash = hasCamPerm && hasFlashUnit(app)
        NativeBridge.initRuntime(File(app.filesDir, "events").absolutePath, flash)
        P2pTransport.init(app)
        registerNetworkMonitor(app)
        // WebRTC is initialized lazily on the first live view to avoid keeping the native stack in memory on 2 GB devices.

        val owner = ServiceLifecycleOwner().also { it.start() }
        serviceOwner = owner
        val pv = PreviewView(app).apply {
            // COMPATIBLE (TextureView): fast getBitmap without blocking the main thread on PixelCopy.
            implementationMode = PreviewView.ImplementationMode.COMPATIBLE
            visibility = android.view.View.GONE
        }
        previewView = pv
        val audio = AudioController(app)
        audioController = audio
        if (android.os.Build.VERSION.SDK_INT >= android.os.Build.VERSION_CODES.M) {
            val am = app.getSystemService(Context.AUDIO_SERVICE) as android.media.AudioManager
            am.registerAudioDeviceCallback(object : android.media.AudioDeviceCallback() {
                override fun onAudioDevicesRemoved(removedDevices: Array<out android.media.AudioDeviceInfo>?) {
                    val lostBt = removedDevices?.any {
                        it.type == android.media.AudioDeviceInfo.TYPE_BLUETOOTH_A2DP ||
                            it.type == android.media.AudioDeviceInfo.TYPE_BLUETOOTH_SCO
                    } == true
                    if (lostBt) {
                        audio.rerouteActiveTracks()
                        if (sirenActive) {
                            val token = SecretStore(app).getToken()
                            val ownerId = app.getSharedPreferences("nokcam_tg", Context.MODE_PRIVATE).getLong("owner_chat_id", 0L)
                            if (token != null && ownerId != 0L) {
                                ioExecutor.execute {
                                    sendTg(app, token, ownerId, "🔊 Колонка отключилась — сирена прозвучит через динамик телефона.", tech = true)
                                }
                            }
                        }
                    }
                }
            }, mainHandler)
        }

        cameraController = CameraController(
            app,
            owner,
            pv,
            onMotionSnapshot = { alertId, file, thumb ->
                NativeBridge.markSnapshot(alertId, file.absolutePath)
                queueUnsentAlert(app, alertId, file.absolutePath, thumb.absolutePath)
                LanCameraClient.sendEvent(app, "motion", thumb)
            },
            onPreviewFrame = { base64, motion ->
                // Analyzer frames (B&W 160x90) go only to the zone mask grid and detector.
                // The latestLiveJpeg buffer is filled exclusively by the color PreviewView loop;
                // otherwise the stream alternates color and B&W frames at different scales and orientations.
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
        cameraController?.onVideoReady = { alertId, file ->
            maybeSendEventVideoToTelegram(app, alertId, file)
        }
        cameraController?.onCameraError = { error ->
            if (error != null) {
                DiagLog.event("camera_error", org.json.JSONObject().put("error", error))
            } else {
                DiagLog.event("camera_recovered")
            }
            val tk = SecretStore(app).getToken()
            val diagPrefs = app.getSharedPreferences("nokcam_power", Context.MODE_PRIVATE)
            val ownerId = app.getSharedPreferences("nokcam_tg", Context.MODE_PRIVATE).getLong("owner_chat_id", 0L)
            if (tk != null && ownerId != 0L) {
                ioExecutor.execute {
                    if (error != null) {
                        // Rate-limit camera error alerts: a stuck HAL on OxygenOS/HyperOS can flap every 3 s.
                        val now = System.currentTimeMillis()
                        val lastNotif = diagPrefs.getLong("last_camera_error_notif_ms", 0L)
                        if (now - lastNotif > 30 * 60_000L) {
                            diagPrefs.edit()
                                .putLong("last_camera_error_notif_ms", now)
                                .putBoolean("camera_error_notified", true)
                                .apply()
                            sendTg(app, tk, ownerId, "📷 Сбой камеры ($error) на «${android.os.Build.MODEL}» — пробуем переподключиться автоматически. Если ошибка повторится, откройте приложение один раз.", tech = true)
                        }
                    } else if (diagPrefs.getBoolean("camera_error_notified", false)) {
                        diagPrefs.edit().putBoolean("camera_error_notified", false).apply()
                        sendTg(app, tk, ownerId, "✅ Камера на «${android.os.Build.MODEL}» восстановлена после сбоя.", tech = true)
                    }
                }
            }
        }
        started = true
        motionMonitor = MotionSensorMonitor(app) { alertId, kind ->
            // Camera was hit, dropped, or moved: light up the scene, take a snapshot, and start recording.
            cameraController?.let { controller ->
                controller.setTorch(true, 5_000L)
                controller.takeManualSnapshot { file ->
                    NativeBridge.markSnapshot(alertId, file.absolutePath)
                    queueUnsentAlert(app, alertId, file.absolutePath, file.absolutePath)
                }
                controller.startEmergencyForAlert(alertId)
            }
            if (kind == "impact" || kind == "freefall") {
                triggerSiteEmergency(app, alertId, kind)
            }
        }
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
        // Detach the Activity's TextureView before it is destroyed so CameraX's GL thread never
        // double-releases the SurfaceTexture while the service keeps running.
        cameraController?.setPreviewStreamEnabled(false)
    }

    fun startCamera() {
        initRequired()
        noteRemoteCameraUse()
        mainHandler.post {
            if (lowBatterySleep) return@post
            if (cameraController?.selectedCameraId == null) {
                try {
                    val settings = org.json.JSONObject(NativeBridge.homeStateJson()).optJSONObject("settings")
                    if (settings != null && !settings.isNull("camera_id")) {
                        val savedId = settings.optString("camera_id", "")
                        if (savedId.isNotEmpty()) cameraController?.selectedCameraId = savedId
                    }
                } catch (e: Exception) {
                    Log.w("nokcam", "Не удалось прочитать выбранную камеру из настроек", e)
                }
            }
            previewView?.visibility = android.view.View.VISIBLE
            cameraStartedAtMs = System.currentTimeMillis()
            updatePreviewStreamBinding()
            cameraController?.start()
            cameraRunning = true
        }
    }

    fun stopCamera() {
        mainHandler.post {
            previewView?.visibility = android.view.View.GONE
            cameraController?.stop()
            cameraRunning = false
        }
    }

    fun takeManualSnapshot(onSaved: (File) -> Unit) {
        cameraController?.takeManualSnapshot(onSaved)
    }

    /** Copy of the latest 15-second ring buffer segment to send a live clip to Telegram (B17). */
    fun captureLiveClipCopy(): java.io.File? {
        val ctx = appContext ?: return null
        val src = cameraController?.latestRingSegment() ?: return null
        return runCatching {
            val dst = java.io.File(ctx.cacheDir, "live_${System.currentTimeMillis()}.mp4")
            src.copyTo(dst, overwrite = true)
            dst
        }.getOrNull()
    }

    /** Current PreviewView frame for the lightweight home cover (must be called on the main thread). */
    fun currentPreviewBitmap(): android.graphics.Bitmap? = previewView?.bitmap

    /** Notify the open WebView of a successful pairing from the test stand debug endpoint. */
    fun notifyLanPaired(res: org.json.JSONObject) {
        webView?.post {
            webView?.evaluateJavascript("window.onLanPaired && window.onLanPaired($res)", null)
        }
    }

    /** Successor stepped down to a senior hub: update settings and restore the client tunnel. */
    @Volatile private var cachedLocalIps: List<String> = emptyList()
    @Volatile private var localIpsReadAtMs = 0L
    @Volatile private var lastNsdRepairAtMs = 0L

    /** Self-heal a camera's hub address if it still points to a former hub (e.g. its own IP). */
    fun repairStaleHubAddress(ctx: Context) {
        val prefs = ctx.getSharedPreferences(P2pTransport.PREFS, Context.MODE_PRIVATE)
        if (prefs.getString("local_role", "Hub") != "Camera") return
        val currentIp = prefs.getString("hub_ip", "").orEmpty()
        val now = System.currentTimeMillis()
        if (now - localIpsReadAtMs > 30_000L) {
            cachedLocalIps = runCatching {
                java.net.NetworkInterface.getNetworkInterfaces().toList()
                    .flatMap { it.inetAddresses.toList() }
                    .filter { !it.isLoopbackAddress && it is java.net.Inet4Address }
                    .mapNotNull { it.hostAddress }
            }.getOrDefault(emptyList())
            localIpsReadAtMs = now
        }
        val localIps = cachedLocalIps
        val localId = prefs.getString("device_id", "").orEmpty()
        val seniorId = runCatching {
            org.json.JSONObject(NativeBridge.getHubSyncJson()).optJSONArray("successor_order")?.optString(0).orEmpty()
        }.getOrDefault("")
        val staleSelfOrder = seniorId.isNotEmpty() && seniorId == localId
        if (!staleSelfOrder && currentIp.isNotEmpty() && currentIp !in localIps) return
        val hubSilent = now - prefs.getLong("hub_last_seen_ms", 0L) > 30_000L
        if (staleSelfOrder || currentIp.isEmpty() || hubSilent) {
            // A camera's local successor_order can be stale (still listing a former temporary hub).
            // Discover the live hub by its endpoint_id instead of trusting another camera's /ping.
            if (now - lastNsdRepairAtMs > 30_000L) {
                lastNsdRepairAtMs = now
                if (LanCameraClient.rediscoverHubOnLan(ctx)) {
                    DiagLog.event("hub_addr_repaired", org.json.JSONObject().put("via", "nsd_or_subnet"))
                }
            }
            return
        }
        try {
            val sync = org.json.JSONObject(NativeBridge.getHubSyncJson())
            val devices = org.json.JSONObject(NativeBridge.homeStateJson()).optJSONArray("devices") ?: return
            for (i in 0 until devices.length()) {
                val d = devices.optJSONObject(i) ?: continue
                if (d.optString("id") != seniorId) continue
                val newIp = d.optString("address", "").takeIf { it.isNotBlank() && it != "null" && it !in localIps }
                if (newIp != null) {
                    prefs.edit().putString("hub_ip", newIp).apply()
                    DiagLog.event("hub_addr_repaired", org.json.JSONObject().put("senior", seniorId))
                    Log.i("nokcam", "Восстановлен адрес старшего хаба после смены роли")
                } else if (currentIp.isNotEmpty()) {
                    // Local registry may still list this former hub first: discover the live hub via NSD.
                    if (now - lastNsdRepairAtMs > 30_000L) {
                        lastNsdRepairAtMs = now
                        if (LanCameraClient.rediscoverHubOnLan(ctx)) {
                            DiagLog.event("hub_addr_repaired", org.json.JSONObject().put("via", "nsd"))
                        } else {
                            prefs.edit().remove("hub_ip").apply()
                        }
                    }
                }
                break
            }
        } catch (e: Exception) {
            Log.w("nokcam", "Не удалось проверить актуальность адреса хаба: ${e.message}")
        }
    }

    fun onSteppedDownToCamera(ctx: Context) {
        val prefs = ctx.getSharedPreferences(P2pTransport.PREFS, Context.MODE_PRIVATE)
        val editor = prefs.edit().putString("local_role", "Camera").putLong("hub_last_seen_ms", System.currentTimeMillis())
        // A temporary hub may still hold its own address in hub_ip; point the camera at the new senior hub.
        try {
            val sync = org.json.JSONObject(NativeBridge.getHubSyncJson())
            val seniorId = sync.optJSONArray("successor_order")?.optString(0).orEmpty()
            val devices = org.json.JSONObject(NativeBridge.homeStateJson()).optJSONArray("devices")
            if (seniorId.isNotEmpty() && devices != null) {
                for (i in 0 until devices.length()) {
                    val d = devices.optJSONObject(i) ?: continue
                    if (d.optString("id") != seniorId) continue
                    val newHubIp = d.optString("address", "").takeIf { it.isNotBlank() && it != "null" }
                    val newHubP2p = d.optString("p2p_addr", "").takeIf { it.isNotBlank() && it != "null" }
                    if (newHubIp != null) editor.putString("hub_ip", newHubIp) else editor.remove("hub_ip")
                    if (newHubP2p != null) editor.putString("hub_p2p", newHubP2p)
                    d.optString("public_key", "").takeIf { it.length == 64 }?.let { editor.putString("hub_endpoint_id", it) }
                    break
                }
            }
        } catch (e: Exception) {
            Log.w("nokcam", "Не удалось обновить адрес старшего хаба при переходе в камеру: ${e.message}")
        }
        editor.apply()
        P2pTransport.stop()
        P2pTransport.restoreIfNeeded(ctx)
        webView?.post {
            webView?.evaluateJavascript("window.onHubRoleChanged && window.onHubRoleChanged()", null)
        }
    }

    private val pendingArmLock = Any()
    private var pendingLocalArm: Runnable? = null
    @Volatile private var armGeneration = 0L

    /** Delayed local camera arming after the owner leaves. Any disarm command cancels it. */
    fun scheduleLocalArm(delayMs: Long) {
        synchronized(pendingArmLock) {
            cancelPendingLocalArmLocked()
            val gen = armGeneration
            val task = Runnable {
                synchronized(pendingArmLock) {
                    if (gen != armGeneration) return@Runnable
                    pendingLocalArm = null
                }
                NativeBridge.armNowWithReason("exit_delay")
                startCamera()
            }
            pendingLocalArm = task
            mainHandler.postDelayed(task, delayMs)
        }
    }

    fun cancelPendingLocalArm() {
        synchronized(pendingArmLock) { cancelPendingLocalArmLocked() }
    }

    private fun cancelPendingLocalArmLocked() {
        armGeneration++
        pendingLocalArm?.let { mainHandler.removeCallbacks(it) }
        pendingLocalArm = null
    }

    /** Disarm the current node, cancel pending local arm, and broadcast disarm to all cameras. */
    fun disarmAll(ctx: Context) {
        setGuardEverywhere(ctx, armed = false, localDelaySecs = 0)
    }

    /** Warn the owner: the camera was disarmed without an authorized command. */
    fun warnUnauthorizedDisarm(ctx: Context, deviceName: String) {
        val token = SecretStore(ctx).getToken() ?: return
        val ownerId = ctx.getSharedPreferences("nokcam_tg", Context.MODE_PRIVATE).getLong("owner_chat_id", 0L)
        if (ownerId == 0L) return
        sendTg(ctx, token, ownerId, "⚠️ Камера «$deviceName» снята с охраны без команды владельца. Проверьте устройство.", tech = false)
    }

    /** Whether local disarm is allowed on this camera (disabled by default). */
    fun isLocalDisarmAllowed(ctx: Context): Boolean =
        ctx.getSharedPreferences("nokcam", Context.MODE_PRIVATE).getBoolean("allow_local_disarm", false)

    fun setLocalDisarmAllowed(ctx: Context, allowed: Boolean) {
        ctx.getSharedPreferences("nokcam", Context.MODE_PRIVATE).edit().putBoolean("allow_local_disarm", allowed).apply()
    }

    /** Decoy mode: the camera screen shows "disarmed" while the core keeps guarding after the hub command. */
    fun isDecoyDisarmed(ctx: Context): Boolean =
        ctx.getSharedPreferences("nokcam", Context.MODE_PRIVATE).getBoolean("decoy_disarmed", false)

    fun setDecoyDisarmed(ctx: Context, value: Boolean) {
        ctx.getSharedPreferences("nokcam", Context.MODE_PRIVATE).edit().putBoolean("decoy_disarmed", value).apply()
    }

    private var aiEventCounter = 0

    /** Local AI "person / pet" filter (B8): disabled by default, runs only on events. */
    fun isAiFilterEnabled(ctx: Context): Boolean =
        ctx.getSharedPreferences("nokcam", Context.MODE_PRIVATE).getBoolean("ai_filter_enabled", false)

    fun setAiFilterEnabled(ctx: Context, enabled: Boolean) {
        ctx.getSharedPreferences("nokcam", Context.MODE_PRIVATE).edit().putBoolean("ai_filter_enabled", enabled).apply()
        if (!enabled) AiEventClassifier.reset()
    }

    /** Arm or disarm all system cameras and the local node. */
    fun setGuardEverywhere(ctx: Context, armed: Boolean, localDelaySecs: Int): org.json.JSONObject {
        cancelPendingLocalArm()
        if (!armed) {
            NativeBridge.disarmWithReason("remote_guard")
            ctx.getSharedPreferences("nokcam", Context.MODE_PRIVATE)
                .edit().putBoolean("guard_armed", false).apply()
            GuardFlags.setArmed(ctx, false)
        }
        var okCount = 0
        var total = 0
        try {
            val state = org.json.JSONObject(NativeBridge.homeStateJson())
            val devices = state.optJSONArray("devices") ?: org.json.JSONArray()
            val localId = ctx.getSharedPreferences(P2pTransport.PREFS, Context.MODE_PRIVATE)
                .getString("device_id", "").orEmpty()
            val secret = LanHubServer.sharedSecret
            val targets = mutableListOf<org.json.JSONObject>()
            var skippedNeverArm = 0
            for (i in 0 until devices.length()) {
                val d = devices.optJSONObject(i) ?: continue
                if (d.optString("role") == "Console" || d.optString("id") == localId || !d.optBoolean("online", false)) continue
                // Mass arming skips devices the owner marked "never auto-arm" (viewing pults);
                // mass disarm reaches everyone. Per-device toggles still arm them explicitly.
                if (armed && d.optBoolean("never_auto_arm", false)) {
                    skippedNeverArm += 1
                    continue
                }
                targets.add(d)
            }
            total = targets.size
            // Network calls must run off the main thread.
            if (android.os.Looper.myLooper() != android.os.Looper.getMainLooper()) {
                for (d in targets) {
                    val r = LanCameraClient.callCamera(ctx, d, "/remote/guard", org.json.JSONObject().put("armed", armed), secret)
                    if (r.optBoolean("ok")) {
                        val res = NativeBridge.notePeerGuard(d.optString("id"), armed, System.currentTimeMillis())
                        if (res == 2) warnUnauthorizedDisarm(ctx, d.optString("name"))
                    }
                }
            } else {
                ioExecutor.execute {
                    for (d in targets) {
                        val r = LanCameraClient.callCamera(ctx, d, "/remote/guard", org.json.JSONObject().put("armed", armed), secret)
                        if (r.optBoolean("ok")) {
                            val res = NativeBridge.notePeerGuard(d.optString("id"), armed, System.currentTimeMillis())
                            if (res == 2) warnUnauthorizedDisarm(ctx, d.optString("name"))
                        }
                    }
                }
            }
            if (armed) {
                ctx.getSharedPreferences(P2pTransport.PREFS, Context.MODE_PRIVATE)
                    .edit().putBoolean("local_user_disarmed", false).apply()
                if (localDelaySecs > 0) {
                    scheduleLocalArm(localDelaySecs * 1000L)
                } else {
                    NativeBridge.armNowWithReason("remote_guard")
                    startCamera()
                }
                ctx.getSharedPreferences("nokcam", Context.MODE_PRIVATE)
                    .edit().putBoolean("guard_armed", true).apply()
                GuardFlags.setArmed(ctx, true)
                GuardService.start(ctx)
            }
        } catch (e: Exception) {
            Log.w("nokcam", "Ошибка синхронизации охраны по узлам: ${e.message}", e)
        }
        return org.json.JSONObject().put("ok", true).put("armed_count", okCount).put("total", total)
            .put("skipped_never_arm", skippedNeverArm)
    }

    /**
     * Head node recovery code from a camera (B14): lets a new device after a full reinstall
     * adopt the same system and send cameras its new P2P address.
     * The secret is never logged.
     */
    fun exportHubRecoveryCode(ctx: Context): org.json.JSONObject {
        return try {
            val lan = ctx.getSharedPreferences(P2pTransport.PREFS, Context.MODE_PRIVATE)
            val sync = org.json.JSONObject(NativeBridge.getHubSyncJson())
            val systemId = sync.optString("system_id", "")
            val secret = SecretStore(ctx).getSecret("hub_shared_secret").orEmpty()
            if (systemId.isBlank() || secret.isBlank()) {
                return org.json.JSONObject().put("ok", false)
                    .put("error", "Камера ещё не сопряжена с системой")
            }
            val selfId = lan.getString("device_id", "").orEmpty()
            val selfP2p = P2pTransport.clientPeerAddrJson() ?: P2pTransport.peerAddrJson().orEmpty()
            val selfKey = try { org.json.JSONObject(selfP2p).optString("id", "") } catch (_: Exception) { "" }
            // Owner started a transfer on an unlocked camera: accept a new head node key for 10 minutes.
            NativeBridge.allowHubRecoveryWindow(10 * 60_000L)
            val peers = org.json.JSONArray()
            var selfAdded = false
            val devices = org.json.JSONObject(NativeBridge.homeStateJson()).optJSONArray("devices")
            if (devices != null) {
                for (i in 0 until devices.length()) {
                    val d = devices.optJSONObject(i) ?: continue
                    if (d.optString("role") == "Console") continue
                    if (d.optString("id") == selfId) {
                        d.put("p2p_addr", selfP2p)
                        selfAdded = true
                    }
                    peers.put(d)
                }
            }
            if (!selfAdded && selfId.isNotEmpty()) {
                // All required PeerDevice fields in Rust, otherwise importHubDevices skips the entry.
                peers.put(org.json.JSONObject()
                    .put("id", selfId)
                    .put("name", sync.optString("place_name", android.os.Build.MODEL))
                    .put("role", "Camera")
                    .put("zone", lan.getString("local_zone", "Основная"))
                    .put("address", org.json.JSONObject.NULL)
                    .put("public_key", selfKey)
                    .put("p2p_addr", selfP2p)
                    .put("last_seen_ms", System.currentTimeMillis())
                    .put("online", true)
                    .put("epoch", sync.optLong("epoch", 1L)))
            }
            val payload = org.json.JSONObject()
                .put("v", 1)
                .put("kind", "hub_recovery")
                .put("system_id", systemId)
                .put("shared_secret", secret)
                .put("epoch", sync.optLong("epoch", 1L) + 1L)
                .put("successor_order", sync.optJSONArray("successor_order") ?: org.json.JSONArray())
                .put("peers", peers)
            val encoded = android.util.Base64.encodeToString(
                payload.toString().toByteArray(Charsets.UTF_8),
                android.util.Base64.URL_SAFE or android.util.Base64.NO_WRAP,
            )
            org.json.JSONObject().put("ok", true).put("code", "NOKREC1.$encoded")
        } catch (e: Exception) {
            Log.w("nokcam", "Ошибка экспорта кода восстановления хаба: ${e.message}")
            org.json.JSONObject().put("ok", false).put("error", e.message ?: "export error")
        }
    }

    /** Updates the current system entry in the owner profile (skips disk write if nothing changed). */
    fun syncOwnerProfile(ctx: Context) {
        try {
            val state = org.json.JSONObject(NativeBridge.homeStateJson())
            val prefs = ctx.getSharedPreferences(P2pTransport.PREFS, Context.MODE_PRIVATE)
            val isHub = prefs.getString("local_role", "Hub") == "Hub"
            val hint = LanCameraClient.currentNetworkHint(ctx)
            NativeBridge.syncProfileSite(
                state.optString("place_name", "Основной объект"),
                "",
                "",
                hint.optString("gateway_ip", ""),
                if (isHub) LanHubServer.localIp else prefs.getString("hub_ip", "").orEmpty(),
                if (isHub) P2pTransport.peerAddrJson().orEmpty() else prefs.getString("hub_p2p", "").orEmpty(),
            )
        } catch (e: Exception) {
            Log.w("nokcam", "Ошибка синхронизации профиля владельца: ${e.message}")
        }
    }

    /** Assigns an unassigned device to a site and notifies the camera of its new zone. */
    fun assignUnassignedDevice(ctx: Context, deviceId: String, siteId: String, name: String, zone: String): org.json.JSONObject {
        return try {
            val profileBefore = org.json.JSONObject(NativeBridge.profileStateJson())
            val pending = profileBefore.optJSONArray("unassigned")?.let { arr ->
                (0 until arr.length()).mapNotNull { arr.optJSONObject(it) }.firstOrNull { it.optString("device_id") == deviceId }
            }
            val res = org.json.JSONObject(NativeBridge.assignUnassigned(deviceId, siteId, name, zone))
            if (res.optBoolean("ok") && res.optBoolean("local_site") && pending != null) {
                ioExecutor.execute {
                    LanCameraClient.callCamera(
                        ctx,
                        org.json.JSONObject().put("id", deviceId).put("p2p_addr", pending.optString("p2p_addr")),
                        "/remote/assign",
                        org.json.JSONObject().put("zone", zone).put("name", name),
                        LanHubServer.sharedSecret,
                    )
                }
            }
            res
        } catch (e: Exception) {
            org.json.JSONObject().put("ok", false).put("error", e.message ?: "assign error")
        }
    }

    /** Join on a new device via the `NOKACC1` profile QR token: owner console or unassigned camera. */
    fun joinProfileToken(ctx: Context, rawToken: String, pool: String): org.json.JSONObject {
        return try {
            val parsed = org.json.JSONObject(NativeBridge.parseProfileTicket(rawToken.trim()))
            if (!parsed.optBoolean("ok")) return parsed
            val ticket = parsed.optJSONObject("ticket") ?: return org.json.JSONObject().put("ok", false).put("error", "Пустой токен")
            val sites = ticket.optJSONArray("sites") ?: org.json.JSONArray()
            val site = sites.optJSONObject(0) ?: return org.json.JSONObject().put("ok", false)
                .put("error", "В профиле ещё нет ни одного объекта")
            val hubIp = site.optString("hub_ip", "")
            val hubP2p = site.optString("hub_p2p", "").takeIf { it.isNotBlank() && it != "null" }
            val isUnassigned = pool == "unassigned"
            val role = if (isUnassigned) "Camera" else "Console"
            val res = LanCameraClient.pair(
                ctx,
                hubIp,
                ticket.optString("pairing_code", ""),
                DeviceCapabilities.friendlyModelName(),
                hubP2p,
                role,
                "Основная",
                if (isUnassigned) "unassigned" else null,
            )
            if (res.optBoolean("ok")) {
                // Remove the auto-created empty local default site if the device just joined someone else's profile.
                try {
                    val before = org.json.JSONObject(NativeBridge.profileStateJson())
                    val ownSite = (0 until (before.optJSONArray("sites")?.length() ?: 0))
                        .mapNotNull { before.optJSONArray("sites")?.optJSONObject(it) }
                        .firstOrNull { it.optBoolean("is_current") && it.optString("system_id") != site.optString("system_id") && it.optInt("peer_count") == 0 }
                    if (ownSite != null) NativeBridge.deleteSite(ownSite.optString("id"))
                } catch (_: Exception) {}
                // Save the owner's profile and other sites locally.
                NativeBridge.saveOwnerProfile(
                    ticket.optString("display_name", ""),
                    ticket.optString("email", ""),
                )
                // Import all profile sites with their keys and hub addresses from the token.
                NativeBridge.importProfileSites(sites.toString())
                NativeBridge.setActiveSite(site.optString("site_id"))
                if (!isUnassigned) {
                    NativeBridge.adoptSystemTicket(
                        "Console",
                        site.optString("system_id"),
                        site.optString("shared_secret"),
                        site.optLong("epoch", 1L),
                        "[]",
                        System.currentTimeMillis(),
                    )
                }
            }
            res
        } catch (e: Exception) {
            Log.w("nokcam", "Ошибка входа по QR профиля: ${e.message}")
            org.json.JSONObject().put("ok", false).put("error", "Неверный или истёкший QR-код профиля")
        }
    }

    /** Snapshot of the head node registry handed to the VPS over SSH during deployment (B7). */
    fun buildHubSnapshot(ctx: Context): org.json.JSONObject? {        return try {
            val sync = org.json.JSONObject(NativeBridge.getHubSyncJson())
            val systemId = sync.optString("system_id", "")
            val secret = SecretStore(ctx).getSecret("hub_shared_secret").orEmpty()
            if (systemId.isBlank() || secret.isBlank()) return null
            val prefs = ctx.getSharedPreferences(P2pTransport.PREFS, Context.MODE_PRIVATE)
            val isLocalHub = prefs.getString("local_role", "Hub") == "Hub"
            val remoteHub = if (!isLocalHub) {
                LanCameraClient.fetchHubState(ctx).takeIf { it.optBoolean("ok") }
            } else null
            val homeState = remoteHub ?: org.json.JSONObject(NativeBridge.homeStateJson())
            val devices = homeState.optJSONArray("devices")
            val placeName = homeState.optString("place_name", "")
            val peers = org.json.JSONArray()
            if (devices != null) {
                for (i in 0 until devices.length()) {
                    val d = devices.optJSONObject(i) ?: continue
                    if (d.optString("role") == "Console") continue
                    peers.put(d)
                }
            }
            if (isLocalHub) {
                // Include the Android head node itself so the VPS /status shows its battery, guard and storage.
                val selfId = prefs.getString("device_id", "").orEmpty()
                val alreadyPresent = (0 until peers.length()).any { peers.optJSONObject(it)?.optString("id") == selfId }
                if (selfId.isNotEmpty() && !alreadyPresent) {
                    val pwr = runCatching { readPowerStatus() }.getOrNull()
                    val lenses = listCameras().map { cam ->
                        when (cam.facing) {
                            androidx.camera.core.CameraSelector.LENS_FACING_BACK -> "back"
                            androidx.camera.core.CameraSelector.LENS_FACING_FRONT -> "front"
                            else -> "other"
                        }
                    }
                    val telemetry = org.json.JSONObject()
                        .put("model", DeviceCapabilities.friendlyModelName())
                        .put("battery_pct", pwr?.levelPct?.takeIf { it >= 0 } ?: org.json.JSONObject.NULL)
                        .put("temp_c", pwr?.tempC?.takeIf { it > 0f } ?: org.json.JSONObject.NULL)
                        .put("plugged", pwr?.plugged == true)
                        .put("free_storage_mb", DeviceCapabilities.freeStorageMb())
                        .put("lenses", org.json.JSONArray(lenses))
                    peers.put(org.json.JSONObject()
                        .put("id", selfId)
                        .put("name", placeName)
                        .put("role", "Hub")
                        .put("zone", prefs.getString("local_zone", "Основная").orEmpty())
                        .put("address", org.json.JSONObject.NULL)
                        .put("public_key", "")
                        .put("p2p_addr", org.json.JSONObject.NULL)
                        .put("last_seen_ms", System.currentTimeMillis())
                        .put("online", true)
                        .put("guard_armed", homeState.optString("guard", "off") != "off")
                        .put("guard_known", true)
                        .put("epoch", sync.optLong("epoch", 1L))
                        .put("telemetry", telemetry))
                }
            }
            org.json.JSONObject()
                .put("system_id", systemId)
                .put("shared_secret", secret)
                .put("epoch", sync.optLong("epoch", 1L) + 1L)
                .put("successor_order", sync.optJSONArray("successor_order") ?: org.json.JSONArray())
                .put("peers", peers)
                .put("place_name", placeName)
        } catch (e: Exception) {
            Log.w("nokcam", "Failed to build VPS hub snapshot: ${e.message}")
            null
        }
    }

    fun isVpsHubActive(ctx: Context): Boolean =
        ctx.getSharedPreferences("nokcam_vps", Context.MODE_PRIVATE).getBoolean("hub_active", false)

    private fun isVpsFailedOver(ctx: Context): Boolean =
        ctx.getSharedPreferences("nokcam_vps", Context.MODE_PRIVATE).getBoolean("failed_over", false)

    fun setVpsHubActive(ctx: Context, active: Boolean, host: String) {
        ctx.getSharedPreferences("nokcam_vps", Context.MODE_PRIVATE).edit()
            .putBoolean("hub_active", active)
            .putBoolean("failed_over", false)
            .putInt("failures", 0)
            .putString("host", host.trim())
            .apply()
        Log.i("nokcam", if (active) "Telegram bot delegated to VPS ($host)" else "Telegram bot polling restored on this device")
    }

    @Volatile private var lastVpsSyncAtMs = 0L

    /** Pushes live camera states to the VPS; after ~45 s of silence reclaims the bot as the next in line. */
    private fun syncVpsHub(ctx: Context) {
        val now = System.currentTimeMillis()
        val prefs = ctx.getSharedPreferences("nokcam_vps", Context.MODE_PRIVATE)
        val failedOver = prefs.getBoolean("failed_over", false)
        val interval = if (failedOver) 60_000L else 15_000L
        if (now - lastVpsSyncAtMs < interval) return
        lastVpsSyncAtMs = now
        val host = prefs.getString("host", "").orEmpty().ifBlank {
            SecretStore(ctx).getSecret("vps_host").orEmpty()
        }
        val secret = SecretStore(ctx).getSecret("hub_shared_secret").orEmpty()
        if (host.isBlank() || secret.isBlank()) return
        syncArchiveIfDue(ctx, host, secret, now)
        val sync = org.json.JSONObject(NativeBridge.getHubSyncJson())
        val snapshot = buildHubSnapshot(ctx) ?: return
        val homeState = org.json.JSONObject(NativeBridge.homeStateJson())
        val alertMessages = runCatching { org.json.JSONObject(NativeBridge.telegramAlertMessagesJson()) }
            .getOrDefault(org.json.JSONObject())
        val activeAlerts = org.json.JSONArray()
        homeState.optJSONArray("active_alerts")?.let { arr ->
            for (i in 0 until arr.length()) {
                val a = arr.optJSONObject(i) ?: continue
                activeAlerts.put(
                    org.json.JSONObject()
                        .put("id", a.optString("id"))
                        .put("kind", a.optString("kind"))
                        .put("started_at_ms", a.optLong("started_at_ms"))
                        .put("status", a.optString("status", "active"))
                        .put("message_ids", alertMessages.optJSONArray(a.optString("id")) ?: org.json.JSONArray()),
                )
            }
        }
        val body = org.json.JSONObject()
            .put("peers", snapshot.optJSONArray("peers") ?: org.json.JSONArray())
            .put("guard_armed", homeState.optString("guard", "off") != "off")
            .put("leader_epoch", sync.optLong("epoch", 1L))
            .put("claim_bot", failedOver)
            .put("snapshot", snapshot)
            .put("peer_health", org.json.JSONArray(NativeBridge.listPeerHealthJson()))
            .put("active_alerts", activeAlerts)
        var conn: java.net.HttpURLConnection? = null
        try {
            conn = java.net.URL("http://$host:8080/api/hub/sync").openConnection() as java.net.HttpURLConnection
            conn.requestMethod = "POST"
            conn.connectTimeout = 3_000
            conn.readTimeout = 4_000
            conn.doOutput = true
            conn.setRequestProperty("Content-Type", "application/json")
            conn.setRequestProperty("X-Nokcam-Token", secret)
            conn.outputStream.bufferedWriter(Charsets.UTF_8).use { it.write(body.toString()) }
            val code = conn.responseCode
            if (code !in 200..299) {
                Log.w("nokcam", "VPS hub sync returned HTTP $code")
                noteVpsFailure(ctx, now)
                dispatchNotifyOuts(ctx, NativeBridge.notifyEvaluate("vps_unreachable", "server", false, "VPS"))
            } else {
                val respText = runCatching {
                    conn.inputStream.bufferedReader(Charsets.UTF_8).use { it.readText() }
                }.getOrDefault("")
                if (respText.isNotBlank()) {
                    val respJson = runCatching { org.json.JSONObject(respText) }.getOrNull()
                    if (respJson != null && P2pTransport.applyRelayConfig(ctx, respJson)) {
                        restartP2pForRelayChange(ctx)
                    }
                    respJson?.optJSONArray("peer_health")?.let { ph ->
                        NativeBridge.recordPeerHealth(ph.toString())
                    }
                    respJson?.optJSONArray("false_alarm_ids")?.let { ids ->
                        for (i in 0 until ids.length()) {
                            val fid = ids.optString(i)
                            if (fid.isNotEmpty()) runCatching { NativeBridge.markFalseAlarm(fid) }
                        }
                    }
                }
                NativeBridge.setConnectionState(true, readUnsentAlerts(ctx).size)
                dispatchNotifyOuts(ctx, NativeBridge.notifyEvaluate("vps_unreachable", "server", true, "VPS"))
                if (failedOver && now >= prefs.getLong("cooldown_until_ms", 0L)) {
                    delegateBackToVps(ctx, host, secret, snapshot)
                } else {
                    prefs.edit().putInt("failures", 0).apply()
                }
            }
        } catch (e: Exception) {
            Log.w("nokcam", "VPS hub sync failed: ${e.javaClass.simpleName}: ${e.message}")
            noteVpsFailure(ctx, now)
            dispatchNotifyOuts(ctx, NativeBridge.notifyEvaluate("vps_unreachable", "server", false, "VPS"))
        } finally {
            conn?.disconnect()
        }
    }

    /** Refresh the cached camera list of the selected remote site on the console via its hub (LAN/P2P). */
    fun refreshRemoteSite(ctx: Context, siteId: String) {
        ioExecutor.execute {
            try {
                val info = org.json.JSONObject(NativeBridge.switchActiveSiteHub(siteId))
                if (!info.optBoolean("ok") || info.optBoolean("is_local")) return@execute
                val sysId = info.optString("system_id", "")
                val secret = info.optString("shared_secret", "")
                if (sysId.isBlank() || secret.isBlank()) return@execute
                val hub = org.json.JSONObject()
                    .put("id", "remote-hub")
                    .put("address", info.optString("hub_ip", ""))
                    .put("p2p_addr", info.optString("hub_p2p", ""))
                if (hub.optString("address").isBlank() && hub.optString("p2p_addr").isBlank()) return@execute
                val res = callRemoteHub(ctx, hub, "/remote/hub_state", secret)
                if (res.optBoolean("ok")) {
                    val devices = res.optJSONArray("devices") ?: org.json.JSONArray()
                    NativeBridge.updateRemoteSitePeers(sysId, devices.toString(), res.optString("place_name", ""), res.optString("guard", "off") != "off")
                    webView?.post { webView?.evaluateJavascript("window.NK && NK.render && NK.render()", null) }
                }
            } catch (e: Exception) {
                Log.w("nokcam", "Не удалось обновить удалённый объект: ${e.message}")
            }
        }
    }

    private fun callRemoteHub(ctx: Context, hub: org.json.JSONObject, path: String, secret: String): org.json.JSONObject {
        val ip = hub.optString("address", "")
        if (ip.isNotBlank() && ip != "127.0.0.1" && ip != "localhost") {
            val res = postJsonToHub("http://$ip:${LanHubServer.PORT}$path", secret)
            if (res.optBoolean("ok")) return res
        }
        val p2p = hub.optString("p2p_addr", "")
        if (p2p.isNotBlank()) {
            val port = P2pTransport.ensurePeerTunnel("remote-site-hub", p2p)
            if (port > 0) {
                val res = postJsonToHub("http://127.0.0.1:$port$path", secret)
                if (res.optBoolean("ok")) return res
            }
        }
        return org.json.JSONObject().put("ok", false)
    }

    private fun postJsonToHub(url: String, secret: String): org.json.JSONObject {
        var conn: java.net.HttpURLConnection? = null
        return try {
            conn = java.net.URL(url).openConnection() as java.net.HttpURLConnection
            conn.requestMethod = "POST"
            conn.connectTimeout = 2_500
            conn.readTimeout = 5_000
            conn.doOutput = true
            conn.setRequestProperty("Content-Type", "application/json")
            conn.setRequestProperty("X-Nokcam-Token", secret)
            conn.outputStream.bufferedWriter(Charsets.UTF_8).use { it.write("{}") }
            if (conn.responseCode != 200) return org.json.JSONObject().put("ok", false)
            org.json.JSONObject(conn.inputStream.bufferedReader(Charsets.UTF_8).use { it.readText() })
        } catch (e: Exception) {
            org.json.JSONObject().put("ok", false)
        } finally {
            conn?.disconnect()
        }
    }

    /** Transfer an assigned camera from one profile site to another. */
    fun transferCameraToSite(ctx: Context, deviceId: String, fromSiteId: String, toSiteId: String, name: String, zone: String): org.json.JSONObject {
        val fromInfo = org.json.JSONObject(NativeBridge.switchActiveSiteHub(fromSiteId))
        val toInfo = org.json.JSONObject(NativeBridge.switchActiveSiteHub(toSiteId))
        if (!toInfo.optBoolean("ok")) return org.json.JSONObject().put("ok", false).put("error", "Целевой объект не найден")
        val localSys = org.json.JSONObject(NativeBridge.getHubSyncJson()).optString("system_id")
        val toSecret = toInfo.optString("shared_secret", "")
        if (toSecret.isBlank()) return org.json.JSONObject().put("ok", false).put("error", "У целевого объекта не задан ключ хаба — войдите в него по QR")
        val toHub = org.json.JSONObject().put("id", "target-hub").put("address", toInfo.optString("hub_ip", "")).put("p2p_addr", toInfo.optString("hub_p2p", ""))
        val offer = callRemoteHub(ctx, toHub, "/remote/pairing_offer", toSecret)
        if (!offer.optBoolean("ok")) return org.json.JSONObject().put("ok", false).put("error", "Целевой хаб недоступен по LAN/P2P")

        val fromPeers = fromInfo.optJSONArray("peers")
        val fromPeer = fromPeers?.let { arr ->
            (0 until arr.length()).mapNotNull { arr.optJSONObject(it) }.firstOrNull { it.optString("id") == deviceId }
        }
        if (toInfo.optString("system_id") == localSys) {
            if (fromPeer != null) {
                LanCameraClient.callCamera(ctx, fromPeer, "/remote/assign", org.json.JSONObject().put("zone", zone).put("name", name), LanHubServer.sharedSecret)
            }
        } else {
            if (fromPeer == null) return org.json.JSONObject().put("ok", false).put("error", "Камера не найдена в текущем объекте")
            val transfer = org.json.JSONObject()
                .put("hub_ip", toInfo.optString("hub_ip", ""))
                .put("hub_p2p", offer.optString("hub_p2p", toInfo.optString("hub_p2p", "")))
                .put("code", offer.optString("code"))
                .put("zone", zone)
                .put("name", name)
                .put("device_id", deviceId)
            val res = LanCameraClient.callCamera(ctx, fromPeer, "/remote/site_transfer", transfer, fromInfo.optString("shared_secret", LanHubServer.sharedSecret))
            if (!res.optBoolean("ok")) return org.json.JSONObject().put("ok", false).put("error", res.optString("error", "Камера не приняла перенос"))
            NativeBridge.removeDevice(deviceId)
        }
        val moved = org.json.JSONObject(NativeBridge.movePeerBetweenSites(deviceId, fromSiteId, toSiteId, zone))
        if (moved.optBoolean("ok")) NativeBridge.setActiveSite(fromSiteId)
        return moved
    }

    @Volatile private var lastArchiveSyncAtMs = 0L

    /** Delta-syncs the event log to the VPS every 5 minutes (only new event_ids + thumbnails). */
    private fun syncArchiveIfDue(ctx: Context, host: String, secret: String, now: Long) {
        if (now - lastArchiveSyncAtMs < 5 * 60_000L) return
        lastArchiveSyncAtMs = now
        val batch = runCatching { org.json.JSONArray(NativeBridge.exportArchiveBatch(25)) }.getOrNull() ?: return
        if (batch.length() == 0) return
        var conn: java.net.HttpURLConnection? = null
        try {
            conn = java.net.URL("http://$host:8080/api/archive/sync").openConnection() as java.net.HttpURLConnection
            conn.requestMethod = "POST"
            conn.connectTimeout = 3_000
            conn.readTimeout = 8_000
            conn.doOutput = true
            conn.setRequestProperty("Content-Type", "application/json")
            conn.setRequestProperty("X-Nokcam-Token", secret)
            val payload = org.json.JSONObject().put("entries", batch).toString()
            conn.outputStream.bufferedWriter(Charsets.UTF_8).use { it.write(payload) }
            if (conn.responseCode !in 200..299) Log.w("nokcam", "Archive sync returned HTTP ${conn.responseCode}")
        } catch (e: Exception) {
            Log.w("nokcam", "Archive sync failed: ${e.javaClass.simpleName}: ${e.message}")
        } finally {
            conn?.disconnect()
        }
    }

    /** Restarts the P2P node after receiving a new self-hosted relay address/token from the VPS. */
    private fun restartP2pForRelayChange(ctx: Context) {
        if (LanCameraClient.isPaired(ctx)) {
            val hubAddr = ctx.getSharedPreferences(P2pTransport.PREFS, Context.MODE_PRIVATE)
                .getString("hub_p2p", "").orEmpty()
            if (hubAddr.isNotBlank()) P2pTransport.resetClient(ctx, hubAddr)
        } else {
            P2pTransport.stop()
            P2pTransport.ensureHub(ctx)
            announceHubPresence(ctx)
        }
    }

    private fun noteVpsFailure(ctx: Context, now: Long) {
        val prefs = ctx.getSharedPreferences("nokcam_vps", Context.MODE_PRIVATE)
        if (prefs.getBoolean("failed_over", false)) return
        val failures = prefs.getInt("failures", 0) + 1
        prefs.edit().putInt("failures", failures).apply()
        if (failures < 3) return

        // VPS silent for ~45 s: the head Android node steps up with a strictly newer epoch.
        val sync = org.json.JSONObject(NativeBridge.getHubSyncJson())
        val systemId = sync.optString("system_id", "")
        val secret = SecretStore(ctx).getSecret("hub_shared_secret").orEmpty()
        val newEpoch = sync.optLong("epoch", 1L) + 1L
        val order = sync.optJSONArray("successor_order") ?: org.json.JSONArray()
        if (systemId.isNotEmpty() && secret.isNotEmpty()) {
            NativeBridge.adoptSystemTicket("Hub", systemId, secret, newEpoch, order.toString(), now)
        }
        prefs.edit()
            .putBoolean("hub_active", false)
            .putBoolean("failed_over", true)
            .putLong("cooldown_until_ms", now + 5 * 60_000L)
            .apply()
        Log.w("nokcam", "VPS unreachable for ~45 s — reclaimed Telegram bot on Android at epoch $newEpoch")
        val token = SecretStore(ctx).getToken()
        val ownerId = ctx.getSharedPreferences("nokcam_tg", Context.MODE_PRIVATE).getLong("owner_chat_id", 0L)
        if (token != null && ownerId != 0L) {
            ioExecutor.execute {
                sendTg(
                    ctx, token, ownerId,
                    "⚠️ VPS недоступен ~45 с — управление ботом временно перешло на «${android.os.Build.MODEL}». Когда VPS вернётся, управление перейдёт обратно автоматически.",
                    tech = true,
                )
            }
        }
    }

    /** Pauses or resumes the VPS bot for a planned one-click server update from the app. */
    fun setVpsMaintenance(ctx: Context, enabled: Boolean): org.json.JSONObject {
        val host = SecretStore(ctx).getSecret("vps_host").orEmpty().trim()
        val secret = LanHubServer.sharedSecret.ifBlank {
            SecretStore(ctx).getSecret("hub_shared_secret").orEmpty()
        }
        if (host.isBlank() || secret.isBlank()) {
            return org.json.JSONObject().put("ok", false).put("error", "VPS is not configured")
        }
        var conn: java.net.HttpURLConnection? = null
        return try {
            conn = java.net.URL("http://$host:8080/api/hub/maintenance").openConnection() as java.net.HttpURLConnection
            conn.requestMethod = "POST"
            conn.connectTimeout = 4_000
            conn.readTimeout = 5_000
            conn.doOutput = true
            conn.setRequestProperty("Content-Type", "application/json")
            conn.setRequestProperty("X-Nokcam-Token", secret)
            conn.outputStream.bufferedWriter(Charsets.UTF_8).use {
                it.write(org.json.JSONObject().put("enabled", enabled).put("ttl_secs", 600).toString())
            }
            val text = (if (conn.responseCode in 200..299) conn.inputStream else conn.errorStream)
                .bufferedReader(Charsets.UTF_8).use { it.readText() }
            if (!enabled) {
                ctx.getSharedPreferences("nokcam_vps", Context.MODE_PRIVATE).edit()
                    .putLong("cooldown_until_ms", 0L).apply()
                lastVpsSyncAtMs = 0L
            }
            org.json.JSONObject(text.ifBlank { "{\"ok\":false}" })
        } catch (e: Exception) {
            Log.w("nokcam", "VPS maintenance mode failed: ${e.message}")
            org.json.JSONObject().put("ok", false).put("error", e.message ?: "network error")
        } finally {
            conn?.disconnect()
        }
    }

    /** Returns bot ownership to the recovered VPS (the senior node in the failover chain). */
    private fun delegateBackToVps(ctx: Context, host: String, secret: String, snapshot: org.json.JSONObject) {        var conn: java.net.HttpURLConnection? = null
        try {
            conn = java.net.URL("http://$host:8080/api/hub/delegate").openConnection() as java.net.HttpURLConnection
            conn.requestMethod = "POST"
            conn.connectTimeout = 3_000
            conn.readTimeout = 4_000
            conn.doOutput = true
            conn.setRequestProperty("Content-Type", "application/json")
            conn.setRequestProperty("X-Nokcam-Token", secret)
            val payload = org.json.JSONObject().put("snapshot", snapshot).toString()
            conn.outputStream.bufferedWriter(Charsets.UTF_8).use { it.write(payload) }
            if (conn.responseCode in 200..299) {
                ctx.getSharedPreferences("nokcam_vps", Context.MODE_PRIVATE).edit()
                    .putBoolean("hub_active", true)
                    .putBoolean("failed_over", false)
                    .putInt("failures", 0)
                    .apply()
                Log.i("nokcam", "VPS recovered — handed Telegram bot back to VPS")
                val token = SecretStore(ctx).getToken()
                val ownerId = ctx.getSharedPreferences("nokcam_tg", Context.MODE_PRIVATE).getLong("owner_chat_id", 0L)
                if (token != null && ownerId != 0L) {
                    ioExecutor.execute { sendTg(ctx, token, ownerId, "✅ VPS снова на связи — управление ботом возвращено на VPS.", tech = true) }
                }
            } else {
                Log.w("nokcam", "VPS delegate returned HTTP ${conn.responseCode}")
            }
        } catch (e: Exception) {
            Log.w("nokcam", "VPS delegate failed: ${e.javaClass.simpleName}: ${e.message}")
        } finally {
            conn?.disconnect()
        }
    }

    fun restoreHubFromCode(ctx: Context, rawCode: String): org.json.JSONObject {
        return try {
            val code = rawCode.trim().removePrefix("NOKREC1.")
            val json = org.json.JSONObject(String(android.util.Base64.decode(code, android.util.Base64.URL_SAFE), Charsets.UTF_8))
            if (json.optString("kind") != "hub_recovery") throw IllegalArgumentException("bad kind")
            val systemId = json.optString("system_id", "")
            val secret = json.optString("shared_secret", "")
            if (systemId.isBlank() || secret.isBlank()) throw IllegalArgumentException("empty ticket")
            val current = org.json.JSONObject(NativeBridge.getHubSyncJson())
            val currentDevices = org.json.JSONObject(NativeBridge.homeStateJson()).optJSONArray("devices")
            val hasOwnSystem = currentDevices != null && currentDevices.length() > 0 &&
                current.optString("system_id", "") != systemId &&
                current.optString("system_id", "").isNotEmpty()
            if (hasOwnSystem) {
                return org.json.JSONObject().put("ok", false)
                    .put("error", "На этом устройстве уже есть своя система. Сбросьте её перед восстановлением чужого хаба.")
            }
            val epoch = json.optLong("epoch", current.optLong("epoch", 1L) + 1L)
            val order = json.optJSONArray("successor_order") ?: org.json.JSONArray()
            val peers = json.optJSONArray("peers") ?: org.json.JSONArray()
            NativeBridge.adoptSystemTicket("Hub", systemId, secret, epoch, order.toString(), System.currentTimeMillis())
            // Sync the in-memory HTTP server secret: after a reinstall it held the empty system's secret.
            LanHubServer.setSecret(secret)
            val imported = NativeBridge.importHubDevices(peers.toString())
            ctx.getSharedPreferences(P2pTransport.PREFS, Context.MODE_PRIVATE).edit()
                .putString("local_role", "Hub")
                .putLong("epoch", epoch)
                .putString("successor_order", order.toString())
                .putString("peer_directory", peers.toString())
                .remove("hub_ip").remove("hub_p2p").remove("hub_endpoint_id")
                .apply()
            webView?.post {
                webView?.evaluateJavascript("window.NK && NK.render && NK.render()", null)
            }
            Thread {
                try {
                    P2pTransport.stop()
                    P2pTransport.ensureHub(ctx)
                    val deadline = System.currentTimeMillis() + 3_000L
                    while (System.currentTimeMillis() < deadline) {
                        val addr = P2pTransport.peerAddrJson().orEmpty()
                        if (addr.contains("\"Relay\"")) break
                        Thread.sleep(150)
                    }
                    announceHubPresence(ctx)
                } catch (e: Exception) {
                    Log.w("nokcam", "Ошибка запуска восстановленного хаба: ${e.message}")
                }
            }.start()
            Log.i("nokcam", "Хаб восстановлен по коду камеры: импортировано камер $imported")
            org.json.JSONObject().put("ok", true).put("cameras", imported)
        } catch (e: Exception) {
            Log.w("nokcam", "Ошибка восстановления хаба по коду: ${e.message}")
            org.json.JSONObject().put("ok", false).put("error", "Неверный или повреждённый код восстановления")
        }
    }

    /** Node took over as head: start the server and P2P coordinator. On automatic failover, keep the client tunnel so the previous hub can return. */
    @JvmOverloads
    fun onBecameHub(ctx: Context, keepClientTunnel: Boolean = false) {
        val state = org.json.JSONObject(NativeBridge.homeStateJson())
        val localId = ctx.getSharedPreferences(P2pTransport.PREFS, Context.MODE_PRIVATE)
            .getString("device_id", "").orEmpty()
        val peers = org.json.JSONArray()
        val arr = state.optJSONArray("devices")
        if (arr != null) {
            for (i in 0 until arr.length()) {
                val d = arr.optJSONObject(i) ?: continue
                if (d.optString("role") == "Console" || d.optString("id") == localId) continue
                if (d.optString("p2p_addr").isNotBlank()) peers.put(d)
            }
        }
        ctx.getSharedPreferences(P2pTransport.PREFS, Context.MODE_PRIVATE)
            .edit().putString("local_role", "Hub").remove("hub_ip")
            .apply {
                if (!keepClientTunnel) remove("hub_p2p")
            }
            .putString("peer_directory", peers.toString()).apply()
        if (!keepClientTunnel) P2pTransport.stop()
        LanHubServer.start(ctx)
        P2pTransport.ensureHub(ctx)
        if (!SecretStore(ctx).getSecret("vps_host").isNullOrBlank() && SecretStore(ctx).getToken() != null) {
            ctx.getSharedPreferences("nokcam_vps", Context.MODE_PRIVATE).edit()
                .putBoolean("hub_active", true)
                .putInt("failures", 0)
                .apply()
        }
        webView?.post {
            webView?.evaluateJavascript("window.onHubRoleChanged && window.onHubRoleChanged()", null)
        }
    }

    /**
     * Transfers control to the selected camera using the owner's PIN.
     * Must be called from a background thread: the new node takes over at epoch +1 first, then the old one steps down.
     */
    fun transferHubTo(ctx: Context, targetDeviceId: String, manual: Boolean = false): org.json.JSONObject {
        val prefs = ctx.getSharedPreferences(P2pTransport.PREFS, Context.MODE_PRIVATE)
        val localId = prefs.getString("device_id", "").orEmpty().orEmpty()
        val sync = org.json.JSONObject(NativeBridge.getHubSyncJson())
        val state = org.json.JSONObject(NativeBridge.homeStateJson())
        val devices = state.optJSONArray("devices") ?: org.json.JSONArray()
        var target: org.json.JSONObject? = null
        for (i in 0 until devices.length()) {
            val d = devices.optJSONObject(i) ?: continue
            if (d.optString("id") == targetDeviceId) { target = d; break }
        }
        val cam = target ?: return org.json.JSONObject().put("ok", false).put("error", "Устройство не найдено")
        val oldEpoch = sync.optLong("epoch", 1L)
        val newEpoch = oldEpoch + 1
        val oldOrder = sync.optJSONArray("successor_order") ?: org.json.JSONArray()
        val newOrder = org.json.JSONArray()
        newOrder.put(targetDeviceId)
        for (i in 0 until oldOrder.length()) {
            val id = oldOrder.optString(i)
            if (id != targetDeviceId && id != localId) newOrder.put(id)
        }
        if (localId.isNotEmpty()) newOrder.put(localId)

        // Hand over bot control to the new head node (the token travels only over the protected shared_secret channel).
        val tgPrefs = ctx.getSharedPreferences("nokcam_tg", Context.MODE_PRIVATE)
        val peerDevices = org.json.JSONArray()
        for (i in 0 until devices.length()) {
            val d = devices.optJSONObject(i) ?: continue
            if (d.optString("id") != targetDeviceId) peerDevices.put(d)
        }
        val becomeReq = org.json.JSONObject()
            .put("hub_id", targetDeviceId)
            .put("epoch", newEpoch)
            .put("successor_order", newOrder)
            // Carry over the old hub's camera registry so the new head node sees the whole system immediately.
            .put("peer_devices", peerDevices)
        SecretStore(ctx).getToken()?.takeIf { it.isNotBlank() }?.let { token ->
            becomeReq.put("bot_token", token)
                .put("owner_chat_id", tgPrefs.getLong("owner_chat_id", 0L))
                .put("update_offset", tgPrefs.getLong("update_offset", 0L))
        }
        val resp = LanCameraClient.callCamera(
            ctx, cam, "/remote/become_hub", becomeReq, LanHubServer.sharedSecret,
        )
        if (!resp.optBoolean("ok")) {
            return org.json.JSONObject().put("ok", false)
                .put("error", resp.optString("error", "Новый головной недоступен"))
        }
        val systemId = sync.optString("system_id", "")
        val secret = LanHubServer.sharedSecret
        NativeBridge.adoptSystemTicket("Camera", systemId, secret, newEpoch, newOrder.toString(), System.currentTimeMillis())
        prefs.edit()
            .putString("hub_ip", cam.optString("address", ""))
            .putString("hub_p2p", cam.optString("p2p_addr", ""))
            .putLong("epoch", newEpoch)
            .putString("successor_order", newOrder.toString())
            // Manual owner handover pins the chosen head node while it is online (block Г11).
            .apply {
                if (manual) putString("manual_hub_pin", targetDeviceId) else remove("manual_hub_pin")
            }
            .apply()
        onSteppedDownToCamera(ctx)
        Log.i("nokcam", "Управление передано узлу $targetDeviceId (эпоха $newEpoch)")
        DiagLog.event(
            "hub_transfer",
            org.json.JSONObject()
                .put("target", targetDeviceId)
                .put("from_epoch", oldEpoch)
                .put("to_epoch", newEpoch),
        )
        return org.json.JSONObject().put("ok", true).put("epoch", newEpoch)
    }

    @Volatile private var lastHubAnnounceAtMs = 0L

    /** A revived hub announces itself to known cameras to resolve hierarchy by epochs and ranks. */
    internal fun announceHubPresence(ctx: Context) {
        val sync = org.json.JSONObject(NativeBridge.getHubSyncJson())
        val devices = org.json.JSONObject(NativeBridge.homeStateJson()).optJSONArray("devices") ?: return
        val secret = LanHubServer.sharedSecret
        val prefs = ctx.getSharedPreferences(P2pTransport.PREFS, Context.MODE_PRIVATE)
        val localId = prefs.getString("device_id", "").orEmpty()
        for (i in 0 until devices.length()) {
            val d = devices.optJSONObject(i) ?: continue
            if (d.optString("role") == "Console") continue
            try {
                val resp = LanCameraClient.callCamera(
                    ctx, d, "/remote/hub_claim",
                    org.json.JSONObject()
                        .put("device_id", localId.ifEmpty { "hub" })
                        .put("hub_id", localId)
                        .put("system_id", sync.optString("system_id", ""))
                        .put("epoch", sync.optLong("epoch", 1L))
                        .put("successor_order", sync.optJSONArray("successor_order") ?: org.json.JSONArray())
                        // Send the current hub P2P address (including the relay after switching to 4G).
                        .put("hub_p2p", P2pTransport.peerAddrJson() ?: ""),
                    secret,
                )
                if (!resp.optBoolean("ok")) {
                    Log.w("nokcam", "Камера ${d.optString("id")} не приняла hub_claim: ${resp.optString("error", "нет ответа")}")
                }
                if (resp.optBoolean("ok") && resp.optBoolean("stepped_down") && resp.has("adopted_epoch")) {
                    // Merge the temporary hub's logbook (camera statuses) before adopting its epoch.
                    resp.optJSONArray("handover_peers")?.let { peers ->
                        if (peers.length() > 0) {
                            NativeBridge.importHubDevices(peers.toString())
                            Log.i("nokcam", "Принят журнал камер от временного хаба: ${peers.length()} записей")
                        }
                    }
                    val adopted = resp.optLong("adopted_epoch", 0L)
                    if (NativeBridge.adoptRemoteEpoch(adopted)) {
                        prefs.edit().putLong("epoch", adopted).apply()
                        Log.i("nokcam", "Временный хаб вернул управление — принята эпоха $adopted")
                    }
                }
                // If a successor already took over as hub at a higher epoch — merge its logbook and return control to it.
                if (resp.optBoolean("ok") && !resp.optBoolean("stepped_down") && resp.optBoolean("is_hub")) {
                    resp.optJSONArray("handover_peers")?.let { peers ->
                        if (peers.length() > 0) NativeBridge.importHubDevices(peers.toString())
                    }
                    val peerEpoch = resp.optLong("current_epoch", 0L)
                    val orderArr = resp.optJSONArray("successor_order") ?: org.json.JSONArray()
                    val localId = prefs.getString("device_id", "").orEmpty().orEmpty()
                    if (peerEpoch > sync.optLong("epoch", 1L) &&
                        NativeBridge.syncFromHub(localId, d.optString("id"), peerEpoch, orderArr.toString(), System.currentTimeMillis())
                    ) {
                        Log.w("nokcam", "Камера ${d.optString("id")} уже является хабом с эпохой $peerEpoch — уступаем ей управление")
                        val peerAddr = d.optString("p2p_addr", "").takeIf { it.isNotBlank() && it != "null" } ?: ""
                        prefs.edit()
                            .putString("hub_ip", d.optString("address", ""))
                            .putString("hub_p2p", peerAddr)
                            .putLong("epoch", peerEpoch)
                            .putString("successor_order", orderArr.toString())
                            .apply()
                        onSteppedDownToCamera(ctx)
                        return
                    }
                }
            } catch (e: Exception) {
                Log.w("nokcam", "Не удалось уведомить камеру ${d.optString("id")} о хабе: ${e.message}")
            }
        }
    }

    /** Tracks Wi-Fi <-> 4G switches: give iroh time to migrate and immediately refresh addresses on peers. */
    private fun registerNetworkMonitor(app: Context) {
        if (networkCallback != null) return
        val cm = app.getSystemService(Context.CONNECTIVITY_SERVICE) as android.net.ConnectivityManager
        val request = android.net.NetworkRequest.Builder()
            .addCapability(android.net.NetworkCapabilities.NET_CAPABILITY_INTERNET)
            .build()
        val callback = object : android.net.ConnectivityManager.NetworkCallback() {
            override fun onAvailable(network: android.net.Network) {
                lastNetworkChangeAtMs = System.currentTimeMillis()
                val transport = runCatching {
                    val caps = cm.getNetworkCapabilities(network)
                    when {
                        caps?.hasTransport(android.net.NetworkCapabilities.TRANSPORT_WIFI) == true -> "wifi"
                        caps?.hasTransport(android.net.NetworkCapabilities.TRANSPORT_CELLULAR) == true -> "cellular"
                        caps?.hasTransport(android.net.NetworkCapabilities.TRANSPORT_ETHERNET) == true -> "ethernet"
                        else -> "other"
                    }
                }.getOrDefault("unknown")
                DiagLog.event("net_available", org.json.JSONObject().put("transport", transport))
                Log.i("nokcam", "Сеть изменилась (onAvailable) — уведомляем iroh и обновим P2P-адреса через 3 с")
                ioExecutor.execute { P2pTransport.notifyNetworkChange() }
                mainHandler.postDelayed({
                    ioExecutor.execute {
                        try {
                            if (LanCameraClient.isPaired(app)) {
                                LanCameraClient.pingHub(app)
                            } else if (P2pTransport.status().optBoolean("running")) {
                                announceHubPresence(app)
                            }
                        } catch (e: Exception) {
                            Log.w("nokcam", "Ошибка обновления P2P после смены сети: ${e.message}")
                        }
                    }
                }, 3_000L)
            }

            override fun onLost(network: android.net.Network) {
                lastNetworkChangeAtMs = System.currentTimeMillis()
                DiagLog.event("net_lost")
                Log.i("nokcam", "Сеть потеряна (onLost) — уведомляем iroh для переключения на живой путь, роль узла не меняем")
                ioExecutor.execute { P2pTransport.notifyNetworkChange() }
            }
        }
        try {
            cm.registerNetworkCallback(request, callback)
            networkCallback = callback
        } catch (e: Exception) {
            Log.w("nokcam", "Не удалось зарегистрировать сетевой монитор: ${e.message}")
        }
    }

    fun listCameras(): List<CameraController.CameraOption> {
        initRequired()
        return cameraController?.listCameras() ?: emptyList()
    }

    fun setTorch(enabled: Boolean, durationMs: Long = 0L) {
        cameraController?.setTorch(enabled, durationMs)
    }

    fun getZoomState(): String = cameraController?.zoomInfo() ?: "{\"ok\":false}"

    fun selectedCameraId(): String? = cameraController?.currentCameraId()

    fun setZoom(ratio: Float): String = cameraController?.setZoom(ratio) ?: "{\"ok\":false}"

    fun switchCamera(cameraId: String?) {
        mainHandler.post {
            cameraController?.selectedCameraId = cameraId
            cameraController?.stop()
            cameraController?.start()
        }
    }

    fun hasCameraPermission(): Boolean {
        val ctx = appContext ?: return false
        return androidx.core.content.ContextCompat.checkSelfPermission(
            ctx,
            android.Manifest.permission.CAMERA,
        ) == android.content.pm.PackageManager.PERMISSION_GRANTED
    }

    /** Lightweight static flash query without initializing the CameraX pipeline. */
    private fun hasFlashUnit(ctx: Context): Boolean = try {
        val cm = ctx.getSystemService(Context.CAMERA_SERVICE) as android.hardware.camera2.CameraManager
        cm.cameraIdList.any { id ->
            cm.getCameraCharacteristics(id)
                .get(android.hardware.camera2.CameraCharacteristics.FLASH_INFO_AVAILABLE) == true
        }
    } catch (e: Exception) {
        Log.w("nokcam", "Не удалось проверить вспышку через CameraManager: ${e.message}")
        false
    }

    /** Whether audio recording is enabled in guard settings (requires the microphone FGS type on Android 14+). */
    fun isRecordAudioEnabled(): Boolean = recordAudioWanted

    fun setPreviewEnabled(enabled: Boolean) {
        localPreviewWanted = enabled
        applyPreviewEnabled()
    }

    /** Tracks Activity visibility: in the background, local preview must not push frames to the WebView. */
    fun setUiForeground(foreground: Boolean) {
        uiForeground = foreground
        applyPreviewEnabled()
        updatePreviewStreamBinding()
    }

    fun onScreenInteractiveChanged() {
        applyPreviewEnabled()
        updatePreviewStreamBinding()
    }

    private fun isScreenInteractive(): Boolean {
        val pm = appContext?.getSystemService(Context.POWER_SERVICE) as? android.os.PowerManager
        return if (android.os.Build.VERSION.SDK_INT >= android.os.Build.VERSION_CODES.KITKAT) pm?.isInteractive != false else true
    }

    /** The CameraX viewfinder is needed only with the screen on or during a live stream; detection and recording do not need it. */
    private fun updatePreviewStreamBinding() {
        // On some OEM builds (HyperOS) MainActivity stays resumed after the power button turns the screen off.
        val needed = (uiForeground && isScreenInteractive()) || liveSessionActive ||
            WebRtcSession.isOutgoingActive() || H264StreamSession.active
        cameraController?.setPreviewStreamEnabled(needed)
    }

    private fun applyPreviewEnabled() {
        cameraController?.previewEnabled = (localPreviewWanted && uiForeground && isScreenInteractive()) || liveSessionActive
    }

    fun setEmergencyRecording(active: Boolean) {
        cameraController?.setEmergencyRecording(active)
    }

    fun startEmergencyRecording(alertId: String) {
        noteRemoteCameraUse()
        cameraController?.startEmergencyForAlert(alertId)
    }

    /** Starts continuous emergency recording for [ttlMs] unless the alert is manually confirmed. */
    private fun scheduleEmergencyStop(ctx: Context, alertId: String, ttlMs: Long) {
        mainHandler.postDelayed({
            val stillActive = try {
                val arr = org.json.JSONObject(NativeBridge.homeStateJson()).optJSONArray("active_alerts")
                (0 until (arr?.length() ?: 0)).any { i ->
                    val a = arr?.optJSONObject(i)
                    a?.optString("id") == alertId && a.optString("status") != "confirmed"
                }
            } catch (_: Exception) { false }
            if (!stillActive && cameraController?.isEmergencyRecording() == true) {
                cameraController?.setEmergencyRecording(false)
            }
        }, ttlMs)
    }

    /** Remote node received /remote/emergency from a peer under physical attack. */
    fun onRemoteEmergency(ctx: Context, alertId: String, reason: String, ttlMs: Long): Boolean {
        val prefs = ctx.getSharedPreferences("nokcam_power", Context.MODE_PRIVATE)
        val now = System.currentTimeMillis()
        if (now - prefs.getLong("last_emergency_rx_ms", 0L) < 30 * 60_000L) return false
        prefs.edit().putLong("last_emergency_rx_ms", now).apply()
        Log.w("nokcam", "Получен сигнал вскрытия ($reason) от соседнего узла — включаем аварийную запись")
        startEmergencyRecording(alertId)
        scheduleEmergencyStop(ctx, alertId, ttlMs)
        val token = SecretStore(ctx).getToken()
        val ownerId = ctx.getSharedPreferences("nokcam_tg", Context.MODE_PRIVATE).getLong("owner_chat_id", 0L)
        if (token != null && ownerId != 0L) {
            val model = android.os.Build.MODEL
            ioExecutor.execute {
                sendTg(ctx, token, ownerId, "🚨 Соседний узел сообщил о физическом воздействии ($reason). На «$model» включена аварийная запись.", tech = true)
            }
        }
        return true
    }

    /** Cascades emergency recording to every online camera of this site (never triggered by power loss). */
    fun triggerSiteEmergency(ctx: Context, alertId: String, reason: String) {
        val prefs = ctx.getSharedPreferences("nokcam_power", Context.MODE_PRIVATE)
        val now = System.currentTimeMillis()
        if (now - prefs.getLong("last_emergency_tx_ms", 0L) < 30 * 60_000L) return
        prefs.edit().putLong("last_emergency_tx_ms", now).apply()
        startEmergencyRecording(alertId)
        scheduleEmergencyStop(ctx, alertId, 4 * 60_000L)
        ioExecutor.execute {
            val state = org.json.JSONObject(NativeBridge.homeStateJson())
            val devices = state.optJSONArray("devices") ?: org.json.JSONArray()
            val localId = ctx.getSharedPreferences(P2pTransport.PREFS, Context.MODE_PRIVATE)
                .getString("device_id", "").orEmpty()
            val secret = LanHubServer.sharedSecret.ifBlank {
                SecretStore(ctx).getSecret("hub_shared_secret").orEmpty()
            }
            val sysId = org.json.JSONObject(NativeBridge.getHubSyncJson()).optString("system_id", "")
            var sent = 0
            for (i in 0 until devices.length()) {
                val d = devices.optJSONObject(i) ?: continue
                if (d.optString("role") == "Console" || d.optString("id") == localId || !d.optBoolean("online", false)) continue
                val res = LanCameraClient.callCamera(
                    ctx, d, "/remote/emergency",
                    org.json.JSONObject()
                        .put("alert_id", alertId)
                        .put("reason", reason)
                        .put("system_id", sysId)
                        .put("ttl_ms", 4 * 60_000L),
                    secret,
                )
                if (res.optBoolean("ok")) sent++
            }
            Log.i("nokcam", "Каскад аварийной записи ($reason): запущено на $sent соседних узлах")
            // If this node is a hub with a VPS, push the urgent health/event packet immediately.
            if (ctx.getSharedPreferences(P2pTransport.PREFS, Context.MODE_PRIVATE).getString("local_role", "Hub") == "Hub") {
                lastVpsSyncAtMs = 0L
                vpsSyncExecutor.execute { syncVpsHub(ctx) }
            }
        }
    }

    private fun currentNetworkType(ctx: Context): String {
        return try {
            val cm = ctx.getSystemService(Context.CONNECTIVITY_SERVICE) as android.net.ConnectivityManager
            val net = cm.activeNetwork ?: return "offline"
            val caps = cm.getNetworkCapabilities(net) ?: return "offline"
            when {
                caps.hasTransport(android.net.NetworkCapabilities.TRANSPORT_WIFI) -> "wifi"
                caps.hasTransport(android.net.NetworkCapabilities.TRANSPORT_CELLULAR) -> "cellular"
                caps.hasTransport(android.net.NetworkCapabilities.TRANSPORT_ETHERNET) -> "ethernet"
                else -> "unknown"
            }
        } catch (_: Exception) { "unknown" }
    }

    fun buildLocalHealthJson(ctx: Context): org.json.JSONObject? {
        return try {
            val pwr = readPowerStatusCached()
            val prefs = ctx.getSharedPreferences(P2pTransport.PREFS, Context.MODE_PRIVATE)
            val localId = prefs.getString("device_id", "").orEmpty().ifBlank { "hub" }
            val cm = ctx.getSystemService(Context.CONNECTIVITY_SERVICE) as android.net.ConnectivityManager
            val caps = cm.activeNetwork?.let { cm.getNetworkCapabilities(it) }
            val validated = caps?.hasCapability(android.net.NetworkCapabilities.NET_CAPABILITY_VALIDATED) == true
            val rssi = if (caps?.hasTransport(android.net.NetworkCapabilities.TRANSPORT_WIFI) == true) {
                runCatching {
                    val wm = ctx.applicationContext.getSystemService(Context.WIFI_SERVICE) as android.net.wifi.WifiManager
                    @Suppress("DEPRECATION") wm.connectionInfo.rssi
                }.getOrDefault(0)
            } else 0
            val am = ctx.getSystemService(Context.ACTIVITY_SERVICE) as android.app.ActivityManager
            val ramMb = (android.app.ActivityManager.MemoryInfo().also { am.getMemoryInfo(it) }.totalMem / (1024L * 1024L)).toInt()
            org.json.JSONObject()
                .put("device_id", localId)
                .put("updated_at_ms", System.currentTimeMillis())
                .put("level_pct", pwr.levelPct)
                .put("plugged", pwr.plugged)
                .put("insufficient", pwr.insufficient)
                .put("network", currentNetworkType(ctx))
                .put("guard_armed", org.json.JSONObject(NativeBridge.homeStateJson()).optString("guard", "off") != "off")
                .put("camera_ok", !lowBatterySleep && cameraRunning && hasCameraPermission())
                .put("internet_validated", validated)
                .put("wifi_rssi_dbm", rssi)
                .put("ram_mb", ramMb)
                .put("hosting_ap", HotspotManager.isHosting())
                .put("direct_to_hub", prefs.getString("local_role", "Hub") == "Hub")
                .put("via_device_id", prefs.getString("via_device_id", "").orEmpty())
        } catch (_: Exception) { null }
    }

    @Volatile private var lastReadinessCheckMs = 0L
    @Volatile private var lastReadinessJson = ""
    @Volatile private var lastGuardModeForReadiness = ""
    @Volatile var guardReadinessJson: String = ""

    /**
     * Periodic re-verification of the permissions a guarding device needs (owner decision 21.12):
     * revoked permissions are reported in-app and to the owner, because an armed device that lost
     * them either cannot guard at all or may stop at any moment. Guard-relevant warnings are only
     * raised while the device is actually armed; a disarmed remote shows blocking issues only.
     */
    fun evaluateGuardReadiness(ctx: Context, force: Boolean, armed: Boolean = true) {
        val now = System.currentTimeMillis()
        if (!force && now - lastReadinessCheckMs < 30 * 60_000L) return
        lastReadinessCheckMs = now
        ioExecutor.execute {
            try {
                val adv = DeviceAdvisor.adviceJson(ctx)
                val blocking = mutableListOf<String>()
                val warnings = mutableListOf<String>()
                if (!adv.optBoolean("cameraGranted")) blocking.add("camera")
                if (armed) {
                    if (adv.optBoolean("deviceSecure")) warnings.add("screen_lock")
                    if (!adv.optBoolean("batteryExempt")) warnings.add("battery")
                    if (!adv.optBoolean("notificationsEnabled")) warnings.add("notifications")
                    if (!adv.optBoolean("canFullScreenIntent")) warnings.add("fullscreen_intent")
                    if (!adv.optBoolean("canOverlay")) warnings.add("overlay")
                    if (!adv.optBoolean("canExactAlarm")) warnings.add("exact_alarm")
                }
                val ok = blocking.isEmpty() && warnings.isEmpty()
                val label = DeviceCapabilities.friendlyModelName()
                val text = when {
                    blocking.isNotEmpty() ->
                        "⚠️ «$label» не выполняет охранную функцию: отозваны необходимые разрешения (${blocking.joinToString(", ")}). Верните их в настройках."
                    warnings.isNotEmpty() ->
                        "⚠️ «$label» охраняет нестабильно и может прерваться в любой момент: ${warnings.joinToString(", ")}."
                    else -> ""
                }
                val json = org.json.JSONObject()
                    .put("ok", ok)
                    .put("armed", armed)
                    .put("blocking", org.json.JSONArray(blocking))
                    .put("warnings", org.json.JSONArray(warnings))
                    .put("text", text)
                    .toString()
                guardReadinessJson = json
                if (json != lastReadinessJson) {
                    val degraded = !ok
                    val wasOk = lastReadinessJson.isEmpty() || org.json.JSONObject(lastReadinessJson).optBoolean("ok", true)
                    lastReadinessJson = json
                    DiagLog.event("guard_readiness", org.json.JSONObject(json))
                    if (degraded && wasOk) {
                        // T2 through the anti-noise engine: rate-limited, quiet-hours aware.
                        dispatchNotifyOuts(ctx, NativeBridge.notifyEvent(2, "guard_readiness", text))
                    }
                    webView?.post {
                        webView?.evaluateJavascript(
                            "window.onGuardReadiness && window.onGuardReadiness($json)", null,
                        )
                    }
                }
            } catch (e: Exception) {
                Log.w("nokcam", "Ошибка проверки готовности охраны: ${e.message}")
            }
        }
    }

    @Volatile private var lastAutoRankAtMs = 0L

    /**
     * Dispatches anti-noise engine decisions (NativeBridge.notifyEvaluate/notifyEvent results):
     * pushes go to the owner via the tech Telegram path, journal rows to DiagLog.
     */
    private fun dispatchNotifyOuts(ctx: Context, rawJson: String) {
        if (rawJson.isBlank()) return
        val arr = runCatching { org.json.JSONObject(rawJson).optJSONArray("outs") }
            .getOrNull() ?: return
        val token = SecretStore(ctx).getToken()
        val ownerId = ctx.getSharedPreferences("nokcam_tg", Context.MODE_PRIVATE)
            .getLong("owner_chat_id", 0L)
        for (i in 0 until arr.length()) {
            val o = arr.optJSONObject(i) ?: continue
            when (o.optString("type")) {
                "push" -> {
                    val text = o.optString("text")
                    if (text.isNotEmpty() && token != null && ownerId != 0L) {
                        val marked = if (o.optBoolean("quiet_reduced")) "$text 🔕" else text
                        sendTg(ctx, token, ownerId, marked, tech = true)
                    }
                }
                "journal" -> DiagLog.event(
                    "notify",
                    org.json.JSONObject()
                        .put("key", o.optString("key"))
                        .put("note", o.optString("note")),
                )
            }
        }
    }

    /** Hub-side automatic seniority re-ranking (block Г11), throttled to once a minute. */
    fun maybeAutoRankSuccessors(ctx: Context) {
        val prefs = ctx.getSharedPreferences(P2pTransport.PREFS, Context.MODE_PRIVATE)
        if (prefs.getString("local_role", "Hub") != "Hub") return
        val now = System.currentTimeMillis()
        if (now - lastAutoRankAtMs < 60_000L) return
        lastAutoRankAtMs = now
        ioExecutor.execute {
            try {
                buildLocalHealthJson(ctx)?.let { NativeBridge.updateNodeHealth(it.toString()) }
                // Ignore a stale manual pin that points at a device no longer in the registry
                // (e.g. left over from an old transfer): the owner's pin must name a real node.
                val rawPin = prefs.getString("manual_hub_pin", "").orEmpty()
                val registryDevices = org.json.JSONObject(NativeBridge.homeStateJson()).optJSONArray("devices")
                val pinKnown = rawPin.isNotEmpty() && registryDevices != null &&
                    (0 until registryDevices.length()).any {
                        registryDevices.optJSONObject(it)?.optString("id") == rawPin
                    }
                val manualPin = if (pinKnown) rawPin else ""
                val ranked = NativeBridge.autoRankSuccessors(manualPin)
                val old = prefs.getString("successor_order", "[]")
                if (ranked != old && ranked != "[]") {
                    prefs.edit().putString("successor_order", ranked).apply()
                    DiagLog.event("seniority_ranked", org.json.JSONObject().put("order", ranked))
                    Log.i("nokcam", "Автоматический порядок старшинства обновлён по связности и здоровью узлов")
                }
            } catch (e: Exception) {
                Log.w("nokcam", "Ошибка автоматического ранжирования преемников: ${e.message}")
            }
        }
    }

    @Volatile private var thermalStoppedCamera = false
    @Volatile private var lastThermalAlertMs = 0L
    @Volatile private var lastStorageProbeMs = 0L
    @Volatile private var lastStorageAlertMs = 0L
    @Volatile private var lastQuotaCleanupMs = 0L

    /** Reads system thermal status (API 29+, battery temperature fallback on API 24-28) and throttles load. */
    private fun updateThermalProtection(ctx: Context, pwr: PowerStatus) {
        val level = if (android.os.Build.VERSION.SDK_INT >= android.os.Build.VERSION_CODES.Q) {
            val pm = ctx.getSystemService(Context.POWER_SERVICE) as android.os.PowerManager
            when (pm.currentThermalStatus) {
                android.os.PowerManager.THERMAL_STATUS_NONE,
                android.os.PowerManager.THERMAL_STATUS_LIGHT -> 0
                android.os.PowerManager.THERMAL_STATUS_MODERATE -> 1
                android.os.PowerManager.THERMAL_STATUS_SEVERE -> 2
                else -> 3 // CRITICAL, EMERGENCY, SHUTDOWN
            }
        } else {
            when {
                pwr.tempC >= 48f -> 3
                pwr.tempC >= 43f -> 2
                pwr.tempC >= 39f -> 1
                else -> 0
            }
        }
        cameraController?.thermalThrottleLevel = level.coerceAtMost(2)
        if (level >= 3) {
            if (!thermalStoppedCamera && cameraRunning) {
                thermalStoppedCamera = true
                Log.w("nokcam", "Критический перегрев — приостанавливаем камеру для защиты от выключения")
                stopCamera()
            }
            notifyThermalOnce(ctx, "🌡️ Критический перегрев устройства (${pwr.tempC} °C) — камера временно остановлена, чтобы телефон не выключился.")
        } else if (level == 2) {
            if (thermalStoppedCamera) {
                thermalStoppedCamera = false
                if (org.json.JSONObject(NativeBridge.homeStateJson()).optString("guard") != "off") startCamera()
            }
            // Some OEMs (OxygenOS) report SEVERE from the SoC/skin sensor while the battery is only ~30 °C:
            // throttle quietly unless the battery itself is genuinely warm.
            if (pwr.tempC <= 0f || pwr.tempC >= 38f) {
                notifyThermalOnce(ctx, "🌡️ Сильный нагрев устройства (${pwr.tempC} °C) — снижена частота анализа. Рекомендуется снять чехол или улучшить вентиляцию.")
            }
        } else if (thermalStoppedCamera && level <= 1) {
            thermalStoppedCamera = false
            Log.i("nokcam", "Перегрев спал — возобновляем камеру")
            if (org.json.JSONObject(NativeBridge.homeStateJson()).optString("guard") != "off") startCamera()
            val token = SecretStore(ctx).getToken()
            val ownerId = ctx.getSharedPreferences("nokcam_tg", Context.MODE_PRIVATE).getLong("owner_chat_id", 0L)
            if (token != null && ownerId != 0L) {
                ioExecutor.execute { sendTg(ctx, token, ownerId, "✅ Температура устройства нормализовалась — охрана и запись возобновлены.", tech = true) }
            }
        }
    }

    private fun notifyThermalOnce(ctx: Context, message: String) {
        val now = System.currentTimeMillis()
        if (now - lastThermalAlertMs < 30 * 60_000L) return
        lastThermalAlertMs = now
        val token = SecretStore(ctx).getToken()
        val ownerId = ctx.getSharedPreferences("nokcam_tg", Context.MODE_PRIVATE).getLong("owner_chat_id", 0L)
        if (token != null && ownerId != 0L) ioExecutor.execute { sendTg(ctx, token, ownerId, message, tech = true) }
    }

    private fun enforceStorageQuota(ctx: Context) {
        try {
            val res = org.json.JSONObject(NativeBridge.enforceStorageQuota())
            val removed = res.optInt("removed", 0)
            if (removed > 0) {
                Log.i("nokcam", "Кольцевая очистка памяти: удалено $removed старых файлов, освобождено ${res.optLong("freed_bytes") / 1048576} МБ")
                DiagLog.event(
                    "storage_quota_cleanup",
                    org.json.JSONObject()
                        .put("removed", removed)
                        .put("freed_bytes", res.optLong("freed_bytes"))
                        .put("remaining_bytes", res.optLong("remaining_bytes")),
                )
            }
        } catch (e: Exception) {
            Log.w("nokcam", "Ошибка кольцевой очистки памяти: ${e.message}")
        }
    }

    /** Writes, fsyncs, and reads back a tiny probe file to detect dying SD cards or read-only storage. */
    private fun checkStorageHealth(ctx: Context) {
        try {
            val stat = android.os.StatFs(ctx.filesDir.path)
            var avail = stat.availableBytes
            // Prune old local clips before free space drops near the 500 MB hub/VPS alert threshold.
            if (avail < 1_000L * 1024 * 1024) {
                enforceStorageQuota(ctx)
                avail = android.os.StatFs(ctx.filesDir.path).availableBytes
            }
            if (avail in 1 until 600L * 1024 * 1024) {
                // Quota alone is not enough: other apps or the OS may fill /data. Evict oldest clips (not active ones).
                val videosDir = java.io.File(ctx.filesDir, "events/videos")
                val nowMs = System.currentTimeMillis()
                val candidates = videosDir.listFiles { f -> f.isFile && f.extension == "mp4" && nowMs - f.lastModified() > 5 * 60_000L }
                    ?.sortedBy { it.lastModified() }.orEmpty()
                for (f in candidates) {
                    if (avail >= 400L * 1024 * 1024) break
                    val len = f.length()
                    if (f.delete()) {
                        avail += len
                        DiagLog.event("storage_emergency_evict", org.json.JSONObject().put("freed_bytes", len).put("avail_bytes", avail))
                    }
                }
                Log.w("nokcam", "Мало места на диске — аварийная очистка старых роликов, свободно ${avail / 1048576} МБ")
            }
        } catch (e: Exception) {
            Log.w("nokcam", "Не удалось проверить свободное место на диске: ${e.message}")
        }
        val probe = java.io.File(ctx.filesDir, "events/.storage_probe")
        try {
            val payload = ByteArray(32 * 1024) { (it % 251).toByte() }
            java.io.FileOutputStream(probe).use { out ->
                out.write(payload)
                out.fd.sync()
            }
            val readBack = probe.readBytes()
            if (!readBack.contentEquals(payload)) throw java.io.IOException("probe checksum mismatch")
            probe.delete()
        } catch (e: Exception) {
            Log.e("nokcam", "Сбой накопителя при пробной записи: ${e.javaClass.simpleName}: ${e.message}")
            val now = System.currentTimeMillis()
            if (now - lastStorageAlertMs > 24 * 60 * 60_000L) {
                lastStorageAlertMs = now
                val token = SecretStore(ctx).getToken()
                val ownerId = ctx.getSharedPreferences("nokcam_tg", Context.MODE_PRIVATE).getLong("owner_chat_id", 0L)
                if (token != null && ownerId != 0L) {
                    ioExecutor.execute {
                        sendTg(ctx, token, ownerId, "💾 Ошибка записи на накопитель (${e.javaClass.simpleName}) — возможно, microSD изношена или память перешла в режим «только чтение». Проверьте хранилище.", tech = true)
                    }
                }
            }
        }
    }

    @Volatile private var sirenActive = false

    fun playSiren(durationMs: Long, testQuiet: Boolean) {
        sirenActive = true
        audioController?.playSiren(durationMs, testQuiet)
        if (durationMs > 0 && !testQuiet) {
            mainHandler.postDelayed({ sirenActive = false }, durationMs)
        }
    }

    fun stopSiren() {
        sirenActive = false
        audioController?.stopSiren()
    }

    /** Plays a voice message sent from the app over the LAN/P2P tunnel. */
    fun playRemoteVoice(file: java.io.File) {
        mainHandler.post { audioController?.playVoiceFile(file) }
    }

    private fun initRequired() {
        check(started) { "GuardEngine не инициализирован" }
    }

    @Volatile private var lastCoverRefreshMs = 0L
    @Volatile private var ambientLux = -1f
    @Volatile private var lightSensorRegistered = false
    private var lightSensorListener: android.hardware.SensorEventListener? = null
    @Volatile private var blackSinceMs = 0L
    @Volatile private var lastLensWarnMs = 0L
    @Volatile private var lastWebhookFlushMs = 0L
    @Volatile private var lastCloudHealthMs = 0L

    /** Sends a Telegram message: technical notifications can be sent silently (no sound). */
    private fun sendTg(ctx: Context, token: String, chatId: Long, text: String, tech: Boolean = false): Boolean {
        val silent = tech && ctx.getSharedPreferences("nokcam_tg", Context.MODE_PRIVATE).getBoolean("tech_silent", true)
        if (tech) DiagLog.event("tech_tg", org.json.JSONObject().put("text", text))
        try { NativeBridge.enqueueWebhooks("nokcam", text, if (tech) "normal" else "urgent") } catch (_: Exception) {}
        return NativeBridge.sendTelegramMessage(token, chatId, text, silent)
    }

    /** Lens cover detector (LENS-01): in a lit room the frame must not be completely black. */
    private fun checkLensCover(ctx: Context) {
        if (!lightSensorRegistered) {
            val sm = ctx.getSystemService(Context.SENSOR_SERVICE) as android.hardware.SensorManager
            val sensor = sm.getDefaultSensor(android.hardware.Sensor.TYPE_LIGHT)
            if (sensor == null) {
                ambientLux = -2f // No light sensor — avoid false darkness conclusions.
                lightSensorRegistered = true
            } else {
                val listener = object : android.hardware.SensorEventListener {
                    override fun onSensorChanged(event: android.hardware.SensorEvent?) {
                        if (event != null) ambientLux = event.values[0]
                    }
                    override fun onAccuracyChanged(sensor: android.hardware.Sensor?, accuracy: Int) = Unit
                }
                lightSensorListener = listener
                lightSensorRegistered = true
                try {
                    sm.registerListener(listener, sensor, android.hardware.SensorManager.SENSOR_DELAY_NORMAL)
                } catch (e: IllegalStateException) {
                    // Guard against the 128-listener limit on older firmware: unregister the previous one and retry once.
                    Log.w("nokcam", "Датчик света: повторная регистрация после IllegalStateException: ${e.message}")
                    runCatching { sm.unregisterListener(listener) }
                    try {
                        sm.registerListener(listener, sensor, android.hardware.SensorManager.SENSOR_DELAY_NORMAL)
                    } catch (e2: IllegalStateException) {
                        Log.e("nokcam", "Датчик света недоступен: ${e2.message}")
                        lightSensorRegistered = false
                    }
                }
            }
        }
        if (ambientLux < 20f) {
            blackSinceMs = 0L
            return
        }
        val meanLuma = runCatching { org.json.JSONObject(NativeBridge.statusJson()).optDouble("mean_luma", -1.0) }.getOrDefault(-1.0)
        val lastFrameAt = cameraController?.lastAnalysisAtMs ?: 0L
        val framesFlowing = lastFrameAt > 0L && System.currentTimeMillis() - lastFrameAt < 15_000L
        if (meanLuma < 0.0 || !framesFlowing) {
            // No frames yet or the stream is stalled/rebinding: that is a camera recovery issue, not a covered lens.
            blackSinceMs = 0L
            return
        }
        if (meanLuma in 0.0..3.0) {
            val now = System.currentTimeMillis()
            if (blackSinceMs == 0L) blackSinceMs = now
            if (now - blackSinceMs > 60_000L && now - lastLensWarnMs > 60 * 60_000L) {
                lastLensWarnMs = now
                Log.w("nokcam", "LENS-01: при освещении ${ambientLux} лк камера видит чёрный кадр (luma=$meanLuma) более минуты")
                val token = SecretStore(ctx).getToken()
                val ownerId = ctx.getSharedPreferences("nokcam_tg", Context.MODE_PRIVATE).getLong("owner_chat_id", 0L)
                if (token != null && ownerId != 0L) {
                    ioExecutor.execute {
                        NativeBridge.sendTelegramMessage(
                            token,
                            ownerId,
                            "📷 LENS-01: в помещении светло, но камера видит полную темноту уже больше минуты. Проверьте, не закрыт ли объектив или не сместилась ли камера.",
                            false,
                        )
                    }
                }
                // A paired camera reports the obstructed view issue to the hub with a buffered snapshot.
                val role = ctx.getSharedPreferences(P2pTransport.PREFS, Context.MODE_PRIVATE)
                    .getString("local_role", "Hub")
                if (role == "Camera" && LanCameraClient.isPaired(ctx)) {
                    val frame = cameraController?.saveLatestBufferedFrame()
                    LanCameraClient.sendEvent(ctx, "lens_cover", frame)
                }
            }
        } else {
            blackSinceMs = 0L
        }
    }

    internal fun requestStandbyCovers(ctx: Context) {
        val devices = org.json.JSONObject(NativeBridge.homeStateJson()).optJSONArray("devices") ?: return
        val secret = LanHubServer.sharedSecret
        for (i in 0 until devices.length()) {
            val d = devices.optJSONObject(i) ?: continue
            if (d.optString("role") == "Console" || !d.optBoolean("online", false)) continue
            runCatching { LanCameraClient.callCamera(ctx, d, "/remote/cover", org.json.JSONObject(), secret) }
                .onFailure { Log.w("nokcam", "Не удалось запросить обложку камеры ${d.optString("id")}: ${it.message}") }
        }
    }

    private fun tickCoreAndTelegram() {
        val ctx = appContext ?: return
        // Advance the 60 s countdown in the core using wall-clock time + sync settings into the wrapper.
        try {
            val state = org.json.JSONObject(NativeBridge.homeStateJson())
            val settings = state.optJSONObject("settings")
            val guardMode = state.optString("guard", "off")
            // Keep the flag for BootReceiver/GuardWatchdog fresh: guard may have been armed via
            // armNow(), /remote/guard, or Telegram without the Activity's onResume() being called.
            ctx.getSharedPreferences("nokcam", Context.MODE_PRIVATE)
                .edit().putBoolean("guard_armed", guardMode != "off").apply()
            GuardFlags.setArmed(ctx, guardMode != "off")
            // Permission readiness: force a check on every arming, then re-verify every 30 minutes.
            val armedNow = guardMode != "off"
            if (guardMode != lastGuardModeForReadiness) {
                if (armedNow) evaluateGuardReadiness(ctx, force = true, armed = true)
                lastGuardModeForReadiness = guardMode
            }
            evaluateGuardReadiness(ctx, force = false, armed = armedNow)
            if (settings != null) {
                cameraController?.recordAudioEnabled = settings.optBoolean("record_audio", false)
                recordAudioWanted = settings.optBoolean("record_audio", false)
                cameraController?.flashInDark = settings.optBoolean("flash_in_dark", false)
                cameraController?.eventClipSecs = settings.optLong("event_clip_secs", 15L)
                NativeBridge.setRecordingState(
                    cameraController?.isRecording() == true,
                    cameraController?.recordingStartedAtMs() ?: 0L,
                )
                cameraController?.torchDurationMs = settings.optJSONObject("night_config")?.optLong("torch_duration_ms", 7_000L) ?: 7_000L
            }
            // Auto-resume the camera after reboot or process restart without opening the UI.
            cameraController?.setRingBufferEnabled(guardMode != "off")
            val pwr = readPowerStatusCached()
            updateLowBatterySleep(ctx, pwr, guardMode)
            // Keep collective perimeter health up to date in the core registry (shared via /ping and VPS sync).
            if (System.currentTimeMillis() % 15_000L < 2_100L) {
                val localId = ctx.getSharedPreferences(P2pTransport.PREFS, Context.MODE_PRIVATE)
                    .getString("device_id", "").orEmpty()
                NativeBridge.updateLocalHealth(
                    localId, pwr.levelPct, pwr.plugged, pwr.insufficient,
                    currentNetworkType(ctx), guardMode != "off", cameraRunning || !hasCameraPermission(),
                )
            }
            updateThermalProtection(ctx, pwr)
            val nowWallMs = System.currentTimeMillis()
            if (nowWallMs - lastQuotaCleanupMs > 2 * 60_000L) {
                lastQuotaCleanupMs = nowWallMs
                ioExecutor.execute {
                    enforceStorageQuota(ctx)
                    val free = android.os.StatFs(ctx.filesDir.path).availableBytes
                    if (free < 1_000L * 1024 * 1024) checkStorageHealth(ctx)
                }
            } else if (nowWallMs - lastStorageProbeMs > 6 * 60 * 60_000L) {
                lastStorageProbeMs = nowWallMs
                ioExecutor.execute { checkStorageHealth(ctx) }
            }
            val pwrText = when {
                !pwr.hasBattery -> "Внешнее питание · без аккумулятора"
                pwr.insufficient -> "⚠️ Кабель не справляется: ${pwr.levelPct} %"
                pwr.plugged -> "На зарядке · ${pwr.levelPct} %"
                else -> "От батареи · ${pwr.levelPct} %"
            }
            NativeBridge.setPowerState(
                org.json.JSONObject()
                    .put("text", pwrText)
                    .put("level", pwr.levelPct)
                    .put("plugged", pwr.plugged)
                    .put("insufficient", pwr.insufficient)
                    .toString(),
            )
            NativeBridge.setLocalModel(DeviceCapabilities.friendlyModelName(), DeviceCapabilities.freeStorageMb())
            // If the core triggered emergency recording on an unanswered alert timeout — start it in the wrapper.
            val activeAlerts = state.optJSONArray("active_alerts")
            var hasEmergencyAlert = false
            if (activeAlerts != null) {
                for (i in 0 until activeAlerts.length()) {
                    val a = activeAlerts.optJSONObject(i) ?: continue
                    if (a.optBoolean("emergency_recording")) {
                        hasEmergencyAlert = true
                        val id = a.optString("id")
                        if (id.isNotEmpty()) mainHandler.post { startEmergencyRecording(id) }
                        if (a.optString("status") == "confirmed" &&
                            ctx.getSharedPreferences(P2pTransport.PREFS, Context.MODE_PRIVATE).getString("local_role", "Hub") == "Hub"
                        ) {
                            triggerSiteEmergency(ctx, id, "confirmed_intrusion")
                        }
                    }
                }
            }
            // When emergency alerts are closed (from UI or Telegram), exit 60-second mode back to the ring buffer.
            if (!hasEmergencyAlert && cameraController?.isEmergencyRecording() == true) {
                cameraController?.setEmergencyRecording(false)
            }
            // Camera lifecycle: a device only holds the camera while guarding, streaming, showing
            // live preview, recording an emergency clip, or serving a fresh hub request.
            // A disarmed device stays reachable (GuardService + P2P + HTTP) with the camera asleep.
            val sessionsActive = liveSessionActive || WebRtcSession.isOutgoingActive() || H264StreamSession.active
            val cameraNeeded = guardMode != "off" || hasEmergencyAlert || sessionsActive ||
                isHomePreviewNeeded() || recentRemoteCameraUse() ||
                cameraController?.isEmergencyRecording() == true
            if (cameraNeeded && !cameraRunning && !lowBatterySleep && !thermalStoppedCamera && hasCameraPermission()) {
                mainHandler.post { startCamera() }
            } else if (!cameraNeeded && cameraRunning) {
                mainHandler.post { stopCamera() }
            }
            val micGranted = androidx.core.content.ContextCompat.checkSelfPermission(
                ctx, android.Manifest.permission.RECORD_AUDIO,
            ) == android.content.pm.PackageManager.PERMISSION_GRANTED
            val needHearing = guardMode == "armed" && micGranted && settings?.optBoolean("night_hearing", false) == true
            if (needHearing) soundMonitor.start() else soundMonitor.stop()
            if (guardMode == "armed") motionMonitor?.start() else motionMonitor?.stop()
            if (guardMode == "armed" && cameraRunning) checkLensCover(ctx)
            // Camera stall watchdog (spec, sec. 5.10 CAM-01): no frames for > 12 s while armed.
            // During a WebRTC or H.264 stream, a second CameraX session may pause ImageAnalysis —
            // the stream itself already proves the camera sensor is working, so leave auto-switching alone.
            if (guardMode == "armed" && cameraRunning && !WebRtcSession.isOutgoingActive() && !H264StreamSession.active) {
                val now = System.currentTimeMillis()
                val lastFrame = cameraController?.lastAnalysisAtMs ?: 0L
                // Reset the error counter only after 10 s of stable operation, not on the first frames before a HAL REJECT.
                if (lastFrame > 0L && now - lastFrame < 3_000L && now - cameraStartedAtMs > 10_000L) cameraStallCount = 0
                // If the HAL rejected opening the camera at startup (REJECT), there are no frames at all (lastFrame == 0).
                val noFramesEver = lastFrame == 0L && cameraStartedAtMs > 0L && now - cameraStartedAtMs > 15_000L
                val stalled = lastFrame > 0L && now - lastFrame > 12_000L
                // CAM-01 escalation: a HAL wedged with stream_config_error on every start is not healed
                // by stop/start cycles or lens switches (observed on the A3 soak stand after forced Doze:
                // the loop only clears on a process restart). Detect the persistent loop and tear the
                // whole CameraX provider down in-process instead — at most once every 15 minutes.
                val errNow = cameraController?.lastCameraErrorCode
                if (errNow == "stream_config_error" && noFramesEver) {
                    if (configErrorLoopSinceMs == 0L) configErrorLoopSinceMs = cameraStartedAtMs
                    val loopForMs = now - configErrorLoopSinceMs
                    if (loopForMs > 3 * 60_000L && now - lastProviderReinitAtMs > 15 * 60_000L) {
                        lastProviderReinitAtMs = now
                        configErrorLoopSinceMs = 0L
                        cameraStallCount = 0
                        Log.w("nokcam", "CAM-01: stream_config_error loop persisted for ${loopForMs / 1000}s — full CameraX provider reinit")
                        DiagLog.event("camera_provider_reinit", org.json.JSONObject().put("loop_for_ms", loopForMs))
                        cameraController?.reinitProvider { ok ->
                            if (ok) {
                                stopCamera()
                                startCamera()
                            }
                        }
                    }
                } else if (errNow != "stream_config_error") {
                    configErrorLoopSinceMs = 0L
                }
                if (noFramesEver || stalled) {
                    // If the viewfinder was unbound to save power — rebind it: on some HALs this restores frames.
                    if (cameraController?.isPreviewBound() == false) {
                        Log.w("nokcam", "CAM-01: возвращаем Preview в сессию перед перезапуском")
                        cameraController?.forcePreviewForRecovery()
                    }
                    cameraStallCount++
                    cameraController?.lastAnalysisAtMs = now
                    cameraStartedAtMs = now
                    if (cameraController?.lastCameraErrorCode == "camera_disabled") {
                        // OEM background-camera policy already closed the device; force-stopping/reopening
                        // in a tight loop only guarantees another rejection. Let the backoff retry quietly.
                        Log.w("nokcam", "CAM-01: камера заблокирована политикой системы — ждём фоновый повтор без stop/start")
                    } else if (cameraStallCount <= 2) {
                        Log.w("nokcam", "CAM-01: камера не выдаёт кадры (${if (noFramesEver) "нет первого кадра" else "поток завис"}) — перезапуск потока (#$cameraStallCount)")
                        stopCamera()
                        startCamera()
                    } else {
                        cameraStallCount = 0
                        val cams = cameraController?.listCameras().orEmpty()
                        // Do not cycle lenses in a loop: switch at most once every 15 minutes.
                        // Switching lenses only helps a stalled/config-broken stream — never a system policy block
                        // (camera_disabled / in_use), where the second lens is usually blocked too.
                        val errCode = cameraController?.lastCameraErrorCode
                        val canSwitchLens = errCode == null || errCode == "stream_config_error" || errCode == "recoverable_error"
                        if (canSwitchLens && cams.size > 1 && now - lastLensSwitchAtMs > 15 * 60_000L) {
                            lastLensSwitchAtMs = now
                            Log.w("nokcam", "CAM-01: перезапуск не помог — переключаемся на вторую камеру")
                            val cur = cameraController?.selectedCameraId
                            val next = cams.firstOrNull { it.id != cur } ?: cams.first()
                            switchCamera(next.id)
                        } else if (!cameraStallNotified) {
                            cameraStallNotified = true
                            val tk = SecretStore(ctx).getToken()
                            val owner = ctx.getSharedPreferences("nokcam_tg", Context.MODE_PRIVATE).getLong("owner_chat_id", 0L)
                            if (tk != null && owner != 0L) {
                                ioExecutor.execute {
                                    sendTg(ctx, tk, owner, "📷 Камера временно не выдаёт кадры (возможно, система ограничила фоновый доступ). Откройте nokcam на этом устройстве один раз — работа восстановится автоматически.", tech = true)
                                }
                            }
                        }
                    }
                } else if (lastFrame > 0L && now - lastFrame < 3_000L && now - cameraStartedAtMs > 60_000L) {
                    // Full reset of counters and the notification flag only after a minute of stable capture.
                    cameraStallNotified = false
                }
            }
            if (System.currentTimeMillis() - lastClockCheckAt > 10 * 60_000L) {
                lastClockCheckAt = System.currentTimeMillis()
                ioExecutor.execute { checkClockSkew(ctx) }
            }
            // Maintain the serverless P2P channel: poll iroh status only in the background
            // so a synchronous JNI call never blocks the main UI and capture thread.
            // The head node coordinator with registered cameras stays alive even when disarmed;
            // otherwise cameras lose contact with the hub while its own camera is idle.
            val hasCameras = state.optJSONArray("devices")?.let { arr ->
                (0 until arr.length()).any { arr.optJSONObject(it)?.optString("role") != "Console" }
            } == true
            if ((guardMode == "armed" || LanCameraClient.isPaired(ctx) || hasCameras) && p2pCheckRunning.compareAndSet(false, true)) {
                val paired = LanCameraClient.isPaired(ctx)
                ioExecutor.execute {
                    try {
                        if (!P2pTransport.status().optBoolean("running")) {
                            if (hasCameras && !paired) {
                                P2pTransport.ensureHub(ctx)
                                announceHubPresence(ctx)
                            }
                            if (paired) P2pTransport.restoreIfNeeded(ctx)
                        } else if (hasCameras && !paired) {
                            // Announce to cameras once a minute: if the hub's P2P key changed,
                            // cameras receive the new hub_p2p without manual re-pairing.
                            val now = System.currentTimeMillis()
                            if (now - lastHubAnnounceAtMs > 60_000L) {
                                lastHubAnnounceAtMs = now
                                announceHubPresence(ctx)
                            }
                        }
                    } catch (e: Exception) {
                        Log.w("nokcam", "Ошибка фоновой проверки P2P-канала", e)
                    } finally {
                        p2pCheckRunning.set(false)
                    }
                }
            }
            // Check hub liveness every 10 s for chain failover.
            if (LanCameraClient.isPaired(ctx) && System.currentTimeMillis() % 10_000L < 2_100L) {
                ioExecutor.execute {
                    val pingOk = LanCameraClient.pingHub(ctx)
                    // If the hub has been silent for >45 s and this node is next in line — take over as head.
                    // But only if our own network has been stable for >=30 s and we have internet access:
                    // otherwise a Wi-Fi <-> 4G switch or our own WAN loss would spawn a false hub.
                    val now = System.currentTimeMillis()
                    val prefs = ctx.getSharedPreferences(P2pTransport.PREFS, Context.MODE_PRIVATE)
                    val lastSeen = prefs.getLong("hub_last_seen_ms", 0L)
                    val networkStable = now - lastNetworkChangeAtMs > 30_000L
                    if (!pingOk && lastSeen > 0L && now - lastSeen > 45_000L && !H264StreamSession.active) {
                        // Before declaring the hub dead, try to rediscover it on the local Wi-Fi via NSD:
                        // a restarted P2P tunnel must not split-brain two nodes sitting on the same LAN.
                        if (isOnWifi(ctx) && LanCameraClient.rediscoverHubOnLan(ctx)) {
                            Log.i("nokcam", "P2P до хаба молчал, но хаб найден в локальной Wi-Fi — остаёмся камерой")
                            return@execute
                        }
                        val hasLan = isOnWifi(ctx) || HotspotManager.currentNetwork != null
                        if (!networkStable || (!hasLan && !EmergencyCellular.hasInternet(ctx))) {
                            Log.i("nokcam", "Хаб молчит >45 с, но локальная сеть и интернет недоступны — откладываем смену роли")
                            return@execute
                        }
                        val localId = prefs.getString("device_id", "").orEmpty().orEmpty()
                        // Check whether any predecessors in the queue are alive so the cascade can move further down.
                        val reachable = org.json.JSONArray()
                        val orderJson = org.json.JSONObject(NativeBridge.getHubSyncJson()).optJSONArray("successor_order")
                        val dir = org.json.JSONArray(prefs.getString("peer_directory", "[]") ?: "[]")
                        val hubSecret = SecretStore(ctx).getSecret("hub_shared_secret")
                        if (orderJson != null && !hubSecret.isNullOrEmpty()) {
                            for (j in 0 until orderJson.length()) {
                                val candId = orderJson.optString(j)
                                if (candId == localId) break
                                for (k in 0 until dir.length()) {
                                    val peer = dir.optJSONObject(k) ?: continue
                                    if (peer.optString("id") == candId &&
                                        LanCameraClient.callCamera(ctx, peer, "/ping", org.json.JSONObject(), hubSecret).optBoolean("ok")
                                    ) {
                                        reachable.put(candId)
                                        break
                                    }
                                }
                            }
                        }
                        if (reachable.length() == 0 && localId.isNotEmpty()) {
                            // All predecessors are silent — the current node is the first reachable in the queue.
                            reachable.put(localId)
                        }
                        if (localId.isNotEmpty() && NativeBridge.checkHubFailover(localId, reachable.toString(), now)) {
                            Log.w("nokcam", "Хаб молчит >45 с — этот узел принимает роль головного устройства")
                            onBecameHub(ctx, keepClientTunnel = true)
                        }
                    }
                }
            }
            // Hub camera watchdog: warn if a camera has been silent for >5 minutes, and report when it recovers.
            if (guardMode == "armed" && ctx.getSharedPreferences(P2pTransport.PREFS, Context.MODE_PRIVATE).getString("local_role", "Hub") == "Hub" && System.currentTimeMillis() % 60_000L < 2_100L) {
                ioExecutor.execute {
                    try {
                        val res = org.json.JSONObject(NativeBridge.checkCameraWatchdog(System.currentTimeMillis(), 5 * 60_000L))
                        val off = res.optJSONArray("offline")
                        val rec = res.optJSONArray("recovered")
                        if ((off != null && off.length() > 0) || (rec != null && rec.length() > 0)) {
                            val tk = SecretStore(ctx).getToken()
                            val owner = ctx.getSharedPreferences("nokcam_tg", Context.MODE_PRIVATE).getLong("owner_chat_id", 0L)
                            if (tk != null && owner != 0L) {
                                val parts = mutableListOf<String>()
                                if (off != null && off.length() > 0) {
                                    parts.add("⚠️ Камера не выходит на связь более 5 минут: ${(0 until off.length()).joinToString { off.getString(it) }}")
                                }
                                if (rec != null && rec.length() > 0) {
                                    parts.add("✅ Камера снова на связи: ${(0 until rec.length()).joinToString { rec.getString(it) }}")
                                }
                                sendTg(ctx, tk, owner, parts.joinToString("\n"), tech = true)
                            }
                        }
                    } catch (e: Exception) {
                        Log.w("nokcam", "Ошибка сторожа камер: ${e.message}", e)
                    }
                }
            }
            // Standby tile cover snapshot every 5 minutes while armed (not written to the event feed).
            if (guardMode == "armed" && System.currentTimeMillis() - lastCoverRefreshMs > 5 * 60_000L) {
                lastCoverRefreshMs = System.currentTimeMillis()
                ioExecutor.execute { requestStandbyCovers(ctx) }
            }
            // Flush backup copies to NAS / WebDAV / SMB / S3 every 15 s (spec, sec. 5.6).
            if (System.currentTimeMillis() % 15_000L < 2_100L) {
                val pending = org.json.JSONObject(NativeBridge.listBackupTargets()).optLong("pending_bytes", 0L)
                if (pending > 0L) ioExecutor.execute { NativeBridge.processBackupQueue(isOnWifi(ctx), 3) }
            }
        } catch (e: Exception) {
            Log.w("nokcam", "Ошибка синхронизации состояния ядра", e)
        }

        // VPS hub health sync and senior-node failover run independently of Telegram configuration.
        val isLocalHub = ctx.getSharedPreferences(P2pTransport.PREFS, Context.MODE_PRIVATE)
            .getString("local_role", "Hub") == "Hub"
        val hasVps = SecretStore(ctx).getSecret("vps_host")?.isNotBlank() == true
        if (isLocalHub && (hasVps || isVpsHubActive(ctx) || isVpsFailedOver(ctx))) {
            vpsSyncExecutor.execute { syncVpsHub(ctx) }
        }
        syncOwnerProfile(ctx)
        // Webhook queue and cloud pool health check (every 15 minutes).
        if (System.currentTimeMillis() - lastWebhookFlushMs > 15_000L) {
            lastWebhookFlushMs = System.currentTimeMillis()
            ioExecutor.execute {
                try {
                    NativeBridge.processWebhooks(4)
                    if (System.currentTimeMillis() - lastCloudHealthMs > 15 * 60_000L) {
                        lastCloudHealthMs = System.currentTimeMillis()
                        val alerts = org.json.JSONObject(NativeBridge.checkBackupHealth()).optJSONArray("alerts")
                        val tk = SecretStore(ctx).getToken()
                        val owner = ctx.getSharedPreferences("nokcam_tg", Context.MODE_PRIVATE).getLong("owner_chat_id", 0L)
                        if (alerts != null && alerts.length() > 0 && tk != null && owner != 0L) {
                            for (i in 0 until alerts.length()) {
                                val msg = alerts.optJSONObject(i)?.optString("message") ?: continue
                                sendTg(ctx, tk, owner, "☁️ $msg", tech = true)
                            }
                        }
                    }
                } catch (e: Exception) {
                    Log.w("nokcam", "Ошибка фоновой обработки вебхуков/облаков: ${e.message}")
                }
            }
        }

        val token = SecretStore(ctx).getToken()
        val prefs = ctx.getSharedPreferences("nokcam_tg", Context.MODE_PRIVATE)
        val ownerId = prefs.getLong("owner_chat_id", 0L)
        val isHub = ctx.getSharedPreferences(P2pTransport.PREFS, Context.MODE_PRIVATE)
            .getString("local_role", "Hub") == "Hub"
        if (token == null) {
            // Without Telegram the device is still "online" if it has internet or a live P2P tunnel to the hub.
            val linked = EmergencyCellular.hasInternet(ctx) || P2pTransport.clientStatus().optBoolean("running")
            NativeBridge.setConnectionState(linked, readUnsentAlerts(ctx).size)
            return
        }
        val offset = prefs.getLong("update_offset", 0L)
        if (System.currentTimeMillis() < fatalTgUntil) {
            NativeBridge.setConnectionState(false, readUnsentAlerts(ctx).size)
            return
        }

        if (!tgPollInFlight.compareAndSet(false, true)) return
        ioExecutor.execute {
            try {
                ensureTelegramIp()
                if (ownerId != 0L) {
                    val pending = peekUnsentAlert(ctx)
                    if (pending != null) {
                        val state = org.json.JSONObject(NativeBridge.homeStateJson())
                        val place = state.optString("place_name", "Камера")
                        val zone = ctx.getSharedPreferences(P2pTransport.PREFS, Context.MODE_PRIVATE)
                            .getString("local_zone", "").orEmpty()
                        val zonePrefix = if (zone.isNotBlank() && zone != "Основная") "$zone · " else ""
                        val activeArr = state.optJSONArray("active_alerts")
                        val alertKind = (0 until (activeArr?.length() ?: 0))
                            .firstNotNullOfOrNull { i -> activeArr?.optJSONObject(i)?.takeIf { it.optString("id") == pending.id } }
                            ?.optString("kind", "motion") ?: "motion"
                        var caption = "🚨 Движение · $zonePrefix$place"
                        when (alertKind) {
                            "tamper_impact" -> caption = "📱 Устройство ударили · $zonePrefix$place — аварийная запись на камерах объекта"
                            "tamper_freefall" -> caption = "⚠️ Устройство падает · $zonePrefix$place — аварийная запись на камерах объекта"
                            "tamper_moved" -> caption = "🔧 Устройство перемещено · $zonePrefix$place"
                        }
                        // B8: run 1 in 3 event frames through local AI; on error/timeout, send a normal loud alert.
                        if (isAiFilterEnabled(ctx)) {
                            aiEventCounter++
                            if (aiEventCounter % 3 == 1) {
                                val frameFile = listOf(pending.path, pending.thumb).firstOrNull { it.isNotBlank() && java.io.File(it).isFile }
                                if (frameFile != null) {
                                    val ai = AiEventClassifier.classifyJpeg(ctx, java.io.File(frameFile).readBytes())
                                    Log.i("nokcam", "ИИ-фильтр: ${ai.label} (${(ai.confidence * 100).toInt()} %, ${ai.latencyMs} мс)")
                                    when (ai.kind) {
                                        AiEventClassifier.Kind.PERSON -> caption = "🚨 Человек · $zonePrefix$place"
                                        AiEventClassifier.Kind.PET -> {
                                            val ruName = if (ai.label == "cat") "кошка" else "собака"
                                            caption = "🐾 Питомец ($ruName, ${(ai.confidence * 100).toInt()} %) · $zonePrefix$place"
                                        }
                                        else -> Unit // uncertain/other/unknown — keep the regular alert
                                    }
                                }
                            }
                        }
                        val sent = NativeBridge.sendTelegramAlert(token, ownerId, pending.id, caption, pending.thumb, pending.path)
                        if (sent) {
                            Log.i("nokcam", "Тревога ${pending.id} отправлена в Telegram")
                            removeUnsentAlert(ctx, pending.id)
                        } else {
                            Log.w("nokcam", "Не удалось отправить тревогу ${pending.id} в Telegram — остаётся в очереди")
                            noteOutageStart(ctx)
                        }
                    }
                }
            } catch (e: Exception) {
                Log.w("nokcam", "Ошибка отправки очереди тревог в Telegram", e)
            }
        }
        tgExecutor.execute {
            try {
                // Re-check the role right before polling: the node may have stepped down while the task waited in the queue.
                val stillHub = ctx.getSharedPreferences(P2pTransport.PREFS, Context.MODE_PRIVATE)
                    .getString("local_role", "Hub") == "Hub"
                if (!isHub || !stillHub) {
                    // On a paired camera, "online" means a live link to the head node (P2P/LAN),
                    // not Telegram API reachability. A standalone camera with no hub checks for internet.
                    val lanPrefs = ctx.getSharedPreferences(P2pTransport.PREFS, Context.MODE_PRIVATE)
                    val linked = if (LanCameraClient.isPaired(ctx)) {
                        System.currentTimeMillis() - lanPrefs.getLong("hub_last_seen_ms", 0L) < 30_000L
                    } else {
                        EmergencyCellular.hasInternet(ctx)
                    }
                    NativeBridge.setConnectionState(linked, readUnsentAlerts(ctx).size)
                    return@execute
                }

                // While a VPS head node owns the Telegram bot, only the VPS polls getUpdates (avoids 409 Conflict).
                if (isVpsHubActive(ctx)) {
                    return@execute
                }

                val response = org.json.JSONObject(NativeBridge.pollTelegram(token, ownerId, offset))
                if (!response.optBoolean("ok")) {
                    noteOutageStart(ctx)
                    val errText = response.optString("error", "неизвестная ошибка")
                    if (errText.contains("409")) {
                        // Another node is still finishing getUpdates after a role change — pause briefly instead of racing requests.
                        fatalTgUntil = System.currentTimeMillis() + 5_000L
                        Log.w("nokcam", "Telegram 409 Conflict при смене хаба — пауза опроса на 5 с")
                    } else if (response.optBoolean("fatal")) {
                        // Revoked token or blocked bot: do not hammer every 2 s, retry after a minute.
                        fatalTgUntil = System.currentTimeMillis() + 60_000L
                        Log.w("nokcam", "Фатальная ошибка Telegram — повтор опроса через 60 с")
                    }
                    lastTgError = errText
                    Log.w("nokcam", "Опрос Telegram не удался: $lastTgError")
                } else {
                    lastTgOkAt = System.currentTimeMillis()
                    lastTgError = null
                }
                NativeBridge.setConnectionState(lastTgError == null, readUnsentAlerts(ctx).size)
                if (response.optBoolean("ok")) {
                    // Menu version: 2 adds the /guard command (per-camera guard panel).
                    if (prefs.getInt("bot_menu_version", 0) < 2) {
                        try {
                            val menuRes = org.json.JSONObject(NativeBridge.configureTelegramMenu(token))
                            if (menuRes.optBoolean("ok")) {
                                prefs.edit().putInt("bot_menu_version", 2).apply()
                                Log.i("nokcam", "Меню команд Telegram-бота обновлено (v2)")
                            } else {
                                Log.w("nokcam", "Не удалось настроить меню бота: ${menuRes.optString("error")}")
                            }
                        } catch (e: Exception) {
                            Log.w("nokcam", "Ошибка настройки меню Telegram-бота", e)
                        }
                    }
                    val newOwner = response.optLong("owner_chat_id", ownerId)
                    val nextOffset = response.optLong("next_offset", offset)
                    prefs.edit()
                        .putLong("owner_chat_id", newOwner)
                        .putLong("update_offset", nextOffset)
                        .apply()
                    if (newOwner != 0L) {
                        notifyOutageRecovered(ctx, token, newOwner)
                        maybeSendReports(ctx, token, newOwner)
                    }
                    maybeCheckAppUpdate(ctx)
                    val actions = response.optJSONArray("actions")
                    if (actions != null) {
                        for (i in 0 until actions.length()) {
                            val action = actions.optJSONObject(i) ?: continue
                            val emergencyId = action.optString("emergency")
                            if (emergencyId.isNotEmpty()) {
                                mainHandler.post { startEmergencyRecording(emergencyId) }
                            }
                            val dismissPeer = action.optString("dismiss_peer")
                            if (dismissPeer.isNotEmpty()) {
                                val devices = org.json.JSONObject(NativeBridge.homeStateJson()).optJSONArray("devices")
                                val targetDev = devices?.let { arr ->
                                    (0 until arr.length()).mapNotNull { arr.optJSONObject(it) }
                                        .firstOrNull { it.optString("id") == dismissPeer }
                                }
                                if (targetDev != null) {
                                    LanCameraClient.callCamera(
                                        ctx, targetDev, "/remote/dismiss_alert",
                                        org.json.JSONObject(), LanHubServer.sharedSecret,
                                    )
                                }
                            }
                            if (action.optBoolean("guard_sync")) {
                                val st = org.json.JSONObject(NativeBridge.homeStateJson()).optString("guard", "off")
                                ctx.getSharedPreferences("nokcam", Context.MODE_PRIVATE)
                                    .edit().putBoolean("guard_armed", st != "off").apply()
                                GuardFlags.setArmed(ctx, st != "off")
                                if (st != "off") GuardService.start(ctx)
                                if (action.optBoolean("broadcast")) {
                                    setGuardEverywhere(ctx, action.optBoolean("arm", st != "off"), 0)
                                }
                            }
                            val deviceGuard = action.optJSONObject("device_guard")
                            if (deviceGuard != null) {
                                val devId = deviceGuard.optString("device_id")
                                val devArmed = deviceGuard.optBoolean("armed", true)
                                val devices = org.json.JSONObject(NativeBridge.homeStateJson()).optJSONArray("devices")
                                val targetDev = devices?.let { arr ->
                                    (0 until arr.length()).mapNotNull { arr.optJSONObject(it) }
                                        .firstOrNull { it.optString("id") == devId }
                                }
                                if (targetDev != null) {
                                    // Mark the owner's per-camera choice upfront so the camera's /ping
                                    // is not treated as an unauthorized disarm.
                                    NativeBridge.setPeerManualGuard(devId, devArmed)
                                    val r = LanCameraClient.callCamera(
                                        ctx, targetDev, "/remote/guard",
                                        org.json.JSONObject().put("armed", devArmed), LanHubServer.sharedSecret,
                                    )
                                    if (r.optBoolean("ok")) {
                                        NativeBridge.notePeerGuard(devId, devArmed, System.currentTimeMillis())
                                    }
                                    val mid = deviceGuard.optLong("message_id", 0L)
                                    if (mid > 0L) {
                                        NativeBridge.editTelegramGuardPanel(token, deviceGuard.optLong("chat_id", 0L), mid)
                                    }
                                }
                            }
                            val localGuard = action.optJSONObject("local_guard")
                            if (localGuard != null) {
                                val armLocal = localGuard.optBoolean("arm", true)
                                if (armLocal) {
                                    NativeBridge.armNowWithReason("owner_telegram")
                                    startCamera()
                                } else {
                                    cancelPendingLocalArm()
                                    NativeBridge.disarmWithReason("owner_telegram")
                                }
                                ctx.getSharedPreferences("nokcam", Context.MODE_PRIVATE)
                                    .edit().putBoolean("guard_armed", armLocal).apply()
                                GuardFlags.setArmed(ctx, armLocal)
                                val mid = localGuard.optLong("message_id", 0L)
                                if (mid > 0L) {
                                    NativeBridge.editTelegramGuardPanel(token, localGuard.optLong("chat_id", 0L), mid)
                                }
                            }
                            when (action.optString("siren")) {
                                "start" -> mainHandler.post { playSiren(30_000L, testQuiet = false) }
                                "stop" -> mainHandler.post { stopSiren() }
                            }
                            val snapshotChat = action.optLong("snapshot", 0L)
                            if (snapshotChat != 0L) {
                                val isLive = action.optBoolean("live", false)
                                if (isLive) {
                                    val clip = captureLiveClipCopy()
                                    if (clip != null) {
                                        val place = try { org.json.JSONObject(NativeBridge.homeStateJson()).optString("place_name") } catch (_: Exception) { "Камера" }
                                        NativeBridge.sendTelegramVideo(token, snapshotChat, "🎥 Вживую · $place · последние секунды", clip.absolutePath)
                                        clip.delete()
                                    } else {
                                        mainHandler.post {
                                            takeManualSnapshot { file ->
                                                ioExecutor.execute {
                                                    val place = try { org.json.JSONObject(NativeBridge.homeStateJson()).optString("place_name") } catch (_: Exception) { "Камера" }
                                                    Thread.sleep(300)
                                                    NativeBridge.sendTelegramPhoto(token, snapshotChat, "🎥 Вживую · $place\nЗапись видео сейчас не велась — свежий снимок.", file.absolutePath)
                                                }
                                            }
                                        }
                                    }
                                } else {
                                    mainHandler.post {
                                        takeManualSnapshot { file ->
                                            ioExecutor.execute {
                                                val place = try { org.json.JSONObject(NativeBridge.homeStateJson()).optString("place_name") } catch (_: Exception) { "Камера" }
                                                Thread.sleep(300)
                                                NativeBridge.sendTelegramPhoto(token, snapshotChat, "📸 Снимок · $place", file.absolutePath)
                                            }
                                        }
                                    }
                                }
                            }
                            val voiceId = action.optString("voice")
                            if (voiceId.isNotEmpty()) {
                                val path = NativeBridge.downloadTelegramVoice(token, voiceId, ctx.cacheDir.absolutePath)
                                if (path != null) {
                                    mainHandler.post { audioController?.playVoiceFile(java.io.File(path)) }
                                } else {
                                    Log.w("nokcam", "Не удалось скачать голосовое сообщение из Telegram")
                                }
                            }
                            val remoteCmd = action.optJSONObject("remote_cmd")
                            if (remoteCmd != null) {
                                handleTelegramRemoteCommand(ctx, token, remoteCmd)
                            }
                            val liveTunnel = action.optJSONObject("live_tunnel")
                            if (liveTunnel != null) {
                                openTelegramLiveTunnel(ctx, token, liveTunnel)
                            }
                            if (action.optBoolean("local_switch_camera")) {
                                val cameras = listCameras()
                                val currentId = selectedCameraId()
                                val next = cameras.firstOrNull { it.id != currentId } ?: cameras.firstOrNull()
                                if (next != null) switchCamera(next.id)
                            }
                        }
                    }
                }
            } catch (e: Exception) {
                Log.w("nokcam", "Сбой фонового опроса Telegram", e)
            } finally {
                tgPollInFlight.set(false)
            }
        }
    }

    @Volatile private var lastAutoVideoSentAtMs = 0L

    /** Starts a temporary HTTPS tunnel without registration and sends a live view button to Telegram (B17). */
    private fun openTelegramLiveTunnel(ctx: Context, token: String, cmd: org.json.JSONObject) {
        val target = cmd.optString("target", "hub")
        val chatId = cmd.optLong("chat_id", 0L)
        if (chatId == 0L) return
        // Safety check: the tunnel must not point to a dead local port.
        if (!LanHubServer.isRunning()) {
            Log.w("nokcam", "Локальный сервер хаба не слушал порт перед открытием туннеля — перезапускаем")
            LanHubServer.start(ctx)
        }
        val publicBase = LiveTunnel.start(LanHubServer.PORT)
        if (publicBase == null) {
            // Tunnel service unavailable — fall back cleanly to a live 15-second clip.
            NativeBridge.sendTelegramMessage(token, chatId, "Временный туннель сейчас недоступен — присылаю живой видеофрагмент.", false)
            if (target == "hub") {
                val clip = captureLiveClipCopy()
                if (clip != null) {
                    NativeBridge.sendTelegramVideo(token, chatId, "🎥 Вживую · последние секунды", clip.absolutePath)
                    clip.delete()
                }
            } else {
                val devices = org.json.JSONObject(NativeBridge.homeStateJson()).optJSONArray("devices")
                val dev = devices?.let { arr ->
                    (0 until arr.length()).mapNotNull { arr.optJSONObject(it) }.firstOrNull { it.optString("id") == target }
                }
                if (dev != null) {
                    LanCameraClient.callCamera(ctx, dev, "/remote/live_clip", org.json.JSONObject(), LanHubServer.sharedSecret)
                }
            }
            return
        }
        if (target == "hub") {
            startCamera()
            onLiveSessionChanged(true)
            val sessionToken = org.json.JSONObject(NativeBridge.startLiveSession("hub")).optString("token", "")
            if (sessionToken.isBlank()) {
                LiveTunnel.stop()
                NativeBridge.sendTelegramMessage(token, chatId, "Не удалось открыть сеанс просмотра на головном устройстве.", false)
                return
            }
            val url = "$publicBase/live/$sessionToken"
            val place = try { org.json.JSONObject(NativeBridge.homeStateJson()).optString("place_name") } catch (_: Exception) { "Камера" }
            NativeBridge.sendTelegramUrlButton(
                token, chatId,
                "🎥 Живой просмотр · $place (головное)\nСсылка работает в любом браузере. Поток идёт напрямую с вашего устройства.",
                url, "🎥 Смотреть вживую",
            )
        } else {
            val devices = org.json.JSONObject(NativeBridge.homeStateJson()).optJSONArray("devices")
            val dev = devices?.let { arr ->
                (0 until arr.length()).mapNotNull { arr.optJSONObject(it) }.firstOrNull { it.optString("id") == target }
            }
            if (dev == null) {
                LiveTunnel.stop()
                NativeBridge.sendTelegramMessage(token, chatId, "Камера не найдена в реестре.", false)
                return
            }
            val res = LanCameraClient.callCamera(ctx, dev, "/remote/live", org.json.JSONObject(), LanHubServer.sharedSecret)
            val sessionToken = res.optString("token", "")
            if (!res.optBoolean("ok") || sessionToken.isBlank()) {
                LiveTunnel.stop()
                NativeBridge.sendTelegramMessage(token, chatId, "⚠️ Камера ${dev.optString("name")} не открыла сеанс просмотра.", false)
                return
            }
            val url = "$publicBase/hub/watch/$target/$sessionToken"
            val label = dev.optString("name", target)
            NativeBridge.sendTelegramUrlButton(
                token, chatId,
                "🎥 Живой просмотр · $label\nСсылка работает в любом браузере. Поток идёт с камеры через ваше головное устройство.",
                url, "🎥 Смотреть вживую",
            )
        }
    }

    /** Targeted command from Telegram to a selected camera over LAN or P2P tunnel (B15). */
    private fun handleTelegramRemoteCommand(ctx: Context, token: String, cmd: org.json.JSONObject) {
        val deviceId = cmd.optString("device_id")
        val kind = cmd.optString("action")
        val chatId = cmd.optLong("chat_id", 0L)
        val devices = org.json.JSONObject(NativeBridge.homeStateJson()).optJSONArray("devices")
        var targetDev: org.json.JSONObject? = null
        var label = deviceId
        if (devices != null) {
            for (i in 0 until devices.length()) {
                val d = devices.optJSONObject(i) ?: continue
                if (d.optString("id") == deviceId) {
                    targetDev = d
                    val name = d.optString("name", deviceId)
                    val zone = d.optString("zone", "")
                    label = if (zone.isBlank() || zone == "Основная") name else "$name · $zone"
                    break
                }
            }
        }
        if (targetDev == null) {
            if (chatId != 0L) NativeBridge.sendTelegramMessage(token, chatId, "Камера $label не найдена в реестре.", false)
            return
        }
        val lens = cmd.optString("lens", "").takeIf { it.isNotBlank() }
        val res = when (kind) {
            "snapshot" -> {
                val req = org.json.JSONObject()
                if (lens != null) req.put("lens", lens)
                LanCameraClient.callCamera(ctx, targetDev, "/remote/snapshot", req, LanHubServer.sharedSecret)
            }
            "live" -> LanCameraClient.callCamera(ctx, targetDev, "/remote/live_clip", org.json.JSONObject(), LanHubServer.sharedSecret)
            "settings" -> {
                val key = cmd.optString("key", "")
                val value = cmd.opt("value")
                val curSettings = try {
                    org.json.JSONObject(NativeBridge.homeStateJson()).optJSONObject("settings") ?: org.json.JSONObject()
                } catch (_: Exception) { org.json.JSONObject() }
                val patch = org.json.JSONObject()
                var desc = key
                when (key) {
                    "sensitivity" -> {
                        val delta = (value as? Number)?.toInt() ?: 0
                        val nextSens = (curSettings.optInt("sensitivity", 50) + delta).coerceIn(0, 100)
                        patch.put("sensitivity", nextSens)
                        desc = "чувствительность $nextSens %"
                    }
                    "large_only", "night_enabled", "record_audio", "siren_auto" -> {
                        val nextBool = !curSettings.optBoolean(key, false)
                        patch.put(key, nextBool)
                        desc = "$key = ${if (nextBool) "вкл" else "выкл"}"
                    }
                    "switch_camera" -> {
                        val res = LanCameraClient.callCamera(ctx, targetDev, "/remote/switch_camera", org.json.JSONObject(), LanHubServer.sharedSecret)
                        if (res.optBoolean("ok") && chatId != 0L) {
                            NativeBridge.sendTelegramMessage(token, chatId, "✅ $label: камера переключена", false)
                        }
                        return
                    }
                }
                val res = LanCameraClient.callCamera(ctx, targetDev, "/remote/settings", org.json.JSONObject().put("patch", patch), LanHubServer.sharedSecret)
                if (res.optBoolean("ok") && chatId != 0L) {
                    NativeBridge.sendTelegramMessage(token, chatId, "✅ $label: $desc", false)
                }
                res
            }
            "siren" -> LanCameraClient.callCamera(
                ctx, targetDev, "/remote/siren",
                org.json.JSONObject().put("start", cmd.optBoolean("start", true)),
                LanHubServer.sharedSecret,
            )
            "voice" -> {
                val fileId = cmd.optString("file_id", "")
                val path = if (fileId.isNotBlank()) NativeBridge.downloadTelegramVoice(token, fileId, ctx.cacheDir.absolutePath) else null
                if (path == null) {
                    org.json.JSONObject().put("ok", false).put("error", "Не удалось скачать голосовое")
                } else {
                    val file = java.io.File(path)
                    val bytes = file.readBytes()
                    file.delete()
                    if (bytes.isEmpty() || bytes.size > 900_000) {
                        org.json.JSONObject().put("ok", false).put("error", "Голосовое слишком большое для пересылки")
                    } else {
                        val b64 = android.util.Base64.encodeToString(bytes, android.util.Base64.NO_WRAP)
                        LanCameraClient.callCamera(ctx, targetDev, "/remote/voice", org.json.JSONObject().put("audio_b64", b64), LanHubServer.sharedSecret)
                    }
                }
            }
            else -> org.json.JSONObject().put("ok", false).put("error", "unknown_action")
        }
        if (!res.optBoolean("ok") && chatId != 0L) {
            val reason = res.optString("error", "нет ответа")
            NativeBridge.sendTelegramMessage(token, chatId, "⚠️ Камера $label не выполнила команду: $reason", false)
        }
    }

    /** Snapshot from a camera requested via Telegram: forward to the owner without creating an alert event. */
    internal fun notifyPeerSnapshot(ctx: Context, deviceId: String, savedPath: String) {
        val token = SecretStore(ctx).getToken()?.takeIf { it.isNotBlank() } ?: return
        val ownerId = ctx.getSharedPreferences("nokcam_tg", Context.MODE_PRIVATE).getLong("owner_chat_id", 0L)
        if (ownerId == 0L) return
        val devices = org.json.JSONObject(NativeBridge.homeStateJson()).optJSONArray("devices")
        var label = deviceId
        if (devices != null) {
            for (i in 0 until devices.length()) {
                val d = devices.optJSONObject(i) ?: continue
                if (d.optString("id") == deviceId) {
                    val name = d.optString("name", deviceId)
                    val zone = d.optString("zone", "")
                    label = if (zone.isBlank() || zone == "Основная") name else "$name · $zone"
                    break
                }
            }
        }
        ioExecutor.execute {
            try {
                NativeBridge.sendTelegramPhoto(token, ownerId, "📸 Снимок · $label", savedPath)
            } catch (t: Throwable) {
                Log.w("nokcam", "Не удалось отправить снимок камеры $deviceId в Telegram: ${t.message}")
            }
        }
    }

    /** Live video clip from a camera on the "Live" button: forward to the owner in Telegram. */
    internal fun notifyPeerLiveClip(ctx: Context, deviceId: String, savedPath: String) {
        val token = SecretStore(ctx).getToken()?.takeIf { it.isNotBlank() } ?: return
        val ownerId = ctx.getSharedPreferences("nokcam_tg", Context.MODE_PRIVATE).getLong("owner_chat_id", 0L)
        if (ownerId == 0L) return
        val devices = org.json.JSONObject(NativeBridge.homeStateJson()).optJSONArray("devices")
        var label = deviceId
        if (devices != null) {
            for (i in 0 until devices.length()) {
                val d = devices.optJSONObject(i) ?: continue
                if (d.optString("id") == deviceId) {
                    val name = d.optString("name", deviceId)
                    val zone = d.optString("zone", "")
                    label = if (zone.isBlank() || zone == "Основная") name else "$name · $zone"
                    break
                }
            }
        }
        ioExecutor.execute {
            try {
                NativeBridge.sendTelegramVideo(token, ownerId, "🎥 Вживую · $label · последние секунды", savedPath)
            } catch (t: Throwable) {
                Log.w("nokcam", "Не удалось отправить живой фрагмент камеры $deviceId в Telegram: ${t.message}")
            }
        }
    }

    /** Tech warning received from a camera (lens cover, view obstruction): send to Telegram on behalf of the hub. */
    internal fun notifyPeerTechIssue(ctx: Context, deviceId: String, kind: String, thumbPath: String) {
        if (kind != "lens_cover") return
        val token = SecretStore(ctx).getToken()?.takeIf { it.isNotBlank() } ?: return
        val ownerId = ctx.getSharedPreferences("nokcam_tg", Context.MODE_PRIVATE).getLong("owner_chat_id", 0L)
        if (ownerId == 0L) return
        val devices = org.json.JSONObject(NativeBridge.homeStateJson()).optJSONArray("devices")
        var label = deviceId
        if (devices != null) {
            for (i in 0 until devices.length()) {
                val d = devices.optJSONObject(i) ?: continue
                if (d.optString("id") == deviceId) {
                    val name = d.optString("name", deviceId)
                    val zone = d.optString("zone", "")
                    label = if (zone.isBlank() || zone == "Основная") name else "$name · $zone"
                    break
                }
            }
        }
        val text = "📷 Техническая проблема · $label\nПри свете камера видит полную темноту больше минуты — проверьте объектив или обзор."
        ioExecutor.execute {
            try {
                if (thumbPath.isNotBlank() && java.io.File(thumbPath).isFile) {
                    NativeBridge.sendTelegramAlert(token, ownerId, "tech-$deviceId-${System.currentTimeMillis()}", text, thumbPath, "")
                } else {
                    NativeBridge.sendTelegramMessage(token, ownerId, text, false)
                }
            } catch (t: Throwable) {
                Log.w("nokcam", "Не удалось отправить техпредупреждение камеры $deviceId: ${t.message}")
            }
        }
    }

    /** Clip received from a camera: save to the hub's event record (for the "Send clip" button) and send to Telegram. */
    internal fun ingestPeerVideo(ctx: Context, alertId: String, file: java.io.File) {
        val saved = java.io.File(ctx.filesDir, "events/videos/peer_$alertId.mp4")
        try {
            saved.parentFile?.mkdirs()
            if (!file.renameTo(saved)) file.copyTo(saved, overwrite = true)
            file.delete()
            NativeBridge.markVideo(alertId, saved.absolutePath)
        } catch (e: Exception) {
            Log.w("nokcam", "Не удалось сохранить ролик камеры $alertId: ${e.message}")
            file.delete()
            return
        }
        val token = SecretStore(ctx).getToken()?.takeIf { it.isNotBlank() }
        val ownerId = ctx.getSharedPreferences("nokcam_tg", Context.MODE_PRIVATE).getLong("owner_chat_id", 0L)
        if (token == null || ownerId == 0L) return
        val place = org.json.JSONObject(NativeBridge.getHubSyncJson()).optString("place_name", "Камера")
        ioExecutor.execute {
            try {
                val ok = NativeBridge.sendTelegramVideo(token, ownerId, "🎥 Ролик события · $place", saved.absolutePath)
                if (!ok) Log.w("nokcam", "Не удалось отправить ролик камеры $alertId в Telegram")
            } catch (t: Throwable) {
                Log.e("nokcam", "Ошибка пересылки ролика камеры $alertId: ${t.message}")
            }
        }
    }

    /** Sends the merged event clip to Telegram after the instant snapshot (at most once per 30 s). */
    private fun maybeSendEventVideoToTelegram(ctx: Context, alertId: String, file: java.io.File) {
        val now = System.currentTimeMillis()
        if (now - lastAutoVideoSentAtMs < 30_000L) return
        if (!file.exists() || file.length() < 10_000L) return
        val token = SecretStore(ctx).getToken()?.takeIf { it.isNotBlank() }
        val ownerId = ctx.getSharedPreferences("nokcam_tg", Context.MODE_PRIVATE).getLong("owner_chat_id", 0L)
        val role = ctx.getSharedPreferences(P2pTransport.PREFS, Context.MODE_PRIVATE)
            .getString("local_role", "Hub")
        if (role == "Camera" && LanCameraClient.isPaired(ctx)) {
            // Node acts as a camera in the system: the clip always goes to the head node first,
            // even if the camera still holds a bot token from an old standalone setup.
            lastAutoVideoSentAtMs = now
            ioExecutor.execute {
                try {
                    val sent = LanCameraClient.uploadEventVideo(ctx, file, alertId)
                    Log.i("nokcam", "Пересылка ролика $alertId на головное устройство: $sent")
                    if (!sent && token != null && ownerId != 0L) {
                        NativeBridge.sendTelegramVideo(token, ownerId, "🎥 Ролик события (локальный фолбэк)", file.absolutePath)
                    }
                } catch (t: Throwable) {
                    Log.e("nokcam", "Ошибка пересылки ролика $alertId на хаб: ${t.message}")
                }
            }
            return
        }
        if (token == null || ownerId == 0L) return
        lastAutoVideoSentAtMs = now
        val place = org.json.JSONObject(NativeBridge.getHubSyncJson()).optString("place_name", "Камера")
        ioExecutor.execute {
            try {
                val ok = NativeBridge.sendTelegramVideo(token, ownerId, "🎥 Ролик события · $place", file.absolutePath)
                if (!ok) Log.w("nokcam", "Не удалось отправить ролик события $alertId в Telegram")
            } catch (t: Throwable) {
                // Clip send failures (including UnsatisfiedLinkError on an old .so) must not crash the guard.
                Log.e("nokcam", "Ошибка отправки ролика события $alertId: ${t.message}")
            }
        }
    }

    /** Alerts unsent due to an outage are persisted on disk: newest first, up to 20 items. */
    @Synchronized
    private fun queueUnsentAlert(ctx: Context, alertId: String, path: String, thumb: String) {
        val prefs = ctx.getSharedPreferences("nokcam_tg", Context.MODE_PRIVATE)
        val arr = org.json.JSONArray(prefs.getString("unsent_alerts", "[]"))
        for (i in arr.length() - 1 downTo 0) {
            if (arr.optJSONObject(i)?.optString("id") == alertId) arr.remove(i)
        }
        arr.put(0, org.json.JSONObject().put("id", alertId).put("path", path).put("thumb", thumb))
        while (arr.length() > 20) arr.remove(arr.length() - 1)
        prefs.edit().putString("unsent_alerts", arr.toString()).apply()
        if (!EmergencyCellular.hasInternet(ctx)) {
            ioExecutor.execute {
                val place = runCatching { org.json.JSONObject(NativeBridge.homeStateJson()).optString("place_name", "Камера") }.getOrDefault("Камера")
                EmergencyCellular.sendEmergencyAlert(ctx, place, alertId)
            }
        }
    }

    private fun readUnsentAlerts(ctx: Context): MutableList<UnsentAlert> {
        val raw = ctx.getSharedPreferences("nokcam_tg", Context.MODE_PRIVATE).getString("unsent_alerts", "[]")
        val arr = org.json.JSONArray(raw)
        return (0 until arr.length()).mapNotNull { i ->
            val o = arr.optJSONObject(i) ?: return@mapNotNull null
            val id = o.optString("id")
            val path = o.optString("path")
            val thumb = o.optString("thumb").ifEmpty { path }
            if (id.isNotEmpty() && path.isNotEmpty() && java.io.File(path).exists()) UnsentAlert(id, path, thumb) else null
        }.toMutableList()
    }

    @Synchronized
    private fun peekUnsentAlert(ctx: Context): UnsentAlert? = readUnsentAlerts(ctx).firstOrNull()

    @Synchronized
    private fun removeUnsentAlert(ctx: Context, alertId: String) {
        val list = readUnsentAlerts(ctx).filterNot { it.id == alertId }
        val arr = org.json.JSONArray()
        list.forEach { arr.put(org.json.JSONObject().put("id", it.id).put("path", it.path).put("thumb", it.thumb)) }
        ctx.getSharedPreferences("nokcam_tg", Context.MODE_PRIVATE).edit().putString("unsent_alerts", arr.toString()).apply()
    }

    /** Checks GitHub for a new release once a day (spec, sec. 5.13); installation is confirmed by the user. */
    private fun maybeCheckAppUpdate(ctx: Context) {
        val prefs = ctx.getSharedPreferences("nokcam_update", Context.MODE_PRIVATE)
        val now = System.currentTimeMillis()
        if (now - prefs.getLong("last_check_ms", 0L) < 24 * 60 * 60_000L) return
        Thread {
            try {
                val conn = java.net.URL("https://api.github.com/repos/nokcam/nokcam/releases/latest").openConnection() as java.net.HttpURLConnection
                conn.connectTimeout = 6_000
                conn.readTimeout = 6_000
                conn.setRequestProperty("Accept", "application/vnd.github+json")
                if (conn.responseCode == 200) {
                    val body = conn.inputStream.bufferedReader().use { it.readText() }
                    val res = org.json.JSONObject(NativeBridge.checkUpdateJson(body))
                    if (res.optBoolean("available")) {
                        prefs.edit().putString("available_json", res.toString()).apply()
                        Log.i("nokcam", "Доступно обновление nokcam ${res.optString("version")}")
                    }
                    prefs.edit().putLong("last_check_ms", now).apply()
                }
                conn.disconnect()
            } catch (e: Exception) {
                Log.w("nokcam", "Проверка обновлений GitHub не удалась: ${e.message}")
            }
        }.start()
    }

    /** Daily "I'm alive" heartbeat and plain-language weekly summary (spec, sec. 5.4 and 5.5). */
    private fun maybeSendReports(ctx: Context, token: String, ownerId: Long) {
        val prefs = ctx.getSharedPreferences("nokcam_tg", Context.MODE_PRIVATE)
        val now = System.currentTimeMillis()
        val state = try { org.json.JSONObject(NativeBridge.homeStateJson()) } catch (_: Exception) { return }
        val settings = state.optJSONObject("settings") ?: return
        val events = state.optJSONArray("recent_events") ?: return

        if (settings.optBoolean("heartbeat_enabled", true)) {
            val lastHb = prefs.getLong("last_heartbeat_ms", 0L)
            if (now - lastHb >= 24 * 60 * 60_000L) {
                val dayAgo = now - 24 * 60 * 60_000L
                var count = 0
                for (i in 0 until events.length()) {
                    if ((events.optJSONObject(i)?.optLong("started_at_ms") ?: 0L) >= dayAgo) count++
                }
                if (sendTg(ctx, token, ownerId, "✅ Система работает, событий за сутки: $count", tech = true)) {
                    prefs.edit().putLong("last_heartbeat_ms", now).apply()
                }
            }
        }

        val lastWeekly = prefs.getLong("last_weekly_ms", 0L)
        if (now - lastWeekly >= 7 * 24 * 60 * 60_000L && lastWeekly > 0L) {
            val weekAgo = now - 7 * 24 * 60 * 60_000L
            var total = 0
            var falseN = 0
            var confirmed = 0
            for (i in 0 until events.length()) {
                val e = events.optJSONObject(i) ?: continue
                if (e.optLong("started_at_ms") < weekAgo) continue
                total++
                when (e.optString("status")) {
                    "false_alarm" -> falseN++
                    "confirmed" -> confirmed++
                }
            }
            val text = if (total == 0) {
                "📅 За неделю на «${settings.optString("place_name", "Камера")}» всё спокойно — тревог не было, система работала без сбоев."
            } else {
                "📅 Что произошло за неделю: тревог $total, из них ложных $falseN, подтверждённых $confirmed. Записи хранятся на устройстве."
            }
            if (sendTg(ctx, token, ownerId, text, tech = true)) {
                prefs.edit().putLong("last_weekly_ms", now).apply()
            }
        } else if (lastWeekly == 0L) {
            prefs.edit().putLong("last_weekly_ms", now).apply()
        }
    }

    private fun noteOutageStart(ctx: Context) {
        val prefs = ctx.getSharedPreferences("nokcam_tg", Context.MODE_PRIVATE)
        if (prefs.getLong("outage_since_ms", 0L) == 0L) {
            prefs.edit().putLong("outage_since_ms", System.currentTimeMillis()).apply()
            Log.i("nokcam", "Начало периода без связи с Telegram")
        }
    }

    private fun notifyOutageRecovered(ctx: Context, token: String, ownerId: Long) {
        val prefs = ctx.getSharedPreferences("nokcam_tg", Context.MODE_PRIVATE)
        val since = prefs.getLong("outage_since_ms", 0L)
        if (since == 0L) return
        val now = System.currentTimeMillis()
        val durationMin = ((now - since) / 60_000L).toInt()
        prefs.edit().putLong("outage_since_ms", 0L).apply()
        if (durationMin < 10) return
        val pendingCount = readUnsentAlerts(ctx).size
        val tz = java.util.TimeZone.getDefault().rawOffset / 60_000
        val fmt = java.text.SimpleDateFormat("HH:mm", java.util.Locale.getDefault())
        val text = "📡 Связь восстановлена. Не было связи с ${fmt.format(java.util.Date(since))} до ${fmt.format(java.util.Date(now))} ($durationMin мин)." +
            if (pendingCount > 0) " Досылаю сохранённые тревоги: $pendingCount." else " Записи сохранены на устройстве."
        Log.i("nokcam", "Связь восстановлена после $durationMin мин (часовой пояс смещение $tz мин)")
        sendTg(ctx, token, ownerId, text, tech = true)
    }

    /** Whether Wi-Fi is connected (for the "Wi-Fi only" backup mode). */
    internal fun isOnWifi(ctx: Context): Boolean {
        val cm = ctx.getSystemService(Context.CONNECTIVITY_SERVICE) as android.net.ConnectivityManager
        if (android.os.Build.VERSION.SDK_INT >= android.os.Build.VERSION_CODES.M) {
            val caps = cm.getNetworkCapabilities(cm.activeNetwork) ?: return false
            return caps.hasTransport(android.net.NetworkCapabilities.TRANSPORT_WIFI)
        }
        @Suppress("DEPRECATION")
        return cm.activeNetworkInfo?.type == android.net.ConnectivityManager.TYPE_WIFI
    }

    /** Power status: if the battery drains while plugged in (e.g. laptop USB), the cable is insufficient. */
    data class PowerStatus(
        val levelPct: Int,
        val plugged: Boolean,
        val insufficient: Boolean,
        val tempC: Float,
        val hasBattery: Boolean = true,
    )

    @Volatile private var lowBatterySleep = false
    @Volatile private var proactiveHandoverInFlight = false
    @Volatile private var lastProactiveHandoverAtMs = 0L
    fun isLowBatterySleep(): Boolean = lowBatterySleep

    /** Deep sleep at <=20% on battery or weak cable; wake at >=35% (level-first policy in core).
     *  Also notifies the owner when external power is unplugged. */
    private fun updateLowBatterySleep(ctx: Context, pwr: PowerStatus, guardMode: String) {
        val prefs = ctx.getSharedPreferences("nokcam_power", Context.MODE_PRIVATE)
        if (pwr.hasBattery) {
            val wasPlugged = prefs.getBoolean("last_plugged", pwr.plugged)
            if (wasPlugged && !pwr.plugged) {
                val lastAlert = prefs.getLong("last_unplug_alert_ms", 0L)
                if (System.currentTimeMillis() - lastAlert > 5 * 60_000L) {
                    prefs.edit().putLong("last_unplug_alert_ms", System.currentTimeMillis()).apply()
                    val token = SecretStore(ctx).getToken()
                    val ownerId = ctx.getSharedPreferences("nokcam_tg", Context.MODE_PRIVATE).getLong("owner_chat_id", 0L)
                    if (token != null && ownerId != 0L) {
                        ioExecutor.execute {
                            sendTg(ctx, token, ownerId, "🔌 Питание отключено — устройство перешло на батарею (заряд ${pwr.levelPct} %).", tech = true)
                        }
                    }
                }
            }
            if (wasPlugged != pwr.plugged) prefs.edit().putBoolean("last_plugged", pwr.plugged).apply()
        }

        val sleeping = NativeBridge.evaluateLowBatterySleep(
            pwr.hasBattery, pwr.levelPct, pwr.plugged, pwr.insufficient, lowBatterySleep,
        )
        // Proactive handover before deep sleep: if the hub is draining toward the 20% floor (21..35%),
        // pass command to a healthier reachable camera while we are still online and responsive.
        val isHub = ctx.getSharedPreferences(P2pTransport.PREFS, Context.MODE_PRIVATE)
            .getString("local_role", "Hub") == "Hub"
        if (isHub && pwr.hasBattery && (!pwr.plugged || pwr.insufficient) &&
            pwr.levelPct in 21..35 &&
            !lowBatterySleep && !proactiveHandoverInFlight &&
            System.currentTimeMillis() - lastProactiveHandoverAtMs > 10 * 60_000L
        ) {
            proactiveHandoverInFlight = true
            ioExecutor.execute {
                try {
                    maybeProactiveHandover(ctx, pwr.levelPct)
                } catch (e: Exception) {
                    Log.w("nokcam", "Упреждающая передача управления не удалась: ${e.message}", e)
                } finally {
                    proactiveHandoverInFlight = false
                }
            }
        }
        if (sleeping && !lowBatterySleep) {
            lowBatterySleep = true
            prefs.edit()
                .putBoolean("low_battery_sleep", true)
                .putLong("outage_started_ms", System.currentTimeMillis())
                .apply()
            DiagLog.event(
                "power_sleep",
                org.json.JSONObject()
                    .put("level_pct", pwr.levelPct)
                    .put("plugged", pwr.plugged)
                    .put("insufficient", pwr.insufficient),
            )
            stopCamera()
            GuardService.start(ctx) // recreate the notification and release the WakeLock
            val token = SecretStore(ctx).getToken()
            val ownerId = ctx.getSharedPreferences("nokcam_tg", Context.MODE_PRIVATE).getLong("owner_chat_id", 0L)
            if (token != null && ownerId != 0L) {
                val reason = if (pwr.insufficient) {
                    "кабель не справляется с питанием — подключите к розетке"
                } else {
                    "питание отключено"
                }
                ioExecutor.execute {
                    sendTg(
                        ctx,
                        token,
                        ownerId,
                        "🔋 Заряд ${pwr.levelPct} % ($reason) — камера перешла в глубокий сон для экономии. Проснётся сама при заряде от 35 %.",
                        tech = true,
                    )
                }
            }
        } else if (!sleeping && lowBatterySleep) {
            onPowerRestored(ctx)
        }
    }

    /** Picks the best reachable camera (plugged or >5% more charge) and hands over command before sleep. */
    private fun maybeProactiveHandover(ctx: Context, levelPct: Int) {
        val prefs = ctx.getSharedPreferences(P2pTransport.PREFS, Context.MODE_PRIVATE)
        val localId = prefs.getString("device_id", "").orEmpty()
        val state = org.json.JSONObject(NativeBridge.homeStateJson())
        val devices = state.optJSONArray("devices") ?: return
        val healthArr = org.json.JSONArray(NativeBridge.listPeerHealthJson())
        val healthById = mutableMapOf<String, org.json.JSONObject>()
        for (i in 0 until healthArr.length()) {
            val h = healthArr.optJSONObject(i) ?: continue
            healthById[h.optString("device_id")] = h
        }
        buildLocalHealthJson(ctx)?.let { healthById[localId] = it }
        val candidates = org.json.JSONArray()
        for (i in 0 until devices.length()) {
            val d = devices.optJSONObject(i) ?: continue
            if (d.optString("role") == "Console") continue
            val id = d.optString("id")
            val h = healthById[id]
            val tel = d.optJSONObject("telemetry")
            val net = h?.optString("network").orEmpty()
            val inet = h?.optBoolean("internet_validated", false) == true
            val ap = h?.optBoolean("hosting_ap", false) == true
            candidates.put(
                org.json.JSONObject()
                    .put("device_id", id)
                    .put("online", d.optBoolean("online"))
                    .put("internet_validated", inet)
                    .put("cellular_backhaul", net == "cellular")
                    .put("hosting_ap", ap)
                    .put("on_perimeter", net == "wifi" || net == "ethernet" || ap)
                    .put("wifi_rssi_dbm", h?.optInt("wifi_rssi_dbm", 0) ?: 0)
                    .put("ram_mb", h?.optInt("ram_mb", 0) ?: 0)
                    .put("battery_pct", h?.optInt("level_pct", tel?.optInt("battery_pct", -1) ?: -1) ?: -1)
                    .put("plugged", h?.optBoolean("plugged", tel?.optBoolean("plugged", false) == true) ?: false)
                    .put("insufficient", h?.optBoolean("insufficient", false) == true)
                    .put("manual_pin", prefs.getString("manual_hub_pin", "") == id),
            )
        }
        val ranked = org.json.JSONArray(NativeBridge.rankSuccessorCandidates(candidates.toString(), localId))
        if (ranked.length() == 0) return
        val targetId = ranked.optString(0)
        // If the core still ranks this hub first, stay in command until the normal 20% sleep handover.
        if (targetId.isBlank() || targetId == localId) return
        val target = (0 until devices.length())
            .mapNotNull { devices.optJSONObject(it) }
            .firstOrNull { it.optString("id") == targetId } ?: return
        val targetName = target.optString("name", targetId)
        lastProactiveHandoverAtMs = System.currentTimeMillis()
        Log.i("nokcam", "Заряд $levelPct % — упреждающе передаём управление узлу $targetId")
        val res = transferHubTo(ctx, targetId, manual = false)
        if (res.optBoolean("ok")) {
            val tk = SecretStore(ctx).getToken()
            val ownerId = ctx.getSharedPreferences("nokcam_tg", Context.MODE_PRIVATE).getLong("owner_chat_id", 0L)
            if (tk != null && ownerId != 0L) {
                sendTg(
                    ctx, tk, ownerId,
                    "🔋 Заряд $levelPct % — управление системой передано узлу «$targetName» до засыпания. Это устройство продолжает снимать локально до 20 %.",
                    tech = true,
                )
            }
        } else {
            Log.w("nokcam", "Передача управления узлу $targetId не удалась: ${res.optString("error")}")
        }
    }

    /** Wake up from low-battery sleep: restore guard and notify the owner that power is back. */
    fun onPowerRestored(ctx: Context) {
        val prefs = ctx.getSharedPreferences("nokcam_power", Context.MODE_PRIVATE)
        val wasSleeping = lowBatterySleep || prefs.getBoolean("low_battery_sleep", false)
        if (wasSleeping) {
            val pwr = readPowerStatus()
            if (NativeBridge.evaluateLowBatterySleep(pwr.hasBattery, pwr.levelPct, pwr.plugged, pwr.insufficient, true)) {
                Log.i("nokcam", "Пробуждение отложено: заряд ${pwr.levelPct} % ниже порога 35 %")
                return
            }
        }
        lowBatterySleep = false
        if (!wasSleeping) {
            GuardService.start(ctx)
            return
        }
        val since = prefs.getLong("outage_started_ms", 0L)
        prefs.edit().putBoolean("low_battery_sleep", false).apply()
        DiagLog.event(
            "power_wake",
            org.json.JSONObject().put("slept_ms", if (since > 0) System.currentTimeMillis() - since else 0L),
        )
        // Re-acquire the CPU/Wi-Fi locks immediately instead of waiting up to 15 min for the watchdog.
        GuardService.start(ctx)
        val armed = ctx.getSharedPreferences("nokcam", Context.MODE_PRIVATE).getBoolean("guard_armed", false)
        if (armed) startCamera()
        val token = SecretStore(ctx).getToken()
        val ownerId = ctx.getSharedPreferences("nokcam_tg", Context.MODE_PRIVATE).getLong("owner_chat_id", 0L)
        if (token != null && ownerId != 0L) {
            ioExecutor.execute {
                val mins = if (since > 0) ((System.currentTimeMillis() - since) / 60_000L).coerceAtLeast(1) else 0
                sendTg(
                    ctx,
                    token,
                    ownerId,
                    "⚡ Питание восстановлено. Устройство спало от экономии заряда ~$mins мин, охрана и запись снова активны.",
                    tech = true,
                )
                if (armed) {
                    takeManualSnapshot { snap ->
                        val place = try { org.json.JSONObject(NativeBridge.homeStateJson()).optString("place_name") } catch (_: Exception) { "Камера" }
                        NativeBridge.sendTelegramPhoto(token, ownerId, "📸 Обстановка после возврата света · $place", snap.absolutePath)
                    }
                }
            }
        }
    }

    @Volatile private var cachedPowerStatus: PowerStatus? = null
    @Volatile private var lastPowerReadAtMs = 0L

    /** Read battery every 15 s instead of every 2 s: avoid extra Binder calls to system_server. */
    private fun readPowerStatusCached(): PowerStatus {
        val now = System.currentTimeMillis()
        val cached = cachedPowerStatus
        if (cached != null && now - lastPowerReadAtMs < 15_000L) return cached
        val fresh = readPowerStatus()
        cachedPowerStatus = fresh
        lastPowerReadAtMs = now
        return fresh
    }

    fun readPowerStatus(): PowerStatus {
        val ctx = appContext ?: return PowerStatus(-1, false, false, 0f)
        val bm = ctx.getSystemService(Context.BATTERY_SERVICE) as android.os.BatteryManager
        val pct = bm.getIntProperty(android.os.BatteryManager.BATTERY_PROPERTY_CAPACITY)
        val props = ctx.registerReceiver(null, android.content.IntentFilter(android.content.Intent.ACTION_BATTERY_CHANGED))
        val status = props?.getIntExtra(android.os.BatteryManager.EXTRA_STATUS, -1) ?: -1
        val hasBattery = props?.getBooleanExtra(android.os.BatteryManager.EXTRA_PRESENT, true) ?: true
        // Devices with a removed battery (powered directly from a USB adapter) may report a stuck low
        // percentage and plugged=0: treat a missing battery as mains power so it never enters deep sleep.
        val rawPlugged = (props?.getIntExtra(android.os.BatteryManager.EXTRA_PLUGGED, 0) ?: 0) != 0
        val plugged = rawPlugged || !hasBattery
        val temp = (props?.getIntExtra(android.os.BatteryManager.EXTRA_TEMPERATURE, 0) ?: 0) / 10f
        val prefs = ctx.getSharedPreferences("nokcam_power", Context.MODE_PRIVATE)
        val now = System.currentTimeMillis()
        var insufficient = prefs.getBoolean("insufficient", false)
        if (!hasBattery) {
            prefs.edit().putLong("plugged_since", 0L).putBoolean("insufficient", false).apply()
            insufficient = false
        } else if (!plugged || pct >= 95) {
            prefs.edit().putLong("plugged_since", 0L).putInt("start_level", pct).putBoolean("insufficient", false).apply()
            insufficient = false
        } else if (status == android.os.BatteryManager.BATTERY_STATUS_CHARGING || status == android.os.BatteryManager.BATTERY_STATUS_FULL) {
            val since = prefs.getLong("plugged_since", 0L)
            if (since == 0L) {
                prefs.edit().putLong("plugged_since", now).putInt("start_level", pct).apply()
            } else if (now - since >= 5 * 60_000L) {
                val startLevel = prefs.getInt("start_level", pct)
                if (pct > startLevel + 1 && insufficient) {
                    // Charge recovered — clear the previously set weak cable warning.
                    insufficient = false
                    prefs.edit().putBoolean("insufficient", false).putLong("plugged_since", now).putInt("start_level", pct).apply()
                } else if (pct < startLevel - 1) {
                    insufficient = true
                    prefs.edit().putBoolean("insufficient", true).apply()
                }
                if (now - since >= 15 * 60_000L) {
                    prefs.edit().putLong("plugged_since", now).putInt("start_level", pct).apply()
                }
            }
        }
        return PowerStatus(pct, plugged, insufficient, temp, hasBattery)
    }

    private class ServiceLifecycleOwner : LifecycleOwner {        private val registry = LifecycleRegistry(this)

        @Suppress("DEPRECATION")
        fun start() {
            registry.currentState = Lifecycle.State.RESUMED
        }

        override val lifecycle: Lifecycle
            get() = registry
    }
}
