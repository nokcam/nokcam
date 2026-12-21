package com.nokcam.app

import android.content.Context
import android.util.Base64
import android.util.Log
import org.json.JSONObject
import java.io.File
import java.io.OutputStreamWriter
import java.net.HttpURLConnection
import java.net.URL

/**
 * Camera client: pairs with the "brain" (hub) and sends events/thumbnails.
 * Tries the direct LAN address first; if the hub is on another network or behind NAT,
 * automatically uses the encrypted P2P tunnel (spec, sec. 5.5).
 */
object LanCameraClient {
    private const val TAG = "nokcam"

    fun pair(
        ctx: Context,
        hubIp: String,
        code: String,
        deviceName: String,
        p2pAddrJson: String? = null,
        role: String = "Camera",
        zone: String = "Основная",
        pool: String? = null,
        preferredDeviceId: String? = null,
    ): JSONObject {
        // Start the P2P client upfront so we can hand the hub our real public key and p2p_addr.
        // Even with manual code entry or NSD discovery, the camera gets an address for direct P2P streaming.
        P2pTransport.ensureClient(ctx, p2pAddrJson.orEmpty())
        if (p2pAddrJson?.contains("\"Relay\"") == true) {
            // When pairing with a remote hub (4G), wait for our own relay selection (up to 2.5 s)
            // so the hub registry does not receive a raw local-IP-only address before the relay is ready.
            val waitUntil = System.currentTimeMillis() + 2_500L
            while (System.currentTimeMillis() < waitUntil) {
                val cur = P2pTransport.clientPeerAddrJson() ?: break
                if (cur.contains("\"Relay\"")) break
                Thread.sleep(150)
            }
        }
        val ownKey = P2pTransport.clientStatus().optString("endpoint_id", "").ifEmpty {
            "local-${android.os.Build.MODEL}"
        }
        val body = JSONObject()
            .put("code", code)
            .put("name", deviceName)
            .put("public_key", ownKey)
            .put("p2p_addr", P2pTransport.clientPeerAddrJson() ?: "")
            .put("profile", DeviceCapabilities.collect(ctx).put("role", role).put("zone", zone)
                .apply {
                    if (pool != null) put("pool", pool)
                    if (!preferredDeviceId.isNullOrBlank()) put("preferred_device_id", preferredDeviceId)
                    put("network_hint", currentNetworkHint(ctx))
                }.toString())

        var res = if (hubIp.isNotBlank()) {
            postJson("http://$hubIp:${LanHubServer.PORT}/pair", body, null, timeoutMs = 1_800)
        } else if (GuardEngine.isOnWifi(ctx)) {
            // On the same Wi-Fi, entering just the 6-digit code is enough: discover the hub via NSD/mDNS.
            val discovered = discoverHubIp(ctx, 2_500L)
            if (discovered != null) {
                Log.i(TAG, "Хаб найден в локальной сети через NSD: $discovered")
                postJson("http://$discovered:${LanHubServer.PORT}/pair", body, null, timeoutMs = 2_500)
            } else {
                JSONObject().put("ok", false)
            }
        } else {
            JSONObject().put("ok", false)
        }
        var usedP2p = false
        if (!res.optBoolean("ok") && !p2pAddrJson.isNullOrBlank()) {
            // During the LAN timeout the background loop may have restarted the client node —
            // fetch the current live port for this hub address right before sending.
            val activePort = P2pTransport.ensureClient(ctx, p2pAddrJson).optInt("port", 0)
            if (activePort > 0) {
                Log.i(TAG, "Прямой адрес «мозга» недоступен — пробуем через P2P-туннель")
                res = postJson("http://127.0.0.1:$activePort/pair", body, null, timeoutMs = 20_000)
                usedP2p = res.optBoolean("ok")
            }
        }

        if (res.optBoolean("ok")) {
            val ticket = res.optJSONObject("ticket")
            val device = res.optJSONObject("device")
            if (ticket != null && device != null) {
                SecretStore(ctx).putSecret("hub_shared_secret", ticket.optString("shared_secret"))
                val orderArr = ticket.optJSONObject("config")?.optJSONArray("successor_order")
                    ?: org.json.JSONArray()
                NativeBridge.adoptSystemTicket(
                    device.optString("role", role),
                    ticket.optString("system_id"),
                    ticket.optString("shared_secret"),
                    ticket.optLong("epoch", 1L),
                    orderArr.toString(),
                    System.currentTimeMillis(),
                )
                val editor = ctx.getSharedPreferences(P2pTransport.PREFS, Context.MODE_PRIVATE).edit()
                    .putString("hub_ip", hubIp)
                    .putString("device_id", device.optString("id"))
                    .putString("local_role", device.optString("role", role))
                    .putString("local_zone", device.optString("zone", zone))
                    .remove("shared_secret")
                    .putLong("epoch", ticket.optLong("epoch", 1L))
                    .putLong("hub_last_seen_ms", System.currentTimeMillis())
                val effectiveHubP2p = p2pAddrJson?.takeIf { it.isNotBlank() }
                    ?: res.optString("hub_p2p").takeIf { it.isNotBlank() && it != "null" }
                if (effectiveHubP2p != null) {
                    editor.putString("hub_p2p", effectiveHubP2p)
                }
                res.optString("hub_endpoint_id").takeIf { it.isNotBlank() }?.let {
                    editor.putString("hub_endpoint_id", it)
                }
                // Save the other system cameras' addresses for direct P2P communication without a middleman.
                ticket.optJSONArray("peers")?.let { peers ->
                    editor.putString("peer_directory", peers.toString())
                }
                ticket.optJSONObject("config")?.let { cfg ->
                    cfg.optJSONArray("successor_order")?.let { order ->
                        editor.putString("successor_order", order.toString())
                    }
                    editor.putInt("analysis_fps", cfg.optInt("analysis_fps", 4))
                        .putBoolean("prefer_webrtc", cfg.optBoolean("prefer_webrtc", true))
                        .putInt("clip_secs", cfg.optInt("clip_secs", 15))
                        .putString("object_timezone", cfg.optString("timezone", ""))
                        .putString("ice_servers_json", cfg.optJSONArray("ice_servers")?.toString() ?: "")
                    WebRtcSession.setIceServersJson(cfg.optJSONArray("ice_servers")?.toString())
                    P2pTransport.applyRelayConfig(ctx, cfg)
                    cfg.optString("vps_host").takeIf { it.isNotBlank() }?.let { vpsHost ->
                        SecretStore(ctx).putSecret("vps_host", vpsHost)
                    }
                    cfg.optString("bot_token").takeIf { it.isNotBlank() }?.let { token ->
                        SecretStore(ctx).putToken(token)
                    }
                    if (cfg.optLong("owner_chat_id", 0L) != 0L) {
                        ctx.getSharedPreferences("nokcam_tg", Context.MODE_PRIVATE).edit()
                            .putLong("owner_chat_id", cfg.optLong("owner_chat_id", 0L)).apply()
                    }
                    if (cfg.optBoolean("vps_active", false)) {
                        ctx.getSharedPreferences("nokcam_vps", Context.MODE_PRIVATE).edit()
                            .putBoolean("hub_active", true)
                            .putBoolean("failed_over", false)
                            .putInt("failures", 0)
                            .apply()
                    }
                }
                ticket.optString("profile_secret").takeIf { it.isNotBlank() }?.let {
                    ctx.getSharedPreferences(P2pTransport.PREFS, Context.MODE_PRIVATE).edit()
                        .putString("profile_secret", it).apply()
                }
                if (pool == "unassigned") {
                    P2pTransport.stop()
                    P2pTransport.ensureClient(ctx, effectiveHubP2p ?: "")
                }
                editor.apply()
            }
        } else if (usedP2p) {
            res.put("error", "Мозг не принял код через P2P")
        }
        return res
    }

