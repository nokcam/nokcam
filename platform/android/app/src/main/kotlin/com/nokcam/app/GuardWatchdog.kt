package com.nokcam.app

import android.app.AlarmManager
import android.app.job.JobInfo
import android.app.job.JobParameters
import android.app.job.JobScheduler
import android.app.job.JobService
import android.content.BroadcastReceiver
import android.content.ComponentName
import android.content.Context
import android.content.Intent
import android.os.PowerManager
import android.os.SystemClock
import android.util.Log

/** Background guard watchdog: restart alarm and persistent wake-on-charge job. */
object GuardWatchdog {
    private const val TAG = "nokcam"
    const val WATCHDOG_INTERVAL_MS = 15 * 60_000L
    private const val WATCHDOG_REQ_CODE = 4201
    private const val WAKE_ON_CHARGE_JOB_ID = 4177

    fun schedule(ctx: Context) {
        val am = ctx.getSystemService(Context.ALARM_SERVICE) as AlarmManager
        val pi = watchdogIntent(ctx)
        try {
            am.setExactAndAllowWhileIdle(
                AlarmManager.ELAPSED_REALTIME_WAKEUP,
                SystemClock.elapsedRealtime() + WATCHDOG_INTERVAL_MS,
                pi,
            )
        } catch (e: SecurityException) {
            Log.w(TAG, "Нет разрешения на точный будильник, используем обычный", e)
            am.setAndAllowWhileIdle(
                AlarmManager.ELAPSED_REALTIME_WAKEUP,
                SystemClock.elapsedRealtime() + WATCHDOG_INTERVAL_MS,
                pi,
            )
        }
    }

    fun cancel(ctx: Context) {
        val am = ctx.getSystemService(Context.ALARM_SERVICE) as AlarmManager
        am.cancel(watchdogIntent(ctx))
    }

    /** Registers a persistent job: the system launches the process itself when power is connected. */
    fun ensureWakeOnChargeJob(ctx: Context) {
        val bat = ctx.registerReceiver(null, android.content.IntentFilter(Intent.ACTION_BATTERY_CHANGED))
        if ((bat?.getIntExtra(android.os.BatteryManager.EXTRA_PLUGGED, 0) ?: 0) != 0) {
            return // Power is already connected — wait for the next unplug event.
        }
        val js = ctx.getSystemService(Context.JOB_SCHEDULER_SERVICE) as JobScheduler
        if (js.getPendingJob(WAKE_ON_CHARGE_JOB_ID) != null) return
        val info = JobInfo.Builder(
            WAKE_ON_CHARGE_JOB_ID,
            ComponentName(ctx, WakeOnChargeJobService::class.java),
        )
            .setRequiresCharging(true)
            .setPersisted(true)
            .setRequiredNetworkType(JobInfo.NETWORK_TYPE_NONE)
            .build()
        val result = js.schedule(info)
        if (result != JobScheduler.RESULT_SUCCESS) {
            Log.w(TAG, "Не удалось зарегистрировать пробуждение по зарядке (код $result)")
        }
    }

    private fun watchdogIntent(ctx: Context): android.app.PendingIntent =
        android.app.PendingIntent.getBroadcast(
            ctx,
            WATCHDOG_REQ_CODE,
            Intent(ctx, GuardWatchdogReceiver::class.java),
            android.app.PendingIntent.FLAG_UPDATE_CURRENT or
                (if (android.os.Build.VERSION.SDK_INT >= android.os.Build.VERSION_CODES.M) android.app.PendingIntent.FLAG_IMMUTABLE else 0),
        )
}

class GuardWatchdogReceiver : BroadcastReceiver() {
    override fun onReceive(context: Context, intent: Intent?) {
        val armed = context.getSharedPreferences("nokcam", Context.MODE_PRIVATE)
            .getBoolean("guard_armed", false)
        if (!armed) return
        // Re-arm the persisted wake-on-charge job if it was consumed by an earlier charge event.
        GuardWatchdog.ensureWakeOnChargeJob(context)
        try {
            GuardService.start(context)
            GuardWatchdog.schedule(context)
        } catch (e: IllegalStateException) {
            Log.w("nokcam", "Сторож не смог поднять сервис в фоне — пробуем полноэкранный вызов", e)
            BootRecoveryNotifier.notifyRecovery(context)
        }
    }
}

/** Triggered by the system JobScheduler when power is connected, even if the process was killed. */
class WakeOnChargeJobService : JobService() {
    override fun onStartJob(params: JobParameters?): Boolean {
        val ctx = applicationContext
        val prefs = ctx.getSharedPreferences("nokcam_power", Context.MODE_PRIVATE)
        val wasSleeping = prefs.getBoolean("low_battery_sleep", false)
        val armed = ctx.getSharedPreferences("nokcam", Context.MODE_PRIVATE)
            .getBoolean("guard_armed", false)
        if (wasSleeping || armed) {
            val pm = ctx.getSystemService(Context.POWER_SERVICE) as PowerManager
            val wake = pm.newWakeLock(PowerManager.PARTIAL_WAKE_LOCK, "nokcam:wake_charge")
            wake.acquire(30_000L)
            try {
                GuardService.start(ctx)
                GuardEngine.onPowerRestored(ctx)
            } catch (e: IllegalStateException) {
                Log.w("nokcam", "Пробуждение по зарядке отложено системой", e)
            } finally {
                wake.release()
            }
        }
        jobFinished(params, false)
        return false
    }

    override fun onStopJob(params: JobParameters?): Boolean = false
}
