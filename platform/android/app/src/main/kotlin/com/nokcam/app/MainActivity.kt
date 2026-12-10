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
import android.view.View
import android.webkit.JavascriptInterface
import android.webkit.WebView
import android.webkit.WebViewClient
import android.widget.FrameLayout
import androidx.activity.ComponentActivity
import androidx.activity.result.contract.ActivityResultContracts
import androidx.camera.view.PreviewView
import androidx.core.content.ContextCompat
import java.io.File

class MainActivity : ComponentActivity() {

    private lateinit var webView: WebView
    private lateinit var previewView: PreviewView
    private lateinit var cameraController: CameraController
    private val prefs by lazy { getSharedPreferences("nokcam", Context.MODE_PRIVATE) }
    private val secretStore by lazy { SecretStore(this) }
    private val audioController by lazy { AudioController(this) }

    private val cameraPermissionLauncher = registerForActivityResult(
        ActivityResultContracts.RequestPermission()
    ) { granted ->
        if (granted) {
            showCameraPreview()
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

        previewView = PreviewView(this).apply { visibility = View.GONE }
        webView = WebView(this)
        webView.settings.javaScriptEnabled = true
        webView.settings.domStorageEnabled = true
        webView.webViewClient = WebViewClient()
        webView.addJavascriptInterface(NokcamJsBridge(), "NokcamBridge")

        val root = FrameLayout(this).apply {
            addView(previewView, FrameLayout.LayoutParams(-1, -1))
            addView(webView, FrameLayout.LayoutParams(-1, -1))
        }
        setContentView(root)

        cameraController = CameraController(
            this,
            this,
            previewView,
            onMotionSnapshot = { file ->
                Log.i("nokcam", "Сохранён снимок события: ${file.name}")
            },
            onPreviewFrame = { base64, motion ->
                runOnUiThread {
                    webView.evaluateJavascript(
                        "window.onPreviewFrame && window.onPreviewFrame('$base64', $motion)",
                        null,
                    )
                }
            },
        )
        webView.loadUrl("file:///android_asset/index.html")
    }

    override fun onResume() {
        super.onResume()
        if (::cameraController.isInitialized) {
            notifyPermissionResult(cameraController.hasPermission())
            notifyReliabilityState()
        }
    }

    override fun onDestroy() {
        audioController.stopSiren()
        audioController.setSpeakerKeepAlive(false)
        cameraController.stop()
        webView.destroy()
        super.onDestroy()
    }

    private fun showCameraPreview() {
        previewView.visibility = View.VISIBLE
        cameraController.start()
        notifyPermissionResult(true)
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

    inner class NokcamJsBridge {
        @JavascriptInterface
        fun status(): String = try {
            NativeBridge.statusJson()
        } catch (e: UnsatisfiedLinkError) {
            Log.w("nokcam", "Не удалось загрузить нативную библиотеку nokcam_core", e)
            """{"error":"native library unavailable"}"""
        }

        @JavascriptInterface
        fun hasCameraPermission(): Boolean = cameraController.hasPermission()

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
                if (cameraController.hasPermission()) {
                    showCameraPreview()
                } else {
                    cameraPermissionLauncher.launch(Manifest.permission.CAMERA)
                }
            }
        }

        @JavascriptInterface
        fun stopCamera() {
            runOnUiThread {
                cameraController.stop()
                previewView.visibility = View.GONE
            }
        }

        @JavascriptInterface
        fun setPreviewEnabled(enabled: Boolean) {
            cameraController.previewEnabled = enabled
        }

        @JavascriptInterface
        fun snapshotCount(): Int = File(filesDir, "events").listFiles()?.size ?: 0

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
        fun setPin(pin: String) {
            if (pin.length == 4 && pin.all { it.isDigit() }) {
                secretStore.setPin(pin)
            }
        }

        @JavascriptInterface
        fun armGuard() {
            prefs.edit().putBoolean("guard_armed", true).apply()
            GuardService.start(this@MainActivity)
        }

        @JavascriptInterface
        fun disarmGuard() {
            prefs.edit().putBoolean("guard_armed", false).apply()
            GuardService.stop(this@MainActivity)
        }

        @JavascriptInterface
        fun isGuardArmed(): Boolean = prefs.getBoolean("guard_armed", false)

        @JavascriptInterface
        fun testSirenQuiet() {
            runOnUiThread { audioController.playSiren(3_000, testQuiet = true) }
        }

        @JavascriptInterface
        fun stopSiren() {
            runOnUiThread { audioController.stopSiren() }
        }

        @JavascriptInterface
        fun shareDiagnostic() {
            runOnUiThread { DiagnosticExporter.share(this@MainActivity) }
        }
    }
}
