package com.nokcam.app

import android.app.ActivityManager
import android.content.Context
import android.location.LocationManager
import android.media.MediaCodecList
import android.net.wifi.WifiManager
import android.os.Build
import android.os.Environment
import android.os.StatFs
import android.webkit.WebView
import androidx.annotation.RequiresApi
import org.json.JSONArray
import org.json.JSONObject
import java.util.TimeZone

/** Collects the device hardware profile for adaptive configuration from the coordinator (spec, 4.2 and 4.5). */
object DeviceCapabilities {
    fun freeStorageMb(): Long {
        val stat = StatFs(Environment.getDataDirectory().path)
        return (stat.availableBlocksLong * stat.blockSizeLong) / (1024 * 1024)
    }

    /** Human-readable factory name for the default device label; the owner can rename it anytime. */
    fun friendlyModelName(): String {
        val known = mapOf(
            "23049PCD8G" to "POCO F3",
            "M2012K11AG" to "POCO F3",
            "Z301MFL" to "ASUS ZenPad",
            "A6003" to "OnePlus 6",
        )
        known[Build.MODEL]?.let { return it }
        val brand = Build.MANUFACTURER.trim().replaceFirstChar { it.uppercase() }
        val model = Build.MODEL.trim()
        return if (brand.isEmpty() || model.startsWith(brand, ignoreCase = true)) model else "$brand $model"
    }

    fun collect(ctx: Context): JSONObject {
        val am = ctx.getSystemService(Context.ACTIVITY_SERVICE) as ActivityManager
        val memInfo = ActivityManager.MemoryInfo().also { am.getMemoryInfo(it) }
        val stat = StatFs(Environment.getDataDirectory().path)
        val freeMb = (stat.availableBlocksLong * stat.blockSizeLong) / (1024 * 1024)
        val codecs = JSONArray()
        try {
            for (info in MediaCodecList(MediaCodecList.REGULAR_CODECS).codecInfos) {
                if (!info.isEncoder) continue
                for (type in info.supportedTypes) {
                    if (type.startsWith("video/")) codecs.put(type.substringAfter("/"))
                }
            }
        } catch (e: Exception) {
            android.util.Log.w("nokcam", "Не удалось перечислить медиакодеки", e)
        }
        val webviewVersion = try {
            if (Build.VERSION.SDK_INT >= 26) WebView.getCurrentWebViewPackage()?.versionName ?: "" else ""
        } catch (e: Exception) {
            ""
        }
        return JSONObject()
            .put("manufacturer", Build.MANUFACTURER)
            .put("model", Build.MODEL)
            .put("device", Build.DEVICE)
            .put("sdk_int", Build.VERSION.SDK_INT)
            .put("webview_version", webviewVersion)
            .put("ram_mb", (memInfo.totalMem / (1024 * 1024)).toInt())
            .put("abi", Build.SUPPORTED_ABIS.firstOrNull() ?: "")
            .put("cameras", JSONArray(GuardEngine.listCameras().map { it.id }))
            .put("codecs", codecs)
            .put("free_storage_mb", freeMb)
            .put("timezone", TimeZone.getDefault().id)
            .put("offline_perimeter", collectOfflinePerimeter(ctx))
    }

    /**
     * Privacy-safe hardware/OS signals for the experimental offline perimeter option
     * ("local hotspot with or without internet"). Never collects SSIDs, passwords or IPs.
     */
    fun collectOfflinePerimeter(ctx: Context): JSONObject {
        val pm = ctx.packageManager
        val sdk = Build.VERSION.SDK_INT
        val ble = pm.hasSystemFeature(android.content.pm.PackageManager.FEATURE_BLUETOOTH_LE)
        val aware = pm.hasSystemFeature(android.content.pm.PackageManager.FEATURE_WIFI_AWARE)
        fun granted(p: String) = androidx.core.content.ContextCompat.checkSelfPermission(ctx, p) ==
            android.content.pm.PackageManager.PERMISSION_GRANTED
        val perms = if (sdk >= 33) {
            granted(android.Manifest.permission.BLUETOOTH_CONNECT) &&
                granted(android.Manifest.permission.BLUETOOTH_SCAN) &&
                granted(android.Manifest.permission.NEARBY_WIFI_DEVICES)
        } else if (sdk >= 31) {
            granted(android.Manifest.permission.BLUETOOTH_CONNECT) &&
                granted(android.Manifest.permission.BLUETOOTH_SCAN)
        } else {
            granted(android.Manifest.permission.ACCESS_FINE_LOCATION)
        }
        val locEnabled = try {
            val lm = ctx.getSystemService(Context.LOCATION_SERVICE) as android.location.LocationManager
            if (Build.VERSION.SDK_INT >= 28) isLocationEnabledP(lm)
            else {
                @Suppress("DEPRECATION")
                android.provider.Settings.Secure.getInt(ctx.contentResolver, android.provider.Settings.Secure.LOCATION_MODE) !=
                    android.provider.Settings.Secure.LOCATION_MODE_OFF
            }
        } catch (e: Exception) {
            false
        }
        val staAp = Build.VERSION.SDK_INT >= 30 && try {
            isStaApSupported(ctx)
        } catch (e: Exception) {
            false
        }
        val needsLoc = sdk in 26..32 && !locEnabled
        val canHost = perms && (sdk < 26 || !needsLoc)
        val silentJoin = canHost && sdk <= 28
        val tier = when {
            !ble && !canHost -> "local_only"
            !ble || !canHost -> "ble_only"
            silentJoin -> "ble_plus_silent_hotspot"
            else -> "ble_plus_preapproved_hotspot"
        }
        return JSONObject()
            .put("ble_supported", ble)
            .put("permissions_granted", perms)
            .put("location_enabled", locEnabled)
            .put("sta_ap_concurrency", staAp)
            .put("wifi_aware_supported", aware)
            .put("tier", tier)
            .put("can_host_hotspot", canHost)
            .put("needs_location_toggle", needsLoc)
            .put("experimental", true)
    }

    @RequiresApi(28)
    private fun isLocationEnabledP(lm: LocationManager): Boolean = lm.isLocationEnabled

    @RequiresApi(30)
    private fun isStaApSupported(ctx: Context): Boolean =
        (ctx.getSystemService(Context.WIFI_SERVICE) as WifiManager).isStaApConcurrencySupported
}