    fun isPaired(ctx: Context): Boolean {
        val prefs = ctx.getSharedPreferences(P2pTransport.PREFS, Context.MODE_PRIVATE)
        if (prefs.getString("hub_ip", null) != null) return true
        // After P2P pairing without a shared Wi-Fi or after an automatic failover, hub_ip may be empty.
        if (prefs.getString("local_role", "Hub") != "Camera") return false
        return !SecretStore(ctx).getSecret("hub_shared_secret").isNullOrBlank() ||
            !prefs.getString("hub_endpoint_id", "").isNullOrBlank()
    }

    /**
     * Local network fingerprint for site hinting (multi-site 0.1).
     * Uses only the current network's IPv4 gateway from LinkProperties — no location
     * or SSID/BSSID read permission is required.
     */
    fun currentNetworkHint(ctx: Context): JSONObject {
        val cm = ctx.getSystemService(Context.CONNECTIVITY_SERVICE) as android.net.ConnectivityManager
        var gateway = ""
        try {
            val network = if (android.os.Build.VERSION.SDK_INT >= android.os.Build.VERSION_CODES.M) {
                cm.activeNetwork
            } else {
                @Suppress("DEPRECATION")
                cm.allNetworks.firstOrNull { n ->
                    @Suppress("DEPRECATION")
                    cm.getNetworkInfo(n)?.isConnected == true
                }
            }
            val routes = network?.let { cm.getLinkProperties(it)?.routes }
            gateway = routes?.firstOrNull { r -> r.isDefaultRoute && r.gateway is java.net.Inet4Address }
                ?.gateway?.hostAddress.orEmpty()
        } catch (e: Exception) {
            Log.d(TAG, "Не удалось определить шлюз сети: ${e.message}")
        }
        return JSONObject()
            .put("wifi_hash", "")
            .put("gateway_ip", gateway)
    }

    /** For the Console role: fetch state and camera list from the head node over LAN or P2P. */
    fun fetchHubState(ctx: Context): JSONObject {
        val prefs = ctx.getSharedPreferences(P2pTransport.PREFS, Context.MODE_PRIVATE)
        val hub = JSONObject()
            .put("id", "hub")
            .put("address", prefs.getString("hub_ip", "") ?: "")
            .put("p2p_addr", prefs.getString("hub_p2p", "") ?: "")
        val secret = SecretStore(ctx).getSecret("hub_shared_secret").orEmpty()
        return callCamera(ctx, hub, "/remote/hub_state", JSONObject(), secret)
    }

