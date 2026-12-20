package com.nokcam.app

import android.content.Context
import android.net.ConnectivityManager
import android.net.Network
import android.net.NetworkCapabilities
import android.net.NetworkRequest
import android.os.Build
import android.os.Handler
import android.os.Looper
import android.util.Log
import org.json.JSONObject

/** Monitors the router: after 10 minutes of sustained outage, the first successor brings up the emergency network. */
object PerimeterManager {
    private const val TAG = "nokcam"
    const val ROUTER_GRACE_MS = 10 * 60_000L
    private val handler = Handler(Looper.getMainLooper())
    private var callback: ConnectivityManager.NetworkCallback? = null
    private var routerLostAtMs = 0L
    private var internetAvailable = false

    private val stopScanOnRouterReturn = Runnable {
        val ctx = appContext ?: return@Runnable
        if (internetAvailable && HotspotManager.isHosting()) {
            HotspotManager.stop(ctx)
            Log.i(TAG, "Роутер стабилен — аварийная точка доступа выключена")
            DiagLog.event("ap_host_stop_router_recovered")
        }
    }

    private fun onRouterValidated() {
        handler.removeCallbacks(stopScanOnRouterReturn)
        handler.postDelayed(stopScanOnRouterReturn, 30_000L)
    }

    private val failoverCheck = object : Runnable {
        override fun run() {
            val ctx = appContext ?: return
            if (internetAvailable) return
            val armed = ctx.getSharedPreferences("nokcam", Context.MODE_PRIVATE).getBoolean("guard_armed", false)
            if (!armed) return
            if (routerLostAtMs == 0L) routerLostAtMs = System.currentTimeMillis()
            val lostFor = System.currentTimeMillis() - routerLostAtMs
            if (lostFor < ROUTER_GRACE_MS) {
                handler.postDelayed(this, ROUTER_GRACE_MS - lostFor)
                return
            }
            if (HotspotManager.isHosting()) return
            if (!ctx.getSharedPreferences("nokcam_hotspot", Context.MODE_PRIVATE)
                    .getBoolean("experimental_enabled", false)
            ) return
            if (amFirstSuccessor(ctx)) {
                Log.i(TAG, "Роутер молчит более 10 минут — поднимаем аварийную точку доступа")
                val sys = runCatching { JSONObject(NativeBridge.getHubSyncJson()).optString("system_id") }.getOrDefault("nokcam")
                val pass = SecretStore(ctx).getSecret("perimeter_ap_pass")
                    ?: java.util.UUID.randomUUID().toString().replace("-", "").take(16).also {
                        SecretStore(ctx).putSecret("perimeter_ap_pass", it)
                    }
                val ssid = "NOKCAM-" + sys.takeLast(4).uppercase()
                HotspotManager.startHosting(ctx, ssid, pass, onCredentials = { creds ->
                    val p = ctx.getSharedPreferences("nokcam_hotspot", Context.MODE_PRIVATE)
                    p.edit().putInt("host_started_count", p.getInt("host_started_count", 0) + 1).apply()
                    DiagLog.event("ap_host_start", JSONObject().put("ssid_hash", DiagLog.hashIdentifier(creds.optString("ssid"))))
                    BluetoothRelay.broadcastHotspotConfig(ctx, creds)
                    Log.i(TAG, "Аварийная сеть ${creds.optString("ssid")} готова, ожидаем камеры")
                }, onFailed = {
                    val p = ctx.getSharedPreferences("nokcam_hotspot", Context.MODE_PRIVATE)
                    p.edit().putInt("host_failed_count", p.getInt("host_failed_count", 0) + 1).apply()
                    DiagLog.event("ap_host_failed")
                })
            } else {
                Log.i(TAG, "Роутер молчит, но подъём сети закреплён за первым живым преемником")
            }
        }
    }

