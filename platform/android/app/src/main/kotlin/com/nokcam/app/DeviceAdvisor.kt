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

/** Maps the device to the model database and OEM rules, suggesting background operation settings. */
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
        val nm = ctx.getSystemService(Context.NOTIFICATION_SERVICE) as android.app.NotificationManager
        val canFullScreen = Build.VERSION.SDK_INT < 34 || nm.canUseFullScreenIntent()
        val canOverlay = Build.VERSION.SDK_INT < 23 || Settings.canDrawOverlays(ctx)
        val am = ctx.getSystemService(Context.ALARM_SERVICE) as android.app.AlarmManager
        val canExactAlarm = Build.VERSION.SDK_INT < 31 || am.canScheduleExactAlarms()
        val keyguard = ctx.getSystemService(Context.KEYGUARD_SERVICE) as android.app.KeyguardManager
        val deviceSecure = keyguard.isDeviceSecure
        val cameraGranted = androidx.core.content.ContextCompat.checkSelfPermission(
            ctx, android.Manifest.permission.CAMERA,
        ) == android.content.pm.PackageManager.PERMISSION_GRANTED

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
            .put("canFullScreenIntent", canFullScreen)
            .put("canOverlay", canOverlay)
            .put("canExactAlarm", canExactAlarm)
            .put("deviceSecure", deviceSecure)
            .put("cameraGranted", cameraGranted)
            .put("backgroundProtected", batteryExempt && notificationsOn && canFullScreen && (!autostartRequired || Build.VERSION.SDK_INT < 26))
            .put("rooted", detectRoot())
    }

    /** Anonymous technical report upon explicit user request: no IPs, serial numbers, place names, or secrets. */
    fun diagnosticReportJson(ctx: Context): JSONObject {
        val adv = adviceJson(ctx)
        val soc = if (Build.VERSION.SDK_INT >= 31) Build.SOC_MODEL else Build.HARDWARE
        return JSONObject()
            .put("report_type", "nokcam_compat")
            .put("app_version", try {
                ctx.packageManager.getPackageInfo(ctx.packageName, 0).versionName ?: "unknown"
            } catch (_: Exception) { "unknown" })
            .put("manufacturer", Build.MANUFACTURER)
            .put("model", Build.MODEL)
            .put("device", Build.DEVICE)
            .put("soc_platform", soc ?: "unknown")
            .put("android_release", Build.VERSION.RELEASE)
            .put("sdk_int", Build.VERSION.SDK_INT)
            .put("oem_family", adv.optString("family"))
            .put("in_community_db", adv.optBoolean("knownModel"))
            .put("battery_exempt", adv.optBoolean("batteryExempt"))
            .put("notifications_on", adv.optBoolean("notificationsEnabled"))
            .put("can_overlay", adv.optBoolean("canOverlay"))
            .put("can_fullscreen", adv.optBoolean("canFullScreenIntent"))
            .put("can_exact_alarm", adv.optBoolean("canExactAlarm"))
    }

    private fun detectRoot(): Boolean {
        val paths = listOf("/system/bin/su", "/system/xbin/su", "/sbin/su", "/data/adb/magisk", "/system/app/Superuser.apk")
        if (paths.any { File(it).exists() }) return true
        return Build.TAGS?.contains("test-keys") == true
    }

    /** Opens autostart, overlay, full-screen intent, or battery settings with a safe fallback. */
    fun openOemSettings(ctx: Context, kind: String): Boolean {
        loadAssets(ctx)
        val family = adviceJson(ctx).optString("family")
        val rule = oemRules?.optJSONObject("families")?.optJSONObject(family)
        if (kind == "notifications") {
            return try {
                val intent = if (Build.VERSION.SDK_INT >= 26) {
                    Intent(Settings.ACTION_APP_NOTIFICATION_SETTINGS).putExtra(Settings.EXTRA_APP_PACKAGE, ctx.packageName)
                } else {
                    Intent(Settings.ACTION_APPLICATION_DETAILS_SETTINGS, Uri.parse("package:${ctx.packageName}"))
                }.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
                ctx.startActivity(intent)
                true
            } catch (e: Exception) {
                Log.w(TAG, "Не удалось открыть настройки уведомлений: ${e.message}", e)
                false
            }
        }
        if (kind == "overlay") {
            return try {
                ctx.startActivity(
                    Intent(Settings.ACTION_MANAGE_OVERLAY_PERMISSION, Uri.parse("package:${ctx.packageName}"))
                        .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK),
                )
                true
            } catch (e: Exception) {
                Log.w(TAG, "Не удалось открыть разрешение поверх окон: ${e.message}", e)
                false
            }
        }
        if (kind == "fullscreen" && Build.VERSION.SDK_INT >= 34) {
            return try {
                ctx.startActivity(
                    Intent(Settings.ACTION_MANAGE_APP_USE_FULL_SCREEN_INTENT, Uri.parse("package:${ctx.packageName}"))
                        .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK),
                )
                true
            } catch (e: Exception) {
                Log.w(TAG, "Не удалось открыть разрешение полноэкранных вызовов: ${e.message}", e)
                false
            }
        }
        if (kind == "exact_alarm" && Build.VERSION.SDK_INT >= 31) {
            return try {
                ctx.startActivity(
                    Intent(Settings.ACTION_REQUEST_SCHEDULE_EXACT_ALARM, Uri.parse("package:${ctx.packageName}"))
                        .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK),
                )
                true
            } catch (e: Exception) {
                Log.w(TAG, "Не удалось открыть разрешение точных будильников: ${e.message}", e)
                false
            }
        }

        // Try the OEM component from the rules first, then fallback activities (inspired by AutoStarter).
        val candidates = mutableListOf<String>()
        val primary = rule?.optString(if (kind == "autostart") "autostart_intent" else "battery_intent").orEmpty()
        if (primary.contains("/")) candidates.add(primary)
        if (kind == "autostart") {
            when (family) {
                "xiaomi" -> candidates.add("com.miui.securitycenter/com.miui.powercenter.PowerSettingsActivity")
                "oppo" -> candidates.add("com.coloros.safecenter/.startupapp.StartupAppListActivity")
                "huawei" -> candidates.add("com.huawei.systemmanager/.optimize.process.ProtectActivity")
                "samsung" -> candidates.add("com.samsung.android.lool/.ui.activity.BatteryActivity")
                "vivo" -> candidates.add("com.vivo.permissionmanager/.activity.PurviewTabActivity")
            }
        }
        for (component in candidates) {
            try {
                val parts = component.split("/", limit = 2)
                val cls = if (parts[1].startsWith(".")) parts[0] + parts[1] else parts[1]
                val intent = Intent().setClassName(parts[0], cls).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
                ctx.startActivity(intent)
                return true
            } catch (e: Exception) {
                Log.w(TAG, "OEM-экран $component недоступен: ${e.message}")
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
