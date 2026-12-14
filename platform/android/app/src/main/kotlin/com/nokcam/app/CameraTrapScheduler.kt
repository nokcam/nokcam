package com.nokcam.app

import android.app.AlarmManager
import android.app.PendingIntent
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.os.Build
import android.os.PowerManager
import android.os.SystemClock
import android.util.Log

/** Цикл глубокого сна режима «Фотоловушка»: будильник → короткое включение камеры → снимок → сон. */
object CameraTrapScheduler {
    private const val TAG = "nokcam"
    private const val REQ_CODE = 4301
    const val DEFAULT_INTERVAL_SECS = 60L

    fun isEnabled(ctx: Context): Boolean =
        ctx.getSharedPreferences("nokcam", Context.MODE_PRIVATE).getBoolean("camera_trap_enabled", false)

    fun sync(ctx: Context) {
        val armed = ctx.getSharedPreferences("nokcam", Context.MODE_PRIVATE).getBoolean("guard_armed", false)
        val am = ctx.getSystemService(Context.ALARM_SERVICE) as AlarmManager
        if (armed && isEnabled(ctx)) {
            scheduleNext(ctx, am)
        } else {
            am.cancel(pendingIntent(ctx))
        }
    }

    private fun scheduleNext(ctx: Context, am: AlarmManager) {
        val intervalMs = ctx.getSharedPreferences("nokcam", Context.MODE_PRIVATE)
            .getLong("trap_interval_secs", DEFAULT_INTERVAL_SECS).coerceIn(15L, 3600L) * 1000L
        val triggerAt = SystemClock.elapsedRealtime() + intervalMs
        try {
            am.setExactAndAllowWhileIdle(AlarmManager.ELAPSED_REALTIME_WAKEUP, triggerAt, pendingIntent(ctx))
        } catch (e: SecurityException) {
            Log.w(TAG, "Нет точного будильника для фотоловушки, используем неточный", e)
            am.setAndAllowWhileIdle(AlarmManager.ELAPSED_REALTIME_WAKEUP, triggerAt, pendingIntent(ctx))
        }
    }

    private fun pendingIntent(ctx: Context): PendingIntent =
        PendingIntent.getBroadcast(
            ctx,
            REQ_CODE,
            Intent(ctx, CameraTrapReceiver::class.java),
            PendingIntent.FLAG_UPDATE_CURRENT or
                (if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.M) PendingIntent.FLAG_IMMUTABLE else 0),
        )
}

class CameraTrapReceiver : BroadcastReceiver() {
    override fun onReceive(context: Context, intent: Intent?) {
        val ctx = context.applicationContext
        val prefs = ctx.getSharedPreferences("nokcam", Context.MODE_PRIVATE)
        if (!prefs.getBoolean("guard_armed", false) || !CameraTrapScheduler.isEnabled(ctx)) return
        CameraTrapScheduler.sync(ctx)

        val pm = ctx.getSystemService(Context.POWER_SERVICE) as PowerManager
        val wake = pm.newWakeLock(PowerManager.PARTIAL_WAKE_LOCK, "nokcam:camera_trap")
        wake.acquire(45_000L)
        val pending = goAsync()
        Thread {
            try {
                GuardEngine.init(ctx)
                GuardEngine.startCamera()
                Thread.sleep(2500) // даём сенсору выставить экспозицию
                val latch = java.util.concurrent.CountDownLatch(1)
                GuardEngine.takeManualSnapshot { file ->
                    val place = runCatching { org.json.JSONObject(NativeBridge.homeStateJson()).optString("place_name", "Фотоловушка") }.getOrDefault("Фотоловушка")
                    NativeBridge.markSnapshot("trap-${System.currentTimeMillis()}", file.absolutePath)
                    prefs.edit().putLong("trap_last_shot_ms", System.currentTimeMillis()).apply()
                    Log.i("nokcam", "Фотоловушка: снят кадр ${file.name} ($place)")
                    latch.countDown()
                }
                latch.await(10, java.util.concurrent.TimeUnit.SECONDS)
            } catch (e: Exception) {
                Log.w("nokcam", "Ошибка цикла фотоловушки: ${e.message}", e)
            } finally {
                GuardEngine.stopCamera()
                if (wake.isHeld) wake.release()
                pending.finish()
            }
        }.start()
    }
}
