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

/** Проверка команд мультикамерного контура: охрана, живой поток и защита токеном хаба. */
@RunWith(AndroidJUnit4::class)
class MultiCameraControlTest {

    @Test
    fun remoteGuardAndLiveStreamWorkWithHubSecret() {
        val ctx = InstrumentationRegistry.getInstrumentation().targetContext
        TestPermissions.grantCameraAndMicrophone(ctx)
        val root = File(ctx.cacheDir, "multicam_test_root").apply {
            deleteRecursively()
            mkdirs()
        }
        assertTrue(NativeBridge.initRuntime(root.absolutePath, false))
        androidx.test.platform.app.InstrumentationRegistry.getInstrumentation()
            .runOnMainSync { GuardEngine.init(ctx) }
        LanHubServer.start(ctx)
        Thread.sleep(500)
        val secret = "test-hub-secret"
        LanHubServer.setSecret(secret)

        val unauthorized = postRaw("/remote/guard", JSONObject().put("armed", true), "wrong")
        assertEquals(401, unauthorized.first)

        val armed = postRaw("/remote/guard", JSONObject().put("armed", true), secret)
        assertTrue(armed.second.optBoolean("ok"))
        assertEquals("armed", JSONObject(NativeBridge.homeStateJson()).optString("guard"))

        val live = postRaw("/remote/live", JSONObject(), secret).second
        assertTrue("Сеанс не открыт: $live", live.optBoolean("ok"))
        val token = live.optString("token")
        val conn = URL("http://127.0.0.1:${LanHubServer.PORT}/live/$token/stream")
            .openConnection() as HttpURLConnection
        conn.connectTimeout = 5_000
        conn.readTimeout = 8_000
        assertEquals(200, conn.responseCode)
        assertTrue(conn.contentType.contains("multipart/x-mixed-replace"))
        val buf = ByteArray(4096)
        var total = 0
        var sawJpeg = false
        conn.inputStream.use { inp ->
            while (total < buf.size) {
                val n = inp.read(buf, total, buf.size - total)
                if (n < 0) break
                total += n
                for (i in 0 until total - 2) {
                    if (buf[i] == 0xFF.toByte() && buf[i + 1] == 0xD8.toByte() && buf[i + 2] == 0xFF.toByte()) {
                        sawJpeg = true
                        break
                    }
                }
            }
        }
        conn.disconnect()
        NativeBridge.stopLiveSession(token)
        GuardEngine.onLiveSessionChanged(false)
        assertTrue("В потоке нет JPEG-кадров (прочитано $total байт)", sawJpeg)

        // Проверяем приём удалённого голосового сообщения (0,5 с WAV PCM 8 кГц).
        val wav = buildTestWav()
        val voiceRes = postRaw(
            "/remote/voice",
            JSONObject().put("audio_b64", android.util.Base64.encodeToString(wav, android.util.Base64.NO_WRAP)),
            secret,
        ).second
        assertTrue("Камера не приняла голосовое сообщение: $voiceRes", voiceRes.optBoolean("ok"))

        val disarmed = postRaw("/remote/guard", JSONObject().put("armed", false), secret)
        assertTrue(disarmed.second.optBoolean("ok"))
        assertEquals("off", JSONObject(NativeBridge.homeStateJson()).optString("guard"))
    }

    private fun buildTestWav(): ByteArray {
        val samples = ShortArray(4_000) { i -> (kotlin.math.sin(2 * Math.PI * 440 * i / 8_000) * 8_000).toInt().toShort() }
        val dataSize = samples.size * 2
        val buf = java.nio.ByteBuffer.allocate(44 + dataSize).order(java.nio.ByteOrder.LITTLE_ENDIAN)
        buf.put("RIFF".toByteArray()).putInt(36 + dataSize).put("WAVEfmt ".toByteArray())
            .putInt(16).putShort(1).putShort(1).putInt(8_000).putInt(16_000).putShort(2).putShort(16)
            .put("data".toByteArray()).putInt(dataSize)
        samples.forEach { buf.putShort(it) }
        return buf.array()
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
