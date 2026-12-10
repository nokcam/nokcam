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
import androidx.biometric.BiometricPrompt
import androidx.core.content.ContextCompat
import androidx.fragment.app.FragmentActivity
import java.io.File

class MainActivity : FragmentActivity() {

    private lateinit var webView: WebView
    private val prefs by lazy { getSharedPreferences("nokcam", Context.MODE_PRIVATE) }
    private val secretStore by lazy { SecretStore(this) }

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

    @SuppressLint("SetJavaScriptEnabled")
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)

        webView = WebView(this)
        webView.settings.javaScriptEnabled = true
        webView.settings.domStorageEnabled = true
        webView.webViewClient = WebViewClient()
        webView.addJavascriptInterface(NokcamJsBridge(), "NokcamBridge")

        val root = FrameLayout(this)
        setContentView(root)
        GuardEngine.attachUi(this, root, webView)
        root.addView(webView, FrameLayout.LayoutParams(-1, -1))
        webView.loadUrl("file:///android_asset/index.html")
    }

    override fun onResume() {
        super.onResume()
        if (::webView.isInitialized) {
            notifyPermissionResult(GuardEngine.hasCameraPermission())
            notifyReliabilityState()
        }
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

    /** Снятие охраны: системная биометрия/блокировка Android, а при её отсутствии — проверка PIN. */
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
            val verified = hasPin && pin.length == 4 && secretStore.verifyPin(pin)
            val arg = if (verified) "__verified__" else pin
            val result = NativeBridge.verifyPinAndDisarm(arg, hasPin)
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
        webView.evaluateJavascript(
            "window.onDisarmResult && window.onDisarmResult($resultJson)",
            null,
        )
    }

    inner class NokcamJsBridge {
        @JavascriptInterface
        fun status(): String = try {
            NativeBridge.statusJson()
        } catch (e: UnsatisfiedLinkError) {
            Log.w("nokcam", "Не удалось загрузить нативную библиотеку nokcam_core", e)
            """{"error":"native library unavailable"}"""
        }

        @JavascriptInterface
        fun getHomeState(): String = NativeBridge.homeStateJson()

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
        fun saveBotToken(token: String): Boolean {
            return if (token.matches(Regex("^\\d{6,12}:[A-Za-z0-9_-]{30,}$"))) {
                secretStore.putToken(token)
                true
            } else {
                Log.w("nokcam", "Отклонён некорректный формат ключа бота")
                false
            }
        }

        @JavascriptInterface
        fun wifiDbm(): Int {
            val wifi = applicationContext.getSystemService(Context.WIFI_SERVICE) as WifiManager
            @Suppress("DEPRECATION")
            return wifi.connectionInfo.rssi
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
            prefs.edit().putBoolean("guard_armed", true).apply()
            GuardService.start(this@MainActivity)
            return NativeBridge.requestArm(delaySecs)
        }

        @JavascriptInterface
        fun armNow(): Boolean = NativeBridge.armNow()

        @JavascriptInterface
        fun cancelArm(): Boolean {
            prefs.edit().putBoolean("guard_armed", false).apply()
            return NativeBridge.cancelArm()
        }

        @JavascriptInterface
        fun requestDisarm(pin: String) {
            runOnUiThread { requestSecureDisarm(pin) }
        }

        @JavascriptInterface
        fun isGuardArmed(): Boolean =
            try {
                org.json.JSONObject(NativeBridge.homeStateJson()).optString("guard") == "armed"
            } catch (e: Exception) {
                false
            }

        @JavascriptInterface
        fun markFalseAlarm(alertId: String): String = NativeBridge.markFalseAlarm(alertId)

        @JavascriptInterface
        fun undoFalseAlarm(alertId: String): Boolean = NativeBridge.undoFalseAlarm(alertId)

        @JavascriptInterface
        fun confirmAlert(alertId: String): Boolean {
            val ok = NativeBridge.confirmAlert(alertId)
            if (ok) GuardEngine.setEmergencyRecording(true)
            return ok
        }

        @JavascriptInterface
        fun setSensitivity(percent: Int): Boolean = NativeBridge.setSensitivity(percent)

        @JavascriptInterface
        fun setMaskedCells(maskCsv: String): String = NativeBridge.setMaskedCells(maskCsv)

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
        fun shareDiagnostic() {
            runOnUiThread { DiagnosticExporter.share(this@MainActivity) }
        }
    }
}
