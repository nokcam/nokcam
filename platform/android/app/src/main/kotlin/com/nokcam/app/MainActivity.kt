package com.nokcam.app

import android.Manifest
import android.annotation.SuppressLint
import android.os.Bundle
import android.util.Log
import android.view.View
import android.webkit.JavascriptInterface
import android.webkit.WebView
import android.webkit.WebViewClient
import android.widget.FrameLayout
import androidx.activity.ComponentActivity
import androidx.activity.result.contract.ActivityResultContracts
import androidx.camera.view.PreviewView
import java.io.File

class MainActivity : ComponentActivity() {

    private lateinit var webView: WebView
    private lateinit var previewView: PreviewView
    private lateinit var cameraController: CameraController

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

        cameraController = CameraController(this, this, previewView) { file ->
            Log.i("nokcam", "Сохранён снимок события: ${file.name}")
        }
        webView.loadUrl("file:///android_asset/index.html")
    }

    override fun onDestroy() {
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
        fun snapshotCount(): Int = File(filesDir, "events").listFiles()?.size ?: 0
    }
}
