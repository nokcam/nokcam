package com.nokcam.app

import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith
import java.net.Inet4Address
import java.net.NetworkInterface

/** Verifies remote console pairing (Console role) via JNI and receiving an event from the hub. */
@RunWith(AndroidJUnit4::class)
class ConsolePairingTest {
    @Test
    fun consolePairsViaJniAndReceivesRemoteEvent() {
        val instrumentation = InstrumentationRegistry.getInstrumentation()
        val ctx = instrumentation.targetContext
        instrumentation.runOnMainSync {
            GuardEngine.init(ctx)
            LanHubServer.start(ctx)
        }

        val offer = JSONObject(NativeBridge.createPairingOffer())
        val code = offer.optString("code")
        assertTrue("Не создан код сопряжения: $offer", code.length == 6)
        val selfIp = localIp()
        val profile = JSONObject().put("role", "Console").put("sdk_int", android.os.Build.VERSION.SDK_INT)
        val paired = JSONObject(
            NativeBridge.acceptPairing(code, "Тестовый пульт", "pk-console-test", selfIp, "", profile.toString()),
        )
        assertTrue("Сопряжение пульта не удалось: $paired", paired.optBoolean("ok"))
        val device = paired.getJSONObject("device")
        assertEquals("Console", device.optString("role"))
        val consoleId = device.optString("id")
        assertTrue(consoleId.startsWith("con-"))
        val successors = JSONObject(NativeBridge.getHubSyncJson()).optJSONArray("successor_order")
        val successorIds = (0 until (successors?.length() ?: 0)).map { successors!!.optString(it) }
        assertTrue("Пульт не должен участвовать в failover камер: $successorIds", !successorIds.contains(consoleId))

        val secret = paired.getJSONObject("ticket").optString("shared_secret")
        SecretStore(ctx).putSecret("hub_shared_secret", secret)
        val event = JSONObject()
            .put("device_id", "cam-test")
            .put("event_seq", 1L)
            .put("kind", "motion")
            .put("thumb_b64", "")
        val pushed = postLocal("/remote/event", event, secret)
        assertTrue("Пульт не принял событие: $pushed", pushed.optBoolean("ok"))
        val state = postLocal("/remote/hub_state", JSONObject(), secret)
        assertTrue("Пульт не получил состояние хаба: $state", state.optBoolean("initialized"))
    }

    private fun postLocal(path: String, body: JSONObject, secret: String): JSONObject {
        val conn = java.net.URL("http://127.0.0.1:${LanHubServer.PORT}$path").openConnection() as java.net.HttpURLConnection
        return try {
            conn.requestMethod = "POST"
            conn.setRequestProperty("X-Nokcam-Token", secret)
            conn.doOutput = true
            conn.outputStream.use { it.write(body.toString().toByteArray(Charsets.UTF_8)) }
            val stream = if (conn.responseCode == 200) conn.inputStream else conn.errorStream
            JSONObject(stream.bufferedReader().use { it.readText() })
        } finally {
            conn.disconnect()
        }
    }

    private fun localIp(): String {
        val ifaces = NetworkInterface.getNetworkInterfaces()
        for (iface in ifaces) {
            for (addr in iface.inetAddresses) {
                if (addr is Inet4Address && !addr.isLoopbackAddress) return addr.hostAddress ?: ""
            }
        }
        return "10.0.2.15"
    }
}
