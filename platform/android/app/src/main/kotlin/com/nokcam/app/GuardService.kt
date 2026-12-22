package com.nokcam.app

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.Context
import android.content.Intent
import android.content.pm.ServiceInfo
import android.os.Build
import android.os.IBinder
import androidx.core.app.NotificationCompat

/** Foreground service: keeps the process alive while guard mode or monitoring is active (spec, sec. 5.11). */
class GuardService : Service() {

    override fun onBind(intent: Intent?): IBinder? = null

    @Volatile private var wakeLock: android.os.PowerManager.WakeLock? = null
    @Volatile private var wifiLock: android.net.wifi.WifiManager.WifiLock? = null
    private val powerReceiver = object : android.content.BroadcastReceiver() {
        override fun onReceive(context: Context?, intent: Intent?) {
            if (intent?.action == Intent.ACTION_POWER_CONNECTED) {
                GuardEngine.onPowerRestored(applicationContext)
            }
        }
    }

    private val screenReceiver = object : android.content.BroadcastReceiver() {
        override fun onReceive(context: Context?, intent: Intent?) {
            GuardEngine.onScreenInteractiveChanged()
        }
    }

    override fun onCreate() {
        super.onCreate()
        GuardEngine.init(applicationContext)
        // The LAN HTTP server (ping/remote commands) must run even when the process was
        // restarted in the background without MainActivity — otherwise hub/VPS commands
        // to this camera fail with "camera unreachable" until the UI is opened once.
        LanHubServer.start(applicationContext)
        DiagLog.event("service_start")
        BluetoothRelay.start(applicationContext)
        acquireLocks()
        GuardWatchdog.ensureWakeOnChargeJob(applicationContext)
        GuardWatchdog.schedule(applicationContext)
        PerimeterManager.start(applicationContext)
        CameraTrapScheduler.sync(applicationContext)
        registerReceiver(powerReceiver, android.content.IntentFilter(Intent.ACTION_POWER_CONNECTED))
        registerReceiver(screenReceiver, android.content.IntentFilter().apply {
            addAction(Intent.ACTION_SCREEN_OFF)
            addAction(Intent.ACTION_SCREEN_ON)
        })
        val diagHandler = android.os.Handler(android.os.Looper.getMainLooper())
        val stackDumpTask = object : Runnable {
            override fun run() {
                DiagLog.dumpThreadStacks("periodic")
                diagHandler.postDelayed(this, 300_000L)
            }
        }
        diagHandler.postDelayed(stackDumpTask, 60_000L)
    }

