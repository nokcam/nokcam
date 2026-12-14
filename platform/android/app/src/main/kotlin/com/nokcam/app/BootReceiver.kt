package com.nokcam.app

import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.util.Log

/** Перезапуск охраны после перезагрузки устройства (ТЗ, п. 5.11). */
class BootReceiver : BroadcastReceiver() {
    override fun onReceive(context: Context, intent: Intent) {
        if (intent.action != Intent.ACTION_BOOT_COMPLETED) return
        GuardWatchdog.ensureWakeOnChargeJob(context)
        GuardWatchdog.schedule(context)
        if (!context.getSharedPreferences("nokcam", Context.MODE_PRIVATE)
                .getBoolean("guard_armed", false)
        ) {
            return
        }
        try {
            GuardService.start(context)
        } catch (e: IllegalStateException) {
            // На Android 12+ фоновый запуск камеры после перезагрузки может быть ограничен —
            // фиксируем и откладываем до аварийного клапана / первого открытия (ТЗ, 5.11).
            Log.w("nokcam", "Автозапуск охраны после перезагрузки ограничен системой", e)
        }
    }
}
