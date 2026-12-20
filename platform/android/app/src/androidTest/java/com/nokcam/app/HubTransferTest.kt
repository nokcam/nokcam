package com.nokcam.app

import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith
import java.io.File
import java.net.HttpURLConnection
import java.net.URL

/** Verifies fencing of a stale hub and hub control transfer with bot token handoff on a single node. */
@RunWith(AndroidJUnit4::class)
class HubTransferTest {

    @Test
    fun staleHubEpochIsFenced() {
        val ctx = InstrumentationRegistry.getInstrumentation().targetContext
        ctx.getSharedPreferences(P2pTransport.PREFS, android.content.Context.MODE_PRIVATE)
            .edit().clear().commit()
        InstrumentationRegistry.getInstrumentation().runOnMainSync { GuardEngine.init(ctx) }
        val root = File(ctx.cacheDir, "hub_transfer_test_root").apply {
            deleteRecursively()
            mkdirs()
        }
        assertTrue(NativeBridge.initRuntime(root.absolutePath, false))
        LanHubServer.start(ctx)
        val secret = "fencing-test-secret"
        LanHubServer.setSecret(secret)
        SecretStore(ctx).putSecret("hub_shared_secret", secret)
        // This node is a camera at epoch 3, and its leader cam-leader is first in the successor order.
        NativeBridge.adoptSystemTicket(
            "Camera", "sys-fence", secret, 3L, "[\"cam-leader\",\"cam-local\"]", System.currentTimeMillis(),
        )
        ctx.getSharedPreferences(P2pTransport.PREFS, android.content.Context.MODE_PRIVATE)
            .edit().putString("device_id", "cam-local").putString("local_role", "Camera").commit()

        val stale = postRaw("/remote/guard", JSONObject().put("armed", true).put("hub_epoch", 2L).put("hub_id", "cam-leader"), secret)
        assertEquals(409, stale.first)
        assertTrue(stale.second.optString("error").contains("fenced"))

        val valid = postRaw("/remote/guard", JSONObject().put("armed", true).put("hub_epoch", 3L).put("hub_id", "cam-leader"), secret)
        assertEquals(200, valid.first)
        assertTrue(valid.second.optBoolean("ok"))
    }

    @Test
    fun transferHubToSwitchesRolesAndHandsOffBotToken() {
        val ctx = InstrumentationRegistry.getInstrumentation().targetContext
        ctx.getSharedPreferences(P2pTransport.PREFS, android.content.Context.MODE_PRIVATE)
            .edit().clear().commit()
        InstrumentationRegistry.getInstrumentation().runOnMainSync { GuardEngine.init(ctx) }
        val root = File(ctx.cacheDir, "hub_transfer_test_root").apply {
            deleteRecursively()
            mkdirs()
        }
        assertTrue(NativeBridge.initRuntime(root.absolutePath, false))
        LanHubServer.start(ctx)
        val hub = P2pTransport.ensureHub(ctx)
        assertTrue(hub.optBoolean("ok"))
        val secret = "transfer-test-secret"
        LanHubServer.setSecret(secret)
        SecretStore(ctx).putToken("test-bot-token")
        ctx.getSharedPreferences("nokcam_tg", android.content.Context.MODE_PRIVATE)
            .edit().putLong("owner_chat_id", 424242L).putLong("update_offset", 77L).commit()

        val offer = JSONObject(NativeBridge.createPairingOffer())
        val pair = LanCameraClient.pair(ctx, "192.0.2.1", offer.optString("code"), "Преемник", hub.optString("addr"))
        assertTrue("Сопряжение преемника не удалось: $pair", pair.optBoolean("ok"))
        val devices = JSONObject(NativeBridge.homeStateJson()).optJSONArray("devices")
        val targetId = devices?.optJSONObject(0)?.optString("id").orEmpty()
        assertTrue(targetId.isNotEmpty())

        val result = GuardEngine.transferHubTo(ctx, targetId)
        assertTrue("Передача управления не удалась: $result", result.optBoolean("ok"))
        assertEquals(2L, result.optLong("epoch"))
        // On a single device both nodes share SharedPreferences, so we check the epoch and token handoff;
        // local_role switching across different nodes is tested on a two-emulator setup.
        Thread.sleep(700)
        val prefs = ctx.getSharedPreferences(P2pTransport.PREFS, android.content.Context.MODE_PRIVATE)
        assertEquals(2L, prefs.getLong("epoch", 0L))
        assertEquals("test-bot-token", SecretStore(ctx).getToken())
        assertEquals(424242L, ctx.getSharedPreferences("nokcam_tg", android.content.Context.MODE_PRIVATE).getLong("owner_chat_id", 0L))
    }

    private fun postRaw(path: String, body: JSONObject, token: String): Pair<Int, JSONObject> {
        val conn = URL("http://127.0.0.1:${LanHubServer.PORT}$path").openConnection() as HttpURLConnection
        return try {
            conn.requestMethod = "POST"
            conn.connectTimeout = 3_000
            conn.readTimeout = 5_000
            conn.doOutput = true
            val bytes = body.toString().toByteArray(Charsets.UTF_8)
            conn.setFixedLengthStreamingMode(bytes.size)
            conn.setRequestProperty("Content-Type", "application/json; charset=utf-8")
            conn.setRequestProperty("X-Nokcam-Token", token)
            conn.outputStream.use { it.write(bytes) }
            val code = conn.responseCode
            val text = (if (code in 200..299) conn.inputStream else conn.errorStream)
                .bufferedReader(Charsets.UTF_8).use { it.readText() }
            code to JSONObject(text)
        } finally {
            conn.disconnect()
        }
    }
}
