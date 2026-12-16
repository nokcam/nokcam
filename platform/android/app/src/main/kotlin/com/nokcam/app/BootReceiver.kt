package com.nokcam.app

import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.os.Build
import android.os.UserManager
import android.util.Log

/** Дублирует флаг охраны в Device Encrypted хранилище, доступное до первой разблокировки PIN. */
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

/** Перезапуск охраны после перезагрузки устройства (ТЗ, п. 5.11). */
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
            // До ввода PIN экрана зашифрованные данные ядра недоступны — честно просим одну разблокировку (BOOT-01).
            BootRecoveryNotifier.notifyLockedBoot(context)
            return
        }
        try {
            GuardService.start(context)
        } catch (e: IllegalStateException) {
            // На Android 14/15+ фоновый запуск FGS camera/microphone после перезагрузки запрещён.
            Log.w("nokcam", "Фоновый автозапуск после перезагрузки ограничен системой — используем полноэкранный вызов", e)
        }
        // На новых версиях Android система сама выведет окно поверх блокировки для легального старта FGS.
        BootRecoveryNotifier.notifyRecovery(context)
    }
}