    fun unpair(ctx: Context) {
        SecretStore(ctx).putSecret("hub_shared_secret", "")
        ctx.getSharedPreferences(P2pTransport.PREFS, Context.MODE_PRIVATE).edit().clear().apply()
    }

    /** Call a connected camera from the head node: direct LAN or via the P2P tunnel. */
    fun callCamera(ctx: Context, device: JSONObject, path: String, body: JSONObject, secret: String): JSONObject {
        if (path.startsWith("/remote/") && !body.has("hub_epoch")) {
            // Stamp the command with the epoch and sender ID so the camera can reject an old hub (fencing).
            val sync = JSONObject(NativeBridge.getHubSyncJson())
            val prefs = ctx.getSharedPreferences(P2pTransport.PREFS, Context.MODE_PRIVATE)
            body.put("hub_epoch", sync.optLong("epoch", 1L))
            body.put("hub_id", prefs.getString("device_id", ""))
        }
        val id = device.optString("id")
        val ip = device.optString("address", "").takeIf {
            it.isNotBlank() && it != "127.0.0.1" && it != "localhost" && it != LanHubServer.localIp
        }
        // If the device is not on Wi-Fi (e.g. the hub switched to 4G), skip the 20-second LAN timeout.
        val onWifi = GuardEngine.isOnWifi(ctx)
        if (ip != null && onWifi) {
            val res = LinkQualityMonitor.measure(id) {
                postJson("http://$ip:${LanHubServer.PORT}$path", body, secret, timeoutMs = if (path == "/remote/webrtc") 20_000 else 2_000)
            }
            if (res.optBoolean("ok")) return res
        }
        val p2p = device.optString("p2p_addr", "")
        if (p2p.isNotBlank()) {
            val port = P2pTransport.ensurePeerTunnel(id, p2p)
            if (port > 0) {
                return postJson("http://127.0.0.1:$port$path", body, secret, timeoutMs = if (path == "/remote/webrtc") 20_000 else 12_000)
            }
        }
        return JSONObject().put("ok", false).put("error", "Камера недоступна по сети")
    }

    /** Stream-uploads the merged clip to the head node for forwarding to Telegram. */
    fun uploadEventVideo(ctx: Context, file: File, alertId: String): Boolean =
        uploadVideoStream(ctx, file, "/remote/event_video", mapOf("X-Nokcam-Alert-Id" to alertId))

    /** Stream-uploads a live 15-second clip on the "Live" button from Telegram (B17). */
    fun uploadLiveClip(ctx: Context, file: File): Boolean {
        val deviceId = ctx.getSharedPreferences(P2pTransport.PREFS, Context.MODE_PRIVATE)
            .getString("device_id", "cam") ?: "cam"
        return uploadVideoStream(ctx, file, "/remote/live_video", mapOf("X-Nokcam-Device-Id" to deviceId))
    }

    private fun uploadVideoStream(ctx: Context, file: File, path: String, headers: Map<String, String>): Boolean {
        val app = ctx.applicationContext
        val prefs = app.getSharedPreferences(P2pTransport.PREFS, Context.MODE_PRIVATE)
        if (!isPaired(app) || !file.exists()) return false
        val secret = hubSecret(app)?.takeIf { it.isNotBlank() } ?: return false
        val size = file.length().toInt()
        if (size <= 0 || size > 40_000_000) return false
        val hubIp = prefs.getString("hub_ip", "").orEmpty()
        val bases = mutableListOf<String>()
        if (hubIp.isNotBlank() && GuardEngine.isOnWifi(app)) bases.add("http://$hubIp:${LanHubServer.PORT}")
        val port = P2pTransport.restoreIfNeeded(app)
        if (port > 0) bases.add("http://127.0.0.1:$port")
        for (base in bases) {
            val conn = try {
                (URL("$base$path").openConnection() as HttpURLConnection).apply {
                    requestMethod = "POST"
                    connectTimeout = 5_000
                    readTimeout = 30_000
                    doOutput = true
                    setFixedLengthStreamingMode(size)
                    setRequestProperty("Content-Type", "application/octet-stream")
                    setRequestProperty("X-Nokcam-Token", secret)
                    for ((k, v) in headers) setRequestProperty(k, v)
                }
            } catch (e: Exception) {
                continue
            }
            try {
                file.inputStream().use { input -> conn.outputStream.use { output -> input.copyTo(output, 64 * 1024) } }
                val ok = conn.responseCode == 200
                conn.disconnect()
                if (ok) return true
            } catch (e: Exception) {
                Log.w(TAG, "Пересылка видео через $base не удалась: ${e.message}")
            } finally {
                conn.disconnect()
            }
        }
        return false
    }

    private fun hubSecret(ctx: Context): String? {
        val prefs = ctx.getSharedPreferences(P2pTransport.PREFS, Context.MODE_PRIVATE)
        val store = SecretStore(ctx)
        store.getSecret("hub_shared_secret")?.takeIf { it.isNotBlank() }?.let { return it }
        // One-time migration of the key from legacy plaintext preferences into the Keystore.
        return prefs.getString("shared_secret", null)?.takeIf { it.isNotBlank() }?.also {
            store.putSecret("hub_shared_secret", it)
            prefs.edit().remove("shared_secret").apply()
        }
    }

