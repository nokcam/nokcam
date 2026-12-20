package com.nokcam.app

import android.annotation.SuppressLint
import android.content.Context
import android.net.ConnectivityManager
import android.net.Network
import android.net.NetworkCapabilities
import android.net.NetworkRequest
import android.net.wifi.WifiConfiguration
import android.net.wifi.WifiManager
import android.net.wifi.WifiNetworkSpecifier
import android.os.Build
import android.os.Handler
import android.os.Looper
import android.util.Log
import org.json.JSONObject
import java.net.Socket

/** Manages the emergency Wi-Fi hotspot: brought up by the successor node and joined by the other cameras. */
object HotspotManager {
    private const val TAG = "nokcam"
    private val mainHandler = Handler(Looper.getMainLooper())
    private val lock = Any()

    @Volatile private var reservation: WifiManager.LocalOnlyHotspotReservation? = null
    @Volatile private var networkCallback: ConnectivityManager.NetworkCallback? = null
    @Volatile private var boundNetwork: Network? = null
    val currentNetwork: Network? get() = boundNetwork
    @Volatile var activeSsid: String = ""
        private set
    @Volatile var activeBssid: String = ""
        private set
    @Volatile private var legacyApHosting = false

    fun isHosting(): Boolean = reservation != null || legacyApHosting

