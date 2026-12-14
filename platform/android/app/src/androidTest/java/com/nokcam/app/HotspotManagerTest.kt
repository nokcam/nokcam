package com.nokcam.app

import android.annotation.SuppressLint
import android.content.Context
import android.net.wifi.WifiConfiguration
import android.net.wifi.WifiManager
import android.os.Build
import android.util.Log
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith
import java.net.NetworkInterface
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit

/** Проверяет автономное включение точки доступа без диалогов и участия пользователя. */
@RunWith(AndroidJUnit4::class)
class HotspotManagerTest {
    private val tag = "HotspotTest"

    @SuppressLint("MissingPermission")
    @Test
    fun startsHotspotWithoutAnyUserInteraction() {
        val ctx = InstrumentationRegistry.getInstrumentation().targetContext
        val wifi = ctx.getSystemService(Context.WIFI_SERVICE) as WifiManager
        Log.i(tag, "SDK=${Build.VERSION.SDK_INT}, wifiEnabled=${wifi.isWifiEnabled}")

        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
            val latch = CountDownLatch(1)
            var ssid: String? = null
            var failure = -1
            val callback = object : WifiManager.LocalOnlyHotspotCallback() {
                override fun onStarted(reservation: WifiManager.LocalOnlyHotspotReservation) {
                    ssid = reservation.softApConfiguration.ssid
                    reservation.close()
                    latch.countDown()
                }

                override fun onFailed(reason: Int) {
                    failure = reason
                    latch.countDown()
                }

                override fun onStopped() {
                    Log.i(tag, "LocalOnlyHotspot stopped")
                }
            }
            wifi.startLocalOnlyHotspot(callback, android.os.Handler(android.os.Looper.getMainLooper()))
            assertTrue("Точка доступа не поднялась за 15 с (failure=$failure)", latch.await(15, TimeUnit.SECONDS))
            assertNotNull("SSID точки доступа пуст", ssid)
            Log.i(tag, "PASS LocalOnlyHotspot ssid=$ssid")
        } else {
            val config = WifiConfiguration().apply {
                SSID = "\"NOKCAM-TEST\""
                preSharedKey = "\"nokcamtest123\""
                allowedKeyManagement.set(WifiConfiguration.KeyMgmt.WPA_PSK)
            }
            val method = WifiManager::class.java.getDeclaredMethod(
                "setWifiApEnabled",
                WifiConfiguration::class.java,
                Boolean::class.javaPrimitiveType,
            )
            method.isAccessible = true
            val accepted = method.invoke(wifi, config, true) as Boolean
            Log.i(tag, "setWifiApEnabled accepted=$accepted")

            var apState = 0
            for (i in 0 until 15) {
                apState = WifiManager::class.java.getDeclaredMethod("getWifiApState")
                    .invoke(wifi) as Int
                if (apState == 13) break // WIFI_AP_STATE_ENABLED
                Thread.sleep(1000)
            }
            val apIp = findHotspotIp()
            Log.i(tag, "Hotspot apState=$apState interfaceIp=$apIp")
            assertTrue("setWifiApEnabled вернул false или состояние AP=$apState (ожидалось 13)", accepted && apState == 13)
        }
    }

    private fun findHotspotIp(): String? {
        val interfaces = NetworkInterface.getNetworkInterfaces() ?: return null
        for (iface in interfaces) {
            if (!iface.isUp || iface.isLoopback) continue
            for (addr in iface.inetAddresses) {
                val host = addr.hostAddress ?: continue
                if (host.startsWith("192.168.43.") || host.startsWith("192.168.49.") || host.startsWith("192.168.44.")) {
                    return "${iface.name}:$host"
                }
            }
        }
        return null
    }
}
