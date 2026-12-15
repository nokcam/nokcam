package com.nokcam.app

import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith
import java.io.File

/** Живая проверка сопряжения, пинга и событий через P2P-туннель на реальном устройстве. */
@RunWith(AndroidJUnit4::class)
class P2pTunnelTest {

    @Test
    fun cameraPairsAndSendsEventsThroughP2pTunnel() {
        val ctx = InstrumentationRegistry.getInstrumentation().targetContext
        // Сбрасываем сохранённое сопряжение прошлых прогонов, чтобы фоновый restoreIfNeeded
        // не пересоздал клиентский туннель на старый адрес «мозга» посреди сопряжения.
        ctx.getSharedPreferences(P2pTransport.PREFS, android.content.Context.MODE_PRIVATE)
            .edit().clear().commit()
        InstrumentationRegistry.getInstrumentation().runOnMainSync { GuardEngine.init(ctx) }
        val root = File(ctx.cacheDir, "p2p_test_root").apply {
            deleteRecursively()
            mkdirs()
        }
        assertTrue(NativeBridge.initRuntime(root.absolutePath, false))
        LanHubServer.start(ctx)

        val hub = P2pTransport.ensureHub(ctx)
        assertTrue("P2P-«мозг» не запустился: ${hub.optString("error")}", hub.optBoolean("ok"))
        val hubAddr = hub.optString("addr")
        assertTrue(hubAddr.isNotBlank())

        // 192.0.2.1 — заведомо недоступный локальный адрес: сопряжение обязано пройти через P2P.
        val offer = JSONObject(NativeBridge.createPairingOffer())
        val pair = LanCameraClient.pair(ctx, "192.0.2.1", offer.optString("code"), "P2P-камера", hubAddr)
        assertTrue(
            "Сопряжение через P2P не удалось: $pair | hub: ${P2pTransport.status()} | client: ${P2pTransport.clientStatus()}",
            pair.optBoolean("ok"),
        )

        val state = JSONObject(NativeBridge.homeStateJson())
        val devices = state.optJSONArray("devices")
        assertEquals(1, devices?.length())
        assertEquals("P2P-камера", devices?.optJSONObject(0)?.optString("name"))

        assertTrue("Пинг через P2P-туннель не прошёл, статус: ${P2pTransport.status()}", LanCameraClient.pingHub(ctx))

        assertTrue(NativeBridge.armNow())
        val thumb = File(ctx.cacheDir, "p2p_thumb.jpg")
        thumb.writeBytes(byteArrayOf(1, 2, 3, 4))
        LanCameraClient.sendEvent(ctx, "motion", thumb)
        var lastKind = ""
        for (attempt in 0 until 40) {
            Thread.sleep(250)
            lastKind = JSONObject(NativeBridge.homeStateJson())
                .optJSONObject("last_event")?.optString("kind").orEmpty()
            if (lastKind.contains(":motion")) break
        }
        assertTrue("Событие через P2P не дошло до ядра: $lastKind", lastKind.contains(":motion"))
        val p2pStatus = P2pTransport.status()
        assertTrue(
            "last_error: $p2pStatus",
            p2pStatus.isNull("last_error") || p2pStatus.optString("last_error").isEmpty(),
        )
    }

    @Test
    fun pingHubRejectsForeignEndpointOnSavedLanIp() {
        val ctx = InstrumentationRegistry.getInstrumentation().targetContext
        // Ветка прямого LAN-пинга выполняется только при активном Wi-Fi на устройстве.
        if (!GuardEngine.isOnWifi(ctx)) return
        ctx.getSharedPreferences(P2pTransport.PREFS, android.content.Context.MODE_PRIVATE)
            .edit().clear().commit()
        InstrumentationRegistry.getInstrumentation().runOnMainSync { GuardEngine.init(ctx) }
        val root = File(ctx.cacheDir, "p2p_test_root").apply {
            deleteRecursively()
            mkdirs()
        }
        assertTrue(NativeBridge.initRuntime(root.absolutePath, false))
        LanHubServer.start(ctx)
        val hub = P2pTransport.ensureHub(ctx)
        assertTrue(hub.optBoolean("ok"))

        // По 127.0.0.1:47833 отвечает локальный тестовый хаб, но с другим endpoint_id.
        val prefs = ctx.getSharedPreferences(P2pTransport.PREFS, android.content.Context.MODE_PRIVATE)
        prefs.edit()
            .putString("hub_ip", "127.0.0.1")
            .putString("hub_endpoint_id", "z6mksn3p7q9w2e4r6t8y1u3i5o7p9a2s4d6f8g1h3j5k7m9n1q3w5e7r9t1y3")
            .commit()
        assertTrue("Чужой endpoint_id на старом IP не должен считаться нашим хабом", !LanCameraClient.pingHub(ctx))
        assertEquals("", prefs.getString("hub_ip", ""))
    }
}