    fun start(ctx: Context) {
        if (callback != null) return
        appContext = ctx.applicationContext
        val cm = ctx.getSystemService(Context.CONNECTIVITY_SERVICE) as ConnectivityManager
        val req = NetworkRequest.Builder()
            .addTransportType(NetworkCapabilities.TRANSPORT_WIFI)
            .addCapability(NetworkCapabilities.NET_CAPABILITY_INTERNET)
            .build()
        val cb = object : ConnectivityManager.NetworkCallback() {
            override fun onAvailable(network: Network) {
                if (Build.VERSION.SDK_INT < 23 || cm.getNetworkCapabilities(network)
                        ?.hasCapability(NetworkCapabilities.NET_CAPABILITY_VALIDATED) != false
                ) {
                    internetAvailable = true
                    if (routerLostAtMs > 0L) {
                        val downSec = (System.currentTimeMillis() - routerLostAtMs) / 1000
                        Log.i(TAG, "Роутер вернулся в сеть после $downSec с")
                        DiagLog.event("router_recovered", JSONObject().put("down_sec", downSec))
                    }
                    routerLostAtMs = 0L
                    handler.removeCallbacks(failoverCheck)
                    onRouterValidated()
                }
            }

            override fun onCapabilitiesChanged(network: Network, caps: NetworkCapabilities) {
                val validated = caps.hasCapability(NetworkCapabilities.NET_CAPABILITY_VALIDATED)
                internetAvailable = validated
                if (validated) {
                    onRouterValidated()
                } else {
                    handler.removeCallbacks(stopScanOnRouterReturn)
                    if (routerLostAtMs == 0L) {
                        routerLostAtMs = System.currentTimeMillis()
                        handler.postDelayed(failoverCheck, ROUTER_GRACE_MS)
                    }
                }
            }

            override fun onLost(network: Network) {
                internetAvailable = false
                handler.removeCallbacks(stopScanOnRouterReturn)
                if (routerLostAtMs == 0L) {
                    routerLostAtMs = System.currentTimeMillis()
                    DiagLog.event("router_lost", JSONObject().put("source", "onLost"))
                    Log.w(TAG, "Wi-Fi роутер пропал — начинаем 10-минутную паузу (тревоги страхует Bluetooth)")
                    handler.postDelayed(failoverCheck, ROUTER_GRACE_MS)
                }
            }
        }
        callback = cb
        if (android.os.Build.VERSION.SDK_INT >= android.os.Build.VERSION_CODES.O) {
            cm.registerNetworkCallback(req, cb, handler)
        } else {
            @Suppress("DEPRECATION")
            cm.registerNetworkCallback(req, cb)
        }
    }

    fun stop(ctx: Context) {
        handler.removeCallbacks(failoverCheck)
        handler.removeCallbacks(stopScanOnRouterReturn)
        callback?.let { cb ->
            val cm = ctx.getSystemService(Context.CONNECTIVITY_SERVICE) as ConnectivityManager
            runCatching { cm.unregisterNetworkCallback(cb) }
        }
        callback = null
        HotspotManager.stop(ctx)
    }

    private fun amFirstSuccessor(ctx: Context): Boolean {
        val sync = runCatching { JSONObject(NativeBridge.getHubSyncJson()) }.getOrNull() ?: return false
        val myId = ctx.getSharedPreferences(P2pTransport.PREFS, Context.MODE_PRIVATE).getString("device_id", null)
        val order = sync.optJSONArray("successor_order")
        if (order == null || order.length() == 0) {
            // An empty order must never make every camera start an AP: only an active hub may host.
            return sync.optString("local_role") == "Hub"
        }
        // Pick the first surviving (online) node in the succession order, skipping departed/sleeping nodes.
        val devices = runCatching { JSONObject(NativeBridge.homeStateJson()).optJSONArray("devices") }.getOrNull()
        for (i in 0 until order.length()) {
            val cand = order.optString(i)
            if (cand == myId) return true
            val online = devices?.let { arr ->
                (0 until arr.length()).any { arr.optJSONObject(it)?.optString("id") == cand && arr.optJSONObject(it)?.optBoolean("online") == true }
            } == true
            if (online) return false
        }
        return false
    }

    @Volatile private var appContext: Context? = null
}
