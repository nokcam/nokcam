package com.nokcam.app

import android.content.Context
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith

@RunWith(AndroidJUnit4::class)
class DiagLogTest {

    @Test
    fun diagLogWritesJsonlAndRedactsSecretsAndNetworkIdentifiers() {
        val ctx: Context = InstrumentationRegistry.getInstrumentation().targetContext
        DiagLog.init(ctx)
        val file = DiagLog.diagFile(ctx)
        if (file.exists()) file.delete()

        val fakeToken = "123456789:AAExampleSecretTokenValue1234567890"
        DiagLog.event(
            "self_test",
            JSONObject()
                .put("bot_token", fakeToken)
                .put("ssid", "SecretHomeWifi")
                .put("ip", "192.168.50.77")
                .put("detail", "connect http://192.168.50.77:8080/ping token=$fakeToken")
                .put("endpoint", "peer 192.168.50.77 unreachable"),
        )
        // Wait for the single-thread executor to flush the line.
        Thread.sleep(800)

        assertTrue("diag.jsonl must be created", file.isFile)
        val lines = file.readLines(Charsets.UTF_8).filter { it.contains("\"self_test\"") }
        assertFalse("self_test line must be written", lines.isEmpty())
        val raw = lines.last()
        assertFalse("bot token must not leak", raw.contains(fakeToken))
        assertFalse("ssid must not leak", raw.contains("SecretHomeWifi"))
        assertFalse("ip must not leak", raw.contains("192.168.50.77"))

        val entry = JSONObject(raw)
        assertEquals("self_test", entry.getString("event"))
        assertTrue(entry.has("mono_ms"))
        assertTrue(entry.has("boot"))
        val data = entry.getJSONObject("data")
        assertEquals("[redacted]", data.getString("bot_token"))
        assertEquals(8, data.getString("ssid").length)
        assertEquals(8, data.getString("ip").length)
        assertTrue(data.getString("detail").contains("[redacted_url]"))
        assertTrue(data.getString("endpoint").contains("[redacted_ip]"))
    }
}
