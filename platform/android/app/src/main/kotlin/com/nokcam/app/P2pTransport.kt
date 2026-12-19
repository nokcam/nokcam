package com.nokcam.app

import android.content.Context
import android.util.Log
import org.json.JSONObject

/**
 * Управление P2P-каналом между камерой и «мозгом» в разных сетях без VPS (ТЗ, 5.5).
 * Внутри — QUIC с NAT hole-punching (iroh) и зашифрованный релей n0, если прямой путь недоступен.
 * Все блокирующие вызовы выполнять только из фонового потока.
 */
object P2pTransport {
    private const val TAG = "nokcam"
    const val PREFS = "nokcam_lan"

    @Volatile private var clientHubJson: String? = null
    @Volatile private var clientPort: Int = 0
    @Volatile private var appContext: Context? = null

    /** Ранняя инициализация JNI-контекста для iroh-dns: обязательна до любого вызова туннелей из фона. */
    fun init(ctx: Context) {
        appContext = ctx.applicationContext
        NativeBridge.initP2pContext(ctx.applicationContext)
        val prefs = ctx.getSharedPreferences(PREFS, Context.MODE_PRIVATE)
        val url = prefs.getString("relay_url", "").orEmpty()
        if (url.isNotBlank()) {
            NativeBridge.configureP2pRelay(url, prefs.getString("relay_token", "").orEmpty())
        }
        WebRtcSession.setIceServersJson(prefs.getString("ice_servers_json", null))
    }

    /** Сохранить параметры собственного релея и TURN из ответа VPS или SystemConfig. Возвращает true при смене релея. */
    fun applyRelayConfig(ctx: Context, json: JSONObject): Boolean {
        val url = json.optString("relay_url", "").trim()
        val token = json.optString("relay_token", "").trim()
        val ice = json.optJSONArray("ice_servers")?.toString()
        val prefs = ctx.getSharedPreferences(PREFS, Context.MODE_PRIVATE)
        val editor = prefs.edit()
        if (url.isNotBlank()) editor.putString("relay_url", url) else editor.remove("relay_url")
        if (token.isNotBlank()) editor.putString("relay_token", token) else editor.remove("relay_token")
        if (ice != null) {
            editor.putString("ice_servers_json", ice)
            WebRtcSession.setIceServersJson(ice)
        }
        editor.apply()
        val changed = NativeBridge.configureP2pRelay(url, token) == 2
        if (changed) Log.i(TAG, "Собственный P2P-релей обновлён: ${url.ifBlank { "выключен" }}")
        return changed
    }

    fun status(): JSONObject = try {
        JSONObject(NativeBridge.getP2pStatus())
    } catch (e: Exception) {
        Log.e(TAG, "Не удалось получить статус P2P", e)
        JSONObject().put("running", false)
    }

    /** Статус клиентского узла (для сопряжения камеры/пульта, даже если рядом запущен хаб). */
    fun clientStatus(): JSONObject = try {
        JSONObject(NativeBridge.getP2pClientStatus())
    } catch (e: Exception) {
        Log.e(TAG, "Не удалось получить статус P2P-клиента", e)
        JSONObject().put("running", false)
    }

    fun ensureHub(ctx: Context): JSONObject {
        appContext = ctx.applicationContext
        NativeBridge.initP2pContext(ctx.applicationContext)
        val current = status()
        if (current.optBoolean("running") && current.optString("mode") == "hub") {
            return current.put("ok", true).put("port", 0).put("addr", peerAddrJson() ?: "")
        }
        val res = try {
            JSONObject(NativeBridge.startP2pHub(LanHubServer.PORT))
        } catch (e: Exception) {
            Log.e(TAG, "Ошибка запуска P2P-«мозга»", e)
            JSONObject().put("ok", false).put("error", e.message ?: "p2p error")
        }
        if (!res.optBoolean("ok")) {
            Log.w(TAG, "P2P-«мозг» не запущен: ${res.optString("error")}")
        }
        return res
    }