    fun sendEvent(ctx: Context, kind: String, thumbFile: File?) {
        val app = ctx.applicationContext
        val prefs = app.getSharedPreferences(P2pTransport.PREFS, Context.MODE_PRIVATE)
        if (!isPaired(app)) return
        val seq = CameraOutbox.nextSeq(app)
        Thread {
            try {
                // Send the response to a targeted Telegram snapshot immediately, without waiting for the old backlog to flush.
                if (kind == "snapshot" && sendEventNow(app, seq, kind, thumbFile)) {
                    prefs.edit().putLong("hub_last_seen_ms", System.currentTimeMillis()).apply()
                } else {
                    CameraOutbox.flush(app) { s, k, path ->
                        sendEventNow(app, s, k, if (path.isEmpty()) null else File(path))
                    }
                    if (!sendEventNow(app, seq, kind, thumbFile)) {
                        CameraOutbox.enqueue(app, seq, kind, thumbFile)
                    } else {
                        prefs.edit().putLong("hub_last_seen_ms", System.currentTimeMillis()).apply()
                    }
                }
            } catch (e: Exception) {
                Log.w(TAG, "Не удалось отправить событие на «мозг», ставим в очередь", e)
                CameraOutbox.enqueue(app, seq, kind, thumbFile)
            }
        }.start()
    }

    private fun sendEventNow(ctx: Context, seq: Long, kind: String, thumbFile: File?): Boolean {
        val prefs = ctx.getSharedPreferences(P2pTransport.PREFS, Context.MODE_PRIVATE)
        val hubIp = prefs.getString("hub_ip", null)
        val deviceId = prefs.getString("device_id", "") ?: return false
        val secret = hubSecret(ctx) ?: return false
        val b64 = thumbFile?.takeIf { it.isFile }?.let {
            Base64.encodeToString(it.readBytes(), Base64.NO_WRAP)
        } ?: ""
        val body = JSONObject()
            .put("device_id", deviceId)
            .put("event_seq", seq)
            .put("kind", kind)
            .put("thumb_b64", b64)
        // On 4G or another network, hub_ip may be empty or stale — go straight to the P2P tunnel.
        var res = if (!hubIp.isNullOrBlank() && GuardEngine.isOnWifi(ctx)) {
            postJson("http://$hubIp:${LanHubServer.PORT}/event", body, secret, timeoutMs = 1_800)
        } else {
            JSONObject().put("ok", false)
        }
        if (!res.optBoolean("ok")) {
            val port = P2pTransport.restoreIfNeeded(ctx)
            if (port > 0) {
                res = postJson("http://127.0.0.1:$port/event", body, secret, timeoutMs = 10_000)
            }
        }
        if (res.optBoolean("ok")) {
            applyHubSync(ctx, res)
            return true
        }
        Log.w(TAG, "«Мозг» отклонил событие $seq: $res")
        return false
    }

