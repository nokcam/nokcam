package com.nokcam.app

import android.content.Context
import android.util.Base64
import android.util.Log
import org.json.JSONObject
import java.io.BufferedReader
import java.io.File
import java.io.InputStreamReader
import java.io.OutputStream
import java.net.Inet4Address
import java.net.NetworkInterface
import java.net.ServerSocket
import java.net.Socket
import java.util.concurrent.Executors

/**
 * Local hub ("brain") server on the home Wi-Fi network (spec, sec. 4.4 and 5.5):
 * accepts pairing via a one-time code and events from connected cameras.
 * Not exposed outside the router; every request is verified against the code or system key.
 */
object LanHubServer {
    const val PORT = 47833
    private val executor = Executors.newCachedThreadPool()
    private var serverSocket: ServerSocket? = null
    @Volatile var sharedSecret: String = ""
        private set
    @Volatile var localIp: String = ""
        private set

    private data class PairAttempt(var failures: Int, var lockedUntilMs: Long)
    private val pairAttempts = java.util.concurrent.ConcurrentHashMap<String, PairAttempt>()
    private val seenPeerEvents = object : LinkedHashMap<String, Boolean>(512, 0.75f, true) {
        override fun removeEldestEntry(eldest: MutableMap.MutableEntry<String, Boolean>): Boolean =
            size > 500
    }

    @Synchronized
    private fun isPairLocked(ip: String): Boolean {
        val attempt = pairAttempts[ip] ?: return false
        if (attempt.lockedUntilMs > System.currentTimeMillis()) return true
        if (attempt.lockedUntilMs > 0) pairAttempts.remove(ip)
        return false
    }

    @Synchronized
    private fun notePairFailure(ip: String) {
        val now = System.currentTimeMillis()
        val attempt = pairAttempts.getOrPut(ip) { PairAttempt(0, 0L) }
        attempt.failures += 1
        if (attempt.failures >= 10) {
            attempt.lockedUntilMs = now + 5 * 60_000L
            attempt.failures = 0
            Log.w("nokcam", "SEC-01: IP $ip заблокирован на 5 минут после 10 неверных кодов сопряжения")
        }
    }

    @Synchronized
    private fun notePairSuccess(ip: String) {
        pairAttempts.remove(ip)
    }

    @Synchronized
    private fun isDuplicatePeerEvent(deviceId: String, seq: Long): Boolean {
        if (seq <= 0L) return false
        val key = "$deviceId:$seq"
        if (seenPeerEvents.containsKey(key)) return true
        seenPeerEvents[key] = true
        return false
    }

    private fun isAuthorized(ctx: Context, token: String): Boolean {
        if (token.isEmpty()) return false
        if (sharedSecret.isNotEmpty() && token == sharedSecret) return true
        return SecretStore(ctx).getSecret("hub_shared_secret")?.let { it.isNotEmpty() && token == it } == true
    }

    /** True if the given IP or P2P endpoint belongs to a known camera rather than the hub. */
    internal fun isKnownCameraNode(ctx: Context, endpointId: String, ip: String): Boolean {
        val raw = ctx.getSharedPreferences(P2pTransport.PREFS, Context.MODE_PRIVATE)
            .getString("peer_directory", "[]").orEmpty()
        val arr = try { org.json.JSONArray(raw) } catch (_: Exception) { return false }
        for (i in 0 until arr.length()) {
            val p = arr.optJSONObject(i) ?: continue
            val p2p = p.optString("p2p_addr", "")
            if (endpointId.isNotEmpty() && p2p.contains(endpointId)) return true
            val addr = p.optString("address", "")
            if (ip.isNotEmpty() && addr.isNotEmpty() && addr == ip) return true
        }
        return false
    }

    /** Redirect hint returned by a camera so a lost peer can reach the current hub in one hop. */
    private fun hubHintJson(ctx: Context): JSONObject {
        val prefs = ctx.getSharedPreferences(P2pTransport.PREFS, Context.MODE_PRIVATE)
        val hintIp = prefs.getString("hub_ip", "").orEmpty()
        val hintEp = prefs.getString("hub_endpoint_id", "").orEmpty()
        val hintP2p = prefs.getString("hub_p2p", "").orEmpty()
        val valid = hintEp.isNotEmpty() &&
            !isKnownCameraNode(ctx, hintEp, hintIp) &&
            hintEp != P2pTransport.status().optString("endpoint_id")
        return JSONObject()
            .put("is_hub", false)
            .put("known_hub_ip", if (valid) hintIp else "")
            .put("known_hub_endpoint_id", if (valid) hintEp else "")
            .put("known_hub_p2p", if (valid) hintP2p else "")
    }

    /** Fencing for an old hub: the camera rejects commands from a node with a lower epoch, or a lower-rank node at equal epoch. */
    private fun fencedResponse(ctx: Context, req: JSONObject): JSONObject? {
        val reqEpoch = req.optLong("hub_epoch", req.optLong("epoch", 0L))
        if (reqEpoch <= 0L) return null
        val sync = JSONObject(NativeBridge.getHubSyncJson())
        val localEpoch = sync.optLong("epoch", 1L)
        if (reqEpoch < localEpoch) {
            Log.w("nokcam", "Fencing: отклонена команда от старого хаба (эпоха $reqEpoch < $localEpoch)")
            return JSONObject().put("ok", false).put("error", "fenced: устаревшая эпоха хаба").put("current_epoch", localEpoch)
        }
        val reqHubId = req.optString("hub_id", req.optString("device_id", ""))
        val order = sync.optJSONArray("successor_order")
        val localRole = ctx.getSharedPreferences(P2pTransport.PREFS, Context.MODE_PRIVATE)
            .getString("local_role", "Hub")
        // Rank-based fencing at equal epoch only applies between competing hub claimants;
        // a node in Camera role must always obey its hub's guard/settings commands.
        if (reqEpoch == localEpoch && localRole == "Hub" && reqHubId.isNotEmpty() && LanCameraClient.isPaired(ctx) && order != null && order.length() > 0) {
            val localId = ctx.getSharedPreferences(P2pTransport.PREFS, Context.MODE_PRIVATE)
                .getString("device_id", "").orEmpty()
            val ids = (0 until order.length()).map { order.optString(it) }
            val senderRank = ids.indexOf(reqHubId)
            val localRank = ids.indexOf(localId)
            if (senderRank > 0 && (localRank < 0 || senderRank > localRank)) {
                Log.w("nokcam", "Fencing: отклонена команда от младшего узла $reqHubId при равной эпохе $localEpoch")
                return JSONObject().put("ok", false).put("error", "fenced: младший узел при равной эпохе").put("current_epoch", localEpoch)
            }
        }
        return null
    }

    fun isRunning(): Boolean = serverSocket?.isClosed == false

    fun start(context: Context) {
        if (serverSocket?.isClosed == false) return
        val app = context.applicationContext
        try {
            localIp = findLocalIpv4()
            val offer = JSONObject(NativeBridge.createPairingOffer() ?: "{}")
            sharedSecret = offer.optString("secret", "")
            val srv = ServerSocket(PORT)
            serverSocket = srv
            registerNsd(app)
            Thread {
                Log.i("nokcam", "Локальный сервер «мозга» слушает $localIp:$PORT")
                while (!srv.isClosed) {
                    try {
                        val client = srv.accept()
                        executor.execute { handle(app, client) }
                    } catch (e: Exception) {
                        if (!srv.isClosed) Log.w("nokcam", "Ошибка accept локального сервера", e)
                    }
                }
            }.start()
        } catch (e: Exception) {
            Log.e("nokcam", "Не удалось запустить локальный сервер «мозга»", e)
        }
    }

    private var nsdManager: android.net.nsd.NsdManager? = null
    private var nsdListener: android.net.nsd.NsdManager.RegistrationListener? = null

    /** Advertises the hub on the local network (_nokcam._tcp) so cameras can find it without entering an IP. */
    private fun registerNsd(ctx: Context) {
        try {
            val mgr = ctx.getSystemService(Context.NSD_SERVICE) as? android.net.nsd.NsdManager ?: return
            val info = android.net.nsd.NsdServiceInfo().apply {
                serviceName = "nokcam-${android.os.Build.MODEL.replace(Regex("[^A-Za-z0-9-]"), "-")}"
                serviceType = "_nokcam._tcp."
                port = PORT
                setAttribute("v", "1")
            }
            val listener = object : android.net.nsd.NsdManager.RegistrationListener {
                override fun onServiceRegistered(serviceInfo: android.net.nsd.NsdServiceInfo) {
                    Log.i("nokcam", "NSD: хаб опубликован в локальной сети как ${serviceInfo.serviceName}")
                }
                override fun onRegistrationFailed(serviceInfo: android.net.nsd.NsdServiceInfo, errorCode: Int) {
                    Log.w("nokcam", "NSD: не удалось опубликовать хаб (код $errorCode)")
                }
                override fun onServiceUnregistered(serviceInfo: android.net.nsd.NsdServiceInfo) = Unit
                override fun onUnregistrationFailed(serviceInfo: android.net.nsd.NsdServiceInfo, errorCode: Int) = Unit
            }
            mgr.registerService(info, android.net.nsd.NsdManager.PROTOCOL_DNS_SD, listener)
            nsdManager = mgr
            nsdListener = listener
        } catch (e: Exception) {
            Log.w("nokcam", "NSD: ошибка регистрации сервиса: ${e.message}", e)
        }
    }

    fun setSecret(secret: String) {
        sharedSecret = secret
    }