    fun ensureClient(ctx: Context, hubAddrJson: String): JSONObject {
        appContext = ctx.applicationContext
        NativeBridge.initP2pContext(ctx.applicationContext)
        synchronized(this) {
            if (hubAddrJson == clientHubJson && clientPort > 0) {
                // Проверяем, что Rust-узел жив и слушает тот же порт: фоновое восстановление
                // или смена адреса «мозга» могли пересоздать клиентский туннель.
                val alive = clientStatus()
                if (alive.optBoolean("running") && alive.optString("mode") == "client" &&
                    alive.optInt("local_port", 0) == clientPort
                ) {
                    return JSONObject()
                        .put("ok", true)
                        .put("running", true)
                        .put("mode", "client")
                        .put("port", clientPort)
                }
            }
            val res = try {
                JSONObject(NativeBridge.startP2pClient(hubAddrJson))
            } catch (e: Exception) {
                Log.e(TAG, "Ошибка запуска P2P-клиента", e)
                JSONObject().put("ok", false).put("error", e.message ?: "p2p error")
            }
            if (res.optBoolean("ok")) {
                clientHubJson = hubAddrJson
                clientPort = res.optInt("port", 0)
            } else {
                Log.w(TAG, "P2P-клиент не запущен: ${res.optString("error")}")
            }
            return res
        }
    }

    /** Восстановить клиентский туннель после перезапуска процесса, если камера уже сопряжена. */
    fun restoreIfNeeded(ctx: Context): Int {
        val prefs = ctx.getSharedPreferences(PREFS, Context.MODE_PRIVATE)
        val saved = prefs.getString("hub_p2p", null) ?: return 0
        val res = ensureClient(ctx, saved)
        return if (res.optBoolean("ok")) res.optInt("port", 0) else 0
    }

    fun peerAddrJson(): String? =
        NativeBridge.getP2pAddr().takeIf { it.isNotBlank() && it.startsWith("{") && !it.contains("\"error\"") }

    fun clientPeerAddrJson(): String? =
        NativeBridge.getP2pClientAddr().takeIf { it.isNotBlank() && it.startsWith("{") && !it.contains("\"error\"") }

    /** Передать в iroh сигнал ConnectivityManager о смене Wi-Fi/4G без пересоздания QUIC-узла. */
    fun notifyNetworkChange() {
        try {
            NativeBridge.notifyP2pNetworkChange()
        } catch (e: Exception) {
            Log.w(TAG, "Ошибка уведомления P2P о смене сети: ${e.message}")
        }
    }

    /** Открыть отдельный P2P-туннель с головного устройства к конкретной камере. */
    fun ensurePeerTunnel(deviceId: String, peerAddrJson: String): Int {
        val ctx = appContext ?: return 0
        NativeBridge.initP2pContext(ctx)
        val res = try {
            JSONObject(NativeBridge.startPeerTunnel(deviceId, peerAddrJson))
        } catch (e: Exception) {
            Log.w(TAG, "Не удалось открыть туннель к камере $deviceId", e)
            JSONObject().put("ok", false)
        }
        if (!res.optBoolean("ok")) {
            Log.w(TAG, "Туннель к камере $deviceId не открыт: ${res.optString("error")}")
        }
        return if (res.optBoolean("ok")) res.optInt("port", 0) else 0
    }

    fun stopPeerTunnel(deviceId: String) {
        try { NativeBridge.stopPeerTunnel(deviceId) } catch (_: Exception) {}
    }

    /** Пересоздать клиентский туннель после потери сети (Wi-Fi/4G), когда старый QUIC-сокет завис. */
    fun resetClient(ctx: Context, hubAddrJson: String): JSONObject {
        synchronized(this) {
            clientHubJson = null
            clientPort = 0
            try {
                NativeBridge.stopP2pClient()
            } catch (e: Exception) {
                Log.w(TAG, "Ошибка остановки зависшего P2P-клиента", e)
            }
        }
        return ensureClient(ctx, hubAddrJson)
    }

    fun stop() {
        synchronized(this) {
            clientHubJson = null
            clientPort = 0
            try {
                NativeBridge.stopP2p()
            } catch (e: Exception) {
                Log.w(TAG, "Ошибка остановки P2P-узла", e)
            }
        }
    }
}
