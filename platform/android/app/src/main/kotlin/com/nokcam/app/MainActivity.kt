package com.nokcam.app

import android.Manifest
import android.annotation.SuppressLint
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.net.Uri
import android.net.wifi.WifiManager
import android.os.Build
import android.os.Bundle
import android.os.PowerManager
import android.provider.Settings
import android.util.Log
import android.webkit.JavascriptInterface
import android.webkit.WebView
import android.webkit.WebViewClient
import android.widget.FrameLayout
import androidx.activity.result.contract.ActivityResultContracts
import androidx.biometric.BiometricManager
import androidx.core.splashscreen.SplashScreen.Companion.installSplashScreen
import androidx.biometric.BiometricPrompt
import androidx.core.content.ContextCompat
import androidx.fragment.app.FragmentActivity
import java.io.File

class MainActivity : FragmentActivity() {

    companion object {
        const val EXTRA_BOOT_RECOVERY = "com.nokcam.app.EXTRA_BOOT_RECOVERY"

        /** Single launch intent: without ACTION_MAIN/CATEGORY_LAUNCHER the system creates a second recents card. */
        fun createLaunchIntent(context: Context): Intent =
            Intent(context, MainActivity::class.java).apply {
                action = Intent.ACTION_MAIN
                addCategory(Intent.CATEGORY_LAUNCHER)
                addFlags(Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_SINGLE_TOP)
            }
    }

    @Volatile private var userInteracted = false
    private var recoveryMinimizeRunnable: Runnable? = null

    private lateinit var webView: WebView
    private var rootLayout: FrameLayout? = null
    private val prefs by lazy { getSharedPreferences("nokcam", Context.MODE_PRIVATE) }
    private val secretStore by lazy { SecretStore(this) }
    @Volatile private var activeNamedPin: SecretStore.NamedPin? = null

    private val cameraPermissionLauncher = registerForActivityResult(
        ActivityResultContracts.RequestPermission()
    ) { granted ->
        if (granted) {
            GuardEngine.startCamera()
        } else {
            Log.w("nokcam", "Разрешение на камеру отклонено")
        }
        notifyPermissionResult(granted)
    }

    private val notificationPermissionLauncher = registerForActivityResult(
        ActivityResultContracts.RequestPermission()
    ) { granted ->
        if (!granted) Log.w("nokcam", "Разрешение на уведомления отклонено")
        notifyReliabilityState()
    }

    private val micPermissionLauncher = registerForActivityResult(
        ActivityResultContracts.RequestPermission()
    ) { granted ->
        if (!granted) Log.w("nokcam", "Разрешение на микрофон отклонено")
        webView.evaluateJavascript("window.onMicPermission && window.onMicPermission($granted)", null)
    }

    private val exportSettingsLauncher = registerForActivityResult(
        ActivityResultContracts.CreateDocument("application/json")
    ) { uri ->
        if (uri != null) {
            try {
                val json = org.json.JSONObject(NativeBridge.homeStateJson()).optJSONObject("settings")?.toString(2) ?: "{}"
                contentResolver.openOutputStream(uri)?.use { it.write(json.toByteArray(Charsets.UTF_8)) }
                Log.i("nokcam", "Настройки экспортированы без секретов")
            } catch (e: Exception) {
                Log.e("nokcam", "Ошибка экспорта настроек", e)
            }
        }
    }

    private val importSettingsLauncher = registerForActivityResult(
        ActivityResultContracts.OpenDocument()
    ) { uri ->
        if (uri != null) {
            try {
                val raw = contentResolver.openInputStream(uri)?.bufferedReader()?.use { it.readText() } ?: return@registerForActivityResult
                val res = NativeBridge.updateSettingsJson(raw)
                Log.i("nokcam", "Импорт настроек: $res")
            } catch (e: Exception) {
                Log.e("nokcam", "Ошибка импорта настроек", e)
            }
        }
    }

    private val storageFolderLauncher = registerForActivityResult(
        ActivityResultContracts.OpenDocumentTree()
    ) { uri ->
        if (uri != null) {
            try {
                contentResolver.takePersistableUriPermission(
                    uri, Intent.FLAG_GRANT_READ_URI_PERMISSION or Intent.FLAG_GRANT_WRITE_URI_PERMISSION,
                )
                prefs.edit().putString("export_tree_uri", uri.toString()).apply()
                webView.evaluateJavascript("window.onExportFolderChanged && window.onExportFolderChanged(true)", null)
            } catch (e: Exception) {
                Log.e("nokcam", "Не удалось сохранить доступ к папке записей", e)
            }
        }
    }

    private val qrScanLauncher = registerForActivityResult(
        com.journeyapps.barcodescanner.ScanContract()
    ) { result ->
        val contents = result.contents ?: return@registerForActivityResult
        // Pairing performs network requests and P2P hole punching — run on a background thread to avoid ANR.
        Thread {
            val res = try {
                if (contents.startsWith("NOKACC1.")) {
                    GuardEngine.joinProfileToken(applicationContext, contents, "Console")
                } else {
                    val json = org.json.JSONObject(contents)
                    val p2p = json.optString("p2p", "").takeIf { it.isNotBlank() }
                    LanCameraClient.pair(
                        this, json.optString("ip"), json.optString("code"), DeviceCapabilities.friendlyModelName(), p2p,
                    )
                }
            } catch (e: Exception) {
                Log.e("nokcam", "Некорректный QR-код сопряжения", e)
                org.json.JSONObject().put("ok", false).put("error", "Некорректный QR-код")
            }
            runOnUiThread {
                webView.evaluateJavascript("window.onLanPaired && window.onLanPaired($res)", null)
            }
        }.start()
    }

    private var jsBridge: NokcamJsBridge? = null

    @SuppressLint("SetJavaScriptEnabled")
    override fun onCreate(savedInstanceState: Bundle?) {
        installSplashScreen()
        super.onCreate(savedInstanceState)
        GuardEngine.init(applicationContext)
        syncGuardFromCore()
        LanHubServer.start(applicationContext)

        webView = WebView(this)
        webView.settings.javaScriptEnabled = true
        webView.settings.domStorageEnabled = true
        @Suppress("DEPRECATION")
        webView.settings.allowFileAccessFromFileURLs = false
        @Suppress("DEPRECATION")
        webView.settings.allowUniversalAccessFromFileURLs = false
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.LOLLIPOP) {
            webView.settings.mixedContentMode = android.webkit.WebSettings.MIXED_CONTENT_NEVER_ALLOW
        }
        webView.webViewClient = object : WebViewClient() {
            override fun onPageFinished(view: WebView, url: String) {
                Log.i("nokcam", "Страница загружена: $url")
            }
            override fun onReceivedError(view: WebView, request: android.webkit.WebResourceRequest, error: android.webkit.WebResourceError) {
                Log.e("nokcam", "Ошибка загрузки ${request.url}: ${error.description}")
            }
        }
        webView.webChromeClient = object : android.webkit.WebChromeClient() {
            override fun onConsoleMessage(message: android.webkit.ConsoleMessage): Boolean {
                Log.i("nokcam_js", "${message.messageLevel()}: ${message.message()} (${message.sourceId()}:${message.lineNumber()})")
                return true
            }
        }
        jsBridge = NokcamJsBridge()
        webView.addJavascriptInterface(jsBridge!!, "NokcamBridge")