    /** Builds the pairing QR code payload (used by the UI and the test stand debug endpoint). */
    fun buildPairingPayload(ctx: Context): JSONObject {
        start(ctx)
        val p2p = P2pTransport.ensureHub(ctx)
        val offer = JSONObject(NativeBridge.createPairingOffer() ?: "{}")
        // Wait for n0 relay selection, otherwise the QR/token will only work within the same Wi-Fi network.
        if (p2p.optBoolean("ok") && !p2p.optString("addr").contains("\"Relay\"")) {
            val waitUntil = System.currentTimeMillis() + 2_500L
            while (System.currentTimeMillis() < waitUntil) {
                Thread.sleep(150)
                val fresh = P2pTransport.peerAddrJson() ?: break
                if (fresh.contains("\"Relay\"")) {
                    p2p.put("addr", fresh)
                    break
                }
            }
        }
        return JSONObject()
            .put("v", 1)
            .put("ip", localIp)
            .put("port", PORT)
            .put("code", offer.optString("code"))
            .apply {
                if (p2p.optBoolean("ok")) put("p2p", p2p.optString("addr"))
            }
    }

    private fun handle(ctx: Context, socket: Socket) {
        try {
            socket.use { s ->
                s.soTimeout = 5_000
                // Read headers and body through a single BufferedInputStream: Content-Length
                // is in bytes, so CharArray/BufferedReader would misread UTF-8 body lengths.
                val input = java.io.BufferedInputStream(s.getInputStream())
                val requestLine = readLineBytes(input) ?: return
                val parts = requestLine.split(" ")
                if (parts.size < 2) return
                val method = parts[0]
                val path = parts[1].substringBefore('?')
                var contentLength = 0
                var chunked = false
                var token = ""
                var alertIdHeader = ""
                var deviceIdHeader = ""
                while (true) {
                    val line = readLineBytes(input) ?: break
                    if (line.isEmpty()) break
                    val lower = line.lowercase()
                    if (lower.startsWith("content-length:")) contentLength = line.substringAfter(":").trim().toIntOrNull() ?: 0
                    if (lower.startsWith("transfer-encoding:") && lower.contains("chunked")) chunked = true
                    if (lower.startsWith("x-nokcam-token:")) token = line.substringAfter(":").trim()
                    if (lower.startsWith("x-nokcam-alert-id:")) alertIdHeader = line.substringAfter(":").trim()
                    if (lower.startsWith("x-nokcam-device-id:")) deviceIdHeader = line.substringAfter(":").trim()
                }
                if (method == "POST" && path == "/remote/event_video") {
                    // Stream the clip from the camera without loading megabytes of base64 into memory (important for 2 GB RAM).
                    if (!isAuthorized(ctx, token)) {
                        respond(s.getOutputStream(), 403, JSONObject().put("ok", false))
                        return@handle
                    }
                    val alertId = alertIdHeader.filter { it.isLetterOrDigit() || it == '-' || it == '_' }.take(64)
                    if (alertId.isEmpty() || contentLength < 1_024 || contentLength > 40_000_000) {
                        respond(s.getOutputStream(), 400, JSONObject().put("ok", false).put("error", "bad video"))
                        return@handle
                    }
                    val dest = java.io.File(ctx.cacheDir, "peer_video_$alertId.mp4")
                    try {
                        var remaining = contentLength
                        dest.outputStream().use { out ->
                            val buf = ByteArray(64 * 1024)
                            while (remaining > 0) {
                                val n = input.read(buf, 0, minOf(buf.size, remaining))
                                if (n < 0) throw java.io.EOFException("unexpected end of video body")
                                out.write(buf, 0, n)
                                remaining -= n
                            }
                        }
                        respond(s.getOutputStream(), 200, JSONObject().put("ok", true))
                        GuardEngine.ingestPeerVideo(ctx, alertId, dest)
                    } catch (e: Exception) {
                        dest.delete()
                        Log.w("nokcam", "Ошибка приёма ролика от камеры: ${e.message}")
                        respond(s.getOutputStream(), 500, JSONObject().put("ok", false))
                    }
                    return@handle
                }
                if (method == "POST" && path == "/remote/live_video") {
                    // Stream receiving a live clip from the "Live" button in Telegram (B17).
                    if (!isAuthorized(ctx, token)) {
                        respond(s.getOutputStream(), 403, JSONObject().put("ok", false))
                        return@handle
                    }
                    val deviceId = deviceIdHeader.filter { it.isLetterOrDigit() || it == '-' }.take(48).ifEmpty { "cam" }
                    if (contentLength < 1_024 || contentLength > 40_000_000) {
                        respond(s.getOutputStream(), 400, JSONObject().put("ok", false).put("error", "bad live clip"))
                        return@handle
                    }
                    val dest = java.io.File(ctx.filesDir, "events/videos/live_${deviceId}_${System.currentTimeMillis()}.mp4")
                    try {
                        dest.parentFile?.mkdirs()
                        var remaining = contentLength
                        dest.outputStream().use { out ->
                            val buf = ByteArray(64 * 1024)
                            while (remaining > 0) {
                                val n = input.read(buf, 0, minOf(buf.size, remaining))
                                if (n < 0) throw java.io.EOFException("unexpected end of live clip")
                                out.write(buf, 0, n)
                                remaining -= n
                            }
                        }
                        respond(s.getOutputStream(), 200, JSONObject().put("ok", true))
                        GuardEngine.notifyPeerLiveClip(ctx, deviceId, dest.absolutePath)
                    } catch (e: Exception) {
                        dest.delete()
                        Log.w("nokcam", "Ошибка приёма живого фрагмента: ${e.message}")
                        respond(s.getOutputStream(), 500, JSONObject().put("ok", false))
                    }
                    return@handle
                }
                val bodyBytes = if (chunked) {
                    readChunkedBytes(input)
                } else {
                    readExactBytes(input, contentLength.coerceAtMost(2_000_000))
                }
                val body = bodyBytes.toString(Charsets.UTF_8)

                when {
                    method == "POST" && path == "/ping" -> {
                        // The camera periodically reports its current P2P address (including the relay).
                        if (!isAuthorized(ctx, token)) {
                            respond(s.getOutputStream(), 403, JSONObject().put("ok", false))
                        } else {
                            val isLocalHub = ctx.getSharedPreferences(P2pTransport.PREFS, Context.MODE_PRIVATE)
                                .getString("local_role", "Hub") == "Hub"
                            if (!isLocalHub) {
                                // A camera answers liveness pings (RTT diagnostics) and points the caller
                                // to the current hub instead of acting as a hub registry itself.
                                respond(
                                    s.getOutputStream(),
                                    200,
                                    hubHintJson(ctx).put("ok", true),
                                )
                                return@handle
                            }
                            val req = try { JSONObject(body) } catch (e: Exception) { JSONObject() }
                            // If a returning camera carries a newer epoch (e.g. from an earlier temporary hub role),
                            // converge the hub's epoch upward instead of letting the camera reject us forever.
                            val camEpoch = req.optLong("epoch", 0L)
                            if (camEpoch > 0L) NativeBridge.adoptRemoteEpoch(camEpoch)
                            val devId = req.optString("device_id")
                            if (devId.isNotEmpty()) {
                                NativeBridge.notePeerAddress(devId, req.optString("p2p_addr"))
                                req.optJSONObject("telemetry")?.let { telemetry ->
                                    NativeBridge.updatePeerTelemetry(devId, telemetry.toString())
                                }
                                req.optJSONObject("health")?.let { h ->
                                    NativeBridge.updateNodeHealth(h.toString())
                                    GuardEngine.maybeAutoRankSuccessors(ctx)
                                }
                                if (req.has("guard_armed")) {
                                    val camArmed = req.optBoolean("guard_armed")
                                    // Owner allowed local disarm or deliberately disarmed this camera by hand:
                                    // mark as manual, with no alarm and no forced auto re-arm.
                                    if (!camArmed && (req.optBoolean("local_disarm_allowed", false) || req.optBoolean("local_user_disarmed", false))) {
                                        NativeBridge.setPeerManualGuard(devId, false)
                                    }
                                    val res = NativeBridge.notePeerGuard(devId, camArmed, System.currentTimeMillis())
                                    if (res == 2) {
                                        val devName = try {
                                            val arr = JSONObject(NativeBridge.homeStateJson()).optJSONArray("devices")
                                            (0 until (arr?.length() ?: 0)).mapNotNull { arr?.optJSONObject(it) }
                                                .firstOrNull { it.optString("id") == devId }?.optString("name") ?: devId
                                        } catch (_: Exception) { devId }
                                        GuardEngine.warnUnauthorizedDisarm(ctx, devName)
                                    }
                                    // The camera rejoined the network while the shared guard is active (not manually disarmed) —
                                    // automatically deliver the arm command.
                                    if (!camArmed && NativeBridge.shouldAutoArmPeer(devId)) {
                                        val dev = try {
                                            val arr = JSONObject(NativeBridge.homeStateJson()).optJSONArray("devices")
                                            (0 until (arr?.length() ?: 0)).mapNotNull { arr?.optJSONObject(it) }
                                                .firstOrNull { it.optString("id") == devId }
                                        } catch (_: Exception) { null }
                                        if (dev != null) {
                                            Log.i("nokcam", "Камера $devId вернулась при активной охране — ставим её на охрану")
                                            Thread {
                                                LanCameraClient.callCamera(
                                                    ctx, dev, "/remote/guard",
                                                    JSONObject().put("armed", true), sharedSecret,
                                                )
                                            }.start()
                                        }
                                    }
                                }
                            }
                            val state = JSONObject(NativeBridge.homeStateJson())
                            val sync = JSONObject(NativeBridge.getHubSyncJson())
                            respond(
                                s.getOutputStream(),
                                200,
                                JSONObject()
                                    .put("ok", true)
                                    .put("is_hub", true)
                                    .put("guard", state.optString("guard"))
                                    .put("epoch", sync.optLong("epoch", 1L))
                                    .put("system_id", sync.optString("system_id", ""))
                                    .put("hub_endpoint_id", P2pTransport.status().optString("endpoint_id"))
                                    .put("p2p_addr", P2pTransport.peerAddrJson() ?: "")
                                    .put("successor_order", sync.optJSONArray("successor_order") ?: org.json.JSONArray())
                                    // Replicate VPS coordinates and bot credentials so any camera can take over seamlessly.
                                    .put("vps_host", SecretStore(ctx).getSecret("vps_host").orEmpty())
                                    .put("vps_active", GuardEngine.isVpsHubActive(ctx))
                                    .put("bot_token", SecretStore(ctx).getToken().orEmpty())
                                    .put("owner_chat_id", ctx.getSharedPreferences("nokcam_tg", Context.MODE_PRIVATE).getLong("owner_chat_id", 0L))
                                    .put("peer_health", org.json.JSONArray(NativeBridge.listPeerHealthJson())),
                            )
                        }
                    }
                    method == "GET" && path == "/ping" -> {
                        val state = JSONObject(NativeBridge.homeStateJson())
                        val sync = JSONObject(NativeBridge.getHubSyncJson())
                        val isLocalHub = ctx.getSharedPreferences(P2pTransport.PREFS, Context.MODE_PRIVATE)
                            .getString("local_role", "Hub") == "Hub"
                        val baseJson = if (isLocalHub) JSONObject().put("is_hub", true) else hubHintJson(ctx)
                        respond(
                            s.getOutputStream(),
                            200,
                            baseJson
                                .put("ok", true)
                                .put("guard", state.optString("guard"))
                                .put("epoch", sync.optLong("epoch", 1L))
                                .put("system_id", sync.optString("system_id", ""))
                                .put("hub_endpoint_id", P2pTransport.status().optString("endpoint_id"))
                                .put("p2p_addr", P2pTransport.peerAddrJson() ?: "")
                                .put("successor_order", sync.optJSONArray("successor_order") ?: org.json.JSONArray()),
                        )
                    }
                    method == "POST" && path == "/pair" -> {
                        val remoteAddr = s.inetAddress?.hostAddress ?: ""
                        if (isPairLocked(remoteAddr)) {
                            respond(
                                s.getOutputStream(),
                                429,
                                JSONObject().put("ok", false).put("error", "SEC-01: Слишком много попыток, повторите через 5 минут"),
                            )
                        } else {
                            val json = JSONObject(body)
                            val result = JSONObject(
                                NativeBridge.acceptPairing(
                                    json.optString("code"),
                                    json.optString("name"),
                                    json.optString("public_key"),
                                    remoteAddr,
                                    json.optString("p2p_addr", ""),
                                    json.optString("profile", ""),
                                )
                            )
                            if (result.optBoolean("ok")) {
                                notePairSuccess(remoteAddr)
                                val ticket = result.optJSONObject("ticket")
                                setSecret(ticket?.optString("shared_secret") ?: "")
                                val lanPrefs = ctx.getSharedPreferences(P2pTransport.PREFS, android.content.Context.MODE_PRIVATE)
                                val relayUrl = lanPrefs.getString("relay_url", "").orEmpty()
                                val cfg = ticket?.optJSONObject("config")
                                if (cfg != null) {
                                    if (relayUrl.isNotBlank()) {
                                        cfg.put("relay_url", relayUrl)
                                        cfg.put("relay_token", lanPrefs.getString("relay_token", ""))
                                        val ice = lanPrefs.getString("ice_servers_json", "").orEmpty()
                                        if (ice.isNotBlank()) cfg.put("ice_servers", org.json.JSONArray(ice))
                                    }
                                    SecretStore(ctx).getSecret("vps_host")?.takeIf { it.isNotBlank() }?.let {
                                        cfg.put("vps_host", it)
                                    }
                                    cfg.put("vps_active", GuardEngine.isVpsHubActive(ctx))
                                    SecretStore(ctx).getToken()?.takeIf { it.isNotBlank() }?.let {
                                        cfg.put("bot_token", it)
                                    }
                                    val ownerId = ctx.getSharedPreferences("nokcam_tg", Context.MODE_PRIVATE).getLong("owner_chat_id", 0L)
                                    if (ownerId != 0L) cfg.put("owner_chat_id", ownerId)
                                }
                                // Pass the hub's P2P node address so the camera gets it even without a QR scan (manual code or NSD).
                                P2pTransport.peerAddrJson()?.let { result.put("hub_p2p", it) }
                                result.put("hub_endpoint_id", P2pTransport.status().optString("endpoint_id"))
                                respond(s.getOutputStream(), 200, result)
                            } else {
                                notePairFailure(remoteAddr)
                                respond(s.getOutputStream(), 403, result)
                            }
                        }
                    }
                    method == "POST" && path == "/event" -> {
                        if (!isAuthorized(ctx, token)) {
                            respond(s.getOutputStream(), 401, JSONObject().put("ok", false).put("error", "unauthorized"))
                            return
                        }
                        val json = JSONObject(body)
                        val deviceId = json.optString("device_id")
                        val eventSeq = json.optLong("event_seq", 0L)
                        if (isDuplicatePeerEvent(deviceId, eventSeq)) {
                            respond(s.getOutputStream(), 200, JSONObject().put("ok", true).put("duplicate", true))
                            return
                        }
                        val kind = json.optString("kind", "motion")
                        val b64 = json.optString("thumb_b64")
                        var thumbPath = ""
                        if (b64.isNotEmpty()) {
                            val bytes = Base64.decode(b64, Base64.DEFAULT)
                            val file = File(ctx.cacheDir, "peer_${deviceId.hashCode()}.jpg")
                            file.writeBytes(bytes)
                            thumbPath = file.absolutePath
                        }
                        NativeBridge.ingestPeerEvent(deviceId, kind, thumbPath)
                        if (kind == "lens_cover") {
                            GuardEngine.notifyPeerTechIssue(ctx, deviceId, kind, thumbPath)
                        } else if (kind == "snapshot" && thumbPath.isNotEmpty()) {
                            // Targeted snapshot requested from Telegram: save a copy and forward it to the owner.
                            val saved = File(ctx.filesDir, "events/snapshots/peer_${deviceId}_${System.currentTimeMillis()}.jpg")
                            runCatching {
                                saved.parentFile?.mkdirs()
                                File(thumbPath).copyTo(saved, overwrite = true)
                                GuardEngine.notifyPeerSnapshot(ctx, deviceId, saved.absolutePath)
                            }.onFailure { Log.w("nokcam", "Не удалось сохранить снимок камеры $deviceId: ${it.message}") }
                        }
                        forwardEventToConsoles(ctx, json, token)
                        val sync = JSONObject(NativeBridge.getHubSyncJson())
                        respond(
                            s.getOutputStream(),
                            200,
                            JSONObject()
                                .put("ok", true)
                                .put("epoch", sync.optLong("epoch", 1L))
                                .put("successor_order", sync.optJSONArray("successor_order") ?: org.json.JSONArray()),
                        )
                    }
                    method == "POST" && path.startsWith("/remote/") -> {
                        if (!isAuthorized(ctx, token)) {
                            respond(s.getOutputStream(), 401, JSONObject().put("ok", false).put("error", "unauthorized"))
                            return
                        }
                        when (path) {
                            "/remote/cover" -> {
                                GuardEngine.startCamera()
                                GuardEngine.takeManualSnapshot { saved ->
                                    LanCameraClient.sendEvent(ctx, "cover", saved)
                                }
                                respond(s.getOutputStream(), 200, JSONObject().put("ok", true))
                            }
                            "/remote/event" -> {
                                val json = JSONObject(body)
                                val deviceId = json.optString("device_id")
                                val kind = json.optString("kind", "motion")
                                val b64 = json.optString("thumb_b64")
                                var thumbPath = ""
                                if (b64.isNotEmpty()) {
                                    val file = File(ctx.cacheDir, "console_${deviceId.hashCode()}.jpg")
                                    file.writeBytes(Base64.decode(b64, Base64.DEFAULT))
                                    thumbPath = file.absolutePath
                                }
                                NativeBridge.ingestPeerEvent(deviceId, kind, thumbPath)
                                Log.i("nokcam", "Пульт получил событие $kind от $deviceId")
                                respond(s.getOutputStream(), 200, JSONObject().put("ok", true))
                            }
                            "/remote/hub_state" -> {
                                respond(s.getOutputStream(), 200, JSONObject(NativeBridge.homeStateJson()))
                            }
                            "/remote/pairing_offer" -> {
                                val offer = JSONObject(NativeBridge.createPairingOffer())
                                respond(
                                    s.getOutputStream(),
                                    200,
                                    JSONObject()
                                        .put("ok", true)
                                        .put("code", offer.optString("code"))
                                        .put("system_id", offer.optString("system_id"))
                                        .put("hub_p2p", P2pTransport.peerAddrJson() ?: ""),
                                )
                            }
                            "/remote/site_transfer" -> {
                                val req = JSONObject(body)
                                val targetIp = req.optString("hub_ip", "")
                                val targetP2p = req.optString("hub_p2p", "")
                                val code = req.optString("code", "")
                                val zone = req.optString("zone", "Основная")
                                val name = req.optString("name", android.os.Build.MODEL)
                                if (code.length != 6 || (targetIp.isBlank() && targetP2p.isBlank())) {
                                    respond(s.getOutputStream(), 400, JSONObject().put("ok", false).put("error", "Некорректные параметры переноса"))
                                } else {
                                    // Respond to the console first: recreating the P2P tunnel inside pair() will drop the current socket.
                                    respond(s.getOutputStream(), 200, JSONObject().put("ok", true).put("accepted", true))
                                    Thread {
                                        Thread.sleep(400)
                                        val pairRes = LanCameraClient.pair(ctx, targetIp, code, name, targetP2p.ifBlank { null }, "Camera", zone, null, req.optString("device_id", "").ifBlank { null })
                                        if (pairRes.optBoolean("ok")) {
                                            ctx.getSharedPreferences(P2pTransport.PREFS, android.content.Context.MODE_PRIVATE)
                                                .edit().putString("hub_ip", targetIp).putString("hub_p2p", targetP2p).putString("local_role", "Camera").apply()
                                            LanHubServer.setSecret(SecretStore(ctx).getSecret("hub_shared_secret").orEmpty())
                                        } else {
                                            Log.w("nokcam", "Перенос камеры в другой объект не удался: ${pairRes.optString("error")}")
                                        }
                                    }.start()
                                }
                            }
                            "/remote/hub_claim" -> {
                                val req = JSONObject(body)
                                val prefs = ctx.getSharedPreferences(P2pTransport.PREFS, Context.MODE_PRIVATE)
                                val localId = prefs.getString("device_id", "").orEmpty()
                                val syncBefore = JSONObject(NativeBridge.getHubSyncJson())
                                val incomingHubP2pId = try {
                                    JSONObject(req.optString("hub_p2p", "")).optString("id", "")
                                } catch (_: Exception) { "" }
                                // Hand control back to a senior node: either the previous hub by its iroh key,
                                // or any higher-ranked node in successor_order with the same public key from the registry.
                                val orderArr = syncBefore.optJSONArray("successor_order") ?: org.json.JSONArray()
                                val peerDir = org.json.JSONArray(prefs.getString("peer_directory", "[]") ?: "[]")
                                val localRank = orderArr.let { arr -> (0 until arr.length()).map { arr.optString(it) }.indexOf(localId) }
                                val isSeniorPeer = incomingHubP2pId.isNotBlank() && localRank >= 0 && run {
                                    (0 until peerDir.length()).any { i ->
                                        val p = peerDir.optJSONObject(i) ?: return@any false
                                        val peerRank = orderArr.let { arr -> (0 until arr.length()).map { arr.optString(it) }.indexOf(p.optString("id")) }
                                        p.optString("public_key") == incomingHubP2pId && peerRank in 0 until localRank
                                    }
                                }
                                val isPreviousHub = incomingHubP2pId.isNotBlank() &&
                                    incomingHubP2pId == prefs.getString("hub_endpoint_id", "")
                                if (prefs.getString("local_role", "Hub") == "Hub" &&
                                    (isPreviousHub || isSeniorPeer) &&
                                    req.optString("system_id", "").isNotEmpty() &&
                                    req.optString("system_id", "") == syncBefore.optString("system_id", "")
                                ) {
                                    val adoptedEpoch = NativeBridge.resumePreviousHub(
                                        req.optLong("epoch", 1L), System.currentTimeMillis(),
                                    )
                                    if (adoptedEpoch > 0L) {
                                        prefs.edit()
                                            .putLong("epoch", adoptedEpoch)
                                            .putString("hub_p2p", req.optString("hub_p2p", ""))
                                            .apply()
                                        Log.i("nokcam", "Старший узел вернулся — уступаем командование с эпохой $adoptedEpoch")
                                        val handoverState = JSONObject(NativeBridge.homeStateJson())
                                        respond(
                                            s.getOutputStream(), 200,
                                            JSONObject().put("ok", true).put("stepped_down", true)
                                                .put("adopted_epoch", adoptedEpoch)
                                                .put("handover_peers", handoverState.optJSONArray("devices") ?: org.json.JSONArray())
                                                .put("handover_guard", handoverState.optString("guard", "off")),
                                        )
                                        Thread {
                                            Thread.sleep(400)
                                            GuardEngine.onSteppedDownToCamera(ctx)
                                        }.start()
                                        return@handle
                                    }
                                }
                                val fenced = fencedResponse(ctx, req)
                                if (fenced != null) {
                                    respond(s.getOutputStream(), 409, fenced)
                                    return@handle
                                }
                                val steppedDown = NativeBridge.syncFromHub(
                                    localId,
                                    req.optString("device_id", ""),
                                    req.optLong("epoch", 1L),
                                    req.optJSONArray("successor_order")?.toString() ?: "[]",
                                    System.currentTimeMillis(),
                                )
                                if (steppedDown) {
                                    Log.w("nokcam", "Получен вышестоящий хаб — уступаем роль координатора")
                                } else if (LanCameraClient.isPaired(ctx)) {
                                    val sync = JSONObject(NativeBridge.getHubSyncJson())
                                    val claimSystem = req.optString("system_id", "")
                                    if (claimSystem.isNotBlank() && claimSystem != sync.optString("system_id", "")) {
                                        Log.w("nokcam", "Отклонён /remote/hub_claim от чужой системы $claimSystem")
                                        respond(s.getOutputStream(), 409, JSONObject().put("ok", false).put("error", "system_mismatch"))
                                        return@handle
                                    }
                                    // The hub sent an updated P2P address (e.g. a new key after reinstall or a 4G relay).
                                    val newHubP2p = req.optString("hub_p2p", "").takeIf { it.isNotBlank() && it != "null" }
                                    val oldHubP2p = prefs.getString("hub_p2p", "").orEmpty()
                                    if (newHubP2p != null && newHubP2p != oldHubP2p) {
                                        val newHubId = try { JSONObject(newHubP2p).optString("id", "") } catch (_: Exception) { "" }
                                        NativeBridge.allowHubRecoveryWindow(0L)
                                        prefs.edit().putString("hub_p2p", newHubP2p)
                                            .apply {
                                                if (newHubId.isNotBlank()) putString("hub_endpoint_id", newHubId)
                                            }.apply()
                                        Log.i("nokcam", "Получен обновлённый P2P-адрес хаба той же системы — переподключаем туннель")
                                        Thread { P2pTransport.ensureClient(ctx, newHubP2p) }.start()
                                    }
                                }
                                val resp = JSONObject().put("ok", true).put("stepped_down", steppedDown)
                                // If we have already taken over as hub, tell the old hub our epoch so it steps down.
                                if (!steppedDown && ctx.getSharedPreferences(P2pTransport.PREFS, Context.MODE_PRIVATE)
                                        .getString("local_role", "Hub") == "Hub"
                                ) {
                                    val sync = JSONObject(NativeBridge.getHubSyncJson())
                                    val handoverState = JSONObject(NativeBridge.homeStateJson())
                                    resp.put("is_hub", true)
                                        .put("current_epoch", sync.optLong("epoch", 1L))
                                        .put("successor_order", sync.optJSONArray("successor_order") ?: org.json.JSONArray())
                                        .put("handover_peers", handoverState.optJSONArray("devices") ?: org.json.JSONArray())
                                        .put("handover_guard", handoverState.optString("guard", "off"))
                                }
                                respond(s.getOutputStream(), 200, resp)
                                if (steppedDown) {
                                    // Send the response into the tunnel first, and only then stop the P2P node.
                                    Thread {
                                        Thread.sleep(400)
                                        GuardEngine.onSteppedDownToCamera(ctx)
                                    }.start()
                                }
                            }
                            "/remote/guard" -> {
                                val req = JSONObject(body)
                                val fenced = fencedResponse(ctx, req)
                                if (fenced != null) {
                                    respond(s.getOutputStream(), 409, fenced)
                                    return@handle
                                }
                                val armed = req.optBoolean("armed", false)
                                ctx.getSharedPreferences(P2pTransport.PREFS, Context.MODE_PRIVATE)
                                    .edit().putBoolean("local_user_disarmed", !armed).apply()
                                if (armed) {
                                    GuardEngine.cancelPendingLocalArm()
                                    NativeBridge.armNowWithReason("remote_guard")
                                    GuardEngine.startCamera()
                                } else {
                                    GuardEngine.setDecoyDisarmed(ctx, false)
                                    GuardEngine.cancelPendingLocalArm()
                                    NativeBridge.disarmWithReason("remote_guard")
                                }
                                ctx.getSharedPreferences("nokcam", Context.MODE_PRIVATE)
                                    .edit().putBoolean("guard_armed", armed).apply()
                                GuardFlags.setArmed(ctx, armed)
                                respond(s.getOutputStream(), 200, JSONObject().put("ok", true).put("armed", armed))
                            }
                            "/remote/dismiss_alert" -> {
                                val closed = NativeBridge.markAllFalseAlarms()
                                GuardEngine.setEmergencyRecording(false)
                                DiagLog.event("remote_alert_dismissed", JSONObject().put("closed", closed))
                                respond(s.getOutputStream(), 200, JSONObject().put("ok", true).put("closed", closed))
                            }
                            "/remote/emergency" -> {
                                val req = JSONObject(body)
                                val sync = JSONObject(NativeBridge.getHubSyncJson())
                                val claimSystem = req.optString("system_id", "")
                                if (claimSystem.isNotBlank() && claimSystem != sync.optString("system_id", "")) {
                                    respond(s.getOutputStream(), 409, JSONObject().put("ok", false).put("error", "system_mismatch"))
                                    return@handle
                                }
                                val alertId = req.optString("alert_id", "").ifBlank { "remote-${System.currentTimeMillis()}" }
                                val reason = req.optString("reason", "tamper_impact")
                                val ttlMs = req.optLong("ttl_ms", 4 * 60_000L).coerceIn(30_000L, 10 * 60_000L)
                                val started = GuardEngine.onRemoteEmergency(ctx, alertId, reason, ttlMs)
                                respond(s.getOutputStream(), 200, JSONObject().put("ok", true).put("started", started))
                            }
                            "/remote/assign" -> {
                                val req = JSONObject(body)
                                val fenced = fencedResponse(ctx, req)
                                if (fenced != null) {
                                    respond(s.getOutputStream(), 409, fenced)
                                    return@handle
                                }
                                val zone = req.optString("zone", "Основная")
                                ctx.getSharedPreferences(P2pTransport.PREFS, Context.MODE_PRIVATE)
                                    .edit().putString("local_zone", zone).putString("local_role", "Camera").apply()
                                respond(s.getOutputStream(), 200, JSONObject().put("ok", true).put("zone", zone))
                            }
                            "/remote/become_hub" -> {
                                val req = JSONObject(body)
                                val sync = JSONObject(NativeBridge.getHubSyncJson())
                                val newEpoch = req.optLong("epoch", 0L)
                                val currentEpoch = sync.optLong("epoch", 1L)
                                if (newEpoch < currentEpoch) {
                                    respond(s.getOutputStream(), 409, JSONObject().put("ok", false)
                                        .put("error", "Устаревшая эпоха").put("current_epoch", currentEpoch))
                                } else {
                                    val prefs = ctx.getSharedPreferences(P2pTransport.PREFS, Context.MODE_PRIVATE)
                                    val order = req.optJSONArray("successor_order")?.toString() ?: "[]"
                                    val secret = sharedSecret.ifEmpty {
                                        SecretStore(ctx).getSecret("hub_shared_secret").orEmpty()
                                    }
                                    NativeBridge.adoptSystemTicket(
                                        "Hub", sync.optString("system_id", ""), secret, newEpoch, order, System.currentTimeMillis(),
                                    )
                                    req.optJSONArray("peer_devices")?.let { arr ->
                                        val imported = NativeBridge.importHubDevices(arr.toString())
                                        Log.i("nokcam", "Импортировано камер от предыдущего хаба: $imported")
                                    }
                                    prefs.edit().putLong("epoch", newEpoch).putString("successor_order", order).apply()
                                    val botToken = req.optString("bot_token", "")
                                    if (botToken.isNotBlank()) {
                                        // The token arrived over a protected channel from the previous head node — store in the Keystore without logging.
                                        SecretStore(ctx).putToken(botToken)
                                        ctx.getSharedPreferences("nokcam_tg", Context.MODE_PRIVATE).edit()
                                            .putLong("owner_chat_id", req.optLong("owner_chat_id", 0L))
                                            .putLong("update_offset", req.optLong("update_offset", 0L))
                                            .apply()
                                        Log.i("nokcam", "Токен Telegram-бота передан новому головному узлу")
                                    }
                                    Log.i("nokcam", "Узел назначен новым головным по команде владельца (эпоха $newEpoch)")
                                    respond(s.getOutputStream(), 200, JSONObject().put("ok", true).put("epoch", newEpoch))
                                    // Do not tear down the P2P tunnel before sending the response to the old hub.
                                    Thread {
                                        Thread.sleep(400)
                                        GuardEngine.onBecameHub(ctx)
                                    }.start()
                                }
                            }
                            "/remote/live" -> {
                                val res = JSONObject(NativeBridge.startLiveSession("hub"))
                                if (res.optBoolean("ok")) {
                                    GuardEngine.startCamera()
                                    GuardEngine.onLiveSessionChanged(true)
                                    res.put("port", PORT)
                                }
                                respond(s.getOutputStream(), 200, res)
                            }
                            "/remote/snapshot" -> {
                                val req = runCatching { JSONObject(body) }.getOrDefault(JSONObject())
                                val requestedLens = req.optString("lens", "")
                                if (requestedLens == "back" || requestedLens == "front") {
                                    val targetFacing = if (requestedLens == "front") {
                                        androidx.camera.core.CameraSelector.LENS_FACING_FRONT
                                    } else {
                                        androidx.camera.core.CameraSelector.LENS_FACING_BACK
                                    }
                                    val option = GuardEngine.listCameras().firstOrNull { it.facing == targetFacing }
                                    val current = GuardEngine.selectedCameraId()
                                    if (option != null && option.id != current) {
                                        GuardEngine.switchCamera(option.id)
                                        // Wait for CameraX to reconnect to the selected lens.
                                        Thread.sleep(1_500)
                                    }
                                }
                                GuardEngine.startCamera()
                                GuardEngine.takeManualSnapshot { saved ->
                                    // Give MediaStamper 350 ms to apply the date/place stamp before base64 encoding.
                                    Thread.sleep(350)
                                    LanCameraClient.sendEvent(ctx, "snapshot", saved)
                                }
                                respond(s.getOutputStream(), 200, JSONObject().put("ok", true))
                            }
                            "/remote/live_clip" -> {
                                GuardEngine.startCamera()
                                val clip = GuardEngine.captureLiveClipCopy()
                                if (clip != null && LanCameraClient.uploadLiveClip(ctx, clip)) {
                                    clip.delete()
                                    respond(s.getOutputStream(), 200, JSONObject().put("ok", true).put("video", true))
                                } else {
                                    clip?.delete()
                                    // The buffer is still empty or the network is unreachable — send a fresh snapshot.
                                    GuardEngine.takeManualSnapshot { saved ->
                                        Thread.sleep(350)
                                        LanCameraClient.sendEvent(ctx, "snapshot", saved)
                                    }
                                    respond(s.getOutputStream(), 200, JSONObject().put("ok", true).put("video", false))
                                }
                            }
                            "/remote/settings" -> {
                                val req = JSONObject(body)
                                val fenced = fencedResponse(ctx, req)
                                if (fenced != null) {
                                    respond(s.getOutputStream(), 409, fenced)
                                    return@handle
                                }
                                val patch = req.optJSONObject("patch") ?: JSONObject()
                                val res = NativeBridge.updateSettingsJson(patch.toString())
                                Log.i("nokcam", "Настройки камеры обновлены через Telegram-хаб: ${patch.keys().asSequence().toList()}")
                                respond(s.getOutputStream(), 200, JSONObject(res))
                            }
                            "/remote/switch_camera" -> {
                                if (WebRtcSession.isOutgoingActive() || H264StreamSession.active) {
                                    respond(s.getOutputStream(), 200, JSONObject().put("ok", false).put("error", "Идёт прямой эфир — переключение недоступно"))
                                } else {
                                    val cameras = GuardEngine.listCameras()
                                    val currentId = GuardEngine.selectedCameraId()
                                    val next = cameras.firstOrNull { it.id != currentId } ?: cameras.firstOrNull()
                                    if (next == null) {
                                        respond(s.getOutputStream(), 200, JSONObject().put("ok", false).put("error", "Нет доступной камеры"))
                                    } else {
                                        GuardEngine.switchCamera(next.id)
                                        respond(s.getOutputStream(), 200, JSONObject().put("ok", true).put("camera_id", next.id).put("facing", next.facing))
                                    }
                                }
                            }
                            "/remote/webrtc" -> {
                                GuardEngine.startCamera()
                                val res = JSONObject(WebRtcSession.handleOffer(ctx, JSONObject(body).optString("sdp")))
                                respond(s.getOutputStream(), 200, res)
                            }
                            "/remote/torch" -> {
                                val req = JSONObject(body)
                                val fenced = fencedResponse(ctx, req)
                                if (fenced != null) {
                                    respond(s.getOutputStream(), 409, fenced)
                                    return@handle
                                }
                                GuardEngine.noteRemoteCameraUse()
                                GuardEngine.setTorch(req.optBoolean("on", true), 30_000L)
                                respond(s.getOutputStream(), 200, JSONObject().put("ok", true))
                            }
                            "/remote/zoom" -> {
                                val req = JSONObject(body)
                                val fenced = fencedResponse(ctx, req)
                                if (fenced != null) {
                                    respond(s.getOutputStream(), 409, fenced)
                                    return@handle
                                }
                                GuardEngine.startCamera()
                                val res = if (req.has("ratio")) {
                                    JSONObject(GuardEngine.setZoom(req.optDouble("ratio", 1.0).toFloat()))
                                } else {
                                    JSONObject(GuardEngine.getZoomState())
                                }
                                respond(s.getOutputStream(), 200, res)
                            }
                            "/remote/siren" -> {
                                val req = JSONObject(body)
                                val fenced = fencedResponse(ctx, req)
                                if (fenced != null) {
                                    respond(s.getOutputStream(), 409, fenced)
                                    return@handle
                                }
                                if (req.optBoolean("start", true)) {
                                    GuardEngine.startCamera()
                                    GuardEngine.playSiren(30_000L, testQuiet = false)
                                } else {
                                    GuardEngine.stopSiren()
                                }
                                Log.i("nokcam", "Удалённое управление сиреной: start=${req.optBoolean("start", true)}")
                                respond(s.getOutputStream(), 200, JSONObject().put("ok", true))
                            }
                            "/remote/voice" -> {
                                val b64 = JSONObject(body).optString("audio_b64", "")
                                val bytes = try { android.util.Base64.decode(b64, android.util.Base64.DEFAULT) } catch (_: Exception) { ByteArray(0) }
                                if (bytes.isEmpty() || bytes.size > 1_048_576) {
                                    respond(s.getOutputStream(), 400, JSONObject().put("ok", false).put("error", "Некорректный размер голосового"))
                                } else {
                                    // Telegram voice messages arrive as OGG/Opus — save with the proper extension.
                                    val file = File(ctx.cacheDir, "remote_voice_${System.currentTimeMillis()}.ogg")
                                    file.writeBytes(bytes)
                                    GuardEngine.playRemoteVoice(file)
                                    Log.i("nokcam", "Воспроизведено удалённое голосовое (${bytes.size} байт)")
                                    respond(s.getOutputStream(), 200, JSONObject().put("ok", true))
                                }
                            }
                            else -> respond(s.getOutputStream(), 404, JSONObject().put("ok", false))
                        }
                    }
                    method == "POST" && path == "/lab/webrtc" && BuildConfig.DEBUG -> {
                        // Debug builds only: diagnostic WebRTC session from the local network test stand.
                        GuardEngine.startCamera()
                        val res = JSONObject(WebRtcSession.handleOffer(ctx, JSONObject(body).optString("sdp")))
                        respond(s.getOutputStream(), 200, res)
                    }
                    method == "POST" && path == "/lab/webrtc/stop" && BuildConfig.DEBUG -> {
                        WebRtcSession.stopOutgoing()
                        respond(s.getOutputStream(), 200, JSONObject().put("ok", true))
                    }
                    method == "GET" && path == "/lab/pair_payload" && BuildConfig.DEBUG -> {
                        // Debug builds only: issue a pairing token for test stand automation without scanning with a camera.
                        respond(s.getOutputStream(), 200, JSONObject().put("ok", true).put("payload", buildPairingPayload(ctx)))
                    }
                    method == "GET" && path == "/lab/hub_recovery" && BuildConfig.DEBUG -> {
                        // Debug builds only: export recovery code for the B14 automated test.
                        respond(s.getOutputStream(), 200, GuardEngine.exportHubRecoveryCode(ctx))
                    }
                    method == "POST" && path == "/lab/hub_recovery" && BuildConfig.DEBUG -> {
                        // Debug builds only: restore the head node from a code for the B14 automated test.
                        respond(s.getOutputStream(), 200, GuardEngine.restoreHubFromCode(ctx, JSONObject(body).optString("code", "")))
                    }
                    method == "POST" && path == "/lab/pair" && BuildConfig.DEBUG -> {
                        // Debug builds only: accept a pairing token via ADB (adb forward) without opening the scanner camera.
                        val req = JSONObject(body)
                        val res = LanCameraClient.pair(
                            ctx,
                            req.optString("ip", ""),
                            req.optString("code", ""),
                            req.optString("name", DeviceCapabilities.friendlyModelName()),
                            req.optString("p2p", "").takeIf { it.isNotBlank() && it != "null" },
                            req.optString("role", "Camera"),
                            req.optString("zone", "Основная"),
                        )
                        if (res.optBoolean("ok")) {
                            GuardEngine.notifyLanPaired(res)
                        }
                        respond(s.getOutputStream(), 200, res)
                    }
                    method == "POST" && path == "/hub/camera/live" -> {
                        val id = JSONObject(body).optString("device_id")
                        val device = findDevice(id)
                        if (device == null) {
                            respond(s.getOutputStream(), 404, JSONObject().put("ok", false).put("error", "Камера не найдена"))
                        } else {
                            val res = LanCameraClient.callCamera(ctx, device, "/remote/live", JSONObject(), sharedSecret)
                            if (res.optBoolean("ok")) {
                                res.put("proxy_url", "http://127.0.0.1:$PORT/hub/proxy/$id/${res.optString("token")}")
                            }
                            respond(s.getOutputStream(), 200, res)
                        }
                    }
                    method == "POST" && path == "/hub/camera/snapshot" -> {
                        val id = JSONObject(body).optString("device_id")
                        val device = findDevice(id)
                        val res = if (device != null) {
                            LanCameraClient.callCamera(ctx, device, "/remote/snapshot", JSONObject(), sharedSecret)
                        } else JSONObject().put("ok", false).put("error", "Камера не найдена")
                        respond(s.getOutputStream(), 200, res)
                    }
                    method == "POST" && path == "/hub/camera/switch" -> {
                        val id = JSONObject(body).optString("device_id")
                        val device = findDevice(id)
                        val res = if (device != null) {
                            LanCameraClient.callCamera(ctx, device, "/remote/switch_camera", JSONObject(), sharedSecret)
                        } else JSONObject().put("ok", false).put("error", "Камера не найдена")
                        respond(s.getOutputStream(), 200, res)
                    }
                    method == "POST" && path == "/hub/camera/voice" -> {
                        val json = JSONObject(body)
                        val device = findDevice(json.optString("device_id"))
                        val res = if (device != null) {
                            LanCameraClient.callCamera(
                                ctx, device,
                                "/remote/voice",
                                JSONObject().put("audio_b64", json.optString("audio_b64", "")),
                                sharedSecret,
                            )
                        } else JSONObject().put("ok", false).put("error", "Камера не найдена")
                        respond(s.getOutputStream(), 200, res)
                    }
                    method == "POST" && path == "/hub/camera/guard" -> {
                        val req = JSONObject(body)
                        val armed = req.optBoolean("armed", false)
                        val delaySec = req.optInt("local_delay_secs", 0)
                        respond(s.getOutputStream(), 200, GuardEngine.setGuardEverywhere(ctx, armed, delaySec))
                    }
                    method == "POST" && path == "/hub/camera/remove" -> {
                        val id = JSONObject(body).optString("device_id")
                        val removed = NativeBridge.removeDevice(id)
                        P2pTransport.stopPeerTunnel(id)
                        respond(s.getOutputStream(), 200, JSONObject().put("ok", removed))
                    }
                    method == "GET" && path.startsWith("/hub/proxy/") -> {
                        val seg = path.removePrefix("/hub/proxy/").split("/")
                        val device = if (seg.size >= 2) findDevice(seg[0]) else null
                        if (device == null) {
                            respond(s.getOutputStream(), 404, JSONObject().put("ok", false))
                        } else if (seg.size >= 3 && seg[2] == "h264") {
                            proxyCameraStream(s, device, seg[1], h264 = true)
                        } else {
                            proxyCameraStream(s, device, seg[1])
                        }
                    }
                    method == "GET" && path.startsWith("/hub/watch/") -> {
                        // Live view HTML page for a remote camera via a temporary link from Telegram (B17).
                        val seg = path.removePrefix("/hub/watch/").split("/")
                        val device = if (seg.size >= 2) findDevice(seg[0]) else null
                        val watchToken = if (seg.size >= 2) seg[1] else ""
                        if (seg.size != 2) {
                            respond(s.getOutputStream(), 404, JSONObject().put("ok", false))
                        } else if (device == null || !NativeBridge.validateLiveToken(watchToken)) {
                            respondHtml(s.getOutputStream(), 403, "Сеанс просмотра истёк или ссылка недействительна.")
                        } else {
                            val base = "/hub/watch/${seg[0]}/$watchToken"
                            respondHtml(s.getOutputStream(), 200, liveWatchHtml("/hub/proxy/${seg[0]}/$watchToken", base, device.optString("name")))
                        }
                    }
                    (method == "GET" || method == "POST") && path.startsWith("/hub/watch/") -> {
                        val seg = path.removePrefix("/hub/watch/").split("/")
                        val device = if (seg.size >= 2) findDevice(seg[0]) else null
                        if (device == null || seg.size < 3 || !NativeBridge.validateLiveToken(seg[1])) {
                            respond(s.getOutputStream(), 403, JSONObject().put("ok", false))
                        } else {
                            val req = runCatching { JSONObject(body) }.getOrDefault(JSONObject())
                            val res = when (seg[2]) {
                                "switch" -> LanCameraClient.callCamera(ctx, device, "/remote/switch_camera", JSONObject(), sharedSecret)
                                "torch" -> LanCameraClient.callCamera(ctx, device, "/remote/torch", JSONObject().put("on", req.optBoolean("on", true)), sharedSecret)
                                "zoom" -> LanCameraClient.callCamera(ctx, device, "/remote/zoom", if (method == "POST") JSONObject().put("ratio", req.optDouble("ratio", 1.0)) else JSONObject(), sharedSecret)
                                "snapshot" -> {
                                    LanCameraClient.callCamera(ctx, device, "/remote/snapshot", JSONObject(), sharedSecret)
                                    JSONObject().put("ok", true).put("sent_to_telegram", true)
                                }
                                else -> JSONObject().put("ok", false)
                            }
                            respond(s.getOutputStream(), 200, res)
                        }
                    }
                    method == "GET" && path == "/preview" -> {
                        val html = """
                            <!doctype html><html><head><meta charset="utf-8">
                            <style>html,body{margin:0;height:100%;background:#0b0f12;overflow:hidden}
                            img{width:100%;height:100%;object-fit:cover;display:block}</style></head>
                            <body><img src="/preview/stream" alt=""></body></html>
                        """.trimIndent()
                        respondHtml(s.getOutputStream(), 200, html)
                    }
                    method == "GET" && path == "/preview/stream" -> {
                        val isLocal = s.inetAddress.isLoopbackAddress
                        if (isLocal) GuardEngine.setLocalMjpegActive(true)
                        GuardEngine.setHomePreviewActive(true)
                        var requestActive = true
                        streamMjpeg(s, onFinish = {
                            requestActive = false
                            GuardEngine.setHomePreviewActive(false)
                            if (isLocal) GuardEngine.setLocalMjpegActive(false)
                        }) {
                            requestActive && GuardEngine.isHomePreviewActive()
                        }
                    }
                    method == "GET" && path == "/preview/h264" -> {
                        streamH264(ctx, s)
                    }
                    (method == "GET" || method == "POST") && path.startsWith("/live/") -> {
                        val segments = path.removePrefix("/live/").split("/")
                        val liveToken = segments.firstOrNull().orEmpty()
                        if (!NativeBridge.validateLiveToken(liveToken)) {
                            respond(s.getOutputStream(), 403, JSONObject().put("ok", false).put("error", "Сеанс просмотра истёк"))
                        } else if (method == "GET" && segments.size == 1) {
                            val place = try { JSONObject(NativeBridge.homeStateJson()).optString("place_name", "Камера") } catch (_: Exception) { "Камера" }
                            respondHtml(s.getOutputStream(), 200, liveWatchHtml("/live/$liveToken/stream", "/live/$liveToken", "$place (головное)"))
                        } else if (segments.size == 2 && segments[1] == "stream") {
                            streamLive(s, liveToken)
                        } else if (segments.size == 2 && segments[1] == "snapshot") {
                            val latch = java.util.concurrent.CountDownLatch(1)
                            var snapFile: File? = null
                            GuardEngine.startCamera()
                            GuardEngine.takeManualSnapshot { f -> snapFile = f; latch.countDown() }
                            latch.await(5, java.util.concurrent.TimeUnit.SECONDS)
                            val f = snapFile
                            if (f != null && f.isFile) {
                                val bytes = f.readBytes()
                                s.getOutputStream().write(("HTTP/1.1 200 OK\r\nContent-Type: image/jpeg\r\nContent-Length: ${bytes.size}\r\nConnection: close\r\n\r\n").toByteArray(Charsets.UTF_8))
                                s.getOutputStream().write(bytes)
                                s.getOutputStream().flush()
                            } else {
                                respond(s.getOutputStream(), 503, JSONObject().put("ok", false).put("error", "Камера ещё не готова"))
                            }
                        } else if (segments.size == 2 && segments[1] == "switch") {
                            val cameras = GuardEngine.listCameras()
                            val next = cameras.firstOrNull { it.id != GuardEngine.selectedCameraId() } ?: cameras.firstOrNull()
                            if (next != null) GuardEngine.switchCamera(next.id)
                            respond(s.getOutputStream(), 200, JSONObject().put("ok", next != null))
                        } else if (segments.size == 2 && segments[1] == "torch") {
                            val on = runCatching { JSONObject(body).optBoolean("on", true) }.getOrDefault(true)
                            GuardEngine.setTorch(on, 30_000L)
                            respond(s.getOutputStream(), 200, JSONObject().put("ok", true))
                        } else if (segments.size == 2 && segments[1] == "zoom") {
                            val res = if (method == "POST") {
                                val ratio = runCatching { JSONObject(body).optDouble("ratio", 1.0).toFloat() }.getOrDefault(1f)
                                JSONObject(GuardEngine.setZoom(ratio))
                            } else {
                                JSONObject(GuardEngine.getZoomState())
                            }
                            respond(s.getOutputStream(), 200, res)
                        } else if (segments.size == 2 && segments[1] == "h264") {
                            GuardEngine.onLiveSessionChanged(true)
                            try {
                                streamH264(ctx, s)
                            } finally {
                                GuardEngine.onLiveSessionChanged(false)
                            }
                        } else {
                            respond(s.getOutputStream(), 404, JSONObject().put("ok", false))
                        }
                    }
                    else -> respond(s.getOutputStream(), 404, JSONObject().put("ok", false))
                }
            }
        } catch (e: Exception) {
            Log.w("nokcam", "Ошибка обработки локального запроса", e)
        }
    }