    fun pingHub(ctx: Context): Boolean {
        val app = ctx.applicationContext
        val prefs = app.getSharedPreferences(P2pTransport.PREFS, Context.MODE_PRIVATE)
        if (!isPaired(app)) return false
        GuardEngine.repairStaleHubAddress(app)
        // During an active live stream, the video stream itself proves the channel is alive — do not interfere with extra pings.
        if (H264StreamSession.active) {
            prefs.edit().putLong("hub_last_seen_ms", System.currentTimeMillis()).apply()
            return true
        }
        val hubIp = prefs.getString("hub_ip", "").orEmpty()
        val deviceId = prefs.getString("device_id", "").orEmpty()
        val secret = SecretStore(app).getSecret("hub_shared_secret")
        val camP2p = P2pTransport.clientPeerAddrJson().orEmpty()
        val localArmed = try {
            org.json.JSONObject(NativeBridge.homeStateJson()).optString("guard", "off") != "off"
        } catch (e: Exception) { false }
        // Lightweight camera telemetry for the hub's aggregated /status (battery, temperature, free storage, model, lenses).
        val telemetry = try {
            val pwr = GuardEngine.readPowerStatus()
            val lenses = GuardEngine.listCameras().map { cam ->
                when (cam.facing) {
                    androidx.camera.core.CameraSelector.LENS_FACING_BACK -> "back"
                    androidx.camera.core.CameraSelector.LENS_FACING_FRONT -> "front"
                    else -> "other"
                }
            }
            JSONObject()
                .put("model", android.os.Build.MODEL)
                .put("battery_pct", pwr.levelPct.takeIf { it >= 0 } ?: JSONObject.NULL)
                .put("temp_c", pwr.tempC.takeIf { it > 0f } ?: JSONObject.NULL)
                .put("plugged", pwr.plugged)
                .put("free_storage_mb", DeviceCapabilities.freeStorageMb())
                .put("lenses", org.json.JSONArray(lenses))
        } catch (e: Exception) { null }
        fun pingBase(base: String, timeoutMs: Int, depth: Int = 0): JSONObject? {
            if (deviceId.isNotEmpty() && camP2p.isNotEmpty() && !secret.isNullOrEmpty()) {
                val body = JSONObject()
                    .put("device_id", deviceId)
                    .put("epoch", JSONObject(NativeBridge.getHubSyncJson()).optLong("epoch", 1L))
                    .put("p2p_addr", camP2p)
                    .put("guard_armed", localArmed)
                    .put("local_disarm_allowed", GuardEngine.isLocalDisarmAllowed(app))
                    .put("local_user_disarmed", prefs.getBoolean("local_user_disarmed", false))
                    .apply {
                        telemetry?.let { put("telemetry", it) }
                        GuardEngine.buildLocalHealthJson(app)?.let { put("health", it) }
                    }
                return postJson("$base/ping", body, secret, timeoutMs = timeoutMs).takeIf { it.optBoolean("ok") }
            }
            return pingUrl("$base/ping", timeoutMs)
        }
        var syncJson: JSONObject? = null
        val knownHubId = prefs.getString("hub_endpoint_id", "").orEmpty()
        var ok = if (hubIp.isNotBlank() && GuardEngine.isOnWifi(app)) {
            pingBase("http://$hubIp:${LanHubServer.PORT}", 1_800)?.let { resp ->
                val responderId = resp.optString("hub_endpoint_id", "")
                val isHub = if (resp.has("is_hub")) resp.optBoolean("is_hub")
                    else !LanHubServer.isKnownCameraNode(app, responderId, hubIp)
                if (!isHub) {
                    val hintIp = resp.optString("known_hub_ip", "")
                    val hintEp = resp.optString("known_hub_endpoint_id", "")
                    if (hintIp.isNotEmpty() && hintEp.isNotEmpty() &&
                        !LanHubServer.isKnownCameraNode(app, hintEp, hintIp)
                    ) {
                        // Raft-style leader hint: the camera points us straight to the current hub.
                        Log.i(TAG, "Узел $hubIp подсказал текущий хаб $hintIp — переключаемся напрямую")
                        prefs.edit()
                            .putString("hub_endpoint_id", hintEp)
                            .putString("hub_ip", hintIp)
                            .putString("hub_p2p", resp.optString("known_hub_p2p", ""))
                            .apply()
                        syncJson = pingBase("http://$hintIp:${LanHubServer.PORT}", 1_800)
                        syncJson != null
                    } else {
                        Log.w(TAG, "По адресу $hubIp отвечает камера, а не хаб — сбрасываем устаревший hub_ip")
                        prefs.edit().remove("hub_ip").apply()
                        false
                    }
                } else if (knownHubId.isNotEmpty() && responderId.isNotEmpty() && responderId != knownHubId) {
                    // The router reassigned the hub's old IP to another device — do not treat it as our hub.
                    Log.w(TAG, "По адресу $hubIp отвечает другой узел ($responderId) — сбрасываем устаревший hub_ip")
                    prefs.edit().remove("hub_ip").apply()
                    false
                } else {
                    syncJson = resp; true
                }
            } ?: false
        } else {
            false
        }
        if (!ok) {
            val port = P2pTransport.restoreIfNeeded(app)
            if (port > 0) {
                ok = pingBase("http://127.0.0.1:$port", 12_000)?.let {
                    syncJson = it; true
                } ?: false
                if (!ok) {
                    // Do not destroy the P2P node on a single timeout: iroh migrates between
                    // Wi-Fi and 4G and reconnects via relays on its own. Recreating the node here
                    // interrupted live migration and turned a brief network blip into a long outage.
                    Log.w(TAG, "P2P-пинг до «мозга» не прошёл — узел сохранён, повторим на следующем тике")
                }
            }
        }
        if (ok) {
            val rttMs = syncJson?.optLong("rtt_ms", -1L) ?: -1L
            if (rttMs >= 0) LinkQualityMonitor.recordRtt("hub", rttMs)
            prefs.edit().putLong("hub_last_seen_ms", System.currentTimeMillis()).apply()
            syncJson?.let { applyHubSync(app, it) }
            Thread {
                CameraOutbox.flush(app) { s, k, path ->
                    sendEventNow(app, s, k, if (path.isEmpty()) null else File(path))
                }
            }.start()
        }
        return ok
    }

