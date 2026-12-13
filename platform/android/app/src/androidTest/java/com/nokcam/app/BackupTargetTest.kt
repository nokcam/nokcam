package com.nokcam.app

import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith
import java.io.BufferedReader
import java.io.InputStreamReader
import java.net.ServerSocket
import java.util.concurrent.ConcurrentHashMap

/** Живая проверка подключения WebDAV-хранилища и копирования ролика из ядра на эмуляторе. */
@RunWith(AndroidJUnit4::class)
class BackupTargetTest {

    @Test
    fun addTargetProbesAndCopiesFinishedVideoToWebDav() {
        val ctx = InstrumentationRegistry.getInstrumentation().targetContext
        val root = java.io.File(ctx.cacheDir, "backup_test_root").apply {
            deleteRecursively()
            mkdirs()
        }
        assertTrue(NativeBridge.initRuntime(root.absolutePath, false))

        val remote = ConcurrentHashMap<String, ByteArray>()
        val server = ServerSocket(0)
        val port = server.localPort
        val expectedAuth = "Basic " + android.util.Base64.encodeToString(
            "cam:pw123".toByteArray(), android.util.Base64.NO_WRAP,
        )
        Thread {
            while (!server.isClosed) {
                val sock = try { server.accept() } catch (_: Exception) { break }
                Thread {
                    try {
                        sock.use { s ->
                            val r = BufferedReader(InputStreamReader(s.getInputStream()))
                            val first = r.readLine() ?: return@Thread
                            val (method, path) = first.split(" ").let { it[0] to it[1] }
                            var auth = ""
                            var len = 0
                            while (true) {
                                val line = r.readLine() ?: break
                                if (line.isEmpty()) break
                                if (line.startsWith("Authorization:", true)) auth = line.substringAfter(":").trim()
                                if (line.startsWith("Content-Length:", true)) len = line.substringAfter(":").trim().toIntOrNull() ?: 0
                            }
                            val body = ByteArray(len)
                            if (len > 0) {
                                // Читаем из того же BufferedReader: он уже мог буферизовать тело.
                                val chars = CharArray(len)
                                var readTotal = 0
                                while (readTotal < len) {
                                    val n = r.read(chars, readTotal, len - readTotal)
                                    if (n < 0) break
                                    readTotal += n
                                }
                                for (i in 0 until readTotal) body[i] = chars[i].code.toByte()
                            }
                            val status = if (auth != expectedAuth) "401 Unauthorized" else when (method) {
                                "MKCOL" -> "201 Created"
                                "PUT" -> { remote[path] = body; "201 Created" }
                                "GET" -> if (remote.containsKey(path)) "200 OK" else "404 Not Found"
                                "DELETE" -> { remote.remove(path); "204 No Content" }
                                else -> "405 Method Not Allowed"
                            }
                            val payload = if (method == "GET") remote[path] ?: byteArrayOf() else byteArrayOf()
                            s.getOutputStream().write(
                                "HTTP/1.1 $status\r\nContent-Length: ${payload.size}\r\nConnection: close\r\n\r\n".toByteArray()
                            )
                            s.getOutputStream().write(payload)
                            s.getOutputStream().flush()
                        }
                    } catch (_: Exception) {
                        // Соединение закрыто клиентом.
                    }
                }.start()
            }
        }.start()

        val targetJson = JSONObject()
            .put("id", "")
            .put("name", "Тестовый NAS")
            .put("config", JSONObject()
                .put("type", "web_dav")
                .put("config", JSONObject()
                    .put("url", "http://127.0.0.1:$port")
                    .put("username", "cam")
                    .put("password", "pw123")
                    .put("root_path", "/nokcam")))
            .put("retention_days", 30)
            .toString()

        val added = JSONObject(NativeBridge.addBackupTarget(targetJson, true))
        assertTrue("Пробная запись/чтение не удалась: $added", added.optBoolean("ok"))
        assertTrue(remote.keys.none { it.contains(".nokcam_probe_") })

        NativeBridge.armNow()
        val clip = java.io.File(root, "videos/клип_эмулятор.mp4")
        clip.parentFile?.mkdirs()
        clip.writeBytes(byteArrayOf(10, 20, 30, 40, 50))
        assertTrue(NativeBridge.markVideo("alert-bk-1", clip.absolutePath))
        assertTrue(JSONObject(NativeBridge.listBackupTargets()).optLong("pending_bytes") > 0L)

        val report = JSONObject(NativeBridge.processBackupQueue(true, 5))
        assertEquals(1, report.optInt("uploaded"))
        assertEquals(0, JSONObject(NativeBridge.listBackupTargets()).optLong("pending_bytes"))
        assertTrue(remote["/nokcam/videos/клип_эмулятор.mp4"]?.contentEquals(byteArrayOf(10, 20, 30, 40, 50)) == true)
        server.close()
    }
}