    private fun readLineBytes(input: java.io.InputStream): String? {
        val out = java.io.ByteArrayOutputStream()
        while (true) {
            val b = input.read()
            if (b < 0) return if (out.size() == 0) null else out.toString(Charsets.UTF_8.name())
            if (b == '\n'.code) return out.toString(Charsets.UTF_8.name())
            if (b != '\r'.code) out.write(b)
        }
    }

    private fun readExactBytes(input: java.io.InputStream, size: Int): ByteArray {
        val out = ByteArray(size)
        var offset = 0
        while (offset < size) {
            val n = input.read(out, offset, size - offset)
            if (n < 0) break
            offset += n
        }
        return if (offset == size) out else out.copyOf(offset)
    }

    private fun readChunkedBytes(input: java.io.InputStream): ByteArray {
        val out = java.io.ByteArrayOutputStream()
        while (true) {
            val sizeLine = readLineBytes(input)?.substringBefore(";")?.trim() ?: break
            val size = sizeLine.toIntOrNull(16) ?: break
            if (size == 0) {
                readLineBytes(input)
                break
            }
            out.write(readExactBytes(input, size))
            readLineBytes(input) // trailing CRLF of the chunk
        }
        return out.toByteArray()
    }

    /** MJPEG stream valid for the lifetime of the one-time token (spec, sec. 5.5). */
    private fun streamLive(socket: Socket, token: String) {
        val deadline = System.currentTimeMillis() + 300_000L
        streamMjpeg(
            socket,
            onFinish = {
                NativeBridge.stopLiveSession(token)
                GuardEngine.onLiveSessionChanged(false)
            },
        ) {
            System.currentTimeMillis() < deadline && NativeBridge.validateLiveToken(token)
        }
    }