    private fun applyHubSync(ctx: Context, json: JSONObject) {
        val now = System.currentTimeMillis()
        json.optJSONArray("peer_health")?.let { ph ->
            NativeBridge.recordPeerHealth(ph.toString())
        }
        if (json.has("system_id")) {
            val localSystem = org.json.JSONObject(NativeBridge.getHubSyncJson()).optString("system_id", "")
            val remoteSystem = json.optString("system_id", "")
            if (localSystem.isNotEmpty() && remoteSystem.isNotEmpty() && localSystem != remoteSystem) {
                Log.w(TAG, "Ответ /ping от чужой системы $remoteSystem — синхронизация отклонена")
                return
            }
        }
        if (json.has("epoch")) {
            val epoch = json.optLong("epoch")
            if (!NativeBridge.noteHubAlive(epoch, now)) {
                Log.w(TAG, "Хаб ответил с устаревшей эпохой $epoch — синхронизация отклонена ядром")
                return
            }
        }
        // A camera joining or reconnecting to an already armed perimeter adopts the hub's guard state
        // unless the user deliberately disarmed this device locally (respected until an explicit arm command).
        if (json.optString("guard") == "armed") {
            val userDisarmed = ctx.getSharedPreferences(P2pTransport.PREFS, Context.MODE_PRIVATE)
                .getBoolean("local_user_disarmed", false)
            val localGuard = org.json.JSONObject(NativeBridge.homeStateJson()).optString("guard", "off")
            if (localGuard == "off" && !userDisarmed) {
                Log.i(TAG, "Хаб в охране — принимаем общий статус охраны на камере")
                NativeBridge.armNowWithReason("hub_sync_armed")
                ctx.getSharedPreferences("nokcam", Context.MODE_PRIVATE)
                    .edit().putBoolean("guard_armed", true).apply()
                GuardFlags.setArmed(ctx, true)
                GuardService.start(ctx)
                DiagLog.event("guard_adopted_from_hub")
            }
        }
        val editor = ctx.getSharedPreferences(P2pTransport.PREFS, Context.MODE_PRIVATE).edit()
        if (json.has("epoch")) editor.putLong("epoch", json.optLong("epoch"))
        json.optString("hub_endpoint_id").takeIf { it.isNotBlank() }?.let {
            editor.putString("hub_endpoint_id", it)
        }
        // If the hub restarted or changed its NAT port (Wi-Fi <-> 4G), its /ping response
        // carries a fresh P2P address — recreate the client tunnel without re-pairing.
        json.optString("p2p_addr").takeIf { it.startsWith("{") && it.contains("\"id\"") }?.let { freshHubP2p ->
            val prefs = ctx.getSharedPreferences(P2pTransport.PREFS, Context.MODE_PRIVATE)
            if (prefs.getString("hub_p2p", "") != freshHubP2p) {
                editor.putString("hub_p2p", freshHubP2p)
                Log.i(TAG, "Получен обновлённый P2P-адрес «мозга» — обновляем клиентский туннель")
                try {
                    P2pTransport.ensureClient(ctx, freshHubP2p)
                } catch (e: Exception) {
                    Log.w(TAG, "Не удалось обновить P2P-туннель по адресу из /ping: ${e.message}")
                }
            }
        }
        json.optJSONArray("successor_order")?.let { arr ->
            val list = (0 until arr.length()).map { arr.getString(it) }
            editor.putString("successor_order", org.json.JSONArray(list).toString())
            NativeBridge.setSuccessorOrder(org.json.JSONArray(list).toString())
        }
        // Receive VPS coordinates and bot credentials from the hub so a successor can take over at any time.
        json.optString("vps_host").takeIf { it.isNotBlank() }?.let { vpsHost ->
            SecretStore(ctx).putSecret("vps_host", vpsHost)
        }
        json.optString("bot_token").takeIf { it.isNotBlank() }?.let { token ->
            if (SecretStore(ctx).getToken() != token) {
                SecretStore(ctx).putToken(token)
            }
        }
        if (json.optLong("owner_chat_id", 0L) != 0L) {
            ctx.getSharedPreferences("nokcam_tg", Context.MODE_PRIVATE).edit()
                .putLong("owner_chat_id", json.optLong("owner_chat_id", 0L)).apply()
        }
        // Update the peer camera list: already connected devices learn about new cameras without re-pairing.
        json.optJSONArray("devices")?.let { arr ->
            val prefs = ctx.getSharedPreferences(P2pTransport.PREFS, Context.MODE_PRIVATE)
            val localId = prefs.getString("device_id", "").orEmpty()
            val peers = org.json.JSONArray()
            for (i in 0 until arr.length()) {
                val d = arr.optJSONObject(i) ?: continue
                val p2p = d.optString("p2p_addr")
                if (d.optString("role") == "Console") continue
                if (d.optString("id") == localId) continue
                if (p2p.isNullOrBlank() || p2p == "null") continue
                peers.put(d)
            }
            editor.putString("peer_directory", peers.toString())
        }
        editor.putLong("hub_last_seen_ms", now)
        editor.apply()
    }

    /** Rediscovers the paired hub on the local Wi-Fi via NSD (or a fast /24 probe on broken OEM mDNS). */
    fun rediscoverHubOnLan(ctx: Context): Boolean {
        if (!isPaired(appContext(ctx)) || !GuardEngine.isOnWifi(ctx)) return false
        val nsdCandidate = discoverHubIp(ctx, 1_500L)
        val nsdIp = nsdCandidate?.takeIf {
            pingBasePublic(ctx, "http://$it:${LanHubServer.PORT}", 1_800)
        }
        val found = nsdIp ?: probeSubnetForHub(ctx)
        Log.i(TAG, "Поиск хаба в LAN: NSD=$nsdCandidate (принят=$nsdIp), подсеть=$found")
        if (found == null) return false
        val ok = nsdIp != null || pingBasePublic(ctx, "http://$found:${LanHubServer.PORT}", 1_800)
        if (ok) {
            val res = pingUrl("http://$found:${LanHubServer.PORT}/ping", 1_800)
            val ep = res?.optString("hub_endpoint_id", "").orEmpty()
            ctx.getSharedPreferences(P2pTransport.PREFS, Context.MODE_PRIVATE).edit()
                .putString("hub_ip", found)
                .putLong("hub_last_seen_ms", System.currentTimeMillis())
                .apply { if (ep.length == 64) putString("hub_endpoint_id", ep) }
                .apply()
        }
        return ok
    }

