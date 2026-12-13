package com.nokcam.app

import android.content.Context
import android.util.Base64
import android.util.Log
import org.json.JSONObject
import java.io.File
import java.io.OutputStreamWriter
import java.net.HttpURLConnection
import java.net.URL

/** Клиент камеры: сопряжение с «мозгом» и отправка событий/миниатюр по локальной сети. */
object LanCameraClient {
    private const val TAG = "nokcam"

    fun pair(ctx: Context, hubIp: String, code: String, deviceName: String): JSONObject {
        val body = JSONObject()
            .put("code", code)
            .put("name", deviceName)
            .put("public_key", "local-${android.os.Build.MODEL}")
        val res = postJson("http://$hubIp:${LanHubServer.PORT}/pair", body, null)
        if (res.optBoolean("ok")) {
            val ticket = res.optJSONObject("ticket")
            val device = res.optJSONObject("device")
            if (ticket != null && device != null) {
                ctx.getSharedPreferences("nokcam_lan", Context.MODE_PRIVATE).edit()
                    .putString("hub_ip", hubIp)
                    .putString("device_id", device.optString("id"))
                    .putString("shared_secret", ticket.optString("shared_secret"))
                    .putLong("epoch", ticket.optLong("epoch", 1L))
                    .putLong("hub_last_seen_ms", System.currentTimeMillis())
                    .apply()
            }
        }
        return res
    }

    fun isPaired(ctx: Context): Boolean =
        ctx.getSharedPreferences("nokcam_lan", Context.MODE_PRIVATE).getString("hub_ip", null) != null

    fun sendEvent(ctx: Context, kind: String, thumbFile: File?) {
        val prefs = ctx.getSharedPreferences("nokcam_lan", Context.MODE_PRIVATE)
        val hubIp = prefs.getString("hub_ip", null) ?: return
        val deviceId = prefs.getString("device_id", "") ?: return
        val secret = prefs.getString("shared_secret", "") ?: return
        Thread {
            try {
                val b64 = thumbFile?.takeIf { it.isFile }?.let {
                    Base64.encodeToString(it.readBytes(), Base64.NO_WRAP)
                } ?: ""
                val body = JSONObject()
                    .put("device_id", deviceId)
                    .put("kind", kind)
                    .put("thumb_b64", b64)
                val res = postJson("http://$hubIp:${LanHubServer.PORT}/event", body, secret)
                if (res.optBoolean("ok")) {
                    prefs.edit().putLong("hub_last_seen_ms", System.currentTimeMillis()).apply()
                }
            } catch (e: Exception) {
                Log.w(TAG, "Не удалось отправить событие на «мозг» $hubIp", e)
            }
        }.start()
    }

    fun pingHub(ctx: Context): Boolean {
        val prefs = ctx.getSharedPreferences("nokcam_lan", Context.MODE_PRIVATE)
        val hubIp = prefs.getString("hub_ip", null) ?: return false
        return try {
            val conn = URL("http://$hubIp:${LanHubServer.PORT}/ping").openConnection() as HttpURLConnection
            conn.connectTimeout = 2_000
            conn.readTimeout = 2_000
            val ok = conn.responseCode == 200
            conn.disconnect()
            if (ok) prefs.edit().putLong("hub_last_seen_ms", System.currentTimeMillis()).apply()
            ok
        } catch (e: Exception) {
            false
        }
    }

    private fun postJson(url: String, body: JSONObject, token: String?): JSONObject {
        val conn = URL(url).openConnection() as HttpURLConnection
        return try {
            conn.requestMethod = "POST"
            conn.connectTimeout = 3_000
            conn.readTimeout = 5_000
            conn.doOutput = true
            conn.setRequestProperty("Content-Type", "application/json; charset=utf-8")
            if (token != null) conn.setRequestProperty("X-Nokcam-Token", token)
            OutputStreamWriter(conn.outputStream, Charsets.UTF_8).use { it.write(body.toString()) }
            val stream = if (conn.responseCode in 200..299) conn.inputStream else conn.errorStream
            val text = stream.bufferedReader(Charsets.UTF_8).use { it.readText() }
            JSONObject(text)
        } catch (e: Exception) {
            Log.w(TAG, "Сетевая ошибка $url: ${e.message}")
            JSONObject().put("ok", false).put("error", e.message ?: "network")
        } finally {
            conn.disconnect()
        }
    }
}