    private fun streamMjpeg(socket: Socket, onFinish: () -> Unit, shouldContinue: () -> Boolean) {
        val out = socket.getOutputStream()
        try {
            out.write(
                ("HTTP/1.1 200 OK\r\nContent-Type: multipart/x-mixed-replace; boundary=nokcamframe\r\n" +
                    "Cache-Control: no-cache, no-store\r\nCross-Origin-Resource-Policy: cross-origin\r\n" +
                    "Access-Control-Allow-Origin: *\r\nX-Content-Type-Options: nosniff\r\nConnection: close\r\n\r\n").toByteArray(Charsets.UTF_8)
            )
            out.flush()
            var lastSentAt = 0L
            val startedAtMs = System.currentTimeMillis()
            while (shouldContinue()) {
                val frame = GuardEngine.latestLiveFrame()
                val now = System.currentTimeMillis()
                // If the client vanished without a TCP RST or the preview pipeline stopped producing
                // frames, do not keep homePreviewActive / liveSessionActive pinned forever behind a turned-off screen.
                if (lastSentAt == 0L && now - startedAtMs > 15_000L) {
                    Log.i("nokcam", "MJPEG: нет первого кадра за 15 с — закрываем поток")
                    break
                }
                if (lastSentAt != 0L && now - lastSentAt > 15_000L) {
                    Log.i("nokcam", "MJPEG: поток кадров остановлен на 15 с — закрываем поток")
                    break
                }
                if (frame != null && frame.second > lastSentAt) {
                    // Cap at 10 fps: on a free tunnel 20–30 fps saturates the link and freezes the picture.
                    if (lastSentAt != 0L && frame.second - lastSentAt < 100L) {
                        Thread.sleep(15)
                        continue
                    }
                    lastSentAt = frame.second
                    val jpeg = frame.first
                    out.write(
                        ("--nokcamframe\r\nContent-Type: image/jpeg\r\nContent-Length: ${jpeg.size}\r\n\r\n").toByteArray(Charsets.UTF_8)
                    )
                    out.write(jpeg)
                    out.write("\r\n".toByteArray(Charsets.UTF_8))
                    out.flush()
                } else {
                    Thread.sleep(40)
                }
            }
        } catch (e: java.io.IOException) {
            Log.i("nokcam", "MJPEG-поток завершён: ${e.javaClass.simpleName}")
        } finally {
            onFinish()
            if (socket.isClosed.not()) {
                try { socket.close() } catch (_: java.io.IOException) {}
            }
        }
    }

