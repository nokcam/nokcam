package com.nokcam.app

import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.os.Build
import android.os.UserManager
import android.util.Log

/** Mirrors the guard flag into Device Encrypted storage, which is available before the first PIN unlock. */
object GuardFlags {
    private const val DE_PREFS = "nokcam_boot"
    private const val KEY_ARMED = "guard_armed"

    fun setArmed(ctx: Context, armed: Boolean) {
        ctx.createDeviceProtectedStorageContext()
            .getSharedPreferences(DE_PREFS, Context.MODE_PRIVATE)
            .edit().putBoolean(KEY_ARMED, armed).apply()
    }

    fun isArmed(ctx: Context): Boolean {
        val um = ctx.getSystemService(Context.USER_SERVICE) as UserManager
        return if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.N && !um.isUserUnlocked) {
            ctx.createDeviceProtectedStorageContext()
                .getSharedPreferences(DE_PREFS, Context.MODE_PRIVATE)
                .getBoolean(KEY_ARMED, false)
        } else {
            ctx.getSharedPreferences("nokcam", Context.MODE_PRIVATE).getBoolean(KEY_ARMED, false)
        }
    }
}

/** Restarts guard monitoring after device reboot (spec, sec. 5.11). */
class BootReceiver : BroadcastReceiver() {
    override fun onReceive(context: Context, intent: Intent) {
        if (intent.action != Intent.ACTION_BOOT_COMPLETED &&
            intent.action != Intent.ACTION_LOCKED_BOOT_COMPLETED
        ) return
        GuardWatchdog.ensureWakeOnChargeJob(context)
        GuardWatchdog.schedule(context)
        val armed = GuardFlags.isArmed(context)
        val um = context.getSystemService(Context.USER_SERVICE) as UserManager
        val unlocked = Build.VERSION.SDK_INT < Build.VERSION_CODES.N || um.isUserUnlocked
        Log.i("nokcam", "BootReceiver: ${intent.action}, охрана armed=$armed, unlocked=$unlocked")
        if (!armed) return
        if (!unlocked) {
            // Before PIN entry, encrypted core data is unavailable — explicitly ask for one unlock (BOOT-01).
            BootRecoveryNotifier.notifyLockedBoot(context)
            return
        }
        // Before Android 14 (API < 34), starting a camera FGS in the background from BOOT_COMPLETED is allowed:
        // start the service directly without requiring an overlay or a swipe unlock (important on MIUI).
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.UPSIDE_DOWN_CAKE) {
            try {
                GuardService.start(context)
                Log.i("nokcam", "Охрана восстановлена прямым запуском GuardService после загрузки")
                return
            } catch (e: RuntimeException) {
                Log.w("nokcam", "Прямой запуск GuardService после загрузки отклонён (${e.message}) — используем оверлей")
            }
        }
        // Android 14/15+: camera starts only from a visible window. With "Display over other apps" granted,
        // launch the Activity after the first rendered overlay frame — before that the system
        // considers the window invisible and silently blocks the launch (BAL_BLOCK).
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.M && android.provider.Settings.canDrawOverlays(context)) {
            if (launchViaVisibleOverlay(context)) return
        }
        try {
            val am = context.getSystemService(Context.ALARM_SERVICE) as android.app.AlarmManager
            am.setExactAndAllowWhileIdle(
                android.app.AlarmManager.ELAPSED_REALTIME_WAKEUP,
                android.os.SystemClock.elapsedRealtime() + 1_000L,
                openRecoveryIntent(context),
            )
        } catch (e: RuntimeException) {
            Log.w("nokcam", "Точный будильник для окна восстановления недоступен: ${e.message}")
        }
        BootRecoveryNotifier.notifyRecovery(context)
    }

    private fun openRecoveryIntent(context: Context) = android.app.PendingIntent.getActivity(
        context,
        77,
        MainActivity.createLaunchIntent(context).putExtra(MainActivity.EXTRA_BOOT_RECOVERY, true),
        android.app.PendingIntent.FLAG_UPDATE_CURRENT or
            (if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.M) android.app.PendingIntent.FLAG_IMMUTABLE else 0),
    )

    private fun launchViaVisibleOverlay(context: Context): Boolean {
        return try {
            val wm = context.getSystemService(Context.WINDOW_SERVICE) as android.view.WindowManager
            val view = android.view.View(context)
            val params = android.view.WindowManager.LayoutParams(
                1,
                1,
                if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
                    android.view.WindowManager.LayoutParams.TYPE_APPLICATION_OVERLAY
                } else {
                    @Suppress("DEPRECATION")
                    android.view.WindowManager.LayoutParams.TYPE_PHONE
                },
                android.view.WindowManager.LayoutParams.FLAG_NOT_FOCUSABLE or
                    android.view.WindowManager.LayoutParams.FLAG_NOT_TOUCHABLE or
                    android.view.WindowManager.LayoutParams.FLAG_LAYOUT_IN_SCREEN,
                android.graphics.PixelFormat.TRANSLUCENT,
            )
            view.alpha = 0.01f
            var launched = false
            view.viewTreeObserver.addOnPreDrawListener(object : android.view.ViewTreeObserver.OnPreDrawListener {
                override fun onPreDraw(): Boolean {
                    view.viewTreeObserver.removeOnPreDrawListener(this)
                    if (!launched) {
                        launched = true
                        try {
                            context.startActivity(
                                MainActivity.createLaunchIntent(context)
                                    .putExtra(MainActivity.EXTRA_BOOT_RECOVERY, true),
                            )
                            Log.i("nokcam", "Окно восстановления поднято после отрисовки оверлея")
                        } catch (e: RuntimeException) {
                            Log.w("nokcam", "Показ окна восстановления запрещён: ${e.message}")
                            BootRecoveryNotifier.notifyRecovery(context)
                        }
                    }
                    view.postDelayed({
                        try {
                            wm.removeView(view)
                        } catch (e: RuntimeException) {
                            Log.w("nokcam", "Служебный оверлей уже снят: ${e.message}")
                        }
                    }, 3_000L)
                    return true
                }
            })
            wm.addView(view, params)
            true
        } catch (e: RuntimeException) {
            Log.w("nokcam", "Не удалось поднять окно через оверлей: ${e.message}")
            false
        }
    }
}
