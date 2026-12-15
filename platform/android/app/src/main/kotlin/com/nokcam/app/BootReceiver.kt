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
        val armed = context.getSharedPreferences("nokcam", Context.MODE_PRIVATE)
            .getBoolean("guard_armed", false)
        Log.i("nokcam", "BootReceiver: BOOT_COMPLETED получен, охрана armed=$armed")
        if (!armed) {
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