    /** Hardware H.264 stream (NOKH) over the same HTTP/LAN/P2P channel. */
    private fun streamH264(ctx: Context, socket: Socket) {
        val out = socket.getOutputStream()
        try {
            out.write(
                ("HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\n" +
                    "Cache-Control: no-cache, no-store\r\nAccess-Control-Allow-Origin: *\r\n" +
                    "X-Content-Type-Options: nosniff\r\nConnection: close\r\n\r\n").toByteArray(Charsets.UTF_8)
            )
            out.flush()
            H264StreamSession.streamTo(ctx, out)
        } catch (e: java.io.IOException) {
            Log.i("nokcam", "H.264-поток закрыт клиентом: ${e.javaClass.simpleName}")
        } finally {
            H264StreamSession.stop()
            try { socket.close() } catch (_: java.io.IOException) {}
        }
    }

    /** Dark live-view page with a side options panel (snapshot, flashlight, zoom, camera switch). */
    private fun liveWatchHtml(streamSrc: String, apiBase: String, title: String): String = """
        <!doctype html><html><head><meta charset="utf-8">
        <meta name="viewport" content="width=device-width,initial-scale=1,viewport-fit=cover">
        <style>
        *{box-sizing:border-box}html,body{margin:0;height:100%;background:#0b1220;color:#e2e8f0;font-family:system-ui,-apple-system,sans-serif;overflow:hidden}
        .wrap{display:flex;height:100%}.stage{flex:1;position:relative;display:flex;align-items:center;justify-content:center;background:#000;min-width:0}
        img{width:100%;height:100%;object-fit:contain;display:block}
        .badge{position:absolute;top:12px;left:14px;background:rgba(15,23,42,.78);padding:6px 12px;border-radius:999px;font-size:13px;display:flex;align-items:center;gap:8px}
        .dot{width:8px;height:8px;border-radius:50%;background:#4ade80;box-shadow:0 0 8px #4ade80}
        .panel{width:188px;background:#111a2e;border-left:1px solid #1e293b;padding:16px 12px;display:flex;flex-direction:column;gap:10px}
        .panel h2{margin:0 0 4px;font-size:13px;font-weight:600;color:#94a3b8;text-transform:uppercase;letter-spacing:.06em}
        button,.snap{background:#1e293b;color:#e2e8f0;border:1px solid #334155;border-radius:10px;padding:11px 10px;font-size:14px;cursor:pointer;text-align:center;text-decoration:none;transition:background .15s}
        button:hover,.snap:hover{background:#334155}button.on{background:#0f766e;border-color:#14b8a6}
        .zoom{display:flex;align-items:center;justify-content:space-between;gap:6px}
        .zoom button{padding:9px 12px;flex:0 0 auto}.zoom span{font-variant-numeric:tabular-nums;font-size:14px}
        .hint{margin-top:auto;font-size:12px;color:#64748b;line-height:1.4}
        @media(max-width:700px){.wrap{flex-direction:column}.panel{width:100%;border-left:0;border-top:1px solid #1e293b;padding:10px;display:grid;grid-template-columns:repeat(3,1fr);gap:8px}
        .panel h2,.hint{display:none}.zoom{grid-column:span 1}button,.snap{padding:10px 6px;font-size:13px}}
        </style></head>
        <body><div class="wrap">
        <div class="stage"><div class="badge"><span class="dot"></span>${title}</div><img id="v" src="$streamSrc" alt="live"></div>
        <div class="panel">
          <h2>Управление</h2>
          <a class="snap" href="$apiBase/snapshot" target="_blank">📸 Снимок</a>
          <button id="torch" type="button">🔦 Фонарик</button>
          <button id="switch" type="button">🔄 Камера</button>
          <div class="zoom"><button id="zin" type="button">🔍+</button><span id="zr">1.0×</span><button id="zout" type="button">🔍−</button></div>
          <button id="reload" type="button">↻ Переподключить</button>
          <div class="hint">nokcam · временная ссылка живого просмотра</div>
        </div></div>
        <script>
        (function(){
          var zoom=1.0,torch=false,base='$apiBase';
          function post(path,body){return fetch(base+path,{method:'POST',headers:{'Content-Type':'application/json'},body:JSON.stringify(body||{})}).then(function(r){return r.json()}).catch(function(){return null})}
          document.getElementById('torch').onclick=function(){var b=this;torch=!torch;post('/torch',{on:torch}).then(function(r){if(r&&r.ok===false)torch=!torch;b.className=torch?'on':''})};
          document.getElementById('switch').onclick=function(){post('/switch',{});var img=document.getElementById('v');setTimeout(function(){img.src='$streamSrc&t='+Date.now()},800)};
          function setZ(z){zoom=Math.max(1,Math.min(4,z));document.getElementById('zr').textContent=zoom.toFixed(1)+'×';post('/zoom',{ratio:zoom})}
          document.getElementById('zin').onclick=function(){setZ(zoom+0.5)};
          document.getElementById('zout').onclick=function(){setZ(zoom-0.5)};
          document.getElementById('reload').onclick=function(){document.getElementById('v').src='$streamSrc&t='+Date.now()};
          document.getElementById('v').onerror=function(){var i=this;setTimeout(function(){i.src='$streamSrc&t='+Date.now()},2000)};
        })();
        </script></body></html>
    """.trimIndent()