    /** Starts a local-only hotspot without dialogs. On Android 7 the password is generated from a system key. */
    @SuppressLint("MissingPermission")
    fun startHosting(
        ctx: Context,
        fallbackSsid: String,
        fallbackPass: String,
        onCredentials: (JSONObject) -> Unit,
        onFailed: () -> Unit = {},
    ) {
        synchronized(lock) {
            if (isHosting()) return
            val app = ctx.applicationContext
            val wifi = app.getSystemService(Context.WIFI_SERVICE) as WifiManager
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
                try {
                    wifi.startLocalOnlyHotspot(object : WifiManager.LocalOnlyHotspotCallback() {
                        override fun onStarted(res: WifiManager.LocalOnlyHotspotReservation) {
                            synchronized(lock) {
                                reservation = res
                                val (ssid, pass) = if (Build.VERSION.SDK_INT >= 30) {
                                    readModernHotspotCredentials(res)
                                } else {
                                    readLegacyHotspotCredentials(res)
                                }
                                activeSsid = ssid
                                saveCredentials(app, ssid, pass)
                                val info = JSONObject().put("ssid", ssid).put("password", pass).put("port", LanHubServer.PORT)
                                Log.i(TAG, "Аварийная точка доступа поднята: $ssid")
                                onCredentials(info)
                            }
                        }

                        override fun onStopped() {
                            Log.i(TAG, "Аварийная точка доступа остановлена системой")
                            synchronized(lock) {
                                reservation = null
                                activeSsid = ""
                                activeBssid = ""
                            }
                        }

                        override fun onFailed(reason: Int) {
                            Log.w(TAG, "Не удалось поднять точку доступа, код $reason")
                            synchronized(lock) { reservation = null }
                            onFailed()
                        }
                    }, mainHandler)
                } catch (e: Exception) {
                    Log.w(TAG, "Ошибка запуска LocalOnlyHotspot: ${e.message}", e)
                    onFailed()
                }
            } else {
                startLegacyAp(app, wifi, fallbackSsid, fallbackPass, onCredentials)
            }
        }
    }

    @Suppress("DEPRECATION")
    private fun startLegacyAp(ctx: Context, wifi: WifiManager, ssid: String, pass: String, onCredentials: (JSONObject) -> Unit) {
        try {
            val config = WifiConfiguration().apply {
                SSID = "\"$ssid\""
                preSharedKey = "\"$pass\""
                allowedKeyManagement.set(WifiConfiguration.KeyMgmt.WPA_PSK)
            }
            val method = WifiManager::class.java.getDeclaredMethod(
                "setWifiApEnabled",
                WifiConfiguration::class.java,
                Boolean::class.javaPrimitiveType,
            )
            method.isAccessible = true
            val ok = method.invoke(wifi, config, true) as Boolean
            if (ok) {
                legacyApHosting = true
                activeSsid = ssid
                saveCredentials(ctx, ssid, pass)
                onCredentials(JSONObject().put("ssid", ssid).put("password", pass).put("port", LanHubServer.PORT))
            } else {
                Log.w(TAG, "setWifiApEnabled вернул false")
            }
        } catch (e: Exception) {
            Log.w(TAG, "Ошибка включения точки доступа на Android 7: ${e.message}", e)
        }
    }

    private fun saveCredentials(ctx: Context, ssid: String, pass: String) {
        ctx.getSharedPreferences("nokcam_hotspot", Context.MODE_PRIVATE).edit().putString("active_ssid", ssid).apply()
        SecretStore(ctx).putSecret("hotspot_pass", pass)
    }

    @androidx.annotation.RequiresApi(30)
    private fun readModernHotspotCredentials(res: WifiManager.LocalOnlyHotspotReservation): Pair<String, String> {
        val cfg = res.softApConfiguration
        val ssid = if (Build.VERSION.SDK_INT >= 33) {
            cfg.wifiSsid?.toString()?.trim('"') ?: ""
        } else {
            @Suppress("DEPRECATION") cfg.ssid?.trim('"') ?: ""
        }
        return ssid to (cfg.passphrase ?: "")
    }

    @androidx.annotation.RequiresApi(26)
    @Suppress("DEPRECATION")
    private fun readLegacyHotspotCredentials(res: WifiManager.LocalOnlyHotspotReservation): Pair<String, String> {
        val cfg = res.wifiConfiguration
        return (cfg?.SSID?.trim('"') ?: "") to (cfg?.preSharedKey?.trim('"') ?: "")
    }

    /** Connects to a neighbor node's hotspot using credentials from a BLE packet. */
    @SuppressLint("MissingPermission")
    @Suppress("DEPRECATION")
    fun join(ctx: Context, info: JSONObject) {
        val ssid = info.optString("ssid")
        val pass = info.optString("password")
        val bssid = info.optString("bssid")
        if (ssid.isBlank() || pass.length < 8) {
            Log.w(TAG, "Некорректные параметры аварийной сети")
            return
        }
        synchronized(lock) {
            if (boundNetwork != null) return
            val app = ctx.applicationContext
            saveCredentials(app, ssid, pass)
            activeSsid = ssid
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
                val builder = WifiNetworkSpecifier.Builder().setSsid(ssid).setWpa2Passphrase(pass)
                if (bssid.isNotBlank()) {
                    try {
                        builder.setBssid(android.net.MacAddress.fromString(bssid))
                        activeBssid = bssid
                    } catch (e: IllegalArgumentException) {
                        Log.w(TAG, "Неверный формат BSSID $bssid", e)
                    }
                }
                val request = NetworkRequest.Builder()
                    .addTransportType(NetworkCapabilities.TRANSPORT_WIFI)
                    .removeCapability(NetworkCapabilities.NET_CAPABILITY_INTERNET)
                    .setNetworkSpecifier(builder.build())
                    .build()
                val cm = app.getSystemService(Context.CONNECTIVITY_SERVICE) as ConnectivityManager
                val cb = object : ConnectivityManager.NetworkCallback() {
                    override fun onAvailable(network: Network) {
                        boundNetwork = network
                        Log.i(TAG, "Подключились к аварийной сети $ssid")
                    }

                    override fun onLost(network: Network) {
                        boundNetwork = null
                        Log.w(TAG, "Связь с аварийной сетью $ssid потеряна")
                    }
                }
                networkCallback = cb
                if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
                    cm.requestNetwork(request, cb, mainHandler)
                } else {
                    @Suppress("DEPRECATION")
                    cm.requestNetwork(request, cb)
                }
            } else {
                val wifi = app.getSystemService(Context.WIFI_SERVICE) as WifiManager
                if (!wifi.isWifiEnabled) wifi.isWifiEnabled = true
                val conf = WifiConfiguration().apply {
                    SSID = "\"$ssid\""
                    preSharedKey = "\"$pass\""
                    allowedKeyManagement.set(WifiConfiguration.KeyMgmt.WPA_PSK)
                }
                val id = wifi.addNetwork(conf)
                if (id >= 0) wifi.enableNetwork(id, true)
            }
        }
    }

    /** Binds a local socket to the emergency Wi-Fi network without hijacking the mobile internet route. */
    fun bindLocalSocket(socket: Socket): Boolean {
        val net = boundNetwork ?: return false
        return try {
            net.bindSocket(socket)
            true
        } catch (e: Exception) {
            Log.w(TAG, "Не удалось привязать сокет к аварийной сети: ${e.message}", e)
            false
        }
    }

    fun stop(ctx: Context) {
        synchronized(lock) {
            reservation?.let {
                try {
                    if (Build.VERSION.SDK_INT >= 26) it.close()
                } catch (e: Exception) { Log.w(TAG, "Ошибка закрытия точки доступа", e) }
            }
            reservation = null
            if (Build.VERSION.SDK_INT < 26 && activeSsid.isNotEmpty()) {
                try {
                    val wifi = ctx.getSystemService(Context.WIFI_SERVICE) as WifiManager
                    val method = WifiManager::class.java.getDeclaredMethod(
                        "setWifiApEnabled",
                        WifiConfiguration::class.java,
                        Boolean::class.javaPrimitiveType,
                    )
                    method.isAccessible = true
                    method.invoke(wifi, null, false)
                } catch (e: Exception) {
                    Log.w(TAG, "Ошибка остановки точки доступа на Android 7: ${e.message}", e)
                }
            }
            networkCallback?.let { cb ->
                val cm = ctx.getSystemService(Context.CONNECTIVITY_SERVICE) as ConnectivityManager
                try { cm.unregisterNetworkCallback(cb) } catch (e: IllegalArgumentException) { Log.w(TAG, "Callback уже снят", e) }
            }
            networkCallback = null
            boundNetwork = null
            legacyApHosting = false
            activeSsid = ""
            activeBssid = ""
        }
    }
}