        val root = FrameLayout(this)
        rootLayout = root
        setContentView(root)
        GuardEngine.attachUi(this, root, webView)
        onBackPressedDispatcher.addCallback(this, object : androidx.activity.OnBackPressedCallback(true) {
            override fun handleOnBackPressed() {
                val bridge = jsBridge
                if (bridge != null && bridge.hasActiveLiveOverlay()) {
                    bridge.stopWebRtcLive()
                    return
                }
                if (::webView.isInitialized) {
                    webView.evaluateJavascript(
                        "(function(){if(document.querySelector('.sheet-backdrop')){NokcamUI.closeSheet();return 'closed';}return 'root';})()",
                    ) { res ->
                        if (res?.contains("closed") != true) {
                            isEnabled = false
                            onBackPressedDispatcher.onBackPressed()
                        }
                    }
                } else {
                    isEnabled = false
                    onBackPressedDispatcher.onBackPressed()
                }
            }
        })
        root.addView(webView, FrameLayout.LayoutParams(-1, -1))
        webView.loadUrl("file:///android_asset/index.html")
        webView.postDelayed({ handleOAuthIntent(intent) }, 600)
        handleBootRecovery(intent)
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        setIntent(intent)
        handleOAuthIntent(intent)
        handleBootRecovery(intent)
    }

    override fun dispatchTouchEvent(ev: android.view.MotionEvent): Boolean {
        if (ev.action == android.view.MotionEvent.ACTION_DOWN) userInteracted = true
        return super.dispatchTouchEvent(ev)
    }

    /** Auto re-arm on Android 14/15+: the FSI window legally starts the FGS, then minimizes so the screen turns off. */
    private fun handleBootRecovery(intent: Intent?) {
        if (intent?.getBooleanExtra(EXTRA_BOOT_RECOVERY, false) != true) return
        intent.removeExtra(EXTRA_BOOT_RECOVERY)
        if (android.os.Build.VERSION.SDK_INT >= android.os.Build.VERSION_CODES.O_MR1) {
            setShowWhenLocked(true)
            setTurnScreenOn(true)
        } else {
            @Suppress("DEPRECATION")
            window.addFlags(android.view.WindowManager.LayoutParams.FLAG_SHOW_WHEN_LOCKED or android.view.WindowManager.LayoutParams.FLAG_TURN_SCREEN_ON)
        }
        Log.i("nokcam", "Запуск по полноэкранному вызову: восстанавливаем охрану из видимого окна")
        GuardEngine.init(applicationContext)
        syncGuardFromCore()
        recoveryMinimizeRunnable?.let { rootLayout?.removeCallbacks(it) }
        val task = Runnable {
            if (!userInteracted && !isFinishing) {
                Log.i("nokcam", "Охрана восстановлена — сворачиваем окно, чтобы экран погас")
                moveTaskToBack(true)
            }
        }
        recoveryMinimizeRunnable = task
        rootLayout?.postDelayed(task, 10_000L)
    }

    private fun handleOAuthIntent(intent: Intent?) {
        val scheme = intent?.data?.scheme ?: return
        if (scheme != "nokcam" && !scheme.startsWith("com.googleusercontent.apps.")) return
        Thread {
            val res = CloudOAuthManager.handleRedirect(intent) ?: return@Thread
            Log.i("nokcam", "Результат OAuth-входа: ${org.json.JSONObject(res).optBoolean("ok")}")
            runOnUiThread {
                if (::webView.isInitialized) {
                    webView.evaluateJavascript("window.onCloudOAuthResult && window.onCloudOAuthResult($res)", null)
                }
            }
        }.start()
    }

    override fun onResume() {
        super.onResume()
        GuardEngine.setUiForeground(true)
        syncGuardFromCore()
        if (::webView.isInitialized) {
            notifyPermissionResult(GuardEngine.hasCameraPermission())
            notifyReliabilityState()
        }
    }

    /** The core is the single source of truth for guard state; sync the flag for BootReceiver and the service. */
    private fun syncGuardFromCore() {
        try {
            val guard = org.json.JSONObject(NativeBridge.homeStateJson()).optString("guard", "off")
            val active = guard == "armed" || guard == "arming"
            prefs.edit().putBoolean("guard_armed", active).apply()
            GuardFlags.setArmed(applicationContext, active)
            // The bot must accept /arm and /status from Telegram even when guard is off.
            if (active || secretStore.hasToken()) GuardService.start(applicationContext)
        } catch (e: Exception) {
            Log.w("nokcam", "Не удалось синхронизировать состояние охраны", e)
        }
    }

    override fun onPause() {
        // Stop live viewing when minimizing or switching to another app so
        // the decoder and network stream do not keep running in the background.
        GuardEngine.setUiForeground(false)
        jsBridge?.stopWebRtcLive()
        super.onPause()
    }

    override fun onDestroy() {
        if (::webView.isInitialized) {
            GuardEngine.detachUi(webView)
            webView.destroy()
        }
        super.onDestroy()
    }

    private fun notifyPermissionResult(granted: Boolean) {
        webView.evaluateJavascript(
            "window.onCameraPermission && window.onCameraPermission($granted)",
            null,
        )
    }

    private fun hasNotificationPermission(): Boolean =
        Build.VERSION.SDK_INT < Build.VERSION_CODES.TIRAMISU ||
            ContextCompat.checkSelfPermission(this, Manifest.permission.POST_NOTIFICATIONS) ==
            PackageManager.PERMISSION_GRANTED

    private fun isBatteryExempt(): Boolean {
        val pm = getSystemService(Context.POWER_SERVICE) as PowerManager
        return pm.isIgnoringBatteryOptimizations(packageName)
    }

    private fun notifyReliabilityState() {
        val json = """{"notifications":${hasNotificationPermission()},"batteryExempt":${isBatteryExempt()}}"""
        webView.evaluateJavascript(
            "window.onReliabilityState && window.onReliabilityState($json)",
            null,
        )
    }

    /** Disarm: system Android biometric/lock screen, falling back to PIN verification when unavailable. */
    private fun requestSecureDisarm(pin: String) {
        val hasPin = prefs.getBoolean("pin_set", false)
        val canAuth = BiometricManager.from(this).canAuthenticate(
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
                BiometricManager.Authenticators.BIOMETRIC_WEAK or BiometricManager.Authenticators.DEVICE_CREDENTIAL
            } else {
                BiometricManager.Authenticators.BIOMETRIC_WEAK
            }
        ) == BiometricManager.BIOMETRIC_SUCCESS

        if (!canAuth) {
            val ownerOk = hasPin && pin.length == 4 && secretStore.verifyPin(pin)
            if (ownerOk) {
                activeNamedPin = null
                val result = NativeBridge.verifyPinAndDisarm("__verified__", hasPin)
                notifyDisarmResult(result)
                return
            }
            val named = if (hasPin) secretStore.matchNamedPin(pin) else null
            if (named != null) {
                if (!named.canDisarm) {
                    notifyDisarmResult(org.json.JSONObject().put("result", "forbidden")
                        .put("error", "Код «${named.label}» не имеет права снимать охрану").toString())
                    return
                }
                activeNamedPin = named
                val result = NativeBridge.disarmWithReason("named_pin:" + named.label).let { "{\"result\":\"disarmed\"}" }
                notifyDisarmResult(result)
                return
            }
            val result = NativeBridge.verifyPinAndDisarm(pin, hasPin)
            notifyDisarmResult(result)
            return
        }

        val prompt = BiometricPrompt(this, ContextCompat.getMainExecutor(this),
            object : BiometricPrompt.AuthenticationCallback() {
                override fun onAuthenticationSucceeded(result: BiometricPrompt.AuthenticationResult) {
                    val res = NativeBridge.verifyPinAndDisarm("__verified__", false)
                    notifyDisarmResult(res)
                }

                override fun onAuthenticationError(errorCode: Int, errString: CharSequence) {
                    Log.w("nokcam", "Биометрия отменена: $errString")
                }
            })
        val info = BiometricPrompt.PromptInfo.Builder()
            .setTitle("Снять охрану?")
            .setSubtitle("Подтвердите личность владельца устройства")
            .apply {
                if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
                    setAllowedAuthenticators(
                        BiometricManager.Authenticators.BIOMETRIC_WEAK or BiometricManager.Authenticators.DEVICE_CREDENTIAL
                    )
                } else {
                    @Suppress("DEPRECATION")
                    setDeviceCredentialAllowed(true)
                }
            }
            .build()
        prompt.authenticate(info)
    }

    private fun notifyDisarmResult(resultJson: String) {
        if (resultJson.contains("\"disarmed\"")) {
            prefs.edit().putBoolean("guard_armed", false).apply()
            GuardFlags.setArmed(applicationContext, false)
            val p2pPrefs = getSharedPreferences(P2pTransport.PREFS, Context.MODE_PRIVATE)
            val isPairedCamera = p2pPrefs.getString("local_role", "Hub") == "Camera"
            // Remember the deliberate local disarm so hub sync does not re-arm the phone against the user's will.
            p2pPrefs.edit().putBoolean("local_user_disarmed", true).apply()
            // Decoy mode applies only to guest named PINs when local disarm is restricted;
            // the owner's own biometric/master-PIN disarm is always respected as a real disarm.
            GuardEngine.setDecoyDisarmed(applicationContext, isPairedCamera && activeNamedPin != null && !GuardEngine.isLocalDisarmAllowed(applicationContext))
            GuardEngine.disarmAll(applicationContext)
        }
        webView.evaluateJavascript(
            "window.onDisarmResult && window.onDisarmResult($resultJson)",
            null,
        )
    }

    /** Unlock controls from the dark guard screen (without disarming). */
    private fun requestControlUnlock(pin: String) {
        val hasPin = prefs.getBoolean("pin_set", false)
        if (!hasPin) {
            activeNamedPin = null
            webView.evaluateJavascript("window.onUnlockResult && window.onUnlockResult({\"result\":\"unlocked\"})", null)
            return
        }
        if (pin.length == 4 && secretStore.verifyPin(pin)) {
            activeNamedPin = null
            GuardEngine.setDecoyDisarmed(applicationContext, false)
            webView.evaluateJavascript("window.onUnlockResult && window.onUnlockResult({\"result\":\"unlocked\"})", null)
            return
        }
        val named = secretStore.matchNamedPin(pin)
        if (named != null) {
            activeNamedPin = named
            Log.i("nokcam", "Управление разблокировано по коду «${named.label}»")
            webView.evaluateJavascript("window.onUnlockResult && window.onUnlockResult({\"result\":\"unlocked\"})", null)
            return
        }
        val result = NativeBridge.verifyOwnerPin(pin, true)
        webView.evaluateJavascript("window.onUnlockResult && window.onUnlockResult($result)", null)
    }

    @Volatile private var lastConsoleState: String = ""

    inner class NokcamJsBridge {
        fun hasActiveLiveOverlay(): Boolean = h264Player != null || liveOverlay != null
        @JavascriptInterface
        fun status(): String = try {
            NativeBridge.statusJson()
        } catch (e: UnsatisfiedLinkError) {
            Log.w("nokcam", "Не удалось загрузить нативную библиотеку nokcam_core", e)
            """{"error":"native library unavailable"}"""
        }

        @Volatile private var consoleFetchRunning = false
        @Volatile private var lastConsoleFetchAt = 0L

        @Volatile private var lastRawHomeState: String? = null
        @Volatile private var lastPinSet: Boolean? = null
        @Volatile private var lastDecoyState: Boolean = false
        @Volatile private var lastEnrichedHomeState: String = ""

        @JavascriptInterface
        fun getHomeState(): String {
            val prefs = getSharedPreferences(P2pTransport.PREFS, Context.MODE_PRIVATE)
            if (prefs.getString("local_role", "Hub") == "Console") {
                val now = System.currentTimeMillis()
                // Do not block the JS bridge on a network request: refresh the cache in the background at most once every 3 s.
                if (!consoleFetchRunning && now - lastConsoleFetchAt >= 3_000L) {
                    consoleFetchRunning = true
                    Thread {
                        try {
                            val remote = LanCameraClient.fetchHubState(this@MainActivity)
                            if (remote.optBoolean("initialized")) {
                                lastConsoleState = remote.toString()
                            }
                        } catch (e: Exception) {
                            Log.w("nokcam", "Ошибка фонового получения состояния хаба: ${e.message}")
                        } finally {
                            lastConsoleFetchAt = System.currentTimeMillis()
                            consoleFetchRunning = false
                        }
                    }.start()
                }
                return lastConsoleState.ifEmpty {
                    "{\"initialized\":true,\"guard\":\"off\",\"connection_online\":false,\"devices\":[],\"recent_events\":[],\"active_alerts\":[],\"console_error\":\"hub_unreachable\"}"
                }
            }
            val raw = NativeBridge.homeStateJson()
            val pinSet = getSharedPreferences("nokcam", Context.MODE_PRIVATE).getBoolean("pin_set", false)
            val decoy = GuardEngine.isDecoyDisarmed(applicationContext)
            // At rest the core JSON is unchanged: avoid re-parsing and re-serializing it on the JavaBridge thread.
            if (raw == lastRawHomeState && pinSet == lastPinSet && decoy == lastDecoyState && lastEnrichedHomeState.isNotEmpty()) {
                return lastEnrichedHomeState
            }
            return try {
                val enriched = org.json.JSONObject(raw)
                    .put("pin_set", pinSet)
                // Decoy mode only affects the UI display: the core keeps guarding.
                if (decoy && enriched.optString("guard") != "off") {
                    enriched.put("guard", "off")
                }
                val enrichedStr = enriched.toString()
                lastRawHomeState = raw
                lastPinSet = pinSet
                lastDecoyState = decoy
                lastEnrichedHomeState = enrichedStr
                enrichedStr
            } catch (e: org.json.JSONException) {
                Log.w("nokcam", "Не удалось добавить pin_set в состояние: ${e.message}")
                raw
            }
        }

        @JavascriptInterface
        fun hasCameraPermission(): Boolean = GuardEngine.hasCameraPermission()

        @JavascriptInterface
        fun hasNotificationPermission(): Boolean = this@MainActivity.hasNotificationPermission()

        @JavascriptInterface
        fun requestNotificationPermission() {
            runOnUiThread {
                if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU && !hasNotificationPermission()) {
                    notificationPermissionLauncher.launch(Manifest.permission.POST_NOTIFICATIONS)
                }
            }
        }

        @JavascriptInterface
        fun isBatteryExempt(): Boolean = this@MainActivity.isBatteryExempt()

        @JavascriptInterface
        fun getDeviceAdvice(): String = DeviceAdvisor.adviceJson(this@MainActivity).toString()

        @JavascriptInterface
        fun openDeviceSetting(kind: String): Boolean = DeviceAdvisor.openOemSettings(this@MainActivity, kind)

        @JavascriptInterface
        fun setTechSilent(enabled: Boolean) {
            getSharedPreferences("nokcam_tg", Context.MODE_PRIVATE).edit().putBoolean("tech_silent", enabled).apply()
        }

        @JavascriptInterface
        fun isTechSilent(): Boolean =
            getSharedPreferences("nokcam_tg", Context.MODE_PRIVATE).getBoolean("tech_silent", true)

        @JavascriptInterface
        fun getDiagnosticReport(): String = DeviceAdvisor.diagnosticReportJson(this@MainActivity).toString(2)

        @JavascriptInterface
        fun shareDiagnosticReport() {
            runOnUiThread {
                val report = DeviceAdvisor.diagnosticReportJson(this@MainActivity).toString(2)
                try {
                    startActivity(
                        Intent.createChooser(
                            Intent(Intent.ACTION_SEND)
                                .setType("text/plain")
                                .putExtra(Intent.EXTRA_SUBJECT, "nokcam compatibility report")
                                .putExtra(Intent.EXTRA_TEXT, report),
                            "nokcam report",
                        ),
                    )
                } catch (e: Exception) {
                    Log.w("nokcam", "Не удалось открыть отправку отчёта: ${e.message}", e)
                }
            }
        }

        @JavascriptInterface
        fun testVpsSsh(host: String, port: Int, user: String, privateKeyPem: String, passphrase: String, password: String): String {
            if (host.isBlank() || user.isBlank() || (!privateKeyPem.contains("PRIVATE KEY") && password.isEmpty())) {
                return org.json.JSONObject().put("ok", false).put("error", "Укажите адрес, пользователя и пароль SSH или приватный ключ").toString()
            }
            return try {
                secretStore.putSecret("vps_host", host.trim())
                secretStore.putSecret("vps_port", port.coerceIn(1, 65535).toString())
                secretStore.putSecret("vps_user", user.trim())
                secretStore.putSecret("vps_key", privateKeyPem)
                secretStore.putSecret("vps_passphrase", passphrase)
                secretStore.putSecret("vps_password", password)
                SshDeployer.testConnection(
                    host.trim(), port.coerceIn(1, 65535), user.trim(), privateKeyPem, passphrase, password,
                    pinnedHostKey = secretStore.getSecret("vps_host_key"),
                    onHostKey = { fp -> secretStore.putSecret("vps_host_key", fp) },
                )
            } catch (e: Exception) {
                org.json.JSONObject().put("ok", false).put("error", e.message ?: "error").toString()
            }
        }

        @JavascriptInterface
        fun installVpsDocker(): String {
            val host = secretStore.getSecret("vps_host").orEmpty()
            val port = secretStore.getSecret("vps_port")?.toIntOrNull() ?: 22
            val user = secretStore.getSecret("vps_user").orEmpty()
            val key = secretStore.getSecret("vps_key").orEmpty()
            val passphrase = secretStore.getSecret("vps_passphrase").orEmpty()
            val password = secretStore.getSecret("vps_password").orEmpty()
            if (host.isEmpty() || user.isEmpty()) {
                return org.json.JSONObject().put("ok", false).put("error", "Сначала укажите адрес и пользователя VPS").toString()
            }
            return SshDeployer.installDocker(
                host, port, user, key, passphrase, password,
                pinnedHostKey = secretStore.getSecret("vps_host_key"),
            )
        }

        @JavascriptInterface
        fun deployVps(): String {
            val host = secretStore.getSecret("vps_host").orEmpty()
            val port = secretStore.getSecret("vps_port")?.toIntOrNull() ?: 22
            val user = secretStore.getSecret("vps_user").orEmpty()
            val key = secretStore.getSecret("vps_key").orEmpty()
            val passphrase = secretStore.getSecret("vps_passphrase").orEmpty()
            val password = secretStore.getSecret("vps_password").orEmpty()
            if (host.isEmpty() || user.isEmpty() || (key.isEmpty() && password.isEmpty())) {
                return org.json.JSONObject().put("ok", false).put("error", "Сначала проверьте подключение к VPS").toString()
            }
            val snapshot = GuardEngine.buildHubSnapshot(applicationContext)
                ?: return org.json.JSONObject().put("ok", false).put("error", "Не удалось подготовить снимок системы для VPS").toString()
            val snapshotB64 = android.util.Base64.encodeToString(snapshot.toString().toByteArray(Charsets.UTF_8), android.util.Base64.NO_WRAP)
            val tgToken = secretStore.getToken().orEmpty()
            val tgOwnerId = getSharedPreferences("nokcam_tg", Context.MODE_PRIVATE).getLong("owner_chat_id", 0L)
            val result = SshDeployer.deploy(
                host, port, user, key, passphrase, password,
                pinnedHostKey = secretStore.getSecret("vps_host_key"),
                tgToken = tgToken,
                tgOwnerId = tgOwnerId,
                hubSnapshotB64 = snapshotB64,
            )
            if (org.json.JSONObject(result).optBoolean("ok")) {
                GuardEngine.setVpsHubActive(applicationContext, true, host)
            }
            return result
        }

        @JavascriptInterface
        fun isVpsHubActive(): Boolean = GuardEngine.isVpsHubActive(applicationContext)

        @JavascriptInterface
        fun manageVps(action: String, purge: Boolean): String {
            val host = secretStore.getSecret("vps_host").orEmpty()
            val port = secretStore.getSecret("vps_port")?.toIntOrNull() ?: 22
            val user = secretStore.getSecret("vps_user").orEmpty()
            val key = secretStore.getSecret("vps_key").orEmpty()
            val passphrase = secretStore.getSecret("vps_passphrase").orEmpty()
            val password = secretStore.getSecret("vps_password").orEmpty()
            if (host.isEmpty() || user.isEmpty()) {
                return org.json.JSONObject().put("ok", false).put("error", "Сначала проверьте подключение к VPS").toString()
            }
            val snapshotB64 = if (action == "update") {
                GuardEngine.buildHubSnapshot(applicationContext)?.let {
                    android.util.Base64.encodeToString(it.toString().toByteArray(Charsets.UTF_8), android.util.Base64.NO_WRAP)
                } ?: ""
            } else ""
            val tgToken = if (action == "update") secretStore.getToken().orEmpty() else ""
            val tgOwnerId = if (action == "update") getSharedPreferences("nokcam_tg", Context.MODE_PRIVATE).getLong("owner_chat_id", 0L) else 0L
            if (action == "update") {
                // Ask the VPS to pause the bot cleanly before replacing its container; auto-expires in 10 min.
                GuardEngine.setVpsMaintenance(applicationContext, true)
            }
            val result = try {
                SshDeployer.manage(
                    host, port, user, key, passphrase, password,
                    pinnedHostKey = secretStore.getSecret("vps_host_key"),
                    action = action,
                    hubSnapshotB64 = snapshotB64,
                    tgToken = tgToken,
                    tgOwnerId = tgOwnerId,
                    purge = purge,
                )
            } finally {
                if (action == "update") {
                    GuardEngine.setVpsMaintenance(applicationContext, false)
                }
            }
            if (action == "uninstall" && org.json.JSONObject(result).optBoolean("ok")) {
                GuardEngine.setVpsHubActive(applicationContext, false, host)
            }
            return result
        }

        @JavascriptInterface
        fun setVpsHubActive(active: Boolean): String {
            val host = secretStore.getSecret("vps_host").orEmpty()
            GuardEngine.setVpsHubActive(applicationContext, active, host)
            return org.json.JSONObject().put("ok", true).toString()
        }

        @JavascriptInterface
        fun exportVpsToken(): String {
            val host = secretStore.getSecret("vps_host").orEmpty()
            if (host.isEmpty()) return ""
            val payload = org.json.JSONObject()
                .put("host", host)
                .put("port", secretStore.getSecret("vps_port")?.toIntOrNull() ?: 22)
                .put("user", secretStore.getSecret("vps_user").orEmpty())
                .put("password", secretStore.getSecret("vps_password").orEmpty())
                .put("key", secretStore.getSecret("vps_key").orEmpty())
                .put("passphrase", secretStore.getSecret("vps_passphrase").orEmpty())
                .toString()
            return "NOKVPS1:" + android.util.Base64.encodeToString(
                payload.toByteArray(Charsets.UTF_8),
                android.util.Base64.URL_SAFE or android.util.Base64.NO_WRAP or android.util.Base64.NO_PADDING,
            )
        }

        @JavascriptInterface
        fun getVpsBuffer(): String = vpsApi("GET", "/api/buffer/status", null)

        @JavascriptInterface
        fun saveVpsBuffer(enabled: Boolean, mode: String, quotaMb: Int, snapshotPool: String, videoPool: String): String {
            val body = org.json.JSONObject()
                .put("enabled", enabled)
                .put("mode", mode)
                .put("max_buffer_mb", quotaMb.coerceIn(50, 20480))
                .put("max_disk_pct", 75)
                .put("retention_days", 0)
                .put("transit_ttl_hours", 24)
                .put("snapshot_pool", snapshotPool.trim().takeIf { it.isNotEmpty() } ?: org.json.JSONObject.NULL)
                .put("video_pool", videoPool.trim().takeIf { it.isNotEmpty() } ?: org.json.JSONObject.NULL)
            return vpsApi("POST", "/api/buffer/config", body)
        }

        @JavascriptInterface
        fun enableVpsBufferTarget(): String {
            val host = secretStore.getSecret("vps_host").orEmpty()
            val token = secretStore.getSecret("hub_shared_secret").orEmpty()
            if (host.isBlank() || token.isBlank()) return "{\"ok\":false,\"error\":\"VPS не настроен\"}"
            val target = org.json.JSONObject()
                .put("id", "vps-buffer")
                .put("name", "VPS-буфер")
                .put("config", org.json.JSONObject()
                    .put("type", "vps_buffer")
                    .put("config", org.json.JSONObject().put("host", host).put("port", 8080).put("token", token)))
                .put("retention_days", 0)
                .put("copy_videos", true)
                .put("copy_snapshots", true)
                .put("wifi_only", false)
                .put("enabled", true)
                .put("encrypt", false)
            return NativeBridge.addBackupTarget(target.toString(), false)
        }

        @JavascriptInterface
        fun getEmailStatus(): String = vpsApi("GET", "/api/email/status", null)

        @JavascriptInterface
        fun saveEmailConfig(configJson: String): String {
            val body = try { org.json.JSONObject(configJson) } catch (e: Exception) { return "{\"ok\":false,\"error\":\"bad json\"}" }
            return vpsApi("POST", "/api/email/config", body)
        }

        @JavascriptInterface
        fun testEmail(): String = vpsApi("POST", "/api/email/test", org.json.JSONObject())

        @JavascriptInterface
        fun shareRemoteCamViaVps(deviceId: String, ttlSecs: Int): String {
            val body = org.json.JSONObject()
                .put("device_id", deviceId)
                .put("ttl_secs", ttlSecs.coerceIn(60, 1800))
            val raw = vpsApi("POST", "/api/guest/live", body)
            return try {
                val obj = org.json.JSONObject(raw)
                val host = secretStore.getSecret("vps_host").orEmpty()
                if (obj.optBoolean("ok") && host.isNotBlank()) {
                    obj.put("full_url", "http://$host:8080" + obj.optString("url"))
                }
                obj.toString()
            } catch (e: Exception) {
                raw
            }
        }

        private fun vpsApi(method: String, path: String, body: org.json.JSONObject?): String {
            val host = secretStore.getSecret("vps_host").orEmpty()
            val token = secretStore.getSecret("hub_shared_secret").orEmpty()
            if (host.isBlank() || token.isBlank()) return "{\"ok\":false,\"error\":\"VPS не настроен\"}"
            return try {
                val conn = java.net.URL("http://$host:8080$path").openConnection() as java.net.HttpURLConnection
                conn.requestMethod = method
                conn.connectTimeout = 8_000
                conn.readTimeout = 10_000
                conn.setRequestProperty("X-Nokcam-Token", token)
                if (body != null) {
                    conn.doOutput = true
                    conn.setRequestProperty("Content-Type", "application/json")
                    conn.outputStream.use { it.write(body.toString().toByteArray(Charsets.UTF_8)) }
                }
                val code = conn.responseCode
                val stream = if (code in 200..299) conn.inputStream else conn.errorStream
                val text = stream.bufferedReader().use { it.readText() }
                conn.disconnect()
                text
            } catch (e: Exception) {
                org.json.JSONObject().put("ok", false).put("error", e.message ?: "network error").toString()
            }
        }

        @JavascriptInterface
        fun saveEmergencyConfig(enabled: Boolean, smsNumbers: String, callNumber: String, trustedNumbers: String) {
            getSharedPreferences("nokcam_emergency", Context.MODE_PRIVATE).edit()
                .putBoolean("enabled", enabled)
                .putString("sms_numbers", smsNumbers)
                .putString("call_number", callNumber)
                .putString("trusted_numbers", trustedNumbers)
                .apply()
        }

        @JavascriptInterface
        fun getEmergencyConfig(): String {
            val cfg = EmergencyCellular.readConfig(this@MainActivity)
            return org.json.JSONObject()
                .put("enabled", cfg.enabled)
                .put("smsNumbers", cfg.smsNumbers.joinToString(", "))
                .put("callNumber", cfg.callNumber)
                .put("trustedNumbers", cfg.trustedNumbers.joinToString(", "))
                .put("hasInternet", EmergencyCellular.hasInternet(this@MainActivity))
                .toString()
        }

        @JavascriptInterface
        fun getOfflinePerimeterConfig(): String {
            val prefs = getSharedPreferences("nokcam_hotspot", Context.MODE_PRIVATE)
            return DeviceCapabilities.collectOfflinePerimeter(this@MainActivity)
                .put("enabled", prefs.getBoolean("experimental_enabled", false))
                .put("shareStats", prefs.getBoolean("share_stats", false))
                .put("hostStartedCount", prefs.getInt("host_started_count", 0))
                .put("hostFailedCount", prefs.getInt("host_failed_count", 0))
                .toString()
        }

        @JavascriptInterface
        fun setOfflinePerimeterConfig(enabled: Boolean, shareStats: Boolean): String {
            getSharedPreferences("nokcam_hotspot", Context.MODE_PRIVATE).edit()
                .putBoolean("experimental_enabled", enabled)
                .putBoolean("share_stats", shareStats)
                .apply()
            if (!enabled) HotspotManager.stop(applicationContext)
            return org.json.JSONObject().put("ok", true).toString()
        }

        @JavascriptInterface
        fun requestBatteryExemption() {
            runOnUiThread {
                try {
                    startActivity(
                        Intent(
                            Settings.ACTION_REQUEST_IGNORE_BATTERY_OPTIMIZATIONS,
                            Uri.parse("package:$packageName"),
                        )
                    )
                } catch (e: Exception) {
                    Log.e("nokcam", "Не удалось открыть запрос фоновой работы", e)
                    try {
                        startActivity(Intent(Settings.ACTION_IGNORE_BATTERY_OPTIMIZATION_SETTINGS))
                    } catch (e2: Exception) {
                        Log.e("nokcam", "Не удалось открыть настройки батареи", e2)
                    }
                }
            }
        }

        @JavascriptInterface
        fun startCamera() {
            runOnUiThread {
                if (GuardEngine.hasCameraPermission()) {
                    GuardEngine.startCamera()
                } else {
                    cameraPermissionLauncher.launch(Manifest.permission.CAMERA)
                }
            }
        }

        @JavascriptInterface
        fun stopCamera() {
            runOnUiThread { GuardEngine.stopCamera() }
        }

        @JavascriptInterface
        fun setPreviewEnabled(enabled: Boolean) {
            GuardEngine.setPreviewEnabled(enabled)
        }

        @JavascriptInterface
        fun snapshotCount(): Int =
            File(filesDir, "events/snapshots").listFiles()?.size ?: 0

        @JavascriptInterface
        fun openUrl(url: String) {
            runOnUiThread {
                try {
                    startActivity(Intent(Intent.ACTION_VIEW, Uri.parse(url)))
                } catch (e: Exception) {
                    Log.e("nokcam", "Не удалось открыть ссылку: $url", e)
                }
            }
        }

        @JavascriptInterface
        fun hasBotToken(): Boolean = secretStore.getToken() != null

        @JavascriptInterface
        fun saveBotToken(token: String): Boolean {
            return if (token.matches(Regex("^\\d{6,12}:[A-Za-z0-9_-]{30,}$"))) {
                secretStore.putToken(token)
                getSharedPreferences("nokcam_tg", Context.MODE_PRIVATE)
                    .edit().putBoolean("bot_menu_configured", false).apply()
                GuardService.start(applicationContext)
                true
            } else {
                Log.w("nokcam", "Отклонён некорректный формат ключа бота")
                false
            }
        }

        /** Auto-detects a bot token from a @BotFather reply in the clipboard (only while the window is open). */
        @JavascriptInterface
        fun readClipboardToken(): String {
            return try {
                val cm = getSystemService(Context.CLIPBOARD_SERVICE) as android.content.ClipboardManager
                val clip = cm.primaryClip ?: return ""
                if (clip.itemCount == 0) return ""
                val text = clip.getItemAt(0).coerceToText(this@MainActivity)?.toString() ?: return ""
                Regex("\\d{6,12}:[A-Za-z0-9_-]{30,}").find(text)?.value ?: ""
            } catch (e: Exception) {
                Log.w("nokcam", "Не удалось прочитать буфер обмена", e)
                ""
            }
        }

        @JavascriptInterface
        fun wifiDbm(): Int {
            val wifi = applicationContext.getSystemService(Context.WIFI_SERVICE) as WifiManager
            // When Wi-Fi is off, connectionInfo.rssi returns a stub (-127/-1)
            // that the UI must not mistake for an active connection.
            if (!wifi.isWifiEnabled) return -999
            @Suppress("DEPRECATION")
            val info = wifi.connectionInfo
            if (info == null || info.networkId == -1) return -999
            return info.rssi
        }

        /** Info about a fresh app update for the one-time "What's new" sheet (spec 5.13). */
        @JavascriptInterface
        fun getAppUpdateInfo(): String {
            return try {
                val pi = packageManager.getPackageInfo(packageName, 0)
                val code = if (android.os.Build.VERSION.SDK_INT >= android.os.Build.VERSION_CODES.P) {
                    pi.longVersionCode
                } else {
                    @Suppress("DEPRECATION") pi.versionCode.toLong()
                }.toInt()
                val seen = prefs.getInt("last_whats_new_code", 0)
                org.json.JSONObject()
                    .put("code", code)
                    .put("version", pi.versionName ?: "0.1.0")
                    .put("should_show", code > seen)
                    .put("notes_ru", org.json.JSONArray()
                        .put("Бесшовный переход между Wi-Fi и 4G без разрыва охраны")
                        .put("Передача управления другому телефону по PIN-коду")
                        .put("Три цветовые темы, мультивью 2×2 и охрана по зонам"))
                    .put("notes_en", org.json.JSONArray()
                        .put("Seamless Wi-Fi ↔ 4G switching without dropping guard")
                        .put("Transfer system control to another phone with a PIN")
                        .put("Three color themes, 2×2 multiview and per-zone guard"))
                    .toString()
            } catch (e: Exception) {
                "{\"should_show\":false}"
            }
        }

        @JavascriptInterface
        fun markWhatsNewSeen(code: Int) {
            prefs.edit().putInt("last_whats_new_code", code).apply()
        }

        @JavascriptInterface
        fun setPin(pin: String): Boolean {
            return if (pin.length == 4 && pin.all { it.isDigit() }) {
                secretStore.setPin(pin)
                prefs.edit().putBoolean("pin_set", true).apply()
                true
            } else {
                false
            }
        }

        @JavascriptInterface
        fun requestArm(delaySecs: Int): Boolean {
            GuardEngine.setDecoyDisarmed(applicationContext, false)
            prefs.edit().putBoolean("guard_armed", true).apply()
            GuardFlags.setArmed(applicationContext, true)
            GuardService.start(this@MainActivity)
            return NativeBridge.requestArm(delaySecs)
        }

        @JavascriptInterface
        fun isAllowLocalDisarm(): Boolean = GuardEngine.isLocalDisarmAllowed(applicationContext)

        @JavascriptInterface
        fun setAllowLocalDisarm(allowed: Boolean) {
            GuardEngine.setLocalDisarmAllowed(applicationContext, allowed)
            if (allowed) GuardEngine.setDecoyDisarmed(applicationContext, false)
        }

        @JavascriptInterface
        fun isAiFilterEnabled(): Boolean = GuardEngine.isAiFilterEnabled(applicationContext)

        @JavascriptInterface
        fun setAiFilterEnabled(enabled: Boolean) {
            GuardEngine.setAiFilterEnabled(applicationContext, enabled)
        }

        @JavascriptInterface
        fun getAiModelCatalog(): String = AiModelManager.listForUi(applicationContext)

        @JavascriptInterface
        fun selectAiModel(id: String): Boolean = AiModelManager.selectModel(applicationContext, id)

        @JavascriptInterface
        fun downloadAiModel(id: String): String {
            if (AiModelManager.downloadInProgress != null) {
                return "{\"ok\":false,\"error\":\"Загрузка уже идёт\"}"
            }
            Thread {
                val res = AiModelManager.download(applicationContext, id)
                runOnUiThread {
                    webView.evaluateJavascript("window.onAiModelDownloaded && window.onAiModelDownloaded($res)", null)
                }
            }.start()
            return "{\"ok\":true,\"started\":true}"
        }

        @JavascriptInterface
        fun armNow(): Boolean = NativeBridge.armNow()

        @JavascriptInterface
        fun cancelArm(): Boolean {
            prefs.edit().putBoolean("guard_armed", false).apply()
            GuardFlags.setArmed(applicationContext, false)
            return NativeBridge.cancelArm()
        }

        @JavascriptInterface
        fun setDeviceGuard(deviceId: String, armed: Boolean): String {
            return try {
                val devices = org.json.JSONObject(NativeBridge.homeStateJson()).optJSONArray("devices")
                val target = devices?.let { arr ->
                    (0 until arr.length()).mapNotNull { arr.optJSONObject(it) }
                        .firstOrNull { it.optString("id") == deviceId }
                } ?: return org.json.JSONObject().put("ok", false).put("error", "Устройство не найдено").toString()
                Thread {
                    val r = LanCameraClient.callCamera(
                        applicationContext, target, "/remote/guard",
                        org.json.JSONObject().put("armed", armed), LanHubServer.sharedSecret,
                    )
                    if (r.optBoolean("ok")) {
                        NativeBridge.setPeerManualGuard(deviceId, armed)
                        NativeBridge.notePeerGuard(deviceId, armed, System.currentTimeMillis())
                    }
                    runOnUiThread {
                        webView.evaluateJavascript(
                            "window.onDeviceGuardResult && window.onDeviceGuardResult($r)",
                            null,
                        )
                    }
                }.start()
                org.json.JSONObject().put("ok", true).toString()
            } catch (e: Exception) {
                org.json.JSONObject().put("ok", false).put("error", e.message ?: "error").toString()
            }
        }

        @JavascriptInterface
        fun listNamedPins(): String {
            val arr = org.json.JSONArray()
            for (p in secretStore.listNamedPins()) {
                arr.put(
                    org.json.JSONObject()
                        .put("id", p.id)
                        .put("label", p.label)
                        .put("can_arm", p.canArm)
                        .put("can_disarm", p.canDisarm)
                        .put("can_dismiss", p.canDismiss),
                )
            }
            return arr.toString()
        }

        @JavascriptInterface
        fun saveNamedPin(id: String, label: String, pin: String, canArm: Boolean, canDisarm: Boolean, canDismiss: Boolean): String {
            return try {
                val saved = secretStore.saveNamedPin(id.ifBlank { null }, label, pin, canArm, canDisarm, canDismiss)
                org.json.JSONObject().put("ok", true).put("id", saved.id).toString()
            } catch (e: Exception) {
                org.json.JSONObject().put("ok", false).put("error", e.message ?: "error").toString()
            }
        }

        @JavascriptInterface
        fun deleteNamedPin(id: String) {
            secretStore.deleteNamedPin(id)
        }

        @JavascriptInterface
        fun requestDisarm(pin: String) {
            runOnUiThread { requestSecureDisarm(pin) }
        }

        @JavascriptInterface
        fun requestControlUnlock(pin: String) {
            runOnUiThread { this@MainActivity.requestControlUnlock(pin) }
        }

        @JavascriptInterface
        fun isGuardArmed(): Boolean =
            try {
                org.json.JSONObject(NativeBridge.homeStateJson()).optString("guard") == "armed"
            } catch (e: Exception) {
                false
            }

        @JavascriptInterface
        fun markFalseAlarm(alertId: String): String {
            if (activeNamedPin?.canDismiss == false) {
                return org.json.JSONObject().put("ok", false).put("error", "Код «${activeNamedPin?.label}» не может закрывать тревоги").toString()
            }
            return NativeBridge.markFalseAlarm(alertId)
        }

        @JavascriptInterface
        fun markAllFalseAlarms(): Int = NativeBridge.markAllFalseAlarms()

        @JavascriptInterface
        fun undoFalseAlarm(alertId: String): Boolean = NativeBridge.undoFalseAlarm(alertId)

        @JavascriptInterface
        fun confirmAlert(alertId: String): Boolean {
            val ok = NativeBridge.confirmAlert(alertId)
            if (ok) GuardEngine.startEmergencyRecording(alertId)
            return ok
        }

        @JavascriptInterface
        fun setSensitivity(percent: Int): Boolean = NativeBridge.setSensitivity(percent)

        @JavascriptInterface
        fun setMaskedCells(maskCsv: String): String = NativeBridge.setMaskedCells(maskCsv)

        @JavascriptInterface
        fun getCameraList(): String {
            val arr = org.json.JSONArray()
            for (c in GuardEngine.listCameras()) {
                val label = when (c.facing) {
                    androidx.camera.core.CameraSelector.LENS_FACING_FRONT -> "Фронтальная"
                    androidx.camera.core.CameraSelector.LENS_FACING_BACK -> "Задняя"
                    else -> "Внешняя"
                }
                arr.put(org.json.JSONObject().put("id", c.id).put("label", label).put("hasFlash", c.hasFlash))
            }
            return arr.toString()
        }

        @JavascriptInterface
        fun switchCamera(cameraId: String): Boolean {
            val state = try { org.json.JSONObject(NativeBridge.homeStateJson()) } catch (e: Exception) { null }
            val current = state?.optJSONObject("settings")?.optString("camera_id")
            if (cameraId == current || (cameraId.isEmpty() && current.isNullOrEmpty())) return true
            if (cameraId.isNotEmpty() && state?.optJSONObject("settings")?.optInt("masked_count") != 0) {
                Log.i("nokcam", "При смене камеры маски зон сбрасываются")
            }
            return try {
                NativeBridge.updateSettingsJson(
                    org.json.JSONObject()
                        .put("camera_id", if (cameraId.isEmpty()) org.json.JSONObject.NULL else cameraId)
                        .put("masked_cells", org.json.JSONArray(listOf(0, 0, 0)))
                        .toString()
                )
                GuardEngine.switchCamera(if (cameraId.isEmpty()) null else cameraId)
                true
            } catch (e: Exception) {
                Log.e("nokcam", "Не удалось переключить камеру", e)
                false
            }
        }

        @JavascriptInterface
        fun setTorch(enabled: Boolean) {
            runOnUiThread { GuardEngine.setTorch(enabled) }
        }

        @JavascriptInterface
        fun getZoomState(): String = GuardEngine.getZoomState()

        @JavascriptInterface
        fun setZoom(ratio: Float): String = GuardEngine.setZoom(ratio)

        @JavascriptInterface
        fun requestMicrophonePermission() {
            runOnUiThread {
                if (ContextCompat.checkSelfPermission(this@MainActivity, Manifest.permission.RECORD_AUDIO) != PackageManager.PERMISSION_GRANTED) {
                    micPermissionLauncher.launch(Manifest.permission.RECORD_AUDIO)
                }
            }
        }

        @JavascriptInterface
        fun hasMicrophonePermission(): Boolean =
            ContextCompat.checkSelfPermission(this@MainActivity, Manifest.permission.RECORD_AUDIO) == PackageManager.PERMISSION_GRANTED

        @JavascriptInterface
        fun takeManualSnapshot(): String {
            var savedPath = ""
            val latch = java.util.concurrent.CountDownLatch(1)
            runOnUiThread {
                GuardEngine.takeManualSnapshot { file ->
                    savedPath = file.absolutePath
                    latch.countDown()
                }
            }
            latch.await(3, java.util.concurrent.TimeUnit.SECONDS)
            return savedPath
        }

        @JavascriptInterface
        fun exportSettings() {
            runOnUiThread { exportSettingsLauncher.launch("nokcam_settings.json") }
        }

        @JavascriptInterface
        fun importSettings() {
            runOnUiThread { importSettingsLauncher.launch(arrayOf("application/json", "text/plain")) }
        }

        @JavascriptInterface
        fun updateSettings(json: String): String = NativeBridge.updateSettingsJson(json)

        @JavascriptInterface
        fun getStorageInfo(): String {
            val base = try {
                org.json.JSONObject(NativeBridge.storageInfoJson())
            } catch (e: Exception) {
                org.json.JSONObject()
            }
            val stat = android.os.StatFs(filesDir.absolutePath)
            base.put("free_bytes", stat.availableBlocksLong * stat.blockSizeLong)
            return base.toString()
        }

        /** Lightweight local camera cover for the home screen: one snapshot cached every 60 s, no MJPEG stream. */
        @Volatile private var lastLocalCoverAt = 0L

        @JavascriptInterface
        fun getLocalCover(): String {
            val cached = File(cacheDir, "local_cover.jpg")
            if (cached.isFile && System.currentTimeMillis() - lastLocalCoverAt < 60_000L) {
                return "data:image/jpeg;base64," + android.util.Base64.encodeToString(cached.readBytes(), android.util.Base64.NO_WRAP)
            }
            if (!hasCameraPermission() || !cached.parentFile.exists()) return ""
            val latch = java.util.concurrent.CountDownLatch(1)
            runOnUiThread {
                GuardEngine.takeManualSnapshot { file ->
                    try {
                        val src = android.graphics.BitmapFactory.decodeFile(file.absolutePath)
                        if (src != null) {
                            val scale = 480f / src.width
                            val thumb = android.graphics.Bitmap.createScaledBitmap(src, 480, (src.height * scale).toInt().coerceAtLeast(1), true)
                            cached.outputStream().use { thumb.compress(android.graphics.Bitmap.CompressFormat.JPEG, 72, it) }
                            if (thumb !== src) thumb.recycle()
                            src.recycle()
                            lastLocalCoverAt = System.currentTimeMillis()
                        }
                    } catch (e: Exception) {
                        Log.w("nokcam", "Не удалось создать обложку локальной камеры: ${e.message}")
                    } finally {
                        latch.countDown()
                    }
                }
            }
            latch.await(4, java.util.concurrent.TimeUnit.SECONDS)
            if (!cached.isFile) {
                // If ImageCapture is not bound yet on the first home screen show, use the current PreviewView frame.
                val pvLatch = java.util.concurrent.CountDownLatch(1)
                runOnUiThread {
                    try {
                        val bmp = GuardEngine.currentPreviewBitmap()
                        if (bmp != null && bmp.width > 0) {
                            val scale = 480f / bmp.width
                            val thumb = android.graphics.Bitmap.createScaledBitmap(bmp, 480, (bmp.height * scale).toInt().coerceAtLeast(1), true)
                            cached.outputStream().use { thumb.compress(android.graphics.Bitmap.CompressFormat.JPEG, 72, it) }
                            if (thumb !== bmp) thumb.recycle()
                            bmp.recycle()
                            lastLocalCoverAt = System.currentTimeMillis()
                        }
                    } catch (e: Exception) {
                        Log.w("nokcam", "Не удалось снять обложку с PreviewView: ${e.message}")
                    } finally {
                        pvLatch.countDown()
                    }
                }
                pvLatch.await(2, java.util.concurrent.TimeUnit.SECONDS)
            }
            return if (cached.isFile) "data:image/jpeg;base64," + android.util.Base64.encodeToString(cached.readBytes(), android.util.Base64.NO_WRAP) else ""
        }

        private val thumbCache = object : LinkedHashMap<String, String>(96, 0.75f, true) {
            override fun removeEldestEntry(eldest: MutableMap.MutableEntry<String, String>?): Boolean = size > 96
        }

        @JavascriptInterface
        fun getSnapshotThumb(path: String): String {
            return try {
                val file = File(path).canonicalFile
                val allowed = File(filesDir, "events").canonicalFile
                if (!file.path.startsWith(allowed.path) || !file.isFile) return ""
                val key = "${file.absolutePath}:${file.lastModified()}"
                synchronized(thumbCache) { thumbCache[key] }?.let { return it }
                val opts = android.graphics.BitmapFactory.Options().apply { inJustDecodeBounds = true }
                android.graphics.BitmapFactory.decodeFile(file.absolutePath, opts)
                var sample = 1
                while (opts.outWidth / (sample * 2) >= 320) sample *= 2
                val bmp = android.graphics.BitmapFactory.decodeFile(
                    file.absolutePath,
                    android.graphics.BitmapFactory.Options().apply { inSampleSize = sample },
                ) ?: return ""
                val out = java.io.ByteArrayOutputStream()
                bmp.compress(android.graphics.Bitmap.CompressFormat.JPEG, 75, out)
                bmp.recycle()
                val encoded = "data:image/jpeg;base64," + android.util.Base64.encodeToString(out.toByteArray(), android.util.Base64.NO_WRAP)
                synchronized(thumbCache) { thumbCache[key] = encoded }
                encoded
            } catch (e: Exception) {
                Log.w("nokcam", "Не удалось создать миниатюру снимка", e)
                ""
            }
        }

        @JavascriptInterface
        fun shareMedia(path: String) {
            runOnUiThread {
                try {
                    val file = File(path).canonicalFile
                    if (!file.path.startsWith(File(filesDir, "events").canonicalFile.path) || !file.isFile) return@runOnUiThread
                    val uri = androidx.core.content.FileProvider.getUriForFile(
                        this@MainActivity, "$packageName.files", file,
                    )
                    val mime = if (file.extension.equals("mp4", true)) "video/mp4" else "image/jpeg"
                    val intent = Intent(Intent.ACTION_SEND).apply {
                        type = mime
                        putExtra(Intent.EXTRA_STREAM, uri)
                        addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
                    }
                    startActivity(Intent.createChooser(intent, "Поделиться"))
                } catch (e: Exception) {
                    Log.e("nokcam", "Не удалось поделиться файлом", e)
                }
            }
        }

        @JavascriptInterface
        fun runHealthCheck(): String {
            val links = org.json.JSONArray()
            val camOk = GuardEngine.hasCameraPermission()
            val stJson = try { org.json.JSONObject(NativeBridge.statusJson()) } catch (e: Exception) { org.json.JSONObject() }
            val frames = stJson.optLong("frames_processed", 0)
            val freshFrame = stJson.optLong("last_frame_at_ms", 0L) > System.currentTimeMillis() - 3_000L
            links.put(org.json.JSONObject().put("kind", "Камера").put("ok", camOk && frames > 0 && freshFrame)
                .put("code", if (!camOk) "PERM-01" else if (frames == 0L || !freshFrame) "CAM-02" else "")
                .put("detail", if (camOk && frames > 0 && freshFrame) "Кадры идут ($frames)" else "Камера не даёт свежие кадры"))
            val stat = android.os.StatFs(filesDir.absolutePath)
            val freeMb = stat.availableBlocksLong * stat.blockSizeLong / (1024 * 1024)
            links.put(org.json.JSONObject().put("kind", "Память").put("ok", freeMb > 64)
                .put("code", if (freeMb > 64) "" else "MEM-01").put("detail", "Свободно $freeMb МБ"))
            val dbm = wifiDbm()
            val onWifi = GuardEngine.isOnWifi(applicationContext)
            val netOk = !onWifi || dbm > -90
            val signalWord = if (dbm >= -60) "отлично" else if (dbm >= -70) "хорошо" else if (dbm >= -80) "слабо" else "плохо"
            links.put(org.json.JSONObject().put("kind", "Сеть").put("ok", netOk)
                .put("code", if (netOk) "" else "NET-01")
                .put("detail", if (onWifi) "Wi-Fi: $signalWord ($dbm дБм)" else "Мобильная сеть (4G)"))
            // Neutral VPN diagnostics (spec 4.6): inform only, never disable or configure the VPN.
            val cm = getSystemService(Context.CONNECTIVITY_SERVICE) as android.net.ConnectivityManager
            val vpnActive = cm.allNetworks.any { net ->
                cm.getNetworkCapabilities(net)?.hasTransport(android.net.NetworkCapabilities.TRANSPORT_VPN) == true
            }
            links.put(org.json.JSONObject().put("kind", "VPN").put("ok", true).put("idle", true)
                .put("code", "")
                .put("detail", if (vpnActive) {
                    "Активен VPN — трафик идёт через него. Если P2P нестабилен, проверьте настройки VPN (nokcam не изменяет VPN)."
                } else {
                    "Не используется — прямое P2P-соединение"
                }))
            val hasToken = secretStore.hasToken()
            links.put(org.json.JSONObject().put("kind", "Telegram").put("ok", hasToken)
                .put("code", if (hasToken) "" else "TG-01")
                .put("detail", if (hasToken) "Бот подключён, тревоги уходят" else "Тревоги в Telegram не приходят — только локальная запись"))
            links.put(org.json.JSONObject().put("kind", "Удалённый доступ").put("ok", true).put("idle", true)
                .put("code", "").put("detail", "Готов — поднимается по запросу «Вживую»"))
            return org.json.JSONObject().put("ok", true).put("links", links).toString()
        }

        /** Pre-flight diagnostics: run local checks immediately, ping Telegram asynchronously. */
        @JavascriptInterface
        fun runPreFlightCheck(lang: String = "ru"): String {
            val ru = lang != "en"
            val settings = try { org.json.JSONObject(NativeBridge.homeStateJson()).optJSONObject("settings") } catch (e: Exception) { null }
            val checks = org.json.JSONArray()
            val camPerm = GuardEngine.hasCameraPermission()
            var stJson = try { org.json.JSONObject(NativeBridge.statusJson()) } catch (e: Exception) { org.json.JSONObject() }
            var lastFrame = stJson.optLong("last_frame_at_ms", 0L)
            var camFresh = lastFrame > System.currentTimeMillis() - 3_000L
            // If the camera was off in the background, give it up to 2.5 s to start and deliver a fresh frame
            // instead of immediately reporting CAM-02 based on a stale timestamp.
            if (camPerm && !camFresh) {
                val sinceMs = System.currentTimeMillis()
                GuardEngine.startCamera()
                val deadline = sinceMs + 2_500L
                while (System.currentTimeMillis() < deadline) {
                    Thread.sleep(200)
                    stJson = try { org.json.JSONObject(NativeBridge.statusJson()) } catch (e: Exception) { org.json.JSONObject() }
                    lastFrame = stJson.optLong("last_frame_at_ms", 0L)
                    if (lastFrame >= sinceMs) {
                        camFresh = true
                        break
                    }
                }
            }
            checks.put(org.json.JSONObject().put("id", "camera").put("title", if (ru) "Камера" else "Camera").put("required", true)
                .put("ok", camPerm && camFresh).put("code", if (!camPerm) "PERM-01" else if (!camFresh) "CAM-02" else "")
                .put("detail", when {
                    !ru -> when {
                        !camPerm -> "No camera permission — tap Allow"
                        !camFresh -> "Camera is not producing frames — restart the camera"
                        else -> "Frames are coming steadily"
                    }
                    !camPerm -> "Нет разрешения на камеру — нажмите «Разрешить»"
                    !camFresh -> "Камера не даёт кадры — перезапустите камеру"
                    else -> "Кадры идут стабильно"
                }))

            val stat = android.os.StatFs(filesDir.absolutePath)
            val freeMb = stat.availableBlocksLong * stat.blockSizeLong / (1024 * 1024)
            checks.put(org.json.JSONObject().put("id", "storage").put("title", if (ru) "Память" else "Storage").put("required", true)
                .put("ok", freeMb > 64).put("code", if (freeMb > 64) "" else "MEM-01")
                .put("detail", if (ru) {
                    if (freeMb > 64) "Свободно $freeMb МБ" else "Мало места ($freeMb МБ) — освободите память"
                } else {
                    if (freeMb > 64) "$freeMb MB free" else "Low storage ($freeMb MB) — free up space"
                }))

            val pwr = GuardEngine.readPowerStatus()
            val hot = pwr.tempC >= 45f
            val pwrWarn = pwr.insufficient || hot
            checks.put(org.json.JSONObject().put("id", "power").put("title", if (ru) "Питание" else "Power").put("required", false)
                .put("ok", !pwrWarn).put("code", if (hot) "PWR-02" else if (pwr.insufficient) "PWR-03" else "")
                .put("detail", when {
                    !ru -> when {
                        hot -> "Device is overheating (${pwr.tempC.toInt()} °C) — move out of direct sunlight"
                        !pwr.hasBattery -> "External power (no battery installed)"
                        pwr.insufficient -> "Weak cable: battery drains while plugged in (${pwr.levelPct}%). Plug into a wall outlet"
                        pwr.plugged -> "Charging · ${pwr.levelPct}%"
                        else -> "On battery · ${pwr.levelPct}%"
                    }
                    hot -> "Устройство перегревается (${pwr.tempC.toInt()} °C) — уберите с солнца"
                    !pwr.hasBattery -> "Внешнее питание (аккумулятор извлечён)"
                    pwr.insufficient -> "Кабель даёт мало энергии: заряд падает даже на зарядке (${pwr.levelPct} %). Подключите к розетке"
                    pwr.plugged -> "На зарядке · ${pwr.levelPct} %"
                    else -> "От батареи · ${pwr.levelPct} %"
                }))

            val needMic = settings?.optBoolean("night_hearing", false) == true || settings?.optBoolean("record_audio", false) == true
            if (needMic) {
                val micOk = hasMicrophonePermission()
                checks.put(org.json.JSONObject().put("id", "mic").put("title", if (ru) "Микрофон" else "Microphone").put("required", false)
                    .put("ok", micOk).put("code", if (micOk) "" else "PERM-02")
                    .put("detail", if (ru) {
                        if (micOk) "Микрофон доступен" else "Нет разрешения на микрофон для ночного слуха/записи"
                    } else {
                        if (micOk) "Microphone available" else "Microphone permission needed for night hearing/recording"
                    }))
            }

            val token = secretStore.getToken()
            val skew = GuardEngine.clockSkewMs
            if (kotlin.math.abs(skew) > 60_000L) {
                checks.put(org.json.JSONObject().put("id", "clock").put("title", if (ru) "Часы" else "Clock").put("required", false)
                    .put("ok", false).put("code", "TIME-01")
                    .put("detail", if (ru) "Часы устройства расходятся с сетью на ${kotlin.math.abs(skew) / 60_000} мин — включите авто-время"
                        else "Device clock differs from network by ${kotlin.math.abs(skew) / 60_000} min — enable automatic time"))
            }
            if (token == null) {
                checks.put(org.json.JSONObject().put("id", "telegram").put("title", "Telegram").put("required", false)
                    .put("ok", true).put("idle", true).put("code", "")
                    .put("detail", if (ru) "Локальный режим — тревоги сохраняются на устройстве" else "Local mode — alerts stay on this device"))
            } else {
                checks.put(org.json.JSONObject().put("id", "telegram").put("title", "Telegram").put("required", false)
                    .put("pending", true).put("ok", false).put("code", "")
                    .put("detail", if (ru) "Проверяем связь с ботом…" else "Checking connection to the bot…"))
                Thread {
                    try { GuardEngine.ensureTelegramIpPublic() } catch (_: Exception) {}
                    val res = try { NativeBridge.pingTelegram(token) } catch (e: Exception) { "{\"ok\":false,\"code\":\"NET-02\"}" }
                    runOnUiThread {
                        if (::webView.isInitialized) {
                            webView.evaluateJavascript("window.onPreFlightNetworkResult && window.onPreFlightNetworkResult($res)", null)
                        }
                    }
                }.start()
            }
            return org.json.JSONObject().put("checks", checks).toString()
        }

        @JavascriptInterface
        fun testSirenQuiet() {
            runOnUiThread { GuardEngine.playSiren(3_000, testQuiet = true) }
        }

        @JavascriptInterface
        fun startSiren(durationSecs: Int) {
            runOnUiThread { GuardEngine.playSiren(durationSecs * 1_000L, testQuiet = false) }
        }

        @JavascriptInterface
        fun stopSiren() {
            runOnUiThread { GuardEngine.stopSiren() }
        }

        @JavascriptInterface
        fun getPairingQr(): String {
            return try {
                val payload = LanHubServer.buildPairingPayload(applicationContext)
                val matrix = com.google.zxing.qrcode.QRCodeWriter().encode(
                    payload.toString(), com.google.zxing.BarcodeFormat.QR_CODE, 512, 512,
                )
                val bmp = android.graphics.Bitmap.createBitmap(512, 512, android.graphics.Bitmap.Config.ARGB_8888)
                for (x in 0 until 512) for (y in 0 until 512) {
                    bmp.setPixel(x, y, if (matrix.get(x, y)) android.graphics.Color.BLACK else android.graphics.Color.WHITE)
                }
                val out = java.io.ByteArrayOutputStream()
                bmp.compress(android.graphics.Bitmap.CompressFormat.PNG, 100, out)
                bmp.recycle()
                org.json.JSONObject()
                    .put("ok", true)
                    .put("code", payload.optString("code"))
                    .put("ip", payload.optString("ip"))
                    .put("p2pOk", payload.has("p2p"))
                    .put("p2p", payload.optString("p2p", ""))
                    .put("payload", payload.toString())
                    .put("p2pError", if (payload.has("p2p")) "" else "P2P-узел не готов")
                    .put("png", "data:image/png;base64," + android.util.Base64.encodeToString(out.toByteArray(), android.util.Base64.NO_WRAP))
                    .toString()
            } catch (e: Exception) {
                Log.e("nokcam", "Не удалось сгенерировать QR сопряжения", e)
                "{\"ok\":false}"
            }
        }

        @JavascriptInterface
        fun getP2pStatus(): String = P2pTransport.status().toString()

        @JavascriptInterface
        fun getP2pClientStatus(): String = P2pTransport.clientStatus().toString()

        @JavascriptInterface
        fun getP2pClientAddr(): String = P2pTransport.clientPeerAddrJson() ?: ""

        @JavascriptInterface
        fun startQrScan() {
            runOnUiThread {
                qrScanLauncher.launch(
                    com.journeyapps.barcodescanner.ScanOptions()
                        .setDesiredBarcodeFormats(com.journeyapps.barcodescanner.ScanOptions.QR_CODE)
                        .setPrompt("Наведите камеру на QR-код головного устройства")
                        .setBeepEnabled(false)
                )
            }
        }

        @JavascriptInterface
        fun getP2pAddr(): String = NativeBridge.getP2pAddr()

        @JavascriptInterface
        fun startBluetoothRelay(): String {
            BluetoothRelay.start(applicationContext)
            return BluetoothRelay.statusJson().toString()
        }

        @JavascriptInterface
        fun getBluetoothRelayStatus(): String = BluetoothRelay.statusJson().toString()

        @JavascriptInterface
        fun sealRelayTest(kind: String): String =
            NativeBridge.sealRelayPacket("poco-f3", 42L, kind, "")

        @JavascriptInterface
        fun startWebRtcLive(deviceId: String): String {
            val container = rootLayout ?: return "{\"ok\":false,\"error\":\"Нет контейнера\"}"
            val state = org.json.JSONObject(NativeBridge.homeStateJson())
            val device = (0 until (state.optJSONArray("devices")?.length() ?: 0))
                .mapNotNull { state.optJSONArray("devices")?.optJSONObject(it) }
                .firstOrNull { it.optString("id") == deviceId }
                ?: return "{\"ok\":false,\"error\":\"Камера не найдена\"}"
            val secret = LanHubServer.sharedSecret
            val prefs = getSharedPreferences(P2pTransport.PREFS, Context.MODE_PRIVATE)
            WebRtcSession.setIceServersJson(prefs.getString("ice_servers_json", null))
            val panel = android.widget.LinearLayout(this@MainActivity).apply {
                orientation = android.widget.LinearLayout.HORIZONTAL
                setPadding(12, 8, 12, 8)
                setBackgroundColor(0x99000000.toInt())
            }
            val soundBtn = android.widget.TextView(this@MainActivity).apply {
                text = "🔊"
                textSize = 20f
                setTextColor(android.graphics.Color.WHITE)
                gravity = android.view.Gravity.CENTER
                setPadding(28, 8, 28, 8)
                setOnClickListener {
                    audioMuted = !audioMuted
                    WebRtcSession.setViewerAudioEnabled(!audioMuted)
                    text = if (audioMuted) "🔇" else "🔊"
                }
            }
            val closeBtn = android.widget.TextView(this@MainActivity).apply {
                text = "✕"
                textSize = 20f
                setTextColor(android.graphics.Color.WHITE)
                gravity = android.view.Gravity.CENTER
                setPadding(28, 8, 28, 8)
                setOnClickListener { stopWebRtcLive() }
            }
            val talkBtn = android.widget.TextView(this@MainActivity).apply {
                text = "🎤"
                textSize = 20f
                gravity = android.view.Gravity.CENTER
                setPadding(28, 8, 28, 8)
                setOnTouchListener { _, ev ->
                    when (ev.action) {
                        android.view.MotionEvent.ACTION_DOWN -> {
                            // If WebRTC is connected, talk over it with minimal latency;
                            // otherwise voice goes in chunks over the encrypted serverless P2P tunnel.
                            if (WebRtcSession.isViewerConnected()) {
                                setPushToTalk(true)
                            } else {
                                startMegaphoneForDevice(deviceId)
                            }
                            setBackgroundColor(0xFF0A5242.toInt())
                            true
                        }
                        android.view.MotionEvent.ACTION_UP, android.view.MotionEvent.ACTION_CANCEL -> {
                            setPushToTalk(false)
                            P2pMegaphone.stop(sendLast = true)
                            setBackgroundColor(android.graphics.Color.TRANSPARENT)
                            true
                        }
                        else -> false
                    }
                }
            }
            panel.addView(soundBtn)
            panel.addView(talkBtn)
            panel.addView(closeBtn)
            val lp = FrameLayout.LayoutParams(-2, -2, android.view.Gravity.TOP or android.view.Gravity.END).apply {
                topMargin = dp(56)
                marginEnd = dp(16)
            }
            val uiHandler = android.os.Handler(android.os.Looper.getMainLooper())
            WebRtcSession.startViewer(
                applicationContext,
                container,
                exchange = { offer ->
                    val ans = LanCameraClient.callCamera(applicationContext, device, "/remote/webrtc", org.json.JSONObject(offer), secret)
                    Log.i("nokcam", "WebRTC SDP exchange ok=${ans.optBoolean("ok")} err=${ans.optString("error")}")
                    if (ans.optBoolean("ok")) {
                        // Start the 6 s no-frame timer only AFTER the camera answers: on 4G the P2P handshake
                        // can take ~5 s, and an early timer killed ICE before the first frame.
                        uiHandler.postDelayed({
                            if (liveOverlay === panel && WebRtcSession.viewerFramesReceived == 0) {
                                Log.w("nokcam", "WebRTC не дал ни одного кадра за 6 с после SDP (ICE=${WebRtcSession.isViewerConnected()}) — переключаемся на H.264 через P2P")
                                stopWebRtcLive()
                                if (!startH264Live(deviceId)) {
                                    webView.evaluateJavascript("window.onWebRtcFallback && window.onWebRtcFallback()", null)
                                }
                            }
                        }, 6_000L)
                    }
                    ans
                },
                onError = {
                    stopWebRtcLive()
                    if (!startH264Live(deviceId)) {
                        webView.evaluateJavascript("window.onWebRtcFallback && window.onWebRtcFallback()", null)
                    }
                },
            )
            liveOverlay = panel
            runOnUiThread {
                container.addView(panel, lp)
            }
            return "{\"ok\":true}"
        }

        @Volatile private var h264Player: H264PlayerView? = null
        @Volatile private var h264Panel: android.view.View? = null
        @Volatile private var h264StatsView: android.view.View? = null

        /** Native H.264 camera view through the local hub proxy (LAN or iroh P2P tunnel). */
        @JvmOverloads
        @JavascriptInterface
        fun startH264Live(deviceId: String, isRetry: Boolean = false): Boolean {
            val container = rootLayout ?: return false
            val state = org.json.JSONObject(NativeBridge.homeStateJson())
            val device = (0 until (state.optJSONArray("devices")?.length() ?: 0))
                .mapNotNull { state.optJSONArray("devices")?.optJSONObject(it) }
                .firstOrNull { it.optString("id") == deviceId } ?: return false
            val secret = LanHubServer.sharedSecret
            // Request a one-time live token on the camera (must be called from a background thread).
            val res = LanCameraClient.callCamera(applicationContext, device, "/remote/live", org.json.JSONObject(), secret)
            if (!res.optBoolean("ok")) {
                Log.w("nokcam", "H.264 live: камера не выдала токен: ${res.optString("error")}")
                return false
            }
            val token = res.optString("token", "")
            if (token.isEmpty()) return false
            val url = "http://127.0.0.1:${LanHubServer.PORT}/hub/proxy/$deviceId/$token/h264"
            val panel = android.widget.LinearLayout(this@MainActivity).apply {
                orientation = android.widget.LinearLayout.HORIZONTAL
                setPadding(12, 8, 12, 8)
                setBackgroundColor(0x99000000.toInt())
            }
            val player = H264PlayerView(this@MainActivity)
            var gotFirstFrame = false
            player.onError = { err ->
                Log.w("nokcam", "H.264 live ошибка: $err (первый кадр=$gotFirstFrame, повтор=$isRetry)")
                if (gotFirstFrame && !isRetry) {
                    // Brief 4G drop during an active stream: one silent retry before falling back to MJPEG.
                    android.os.Handler(android.os.Looper.getMainLooper()).postDelayed({
                        if (h264Player === player) {
                            Thread {
                                val ok = startH264Live(deviceId, isRetry = true)
                                if (!ok) fallbackToMjpeg()
                            }.start()
                        }
                    }, 600L)
                } else {
                    fallbackToMjpeg()
                }
            }
            player.onFirstFrame = {
                gotFirstFrame = true
                Log.i("nokcam", "H.264 live: первый кадр выведен на экран")
            }
            val statsView = android.widget.TextView(this@MainActivity).apply {
                text = "H.264 · подключение…"
                textSize = 12f
                setTextColor(android.graphics.Color.WHITE)
                setBackgroundColor(0x99000000.toInt())
                setPadding(14, 6, 14, 6)
            }
            player.onStats = { fps, kbps, delayMs, rot ->
                runOnUiThread {
                    statsView.text = "H.264 · $fps к/с · $kbps кбит/с · задержка ${delayMs} мс · поворот $rot°"
                }
            }
            val talkBtn = makeTalkButton(deviceId)
            val soundBtn = android.widget.TextView(this@MainActivity).apply {
                text = "🔊"
                textSize = 20f
                setTextColor(android.graphics.Color.WHITE)
                gravity = android.view.Gravity.CENTER
                setPadding(28, 8, 28, 8)
                setOnClickListener {
                    val p = h264Player ?: return@setOnClickListener
                    p.setMuted(!p.isMuted())
                    text = if (p.isMuted()) "🔇" else "🔊"
                }
            }
            val closeBtn = android.widget.TextView(this@MainActivity).apply {
                text = "✕"
                textSize = 20f
                setTextColor(android.graphics.Color.WHITE)
                gravity = android.view.Gravity.CENTER
                setPadding(28, 8, 28, 8)
                setOnClickListener { stopWebRtcLive() }
            }
            panel.addView(soundBtn)
            if (talkBtn != null) panel.addView(talkBtn)
            panel.addView(closeBtn)
            val lp = FrameLayout.LayoutParams(-2, -2, android.view.Gravity.TOP or android.view.Gravity.END).apply {
                topMargin = dp(56)
                marginEnd = dp(16)
            }
            runOnUiThread {
                stopWebRtcLive()
                container.addView(player, FrameLayout.LayoutParams(-1, -1, android.view.Gravity.CENTER))
                container.addView(panel, lp)
                container.addView(statsView, FrameLayout.LayoutParams(-2, -2, android.view.Gravity.TOP or android.view.Gravity.START).apply {
                    topMargin = dp(56)
                    marginStart = dp(16)
                })
                h264Player = player
                h264Panel = panel
                h264StatsView = statsView
                liveOverlay = panel
                player.start(url)
                android.os.Handler(android.os.Looper.getMainLooper()).postDelayed({
                    if (h264Player === player && !gotFirstFrame) {
                        Log.w("nokcam", "H.264 live: нет кадров за 15 с — откат на MJPEG")
                        fallbackToMjpeg()
                    }
                }, 15_000L)
            }
            return true
        }

        private fun fallbackToMjpeg() {
            runOnUiThread {
                if (h264Player != null || liveOverlay != null) {
                    stopWebRtcLive()
                    webView.evaluateJavascript("window.onWebRtcFallback && window.onWebRtcFallback()", null)
                }
            }
        }

        private fun stopH264Live() {
            val p = h264Player
            h264Player = null
            p?.release()
            runOnUiThread {
                (p?.parent as? android.view.ViewGroup)?.removeView(p)
                (h264Panel?.parent as? android.view.ViewGroup)?.removeView(h264Panel)
                h264Panel = null
            }
        }

        @JavascriptInterface
        fun setPeerNeverAutoArm(deviceId: String, value: Boolean): Boolean {
            // Owner flag (never-arm): hub-registry property used by mass-arm enumeration.
            // The flag is managed on the head node; the sticky directory import keeps it
            // across syncs, so no per-camera propagation is needed here.
            return NativeBridge.setPeerNeverAutoArm(deviceId, value)
        }

        @JavascriptInterface
        fun renameCamera(deviceId: String, name: String, zone: String): Boolean {
            val trimmed = name.trim()
            val app = applicationContext
            val p2pPrefs = app.getSharedPreferences(P2pTransport.PREFS, Context.MODE_PRIVATE)
            if (p2pPrefs.getString("device_id", "") == deviceId) {
                // Renaming this node itself: place_name lives in the core settings.
                NativeBridge.updateSettingsJson(org.json.JSONObject().put("place_name", trimmed).toString())
                return true
            }
            if (!NativeBridge.renameDevice(deviceId, trimmed, zone.trim())) return false
            // Propagate the new name to the camera itself so its next /ping does not revert the rename.
            val devices = org.json.JSONObject(NativeBridge.homeStateJson()).optJSONArray("devices")
            val target = devices?.let { arr ->
                (0 until arr.length()).mapNotNull { arr.optJSONObject(it) }
                    .firstOrNull { it.optString("id") == deviceId }
            }
            if (target != null) {
                Thread {
                    val r = LanCameraClient.callCamera(
                        app, target, "/remote/settings",
                        org.json.JSONObject().put("patch", org.json.JSONObject().put("place_name", trimmed)),
                        LanHubServer.sharedSecret,
                    )
                    if (!r.optBoolean("ok")) {
                        android.util.Log.w("nokcam", "Rename sync to $deviceId failed: ${r.optString("error")}")
                    }
                }.start()
            }
            return true
        }

        @Volatile private var liveOverlay: android.view.View? = null
        @Volatile private var audioMuted = false

        private fun dp(v: Int): Int = (v * resources.displayMetrics.density + 0.5f).toInt()

        @JavascriptInterface
        fun stopWebRtcLive() {
            WebRtcSession.stopViewer()
            P2pMegaphone.stop(sendLast = false)
            val hp = h264Player
            h264Player = null
            hp?.release()
            runOnUiThread {
                (liveOverlay?.parent as? android.view.ViewGroup)?.removeView(liveOverlay)
                (hp?.parent as? android.view.ViewGroup)?.removeView(hp)
                (h264StatsView?.parent as? android.view.ViewGroup)?.removeView(h264StatsView)
                h264StatsView = null
                liveOverlay = null
            }
        }

        @JavascriptInterface
        fun setWebRtcIceServers(json: String) {
            getSharedPreferences(P2pTransport.PREFS, Context.MODE_PRIVATE)
                .edit().putString("ice_servers_json", json).apply()
            WebRtcSession.setIceServersJson(json)
        }

        @JavascriptInterface
        fun setP2pRelay(relayUrl: String, relayToken: String): String {
            val payload = org.json.JSONObject()
                .put("relay_url", relayUrl.trim())
                .put("relay_token", relayToken.trim())
            val changed = P2pTransport.applyRelayConfig(applicationContext, payload)
            if (changed) {
                Thread {
                    val prefs = getSharedPreferences(P2pTransport.PREFS, Context.MODE_PRIVATE)
                    if (LanCameraClient.isPaired(applicationContext)) {
                        val hubAddr = prefs.getString("hub_p2p", "").orEmpty()
                        if (hubAddr.isNotBlank()) P2pTransport.resetClient(applicationContext, hubAddr)
                    } else {
                        P2pTransport.stop()
                        P2pTransport.ensureHub(applicationContext)
                    }
                }.start()
            }
            return org.json.JSONObject().put("ok", true).put("changed", changed).toString()
        }

        @JavascriptInterface
        fun sendBluetoothRelay(mac: String, kind: String): Boolean {
            val file = File(filesDir, "events/snapshots/bt_test_${System.currentTimeMillis()}.jpg")
            file.parentFile?.mkdirs()
            val latch = java.util.concurrent.CountDownLatch(1)
            var saved = false
            runOnUiThread {
                GuardEngine.takeManualSnapshot { snap ->
                    try {
                        snap.copyTo(file, overwrite = true)
                        saved = true
                    } catch (e: Exception) {
                        Log.w("nokcam", "Не удалось сохранить снимок для BLE-теста", e)
                    }
                    latch.countDown()
                }
            }
            latch.await(4, java.util.concurrent.TimeUnit.SECONDS)
            if (!saved) return false
            val b64 = android.util.Base64.encodeToString(file.readBytes(), android.util.Base64.NO_WRAP)
            val sealed = NativeBridge.sealRelayPacket("poco-f3", System.currentTimeMillis(), kind, b64)
            if (sealed.contains("\"error\"")) return false
            BluetoothRelay.sendToPeer(applicationContext, mac, sealed) { ok ->
                Log.i("nokcam", "Bluetooth-ретрансляция на $mac: $ok")
            }
            return true
        }

        @JavascriptInterface
        fun pairWithCode(ip: String, code: String, p2pAddr: String, role: String = "Camera", zone: String = "Основная"): String {
            return try {
                LanCameraClient.pair(
                    this@MainActivity,
                    ip.trim(),
                    code.trim(),
                    DeviceCapabilities.friendlyModelName(),
                    p2pAddr.trim().takeIf { it.isNotEmpty() },
                    role,
                    zone,
                ).toString()
            } catch (e: Exception) {
                Log.e("nokcam", "Ошибка сопряжения с хабом", e)
                "{\"ok\":false,\"error\":\"Ошибка сопряжения\"}"
            }
        }

        @JavascriptInterface
        fun getLocalRole(): String =
            getSharedPreferences(P2pTransport.PREFS, Context.MODE_PRIVATE).getString("local_role", "Hub") ?: "Hub"

        @JavascriptInterface
        fun getRemoteHubState(): String = LanCameraClient.fetchHubState(this@MainActivity).toString()

        /** Hub info for the "Hub Camera" tile on the camera device. */
        @JavascriptInterface
        fun getPairedHubInfo(): String {
            val prefs = getSharedPreferences(P2pTransport.PREFS, Context.MODE_PRIVATE)
            val hubP2p = prefs.getString("hub_p2p", null)
            if (hubP2p.isNullOrBlank()) return "{\"paired\":false}"
            return org.json.JSONObject()
                .put("paired", true)
                .put("name", prefs.getString("hub_place_name", "Головное устройство"))
                .put("lastSeenMs", prefs.getLong("hub_last_seen_ms", 0L))
                .put("on_wifi", GuardEngine.isOnWifi(applicationContext))
                .toString()
        }

        /** View the head node's camera from a camera via the client P2P tunnel (reverse direction). */
        @JavascriptInterface
        fun startHubCameraLive(): Boolean {
            val container = rootLayout ?: return false
            val prefs = getSharedPreferences(P2pTransport.PREFS, Context.MODE_PRIVATE)
            val hubP2p = prefs.getString("hub_p2p", null)?.takeIf { it.isNotBlank() } ?: return false
            var port = P2pTransport.restoreIfNeeded(applicationContext)
            if (port <= 0) {
                val res = P2pTransport.ensureClient(applicationContext, hubP2p)
                if (!res.optBoolean("ok")) return false
                port = res.optInt("port", 0)
            }
            if (port <= 0) return false
            // Also cache the hub name for the tile caption.
            val hubState = LanCameraClient.fetchHubState(applicationContext)
            if (hubState.optBoolean("ok")) {
                prefs.edit().putString("hub_place_name", hubState.optString("place_name", "Головное устройство")).apply()
            }
            showPeerH264Overlay("http://127.0.0.1:$port/preview/h264", "хаб")
            return true
        }

        /** List of peer system cameras received during pairing (for direct viewing without the hub). */
        @JavascriptInterface
        fun getPeerDirectory(): String {
            val prefs = getSharedPreferences(P2pTransport.PREFS, Context.MODE_PRIVATE)
            val raw = prefs.getString("peer_directory", "[]") ?: "[]"
            return org.json.JSONObject().put("peers", org.json.JSONArray(raw)).toString()
        }

        /** Direct view of a peer camera via its P2P address from the peer directory. */
        @JavascriptInterface
        fun startPeerCameraLive(peerId: String): Boolean {
            val prefs = getSharedPreferences(P2pTransport.PREFS, Context.MODE_PRIVATE)
            val peers = org.json.JSONArray(prefs.getString("peer_directory", "[]") ?: "[]")
            var peer: org.json.JSONObject? = null
            for (i in 0 until peers.length()) {
                val p = peers.optJSONObject(i)
                if (p?.optString("id") == peerId) { peer = p; break }
            }
            val p2pAddr = peer?.optString("p2p_addr")?.takeIf { it.isNotBlank() } ?: return false
            val port = P2pTransport.ensurePeerTunnel(peerId, p2pAddr)
            if (port <= 0) return false
            showPeerH264Overlay("http://127.0.0.1:$port/preview/h264", peer.optString("name", "камера"), peerId)
            return true
        }

        private fun showPeerH264Overlay(url: String, label: String, talkDeviceId: String? = null) {
            val container = rootLayout ?: return
            val panel = android.widget.LinearLayout(this@MainActivity).apply {
                orientation = android.widget.LinearLayout.HORIZONTAL
                setPadding(12, 8, 12, 8)
                setBackgroundColor(0x99000000.toInt())
            }
            val player = H264PlayerView(this@MainActivity)
            val statsView = android.widget.TextView(this@MainActivity).apply {
                text = "H.264 · подключение…"
                textSize = 12f
                setTextColor(android.graphics.Color.WHITE)
                setBackgroundColor(0x99000000.toInt())
                setPadding(14, 6, 14, 6)
            }
            var gotFirstFrame = false
            var retryCount = 0
            player.onError = { err ->
                Log.w("nokcam", "H.264 ($label) ошибка: $err (повтор $retryCount)")
                if (retryCount < 4 && h264Player === player) {
                    // A Wi-Fi <-> 4G switch takes a few seconds for QUIC migration — wait for the tunnel instead of closing the stream.
                    retryCount++
                    runOnUiThread {
                        if (h264Player === player) {
                            statsView.text = "H.264 ($label) · переподключение… ($retryCount/4)"
                            android.os.Handler(android.os.Looper.getMainLooper()).postDelayed({
                                if (h264Player === player) player.start(url)
                            }, 3_000L)
                        }
                    }
                } else {
                    runOnUiThread {
                        stopWebRtcLive()
                        android.widget.Toast.makeText(this@MainActivity, "Камера недоступна: $err", android.widget.Toast.LENGTH_SHORT).show()
                    }
                }
            }
            player.onFirstFrame = {
                gotFirstFrame = true
                retryCount = 0
            }
            player.onStats = { fps, kbps, delayMs, rot ->
                runOnUiThread {
                    statsView.text = "H.264 ($label) · $fps к/с · $kbps кбит/с · задержка ${delayMs} мс · поворот $rot°"
                }
            }
            val talkBtn = makeTalkButton(talkDeviceId)
            val soundBtn = android.widget.TextView(this@MainActivity).apply {
                text = "🔊"
                textSize = 20f
                setTextColor(android.graphics.Color.WHITE)
                gravity = android.view.Gravity.CENTER
                setPadding(28, 8, 28, 8)
                setOnClickListener {
                    val p = h264Player ?: return@setOnClickListener
                    p.setMuted(!p.isMuted())
                    text = if (p.isMuted()) "🔇" else "🔊"
                }
            }
            val closeBtn = android.widget.TextView(this@MainActivity).apply {
                text = "✕"
                textSize = 20f
                setTextColor(android.graphics.Color.WHITE)
                gravity = android.view.Gravity.CENTER
                setPadding(28, 8, 28, 8)
                setOnClickListener { stopWebRtcLive() }
            }
            panel.addView(soundBtn)
            if (talkBtn != null) panel.addView(talkBtn)
            panel.addView(closeBtn)
            val lp = FrameLayout.LayoutParams(-2, -2, android.view.Gravity.TOP or android.view.Gravity.END).apply {
                topMargin = dp(56)
                marginEnd = dp(16)
            }
            runOnUiThread {
                stopWebRtcLive()
                container.addView(player, FrameLayout.LayoutParams(-1, -1, android.view.Gravity.CENTER))
                container.addView(panel, lp)
                container.addView(statsView, FrameLayout.LayoutParams(-2, -2, android.view.Gravity.TOP or android.view.Gravity.START).apply {
                    topMargin = dp(56)
                    marginStart = dp(16)
                })
                h264Player = player
                h264Panel = panel
                h264StatsView = statsView
                liveOverlay = panel
                player.start(url)
                android.os.Handler(android.os.Looper.getMainLooper()).postDelayed({
                    if (h264Player === player && !gotFirstFrame) {
                        stopWebRtcLive()
                        android.widget.Toast.makeText(this@MainActivity, "Камера не отдала кадры за 15 с", android.widget.Toast.LENGTH_SHORT).show()
                    }
                }, 15_000L)
            }
        }

        @JavascriptInterface
        fun getLinkQuality(deviceId: String, online: Boolean): String =
            LinkQualityMonitor.statusJson(this@MainActivity, deviceId, online).toString()

        /** Live link diagnostics to the camera: RTT, Wi-Fi RSSI, path type, and P2P tunnel state. */
        @JavascriptInterface
        fun getCameraDiagnostics(deviceId: String): String {
            val state = org.json.JSONObject(NativeBridge.homeStateJson())
            val device = (0 until (state.optJSONArray("devices")?.length() ?: 0))
                .mapNotNull { state.optJSONArray("devices")?.optJSONObject(it) }
                .firstOrNull { it.optString("id") == deviceId }
                ?: return "{\"ok\":false,\"error\":\"Камера не найдена\"}"
            val online = device.optBoolean("online", false)
            val secret = LanHubServer.sharedSecret
            val pingStart = android.os.SystemClock.elapsedRealtime()
            val res = LanCameraClient.callCamera(applicationContext, device, "/ping", org.json.JSONObject(), secret)
            val rttMs = android.os.SystemClock.elapsedRealtime() - pingStart
            if (res.optBoolean("ok")) LinkQualityMonitor.recordRtt(deviceId, rttMs)
            val lq = LinkQualityMonitor.statusJson(applicationContext, deviceId, online && res.optBoolean("ok"))
            val p2pAddr = device.optString("p2p_addr", "")
            val ip = device.optString("address", "")
            return org.json.JSONObject()
                .put("ok", true)
                .put("reachable", res.optBoolean("ok"))
                .put("rtt_ms", if (res.optBoolean("ok")) rttMs else -1L)
                .put("level", lq.optString("level"))
                .put("rssi_dbm", lq.optInt("rssi_dbm"))
                .put("has_lan", ip.isNotBlank() && ip != "127.0.0.1" && GuardEngine.isOnWifi(applicationContext))
                .put("has_p2p", p2pAddr.isNotBlank())
                .put("last_seen_ms", device.optLong("last_seen_ms", 0L))
                .put("error", if (res.optBoolean("ok")) "" else res.optString("error", "Нет ответа"))
                .toString()
        }

        @JavascriptInterface
        fun setCameraTrap(enabled: Boolean) {
            getSharedPreferences("nokcam", Context.MODE_PRIVATE)
                .edit().putBoolean("camera_trap_enabled", enabled).apply()
            CameraTrapScheduler.sync(this@MainActivity)
        }

        @JavascriptInterface
        fun startVoiceClip(): Boolean {
            if (androidx.core.content.ContextCompat.checkSelfPermission(
                    this@MainActivity, android.Manifest.permission.RECORD_AUDIO,
                ) != android.content.pm.PackageManager.PERMISSION_GRANTED
            ) {
                requestMicrophonePermission()
                return false
            }
            return VoiceClipRecorder.start(this@MainActivity)
        }

        @JavascriptInterface
        fun cancelVoiceClip() {
            VoiceClipRecorder.cancel()
        }

        @JavascriptInterface
        fun stopVoiceClip(deviceId: String): String {
            val file = VoiceClipRecorder.stop()
                ?: return "{\"ok\":false,\"error\":\"Запись слишком короткая или не удалась\"}"
            return try {
                val b64 = android.util.Base64.encodeToString(file.readBytes(), android.util.Base64.NO_WRAP)
                file.delete()
                val body = org.json.JSONObject().put("device_id", deviceId).put("audio_b64", b64)
                val conn = java.net.URL("http://127.0.0.1:${LanHubServer.PORT}/hub/camera/voice")
                    .openConnection() as java.net.HttpURLConnection
                conn.requestMethod = "POST"
                conn.connectTimeout = 3_000
                conn.readTimeout = 20_000
                conn.doOutput = true
                val bytes = body.toString().toByteArray(Charsets.UTF_8)
                conn.setFixedLengthStreamingMode(bytes.size)
                conn.setRequestProperty("Content-Type", "application/json; charset=utf-8")
                conn.outputStream.use { it.write(bytes) }
                val stream = if (conn.responseCode in 200..299) conn.inputStream else conn.errorStream
                val text = stream.bufferedReader(Charsets.UTF_8).use { it.readText() }
                conn.disconnect()
                text
            } catch (e: Exception) {
                android.util.Log.w("nokcam", "Ошибка отправки голосового на камеру", e)
                org.json.JSONObject().put("ok", false).put("error", e.message ?: "network").toString()
            }
        }

        @JavascriptInterface
        fun setPushToTalk(active: Boolean) {
            if (active && androidx.core.content.ContextCompat.checkSelfPermission(
                    this@MainActivity, android.Manifest.permission.RECORD_AUDIO,
                ) != android.content.pm.PackageManager.PERMISSION_GRANTED
            ) {
                requestMicrophonePermission()
                return
            }
            WebRtcSession.setPushToTalk(active)
        }

        /** Live megaphone over the P2P tunnel (without WebRTC or a server): hold the button in MJPEG mode. */
        @JavascriptInterface
        fun setMegaphone(active: Boolean, deviceId: String): Boolean {
            return if (active) {
                if (androidx.core.content.ContextCompat.checkSelfPermission(
                        this@MainActivity, android.Manifest.permission.RECORD_AUDIO,
                    ) != android.content.pm.PackageManager.PERMISSION_GRANTED
                ) {
                    requestMicrophonePermission()
                    false
                } else {
                    // Release the microphone from any background WebRTC session before MediaRecorder starts.
                    WebRtcSession.stopViewer()
                    startMegaphoneForDevice(deviceId)
                }
            } else {
                P2pMegaphone.stop(sendLast = true)
                true
            }
        }

        private fun makeTalkButton(deviceId: String?): android.widget.TextView? {
            if (deviceId.isNullOrBlank()) return null
            return android.widget.TextView(this@MainActivity).apply {
                text = "🎤"
                textSize = 20f
                gravity = android.view.Gravity.CENTER
                setPadding(28, 8, 28, 8)
                setOnTouchListener { _, ev ->
                    when (ev.action) {
                        android.view.MotionEvent.ACTION_DOWN -> {
                            startMegaphoneForDevice(deviceId)
                            setBackgroundColor(0xFF0A5242.toInt())
                            true
                        }
                        android.view.MotionEvent.ACTION_UP, android.view.MotionEvent.ACTION_CANCEL -> {
                            P2pMegaphone.stop(sendLast = true)
                            setBackgroundColor(android.graphics.Color.TRANSPARENT)
                            true
                        }
                        else -> false
                    }
                }
            }
        }

        private fun startMegaphoneForDevice(deviceId: String): Boolean {
            val state = org.json.JSONObject(NativeBridge.homeStateJson())
            val devices = state.optJSONArray("devices") ?: return false
            val device = (0 until devices.length()).mapNotNull { devices.optJSONObject(it) }
                .firstOrNull { it.optString("id") == deviceId } ?: return false
            return P2pMegaphone.start(applicationContext, device)
        }

        @JavascriptInterface
        fun hubCameraRequest(action: String, deviceId: String, armed: Boolean, delaySecs: Int): String {
            return try {
                val body = org.json.JSONObject()
                    .put("device_id", deviceId)
                    .put("armed", armed)
                    .put("local_delay_secs", delaySecs)
                val conn = java.net.URL("http://127.0.0.1:${LanHubServer.PORT}/hub/camera/$action")
                    .openConnection() as java.net.HttpURLConnection
                conn.requestMethod = "POST"
                conn.connectTimeout = 3_000
                conn.readTimeout = 20_000
                conn.doOutput = true
                val bytes = body.toString().toByteArray(Charsets.UTF_8)
                conn.setFixedLengthStreamingMode(bytes.size)
                conn.setRequestProperty("Content-Type", "application/json; charset=utf-8")
                conn.outputStream.use { it.write(bytes) }
                val stream = if (conn.responseCode in 200..299) conn.inputStream else conn.errorStream
                val text = stream.bufferedReader(Charsets.UTF_8).use { it.readText() }
                conn.disconnect()
                text
            } catch (e: Exception) {
                android.util.Log.w("nokcam", "Ошибка команды камерам ($action)", e)
                org.json.JSONObject().put("ok", false).put("error", e.message ?: "network").toString()
            }
        }

        /** Request fresh standby covers from all system cameras for multiview. */
        @JavascriptInterface
        fun refreshRemoteCovers(): Boolean {
            return try {
                val ctx = applicationContext
                Thread {
                    try { GuardEngine.requestStandbyCovers(ctx) } catch (e: Exception) {
                        android.util.Log.w("nokcam", "Ошибка обновления обложек: ${e.message}")
                    }
                }.start()
                true
            } catch (e: Exception) {
                false
            }
        }

        /** Arm or disarm a zone (zoned guard, spec 5.11). */
        @JavascriptInterface
        fun setZoneGuard(zone: String, armed: Boolean): Boolean {
            return try { NativeBridge.setZoneGuard(zone, armed) } catch (e: Exception) {
                android.util.Log.w("nokcam", "Ошибка переключения охраны зоны: ${e.message}")
                false
            }
        }

        /**
         * Assigns a new head node using the system PIN.
         * During the switch (~5–15 s), control is partially degraded: the old hub waits for the new one to acknowledge.
         */
        @JavascriptInterface
        fun assignNewHub(deviceId: String, pin: String): String {
            return try {
                if (!prefs.getBoolean("pin_set", false)) {
                    return org.json.JSONObject().put("ok", false)
                        .put("error", "Сначала задайте 4-значный PIN в настройках безопасности").toString()
                }
                val verified = pin.length == 4 && secretStore.verifyPin(pin)
                val arg = if (verified) "__verified__" else pin
                val check = org.json.JSONObject(NativeBridge.verifyOwnerPin(arg, true))
                when (check.optString("result")) {
                    "unlocked" -> GuardEngine.transferHubTo(applicationContext, deviceId, manual = true).toString()
                    "wait" -> org.json.JSONObject().put("ok", false)
                        .put("error", "Слишком много попыток. Подождите ${check.optLong("remaining_ms") / 1000 + 1} с").toString()
                    else -> org.json.JSONObject().put("ok", false).put("error", "Неверный PIN").toString()
                }
            } catch (e: Exception) {
                android.util.Log.w("nokcam", "Ошибка назначения нового головного: ${e.message}")
                org.json.JSONObject().put("ok", false).put("error", e.message ?: "transfer error").toString()
            }
        }

        @JavascriptInterface
        fun exportHubRecoveryCode(): String = GuardEngine.exportHubRecoveryCode(applicationContext).toString()

        @JavascriptInterface
        fun guardReadinessJson(): String =
            GuardEngine.guardReadinessJson.ifEmpty {
                val armed = org.json.JSONObject(NativeBridge.homeStateJson()).optString("guard", "off") != "off"
                GuardEngine.evaluateGuardReadiness(applicationContext, force = true, armed = armed)
                GuardEngine.guardReadinessJson
            }

        @JavascriptInterface
        fun restoreHubFromCode(rawCode: String): String = GuardEngine.restoreHubFromCode(applicationContext, rawCode).toString()

        @JavascriptInterface
        fun getProfileState(): String = try {
            GuardEngine.syncOwnerProfile(applicationContext)
            NativeBridge.profileStateJson()
        } catch (e: Exception) {
            "{\"initialized\":false}"
        }

        @JavascriptInterface
        fun saveOwnerProfile(displayName: String, email: String): Boolean =
            NativeBridge.saveOwnerProfile(displayName, email)

        @JavascriptInterface
        fun createSite(name: String): String = NativeBridge.createSite(name, "")

        @JavascriptInterface
        fun renameSite(siteId: String, name: String): Boolean = NativeBridge.renameSite(siteId, name)

        @JavascriptInterface
        fun deleteSite(siteId: String): Boolean = NativeBridge.deleteSite(siteId)

        @JavascriptInterface
        fun setActiveSite(siteId: String): Boolean {
            val ok = NativeBridge.setActiveSite(siteId)
            if (ok) GuardEngine.refreshRemoteSite(applicationContext, siteId)
            return ok
        }

        @JavascriptInterface
        fun transferCameraToSite(deviceId: String, fromSiteId: String, toSiteId: String, name: String, zone: String): String {
            return GuardEngine.transferCameraToSite(applicationContext, deviceId, fromSiteId, toSiteId, name, zone).toString()
        }

        @JavascriptInterface
        fun importProfileSites(sitesJson: String): Boolean = NativeBridge.importProfileSites(sitesJson)

        @JavascriptInterface
        fun assignUnassigned(deviceId: String, siteId: String, name: String, zone: String): String =
            GuardEngine.assignUnassignedDevice(applicationContext, deviceId, siteId, name, zone).toString()

        @JavascriptInterface
        fun removeUnassigned(deviceId: String): Boolean = NativeBridge.removeUnassigned(deviceId)

        @JavascriptInterface
        fun createProfileQr(): String {
            return try {
                val p2p = P2pTransport.ensureHub(applicationContext)
                if (p2p.optBoolean("ok") && !p2p.optString("addr").contains("\"Relay\"")) {
                    val deadline = System.currentTimeMillis() + 2_000L
                    while (System.currentTimeMillis() < deadline) {
                        val fresh = P2pTransport.peerAddrJson() ?: break
                        if (fresh.contains("\"Relay\"")) { p2p.put("addr", fresh); break }
                        Thread.sleep(150)
                    }
                }
                val ticket = org.json.JSONObject(NativeBridge.createProfileTicket(
                    LanHubServer.localIp, p2p.optString("addr", "")
                ))
                if (!ticket.optBoolean("ok")) return ticket.toString()
                val matrix = com.google.zxing.qrcode.QRCodeWriter().encode(
                    ticket.optString("token"), com.google.zxing.BarcodeFormat.QR_CODE, 512, 512,
                )
                val bmp = android.graphics.Bitmap.createBitmap(512, 512, android.graphics.Bitmap.Config.ARGB_8888)
                for (x in 0 until 512) for (y in 0 until 512) {
                    bmp.setPixel(x, y, if (matrix.get(x, y)) android.graphics.Color.BLACK else android.graphics.Color.WHITE)
                }
                val out = java.io.ByteArrayOutputStream()
                bmp.compress(android.graphics.Bitmap.CompressFormat.PNG, 100, out)
                bmp.recycle()
                ticket.put("png", "data:image/png;base64," + android.util.Base64.encodeToString(out.toByteArray(), android.util.Base64.NO_WRAP))
                ticket.toString()
            } catch (e: Exception) {
                Log.e("nokcam", "Не удалось создать QR профиля", e)
                "{\"ok\":false}"
            }
        }

        @JavascriptInterface
        fun joinProfileToken(token: String, pool: String = "unassigned"): String =
            GuardEngine.joinProfileToken(applicationContext, token, pool).toString()

        @JavascriptInterface
        fun setBackupPool(targetId: String, poolId: String, spillover: Boolean): Boolean =
            NativeBridge.setBackupPool(targetId, poolId, spillover)

        @JavascriptInterface
        fun checkBackupHealth(): String = NativeBridge.checkBackupHealth()

        @JavascriptInterface
        fun listWebhooks(): String = NativeBridge.listWebhooks()

        @JavascriptInterface
        fun addWebhook(name: String, url: String, kind: String, secret: String): String =
            NativeBridge.addWebhook(name, url, kind, secret)

        @JavascriptInterface
        fun removeWebhook(id: String): Boolean = NativeBridge.removeWebhook(id)

        @JavascriptInterface
        fun enqueueWebhooks(title: String, body: String, priority: String): Int =
            NativeBridge.enqueueWebhooks(title, body, priority)

        @JavascriptInterface
        fun processWebhooks(maxTasks: Int): String = NativeBridge.processWebhooks(maxTasks)

        @JavascriptInterface
        fun getPeerThumb(deviceId: String): String {
            return try {
                val file = java.io.File(cacheDir, "peer_${deviceId.hashCode()}.jpg")
                if (file.isFile) "data:image/jpeg;base64," + android.util.Base64.encodeToString(file.readBytes(), android.util.Base64.NO_WRAP) else ""
            } catch (e: Exception) { "" }
        }

        /** Device capability profile: hardware features and missing permissions (spec, sec. 5.8). */
        @JavascriptInterface
        fun getDeviceCapabilities(lang: String = "ru"): String {
            val ru = lang != "en"
            val pm = packageManager
            val am = getSystemService(Context.ACTIVITY_SERVICE) as android.app.ActivityManager
            val mem = android.app.ActivityManager.MemoryInfo().also { am.getMemoryInfo(it) }
            val sm = getSystemService(Context.SENSOR_SERVICE) as android.hardware.SensorManager
            val cams = GuardEngine.listCameras()
            val hasMic = pm.hasSystemFeature(PackageManager.FEATURE_MICROPHONE)
            val micGranted = hasMicrophonePermission()
            val hasAccel = sm.getDefaultSensor(android.hardware.Sensor.TYPE_ACCELEROMETER) != null
            val items = org.json.JSONArray()
                .put(org.json.JSONObject().put("title", if (ru) "Камеры" else "Cameras").put("status", if (cams.isNotEmpty()) "ok" else "bad")
                    .put("detail", if (ru) "${cams.size} шт. · вспышка: ${if (cams.any { it.hasFlash }) "есть" else "нет"}"
                        else "${cams.size} · flash: ${if (cams.any { it.hasFlash }) "yes" else "no"}"))
                .put(org.json.JSONObject().put("title", if (ru) "Память" else "Memory").put("status", if (mem.totalMem >= 1_500_000_000L) "ok" else "warn")
                    .put("detail", "${if (ru) "ОЗУ" else "RAM"} ${mem.totalMem / (1024 * 1024)} MB"))
                .put(org.json.JSONObject().put("title", if (ru) "Микрофон (ночной слух и звук)" else "Microphone (night hearing & audio)")
                    .put("status", if (!hasMic) "bad" else if (micGranted) "ok" else "warn")
                    .put("detail", if (ru) {
                        if (!hasMic) "Микрофона нет — функции со звуком недоступны" else if (micGranted) "Доступен" else "Нужно разрешение при включении ночного слуха"
                    } else {
                        if (!hasMic) "No microphone — audio features unavailable" else if (micGranted) "Available" else "Permission needed when night hearing is enabled"
                    }))
                .put(org.json.JSONObject().put("title", if (ru) "Защита от вскрытия (акселерометр)" else "Tamper detection (accelerometer)")
                    .put("status", if (hasAccel) "ok" else "bad")
                    .put("detail", if (ru) {
                        if (hasAccel) "Сдвиг и удар отслеживаются локально" else "Акселерометр отсутствует"
                    } else {
                        if (hasAccel) "Movement and impact tracked locally" else "Accelerometer missing"
                    }))
                .put(org.json.JSONObject().put("title", if (ru) "Патч безопасности Android" else "Android security patch")
                    .put("status", "ok")
                    .put("detail", if (Build.VERSION.SDK_INT >= 31) Build.VERSION.SECURITY_PATCH else "Android ${Build.VERSION.RELEASE}"))
            return org.json.JSONObject()
                .put("device", "${Build.MANUFACTURER} ${Build.MODEL} · Android ${Build.VERSION.RELEASE} (SDK ${Build.VERSION.SDK_INT})")
                .put("items", items)
                .toString()
        }

        @JavascriptInterface
        fun chooseExportFolder() {
            runOnUiThread { storageFolderLauncher.launch(null) }
        }

        /** Full system reset (spec, sec. 5.15): stops background work, wipes keys, settings, and optionally recordings. */
        @JavascriptInterface
        fun factoryReset(wipeMedia: Boolean) {
            NativeBridge.disarm()
            GuardEngine.stopSiren()
            GuardEngine.stopCamera()
            // Remove all background triggers and tunnels so the device can be moved
            // to another apartment or joined to a new system without conflicts.
            GuardService.stop(this@MainActivity)
            GuardWatchdog.cancel(this@MainActivity)
            (getSystemService(Context.JOB_SCHEDULER_SERVICE) as android.app.job.JobScheduler).cancel(4177)
            PerimeterManager.stop(this@MainActivity)
            HotspotManager.stop(this@MainActivity)
            P2pTransport.stop()
            for (name in listOf("nokcam_secrets", "nokcam_lan", "nokcam_tg", "nokcam_emergency", packageName + "_preferences")) {
                getSharedPreferences(name, Context.MODE_PRIVATE).edit().clear().apply()
            }
            try {
                val ks = java.security.KeyStore.getInstance("AndroidKeyStore").apply { load(null) }
                if (ks.containsAlias("nokcam_master_key")) ks.deleteEntry("nokcam_master_key")
            } catch (e: Exception) {
                Log.w("nokcam", "Не удалось удалить ключ Keystore при сбросе", e)
            }
            val root = filesDir
            for (f in root.listFiles().orEmpty()) {
                if (f.name == "events" && !wipeMedia) continue
                if (f.isDirectory) f.deleteRecursively() else f.delete()
            }
            runOnUiThread {
                val intent = packageManager.getLaunchIntentForPackage(packageName)
                intent?.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_CLEAR_TASK)
                if (intent != null) startActivity(intent)
                finish()
            }
        }

        @JavascriptInterface
        fun listBackupTargets(): String = NativeBridge.listBackupTargets()

        @JavascriptInterface
        fun testBackupTarget(json: String): String = NativeBridge.testBackupTarget(json)

        @JavascriptInterface
        fun addBackupTarget(json: String, testFirst: Boolean): String {
            val patched = try {
                val obj = org.json.JSONObject(json)
                val inner = obj.optJSONObject("config")
                if (inner != null && inner.has("bot_token") && inner.optString("bot_token").isBlank()) {
                    val mainToken = secretStore.getToken()
                    if (!mainToken.isNullOrBlank()) inner.put("bot_token", mainToken)
                }
                obj.toString()
            } catch (e: Exception) { json }
            return NativeBridge.addBackupTarget(patched, testFirst)
        }

        @JavascriptInterface
        fun removeBackupTarget(id: String): Boolean = NativeBridge.removeBackupTarget(id)

        @JavascriptInterface
        fun getBackupRecoveryPhrase(id: String): String = NativeBridge.getBackupRecoveryPhrase(id) ?: ""

        @JavascriptInterface
        fun restoreBackupKey(id: String, words: String): String =
            NativeBridge.restoreBackupKey(id, words)

        @JavascriptInterface
        fun processBackupNow(): String = NativeBridge.processBackupQueue(true, 5)

        @JavascriptInterface
        fun startCloudOAuth(provider: String, clientId: String, clientSecret: String, name: String, encrypt: Boolean): String {
            return CloudOAuthManager.startLogin(applicationContext, provider, clientId, clientSecret, name, encrypt)
        }

        @JavascriptInterface
        fun startLiveView(): String {
            if (!hasCameraPermission()) {
                return org.json.JSONObject().put("ok", false).put("error", "Нет доступа к камере").toString()
            }
            val res = org.json.JSONObject(NativeBridge.startLiveSession("ui"))
            if (res.optBoolean("ok")) {
                GuardEngine.startCamera()
                GuardEngine.onLiveSessionChanged(true)
                res.put("port", LanHubServer.PORT)
            }
            return res.toString()
        }

        @JavascriptInterface
        fun stopLiveView(token: String) {
            NativeBridge.stopLiveSession(token)
            GuardEngine.onLiveSessionChanged(false)
        }

        @JavascriptInterface
        fun getExportFolderName(): String =
            prefs.getString("export_tree_uri", null)?.let { android.net.Uri.parse(it).lastPathSegment ?: "Выбранная папка" } ?: ""

        @JavascriptInterface
        fun checkUpdatesNow(): String {
            val cached = prefs.getString("nokcam_update_cache", "") ?: ""
            if (cached.isNotEmpty()) return cached
            return NativeBridge.getAvailableUpdate()
        }

        @JavascriptInterface
        fun shareDiagnostic() {
            runOnUiThread { DiagnosticExporter.share(this@MainActivity) }
        }
    }
}