    private fun respondHtml(out: OutputStream, code: Int, html: String) {
        val bytes = html.toByteArray(Charsets.UTF_8)
        val reason = if (code == 200) "OK" else "Error"
        out.write(
            ("HTTP/1.1 $code $reason\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: ${bytes.size}\r\n" +
                "Content-Security-Policy: default-src 'self'; img-src 'self' data:; style-src 'unsafe-inline'; frame-ancestors 'self' file:\r\n" +
                "X-Content-Type-Options: nosniff\r\nConnection: close\r\n\r\n").toByteArray(Charsets.UTF_8)
        )
        out.write(bytes)
        out.flush()
    }

    private fun respond(out: OutputStream, code: Int, json: JSONObject) {
        val bytes = json.toString().toByteArray(Charsets.UTF_8)
        val reason = if (code == 200) "OK" else "Error"
        out.write(
            ("HTTP/1.1 $code $reason\r\nContent-Type: application/json; charset=utf-8\r\nContent-Length: ${bytes.size}\r\nConnection: close\r\n\r\n").toByteArray(Charsets.UTF_8)
        )
        out.write(bytes)
        out.flush()
    }

    /** Forwards a camera event to all paired consoles (Console role) over LAN or P2P. */
    private fun forwardEventToConsoles(ctx: Context, eventJson: JSONObject, token: String) {
        val devices = JSONObject(NativeBridge.homeStateJson()).optJSONArray("devices") ?: return
        for (i in 0 until devices.length()) {
            val d = devices.optJSONObject(i) ?: continue
            if (d.optString("role") != "Console" || !d.optBoolean("online", true)) continue
            Thread {
                runCatching {
                    val res = LanCameraClient.callCamera(ctx, d, "/remote/event", eventJson, token)
                    if (!res.optBoolean("ok")) Log.w("nokcam", "Пульт ${d.optString("id")} не принял событие: ${res.optString("error")}")
                }.onFailure { Log.w("nokcam", "Ошибка отправки события на пульт: ${it.message}") }
            }.start()
        }
    }