    private fun appContext(ctx: Context): Context = ctx.applicationContext

    /** Fallback for MediaTek/OEM builds with broken NsdManager: probe the local /24 for our hub's /ping. */
    private fun probeSubnetForHub(ctx: Context): String? {
        val ownIp = runCatching {
            @Suppress("DEPRECATION")
            val wm = ctx.applicationContext.getSystemService(Context.WIFI_SERVICE) as android.net.wifi.WifiManager
            val raw = wm.connectionInfo.ipAddress
            if (raw == 0) "" else "${raw and 0xFF}.${(raw shr 8) and 0xFF}.${(raw shr 16) and 0xFF}.${(raw shr 24) and 0xFF}"
        }.getOrDefault("")
        if (ownIp.count { it == '.' } != 3) return null
        val prefix = ownIp.substringBeforeLast('.')
        val expectedSystem = runCatching { org.json.JSONObject(NativeBridge.getHubSyncJson()).optString("system_id") }.getOrDefault("")
        val expectedEndpoint = ctx.getSharedPreferences(P2pTransport.PREFS, Context.MODE_PRIVATE).getString("hub_endpoint_id", "").orEmpty()
        val localId = ctx.getSharedPreferences(P2pTransport.PREFS, Context.MODE_PRIVATE).getString("device_id", "").orEmpty()
        val pool = java.util.concurrent.Executors.newFixedThreadPool(32)
        try {
            val completion = java.util.concurrent.ExecutorCompletionService<String?>(pool)
            var submitted = 0
            for (host in 1..254) {
                if ("$prefix.$host" == ownIp) continue
                submitted++
                completion.submit {
                    val res = pingUrl("http://$prefix.$host:${LanHubServer.PORT}/ping", 600) ?: return@submit null
                    if (!res.optBoolean("ok")) return@submit null
                    if (res.has("is_hub") && !res.optBoolean("is_hub")) return@submit null
                    if (LanHubServer.isKnownCameraNode(ctx, res.optString("hub_endpoint_id"), "$prefix.$host")) return@submit null
                    if (expectedSystem.isNotEmpty() && res.optString("system_id") != expectedSystem) return@submit null
                    val remoteEp = res.optString("hub_endpoint_id", "")
                    val selfEp = runCatching { P2pTransport.status().optString("endpoint_id") }.getOrDefault("")
                    if (selfEp.isNotBlank() && remoteEp == selfEp) return@submit null
                    val order = res.optJSONArray("successor_order")
                    if (order != null && order.length() > 0 && order.optString(0) == localId) return@submit null
                    "$prefix.$host"
                }
            }
            val deadline = System.currentTimeMillis() + 2_500L
            repeat(submitted) {
                val remaining = deadline - System.currentTimeMillis()
                if (remaining <= 0L) return null
                val hit = completion.poll(remaining, java.util.concurrent.TimeUnit.MILLISECONDS)?.get() ?: return@repeat
                return hit
            }
            return null
        } catch (e: Exception) {
            Log.w(TAG, "Поиск хаба в подсети не удался: ${e.message}")
            return null
        } finally {
            pool.shutdownNow()
        }
    }

    private fun pingBasePublic(ctx: Context, base: String, timeoutMs: Int): Boolean {
        val res = pingUrl("$base/ping", timeoutMs) ?: return false
        if (!res.optBoolean("ok")) return false
        val remoteEndpoint = res.optString("hub_endpoint_id", "")
        if (res.has("is_hub") && !res.optBoolean("is_hub")) {
            // Follow a one-hop leader hint from a camera to the actual hub.
            val hintIp = res.optString("known_hub_ip", "")
            val hintEp = res.optString("known_hub_endpoint_id", "")
            if (hintIp.isNotEmpty() && hintEp.isNotEmpty() &&
                !LanHubServer.isKnownCameraNode(ctx, hintEp, hintIp)
            ) {
                val hinted = pingUrl("http://$hintIp:${LanHubServer.PORT}/ping", timeoutMs)
                if (hinted?.optBoolean("ok") == true && hinted.optBoolean("is_hub", false)) {
                    ctx.getSharedPreferences(P2pTransport.PREFS, Context.MODE_PRIVATE).edit()
                        .putString("hub_endpoint_id", hintEp)
                        .putString("hub_ip", hintIp)
                        .putString("hub_p2p", res.optString("known_hub_p2p", ""))
                        .apply()
                    return true
                }
            }
            return false
        }
        val host = runCatching { java.net.URI(base).host.orEmpty() }.getOrDefault("")
        if (LanHubServer.isKnownCameraNode(ctx, remoteEndpoint, host)) return false
        // Reject our own local HTTP server answering the NSD probe.
        val selfEndpoint = runCatching { P2pTransport.status().optString("endpoint_id") }.getOrDefault("")
        return !(selfEndpoint.isNotBlank() && remoteEndpoint == selfEndpoint)
    }

