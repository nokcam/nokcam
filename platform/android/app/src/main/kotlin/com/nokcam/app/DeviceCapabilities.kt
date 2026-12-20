package com.nokcam.app

import android.app.ActivityManager
import android.content.Context
import android.media.MediaCodecList
import android.os.Build
import android.os.Environment
import android.os.StatFs
import android.webkit.WebView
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
    }
}