    private fun findDevice(deviceId: String): JSONObject? {
        val devices = JSONObject(NativeBridge.homeStateJson()).optJSONArray("devices") ?: return null
        for (i in 0 until devices.length()) {
            val d = devices.getJSONObject(i)
            if (d.optString("id") == deviceId) return d
        }
        return null
    }

    /** Proxies the MJPEG or H.264 stream from a connected camera to the head node over LAN or P2P. */
    private fun proxyCameraStream(socket: Socket, device: JSONObject, token: String, h264: Boolean = false) {
        val path = if (h264) "/live/$token/h264" else "/live/$token/stream"
        val urls = mutableListOf<String>()
        val ip = device.optString("address", "")
        if (ip.isNotBlank() && ip != "127.0.0.1" && ip != "localhost") urls.add("http://$ip:$PORT$path")
        val p2p = device.optString("p2p_addr", "")
        if (p2p.isNotBlank()) {
            val port = P2pTransport.ensurePeerTunnel(device.optString("id"), p2p)
            if (port > 0) urls.add("http://127.0.0.1:$port$path")
        }
        var conn: java.net.HttpURLConnection? = null
        for (url in urls) {
            try {
                val c = java.net.URL(url).openConnection() as java.net.HttpURLConnection
                c.connectTimeout = 3_000
                c.readTimeout = if (h264) 15_000 else 65_000
                if (c.responseCode == 200) { conn = c; break }
                c.disconnect()
            } catch (e: Exception) {
                Log.w("nokcam", "Источник потока $url недоступен: ${e.message}")
            }
        }
        try {
            val input = conn?.inputStream ?: throw java.io.IOException("Камера не отдала поток")
            val out = socket.getOutputStream()
            val contentType = if (h264) "application/octet-stream" else "multipart/x-mixed-replace; boundary=nokcamframe"
            out.write(
                ("HTTP/1.1 200 OK\r\nContent-Type: $contentType\r\n" +
                    "Cache-Control: no-cache, no-store\r\nCross-Origin-Resource-Policy: cross-origin\r\n" +
                    "Access-Control-Allow-Origin: *\r\nConnection: close\r\n\r\n").toByteArray(Charsets.UTF_8)
            )
            input.use { inp ->
                val buf = ByteArray(16 * 1024)
                while (true) {
                    val n = inp.read(buf)
                    if (n < 0) break
                    out.write(buf, 0, n)
                    out.flush()
                }
            }
        } catch (e: Exception) {
            Log.i("nokcam", "Прокси потока камеры завершён: ${e.message}")
        } finally {
            conn?.disconnect()
            try { socket.close() } catch (_: java.io.IOException) {}
        }
    }

    private fun findLocalIpv4(): String {
        return try {
            NetworkInterface.getNetworkInterfaces().toList()
                .flatMap { it.inetAddresses.toList() }
                .firstOrNull { !it.isLoopbackAddress && it is Inet4Address }
                ?.hostAddress ?: "127.0.0.1"
        } catch (e: Exception) {
            "127.0.0.1"
        }
    }
}
