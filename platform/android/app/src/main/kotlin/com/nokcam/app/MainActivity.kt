package com.nokcam.app

import android.annotation.SuppressLint
import android.app.Activity
import android.os.Bundle
import android.util.Log
import android.webkit.JavascriptInterface
import android.webkit.WebView
import android.webkit.WebViewClient

class MainActivity : Activity() {

    @SuppressLint("SetJavaScriptEnabled")
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)

        val webView = WebView(this)
        webView.settings.javaScriptEnabled = true
        webView.settings.domStorageEnabled = true
        webView.webViewClient = WebViewClient()
        webView.addJavascriptInterface(NokcamJsBridge(), "NokcamBridge")
        setContentView(webView)

        // Экраны лежат в общей папке ui/ репозитория (подключается через assets.srcDir).
        webView.loadUrl("file:///android_asset/index.html")
    }

    private class NokcamJsBridge {
        @JavascriptInterface
        fun status(): String {
            val abi = try {
                NativeBridge.abiVersion().toString()
            } catch (e: UnsatisfiedLinkError) {
                Log.w("nokcam", "Не удалось загрузить нативную библиотеку nokcam_core", e)
                "native library unavailable"
            }
            return "nokcam ${BuildConfig.VERSION_NAME} • core ABI $abi"
        }
    }
}
