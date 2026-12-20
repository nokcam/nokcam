package com.nokcam.app

import android.content.Context
import android.content.Intent
import android.net.Uri
import android.util.Log
import androidx.browser.customtabs.CustomTabsIntent
import org.json.JSONObject

/**
 * Starts personal cloud sign-in via the system browser (Custom Tabs) + PKCE.
 * Returns via the `nokcam://oauth/callback` deep link; code-to-token exchange happens in the Rust core.
 */
object CloudOAuthManager {
    const val REDIRECT_URI = "nokcam://oauth/callback"
    private const val TAG = "nokcam"

    @Volatile private var pendingName: String = ""
    @Volatile private var pendingEncrypt: Boolean = false

    fun startLogin(ctx: Context, provider: String, clientId: String, clientSecret: String, name: String, encrypt: Boolean): String {
        // For native Android clients, Google's redirect_uri is derived from the client ID.
        val redirect = if (provider == "google_drive" && clientId.trim().isNotEmpty()) {
            val shortId = clientId.trim().removeSuffix(".apps.googleusercontent.com")
            "com.googleusercontent.apps.$shortId:/oauth2redirect"
        } else {
            REDIRECT_URI
        }
        val start = try {
            JSONObject(NativeBridge.startOAuthFlow(provider, clientId, clientSecret, redirect))
        } catch (e: Exception) {
            Log.e(TAG, "Не удалось начать OAuth-вход", e)
            return JSONObject().put("ok", false).put("error", e.message ?: "oauth error").toString()
        }
        if (!start.optBoolean("ok")) return start.toString()
        pendingName = name
        pendingEncrypt = encrypt
        return try {
            val intent = CustomTabsIntent.Builder().build()
            intent.intent.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
            intent.launchUrl(ctx, Uri.parse(start.optString("url")))
            start.toString()
        } catch (e: Exception) {
            Log.e(TAG, "Не удалось открыть браузер для входа в облако", e)
            JSONObject().put("ok", false).put("error", "Не найден браузер для входа: ${e.message}").toString()
        }
    }

    /** Called from MainActivity when returning via `nokcam://oauth/callback`. */
    fun handleRedirect(intent: Intent?): String? {
        val uri = intent?.data ?: return null
        if (uri.scheme != "nokcam" && uri.scheme?.startsWith("com.googleusercontent.apps.") != true) return null
        val error = uri.getQueryParameter("error")
        if (error != null) {
            return JSONObject().put("ok", false).put("error", "Облако отклонило вход: $error").toString()
        }
        val code = uri.getQueryParameter("code")
            ?: return JSONObject().put("ok", false).put("error", "Облако не вернуло код входа").toString()
        val state = uri.getQueryParameter("state").orEmpty()
        return NativeBridge.completeOAuthFlow(pendingName, code, state, pendingEncrypt)
    }
}
