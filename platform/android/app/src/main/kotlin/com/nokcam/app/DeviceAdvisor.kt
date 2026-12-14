package com.nokcam.app

import android.content.ActivityNotFoundException
import android.content.Context
import android.content.Intent
import android.net.Uri
import android.os.Build
import android.os.PowerManager
import android.provider.Settings
import android.util.Log
import org.json.JSONObject
import java.io.File

/** Сопоставляет устройство с базой моделей и правил производителя, подсказывает настройки фоновой работы. */
object DeviceAdvisor {
    private const val TAG = "nokcam"
    @Volatile private var index: JSONObject? = null
    @Volatile private var oemRules: JSONObject? = null

    private fun loadAssets(ctx: Context) {
        if (index != null && oemRules != null) return
        synchronized(this) {
            if (index == null) {
                index = runCatching {
                    JSONObject(ctx.assets.open("devices/index.json").bufferedReader().use { it.readText() })
                }.onFailure { Log.w(TAG, "Не удалось прочитать базу устройств", it) }.getOrNull()
            }
            if (oemRules == null) {
                oemRules = runCatching {
                    JSONObject(ctx.assets.open("devices/oem_rules.json").bufferedReader().use { it.readText() })
                }.onFailure { Log.w(TAG, "Не удалось прочитать правила производителей", it) }.getOrNull()
            }
        }
    }

    fun adviceJson(ctx: Context): JSONObject {
        loadAssets(ctx)
        val brand = Build.BRAND.lowercase()
        val manufacturer = Build.MANUFACTURER.lowercase()
        val deviceCode = Build.DEVICE.lowercase()
        val families = oemRules?.optJSONObject("families")
        val known = index?.optJSONObject("models")?.optJSONObject(deviceCode)
        val family = known?.optString("family")?.takeIf { it.isNotBlank() }
            ?: listOf(brand, manufacturer).firstOrNull { families?.has(it) == true }
            ?: "generic"
        val rule = families?.optJSONObject(family)
        val quirks = rule?.optJSONArray("quirks") ?: org.json.JSONArray()
        val pm = ctx.getSystemService(Context.POWER_SERVICE) as PowerManager
        val batteryExempt = pm.isIgnoringBatteryOptimizations(ctx.packageName)
        val notificationsOn = if (Build.VERSION.SDK_INT >= 33) {
            androidx.core.content.ContextCompat.checkSelfPermission(ctx, android.Manifest.permission.POST_NOTIFICATIONS) ==
                android.content.pm.PackageManager.PERMISSION_GRANTED
        } else true
        val autostartRequired = quirks.toString().contains("autostart_required") || quirks.toString().contains("protected_apps_required")

        return JSONObject()
            .put("brand", Build.BRAND)
            .put("manufacturer", Build.MANUFACTURER)
            .put("model", Build.MODEL)
            .put("device", Build.DEVICE)
            .put("family", family)
            .put("knownModel", known != null)
            .put("knownBrandName", known?.optString("brand") ?: Build.BRAND)
            .put("sdkInt", Build.VERSION.SDK_INT)
            .put("quirks", quirks)
            .put("notes", rule?.optString("notes") ?: "Стандартные настройки Android: отключите оптимизацию батареи для nokcam.")
            .put("autostartRequired", autostartRequired)
            .put("batteryExempt", batteryExempt)
            .put("notificationsEnabled", notificationsOn)
            .put("backgroundProtected", batteryExempt && notificationsOn && (!autostartRequired || Build.VERSION.SDK_INT < 26))
            .put("rooted", detectRoot())
    }

    private fun detectRoot(): Boolean {
        val paths = listOf("/system/bin/su", "/system/xbin/su", "/sbin/su", "/data/adb/magisk", "/system/app/Superuser.apk")
        if (paths.any { File(it).exists() }) return true
        return Build.TAGS?.contains("test-keys") == true
    }

    /** Открывает экран автозапуска или экономии батареи производителя с безопасным откатом. */
    fun openOemSettings(ctx: Context, kind: String): Boolean {
        loadAssets(ctx)
        val family = adviceJson(ctx).optString("family")
        val rule = oemRules?.optJSONObject("families")?.optJSONObject(family)
        val component = rule?.optString(if (kind == "autostart") "autostart_intent" else "battery_intent").orEmpty()
        if (component.contains("/")) {
            try {
                val parts = component.split("/", limit = 2)
                val intent = Intent().setClassName(parts[0], parts[1]).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
                ctx.startActivity(intent)
                return true
            } catch (e: ActivityNotFoundException) {
                Log.w(TAG, "OEM-экран $component не найден на прошивке, открываем стандартные настройки", e)
            } catch (e: Exception) {
                Log.w(TAG, "Не удалось открыть $component: ${e.message}", e)
            }
        }
        return try {
            val fallback = if (kind == "autostart") {
                Intent(Settings.ACTION_APPLICATION_DETAILS_SETTINGS, Uri.parse("package:${ctx.packageName}"))
            } else {
                Intent(Settings.ACTION_IGNORE_BATTERY_OPTIMIZATION_SETTINGS)
            }.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
            ctx.startActivity(fallback)
            true
        } catch (e: Exception) {
            Log.w(TAG, "Не удалось открыть настройки: ${e.message}", e)
            false
        }
    }
}
