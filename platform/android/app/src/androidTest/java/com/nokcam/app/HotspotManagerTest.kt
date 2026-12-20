package com.nokcam.app

import android.annotation.SuppressLint
import android.content.Context
import android.net.wifi.WifiManager
import android.os.Build
import android.util.Log
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import org.json.JSONObject
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit

/** Verifies starting the Wi-Fi hotspot via HotspotManager autonomously, without dialogs or user interaction. */
@RunWith(AndroidJUnit4::class)
class HotspotManagerTest {
    private val tag = "HotspotTest"

    @SuppressLint("MissingPermission")
    @Test
    fun startsHotspotWithoutAnyUserInteraction() {
        val ctx = InstrumentationRegistry.getInstrumentation().targetContext
        TestPermissions.grantNearbyWifi(ctx)
        val wifi = ctx.getSystemService(Context.WIFI_SERVICE) as WifiManager
        Log.i(tag, "SDK=${Build.VERSION.SDK_INT}, wifiEnabled=${wifi.isWifiEnabled}")

        val latch = CountDownLatch(1)
        var creds: JSONObject? = null
        HotspotManager.startHosting(ctx, "NOKCAM-TEST", "nokcamtest123", onCredentials = { info ->
            creds = info
            latch.countDown()
        })
        assertTrue("Точка доступа не поднялась за 15 с", latch.await(15, TimeUnit.SECONDS))
        val result = creds
        assertNotNull("Параметры точки доступа не получены", result)
        assertTrue("Пароль точки доступа короче 8 символов", result!!.optString("password").length >= 8)
        Log.i(tag, "PASS HotspotManager ssid=${result.optString("ssid")}")

        var apState = 0
        if (Build.VERSION.SDK_INT < 26) {
            for (i in 0 until 10) {
                apState = WifiManager::class.java.getDeclaredMethod("getWifiApState").invoke(wifi) as Int
                if (apState == 13) break
                Thread.sleep(500)
            }
            assertTrue("Состояние точки доступа Android 7: $apState (ожидалось 13)", apState == 13)
        }
        HotspotManager.stop(ctx)
    }
}