    private fun acquireLocks() {
        if (GuardEngine.isLowBatterySleep()) {
            wakeLock?.let { if (it.isHeld) it.release() }
            wifiLock?.let { if (it.isHeld) it.release() }
            wakeLock = null
            wifiLock = null
            return
        }
        if (wakeLock == null) {
            val pm = getSystemService(Context.POWER_SERVICE) as android.os.PowerManager
            wakeLock = pm.newWakeLock(android.os.PowerManager.PARTIAL_WAKE_LOCK, "nokcam:guard").apply { acquire() }
        }
        if (wifiLock == null) {
            val wm = applicationContext.getSystemService(Context.WIFI_SERVICE) as android.net.wifi.WifiManager
            val mode = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
                android.net.wifi.WifiManager.WIFI_MODE_FULL_LOW_LATENCY
            } else {
                @Suppress("DEPRECATION") android.net.wifi.WifiManager.WIFI_MODE_FULL_HIGH_PERF
            }
            @Suppress("DEPRECATION")
            wifiLock = wm.createWifiLock(mode, "nokcam:wifi").apply { acquire() }
        }
    }

    override fun onTaskRemoved(rootIntent: Intent?) {
        val armed = getSharedPreferences("nokcam", Context.MODE_PRIVATE).getBoolean("guard_armed", false)
        if (armed) {
            GuardWatchdog.schedule(applicationContext)
            BootRecoveryNotifier.notifyRecovery(applicationContext)
        }
        super.onTaskRemoved(rootIntent)
    }

    override fun onDestroy() {
        DiagLog.event("service_stop")
        BluetoothRelay.stop()
        PerimeterManager.stop(applicationContext)
        try { unregisterReceiver(powerReceiver) } catch (e: IllegalArgumentException) { android.util.Log.w("nokcam", "Ресивер питания уже снят", e) }
        try { unregisterReceiver(screenReceiver) } catch (e: IllegalArgumentException) { android.util.Log.w("nokcam", "Ресивер экрана уже снят", e) }
        wakeLock?.let { if (it.isHeld) it.release() }
        wifiLock?.let { if (it.isHeld) it.release() }
        wakeLock = null
        wifiLock = null
        super.onDestroy()
    }

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        if (intent?.action == ACTION_STOP) {
            GuardWatchdog.cancel(applicationContext)
            CameraTrapScheduler.sync(applicationContext)
            stopForeground(STOP_FOREGROUND_REMOVE)
            stopSelf()
            return START_NOT_STICKY
        }
        acquireLocks()
        GuardWatchdog.schedule(applicationContext)
        GuardWatchdog.ensureWakeOnChargeJob(applicationContext)
        val notification = buildNotification()
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
            val hasCamera = GuardEngine.hasCameraPermission()
            val hasMic = GuardEngine.isRecordAudioEnabled() && androidx.core.content.ContextCompat.checkSelfPermission(
                this, android.Manifest.permission.RECORD_AUDIO,
            ) == android.content.pm.PackageManager.PERMISSION_GRANTED
            var type = 0
            if (hasCamera) type = type or ServiceInfo.FOREGROUND_SERVICE_TYPE_CAMERA
            if (hasMic && Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
                type = type or ServiceInfo.FOREGROUND_SERVICE_TYPE_MICROPHONE
            }
            if (type == 0) {
                type = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.UPSIDE_DOWN_CAKE) {
                    // Android 14+: background start with camera/microphone type is forbidden without a visible window.
                    ServiceInfo.FOREGROUND_SERVICE_TYPE_CONNECTED_DEVICE
                } else {
                    0
                }
            }
            try {
                startForeground(NOTIFICATION_ID, notification, type)
            } catch (e: RuntimeException) {
                // Android 14+/15+ throws ForegroundServiceStartNotAllowedException (IllegalStateException)
                // or SecurityException when a camera/microphone type is disallowed from the background after boot.
                if (e !is SecurityException && e !is IllegalStateException) throw e
                android.util.Log.w("nokcam", "Старт FGS с типом $type отклонён ($e), откатываемся на connectedDevice")
                try {
                    if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.UPSIDE_DOWN_CAKE) {
                        startForeground(NOTIFICATION_ID, notification, ServiceInfo.FOREGROUND_SERVICE_TYPE_CONNECTED_DEVICE)
                    } else {
                        stopSelf()
                        return START_NOT_STICKY
                    }
                } catch (fallbackErr: RuntimeException) {
                    if (fallbackErr !is SecurityException && fallbackErr !is IllegalStateException) throw fallbackErr
                    android.util.Log.w("nokcam", "Фоновый старт FGS полностью ограничен системой — ждём полноэкранный вызов", fallbackErr)
                    stopSelf()
                    BootRecoveryNotifier.notifyRecovery(this)
                    return START_NOT_STICKY
                }
            }
        } else {
            startForeground(NOTIFICATION_ID, notification)
        }
        return START_STICKY
    }

    private fun buildNotification(): Notification {
        val manager = getSystemService(Context.NOTIFICATION_SERVICE) as NotificationManager
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
            manager.createNotificationChannel(
                NotificationChannel(
                    CHANNEL_ID,
                    getString(R.string.guard_channel_name),
                    NotificationManager.IMPORTANCE_LOW,
                ).apply { setShowBadge(false) },
            )
        }
        val openIntent = PendingIntent.getActivity(
            this,
            0,
            MainActivity.createLaunchIntent(this),
            PendingIntent.FLAG_UPDATE_CURRENT or immutableFlag(),
        )
        return NotificationCompat.Builder(this, CHANNEL_ID)
            .setSmallIcon(android.R.drawable.ic_menu_camera)
            .setContentTitle(getString(R.string.guard_notification_title))
            .setContentText(getString(R.string.guard_notification_text))
            .setOngoing(true)
            .setContentIntent(openIntent)
            .build()
    }

    private fun immutableFlag(): Int =
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.M) PendingIntent.FLAG_IMMUTABLE else 0

    companion object {
        const val CHANNEL_ID = "guard"
        const val NOTIFICATION_ID = 1
        const val ACTION_STOP = "com.nokcam.app.STOP_GUARD"

        fun start(context: Context) {
            GuardEngine.init(context)
            val intent = Intent(context, GuardService::class.java)
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
                context.startForegroundService(intent)
            } else {
                context.startService(intent)
            }
        }

        fun stop(context: Context) {
            // stopService() works from both foreground and background and never triggers
            // ForegroundServiceDidNotStartInTimeException (Android 12–15) that startForegroundService(ACTION_STOP) caused.
            try {
                context.stopService(Intent(context, GuardService::class.java))
            } catch (e: RuntimeException) {
                android.util.Log.w("nokcam", "Не удалось остановить GuardService: ${e.message}", e)
            }
        }
    }
}
