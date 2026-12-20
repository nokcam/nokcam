package com.nokcam.app

import android.content.Context
import android.hardware.Sensor
import android.hardware.SensorEvent
import android.hardware.SensorEventListener
import android.hardware.SensorManager
import android.util.Log

/**
 * Local accelerometer monitor for tamper and impact detection (spec, sec. 5.8).
 * Runs only while armed; data is never sent anywhere, and GPS is not used.
 */
class MotionSensorMonitor(context: Context, private val onTamper: (String, String) -> Unit) {
    private val appContext = context.applicationContext
    private val sensorManager = appContext.getSystemService(Context.SENSOR_SERVICE) as SensorManager
    private val accelerometer: Sensor? = sensorManager.getDefaultSensor(Sensor.TYPE_ACCELEROMETER)
    private var running = false
    private var lastTriggerAt = 0L

    val isAvailable: Boolean get() = accelerometer != null

    private val listener = object : SensorEventListener {
        override fun onSensorChanged(event: SensorEvent) {
            if (event.sensor.type != Sensor.TYPE_ACCELEROMETER) return
            val result = NativeBridge.processMotionSensor(event.values[0], event.values[1], event.values[2])
            if (result in 2..4) {
                val now = System.currentTimeMillis()
                if (now - lastTriggerAt < 10_000L) return
                lastTriggerAt = now
                val id = NativeBridge.takeLastAlertId() ?: return
                val kind = when (result) {
                    3 -> "freefall"
                    4 -> "moved"
                    else -> "impact"
                }
                Log.i("nokcam", "Срабатывание защиты от вскрытия ($kind): $id")
                onTamper(id, kind)
            }
        }

        override fun onAccuracyChanged(sensor: Sensor?, accuracy: Int) = Unit
    }

    @Synchronized
    fun start() {
        if (running || accelerometer == null) return
        sensorManager.registerListener(listener, accelerometer, SensorManager.SENSOR_DELAY_GAME)
        running = true
    }

    @Synchronized
    fun stop() {
        if (!running) return
        sensorManager.unregisterListener(listener)
        running = false
    }
}
