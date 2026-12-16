package com.nokcam.app

import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.Context
import android.content.Intent
import android.os.Build
import android.util.Log
import androidx.core.app.NotificationCompat
import androidx.core.app.NotificationManagerCompat

/**
 * Полноэкранный вызов для восстановления охраны на Android 14/15+:
 * из BOOT_COMPLETED запуск FGS типа camera/microphone запрещён, поэтому система
 * на короткое время выводит окно приложения поверх блокировки, откуда GuardService
 * стартует легально, а затем окно сворачивается и экран гаснет.
 */
object BootRecoveryNotifier {
    private const val TAG = "nokcam"
    private const val CHANNEL_ID = "guard_recovery"
    private const val NOTIFICATION_ID = 42

    fun canShowFullScreen(ctx: Context): Boolean {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.UPSIDE_DOWN_CAKE) return true
        val nm = ctx.getSystemService(Context.NOTIFICATION_SERVICE) as NotificationManager
        return nm.canUseFullScreenIntent()
    }

    /** Срочное уведомление BOOT-01 до первой разблокировки PIN после перезагрузки. */
    fun notifyLockedBoot(ctx: Context) {
        val nm = ctx.getSystemService(Context.NOTIFICATION_SERVICE) as NotificationManager
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
            nm.createNotificationChannel(
                NotificationChannel(CHANNEL_ID, "Восстановление охраны", NotificationManager.IMPORTANCE_HIGH),
            )
        }
        val openIntent = PendingIntent.getActivity(
            ctx,
            0,
            Intent(ctx, MainActivity::class.java)
                .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_SINGLE_TOP),
            PendingIntent.FLAG_UPDATE_CURRENT or
                (if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.M) PendingIntent.FLAG_IMMUTABLE else 0),
        )
        val notification = NotificationCompat.Builder(ctx, CHANNEL_ID)
            .setSmallIcon(android.R.drawable.ic_lock_idle_lock)
            .setContentTitle("BOOT-01: охрана была активна")
            .setContentText("Разблокируйте телефон один раз — камера запустится автоматически")
            .setPriority(NotificationCompat.PRIORITY_HIGH)
            .setCategory(NotificationCompat.CATEGORY_ALARM)
            .setContentIntent(openIntent)
            .setAutoCancel(true)
            .build()
        try {
            NotificationManagerCompat.from(ctx).notify(NOTIFICATION_ID + 1, notification)
            Log.i(TAG, "Показано уведомление BOOT-01 до разблокировки экрана")
        } catch (e: SecurityException) {
            Log.w(TAG, "Система запретила показ BOOT-01: ${e.message}")
        }
    }

    fun notifyRecovery(ctx: Context) {
        val armed = GuardFlags.isArmed(ctx)
        if (!armed) return
        if (!canShowFullScreen(ctx)) {
            Log.w(TAG, "Полноэкранный вызов запрещён системой — охрана поднимется при открытии приложения")
            return
        }
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU &&
            androidx.core.content.ContextCompat.checkSelfPermission(
                ctx, android.Manifest.permission.POST_NOTIFICATIONS,
            ) != android.content.pm.PackageManager.PERMISSION_GRANTED
        ) {
            Log.w(TAG, "Нет разрешения на уведомления — полноэкранный вызов восстановления не показан")
            return
        }
        val nm = ctx.getSystemService(Context.NOTIFICATION_SERVICE) as NotificationManager
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
            nm.createNotificationChannel(
                NotificationChannel(CHANNEL_ID, "Восстановление охраны", NotificationManager.IMPORTANCE_HIGH),
            )
        }
        val openIntent = PendingIntent.getActivity(
            ctx,
            0,
            Intent(ctx, MainActivity::class.java)
                .putExtra(MainActivity.EXTRA_BOOT_RECOVERY, true)
                .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_SINGLE_TOP),
            PendingIntent.FLAG_UPDATE_CURRENT or
                (if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.M) PendingIntent.FLAG_IMMUTABLE else 0),
        )
        val notification = NotificationCompat.Builder(ctx, CHANNEL_ID)
            .setSmallIcon(android.R.drawable.ic_lock_idle_lock)
            .setContentTitle("Восстановление охраны nokcam")
            .setContentText("Запускаем охрану после перезагрузки или остановки приложения")
            .setPriority(NotificationCompat.PRIORITY_HIGH)
            .setCategory(NotificationCompat.CATEGORY_ALARM)
            .setFullScreenIntent(openIntent, true)
            .setContentIntent(openIntent)
            .setAutoCancel(true)
            .build()
        try {
            NotificationManagerCompat.from(ctx).notify(NOTIFICATION_ID, notification)
            Log.i(TAG, "Показан полноэкранный вызов для автоподъёма охраны")
        } catch (e: SecurityException) {
            Log.w(TAG, "Система запретила показ уведомления восстановления: ${e.message}")
        }
    }
}