    /** Discovers the hub on the local Wi-Fi network via the system NsdManager (API 24+). */
    private fun discoverHubIp(ctx: Context, timeoutMs: Long): String? {
        val mgr = try {
            ctx.getSystemService(Context.NSD_SERVICE) as? android.net.nsd.NsdManager
        } catch (e: Exception) {
            Log.w(TAG, "NSD недоступен: ${e.message}")
            null
        } ?: return null
        val found = java.util.concurrent.LinkedBlockingQueue<String>(1)
        var discoveryListener: android.net.nsd.NsdManager.DiscoveryListener? = null
        try {
            val listener = object : android.net.nsd.NsdManager.DiscoveryListener {
                override fun onDiscoveryStarted(regType: String) = Unit
                override fun onServiceFound(service: android.net.nsd.NsdServiceInfo) {
                    if (service.serviceType.contains("_nokcam._tcp")) {
                        try {
                            @Suppress("DEPRECATION")
                            mgr.resolveService(service, object : android.net.nsd.NsdManager.ResolveListener {
                                override fun onResolveFailed(serviceInfo: android.net.nsd.NsdServiceInfo, errorCode: Int) = Unit
                                override fun onServiceResolved(serviceInfo: android.net.nsd.NsdServiceInfo) {
                                    val host = serviceInfo.host?.hostAddress
                                    if (host.isNullOrBlank()) return
                                    // Ignore our own NSD advertisement: a camera must never elect itself as the hub.
                                    val ownWifiIp = runCatching {
                                        @Suppress("DEPRECATION")
                                        val wm = ctx.applicationContext.getSystemService(Context.WIFI_SERVICE) as android.net.wifi.WifiManager
                                        val raw = wm.connectionInfo.ipAddress
                                        if (raw == 0) "" else "${raw and 0xFF}.${(raw shr 8) and 0xFF}.${(raw shr 16) and 0xFF}.${(raw shr 24) and 0xFF}"
                                    }.getOrDefault("")
                                    if (host != ownWifiIp) found.offer(host)
                                }
                            })
                        } catch (e: Exception) {
                            Log.w(TAG, "NSD: ошибка resolve: ${e.message}")
                        }
                    }
                }
                override fun onServiceLost(service: android.net.nsd.NsdServiceInfo) = Unit
                override fun onDiscoveryStopped(serviceType: String) = Unit
                override fun onStartDiscoveryFailed(serviceType: String, errorCode: Int) = Unit
                override fun onStopDiscoveryFailed(serviceType: String, errorCode: Int) = Unit
            }
            discoveryListener = listener
            mgr.discoverServices("_nokcam._tcp.", android.net.nsd.NsdManager.PROTOCOL_DNS_SD, listener)
            return found.poll(timeoutMs, java.util.concurrent.TimeUnit.MILLISECONDS)
        } catch (e: Exception) {
            Log.w(TAG, "NSD: ошибка поиска хаба: ${e.message}", e)
            return null
        } finally {
            discoveryListener?.let {
                try { mgr.stopServiceDiscovery(it) } catch (e: Exception) { Log.w(TAG, "NSD: ошибка остановки поиска", e) }
            }
        }
    }

    private fun pingUrl(url: String, timeoutMs: Int): JSONObject? {
        return try {
            val start = android.os.SystemClock.elapsedRealtime()
            val conn = openLocalConnection(url)
            conn.connectTimeout = timeoutMs
            conn.readTimeout = timeoutMs
            val ok = conn.responseCode == 200
            val json = if (ok) {
                JSONObject(conn.inputStream.bufferedReader(Charsets.UTF_8).use { it.readText() })
                    .put("rtt_ms", android.os.SystemClock.elapsedRealtime() - start)
            } else {
                null
            }
            conn.disconnect()
            json
        } catch (e: Exception) {
            null
        }
    }

    private fun openLocalConnection(url: String): HttpURLConnection {
        val u = URL(url)
        val apNet = HotspotManager.currentNetwork
        return if (apNet != null && u.protocol == "http" && u.host != "127.0.0.1" && u.host != "localhost") {
            apNet.openConnection(u) as HttpURLConnection
        } else {
            u.openConnection() as HttpURLConnection
        }
    }

    private fun postJson(
        url: String,
        body: JSONObject,
        token: String?,
        timeoutMs: Int = 5_000,
    ): JSONObject {
        val conn = openLocalConnection(url)
        return try {
            conn.requestMethod = "POST"
            conn.connectTimeout = timeoutMs
            conn.readTimeout = timeoutMs
            conn.doOutput = true
            val payload = body.toString().toByteArray(Charsets.UTF_8)
            conn.setFixedLengthStreamingMode(payload.size)
            conn.setRequestProperty("Content-Type", "application/json; charset=utf-8")
            if (token != null) conn.setRequestProperty("X-Nokcam-Token", token)
            conn.outputStream.use { it.write(payload) }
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
