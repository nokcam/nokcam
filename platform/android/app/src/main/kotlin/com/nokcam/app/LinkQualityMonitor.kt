package com.nokcam.app

import android.content.Context
import android.net.wifi.WifiManager
import android.os.SystemClock
import android.util.Log
import org.json.JSONObject
import java.util.concurrent.ConcurrentHashMap

/** Measures latency (RTT) and Wi-Fi signal strength for an accurate link quality estimate. */
object LinkQualityMonitor {
    private const val TAG = "nokcam"
    private val rttByDevice = ConcurrentHashMap<String, Long>()
    private val updatedAtByDevice = ConcurrentHashMap<String, Long>()

    fun <T> measure(deviceId: String, block: () -> T): T {
        val start = SystemClock.elapsedRealtime()
        try {
            return block()
        } finally {
            recordRtt(deviceId, SystemClock.elapsedRealtime() - start)
        }
    }

    fun recordRtt(deviceId: String, rttMs: Long) {
        if (deviceId.isBlank()) return
        rttByDevice[deviceId] = rttMs
        updatedAtByDevice[deviceId] = System.currentTimeMillis()
    }

    fun wifiRssiDbm(ctx: Context): Int? {
        return try {
            val wm = ctx.applicationContext.getSystemService(Context.WIFI_SERVICE) as WifiManager
            @Suppress("DEPRECATION")
            wm.connectionInfo?.rssi?.takeIf { it < 0 }
        } catch (e: SecurityException) {
            Log.w(TAG, "Нет разрешения на чтение уровня Wi-Fi сигнала", e)
            null
        } catch (e: Exception) {
            Log.w(TAG, "Не удалось прочитать RSSI: ${e.message}", e)
            null
        }
    }

    /** Rating: good (<150 ms and >=-65 dBm), fair (<400 ms and >=-78 dBm), poor, offline. */
    fun classify(rttMs: Long?, rssiDbm: Int?, online: Boolean): String {
        if (!online) return "offline"
        val rtt = rttMs ?: return "good"
        val weakRssi = rssiDbm != null && rssiDbm < -78
        val fairRssi = rssiDbm != null && rssiDbm < -65
        return when {
            weakRssi || rtt > 500 -> "poor"
            fairRssi || rtt > 150 -> "fair"
            else -> "good"
        }
    }

    fun statusJson(ctx: Context, deviceId: String, online: Boolean): JSONObject {
        val rtt = rttByDevice[deviceId]?.takeIf { System.currentTimeMillis() - (updatedAtByDevice[deviceId] ?: 0L) < 60_000L }
        val rssi = wifiRssiDbm(ctx)
        val level = classify(rtt, rssi, online)
        return JSONObject()
            .put("device_id", deviceId)
            .put("rtt_ms", rtt ?: -1L)
            .put("rssi_dbm", rssi ?: 0)
            .put("level", level)
            .put("video_recommended", level == "good" || level == "fair")
    }
}
