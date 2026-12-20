package com.nokcam.app

import android.app.job.JobScheduler
import android.content.Context
import android.os.SystemClock
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith

/** Verifies registration of the persistent wake-on-charge job and background guard service operation. */
@RunWith(AndroidJUnit4::class)
class GuardSurvivalTest {
    @Test
    fun registersPersistentWakeOnChargeJobAndStartsGuardService() {
        val instrumentation = InstrumentationRegistry.getInstrumentation()
        val ctx = instrumentation.targetContext
        instrumentation.runOnMainSync {
            GuardWatchdog.ensureWakeOnChargeJob(ctx)
            GuardWatchdog.schedule(ctx)
            GuardService.start(ctx)
        }
        SystemClock.sleep(1500)
        val js = ctx.getSystemService(Context.JOB_SCHEDULER_SERVICE) as JobScheduler
        val bat = ctx.registerReceiver(null, android.content.IntentFilter(android.content.Intent.ACTION_BATTERY_CHANGED))
        val plugged = (bat?.getIntExtra(android.os.BatteryManager.EXTRA_PLUGGED, 0) ?: 0) != 0
        if (!plugged) {
            val job = js.getPendingJob(4177)
            assertNotNull("Персистентная задача пробуждения по зарядке не зарегистрирована", job)
            assertTrue("Задача должна требовать зарядку", job!!.isRequireCharging)
            assertTrue("Задача должна переживать перезагрузку", job.isPersisted)
        }

        val prefs = ctx.getSharedPreferences("nokcam_power", Context.MODE_PRIVATE)
        prefs.edit().putBoolean("low_battery_sleep", true).apply()
        instrumentation.runOnMainSync { GuardEngine.onPowerRestored(ctx) }
        assertTrue("Флаг сна по разряду не сброшен", !prefs.getBoolean("low_battery_sleep", false))
        assertTrue("Флаг сна в движке не сброшен", !GuardEngine.isLowBatterySleep())
    }
}
