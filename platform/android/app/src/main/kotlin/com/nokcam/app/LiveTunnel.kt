package com.nokcam.app

import android.util.Log
import com.jcraft.jsch.ChannelShell
import com.jcraft.jsch.JSch
import com.jcraft.jsch.Session
import java.io.ByteArrayOutputStream

/**
 * Временный публичный HTTPS-туннель для живого просмотра по ссылке из Telegram (Б17).
 * Поднимается только по явному запросу владельца, без аккаунта и регистрации (Pinggy / localhost.run),
 * автоматически закрывается через 5 минут. Видеопоток идёт с головного устройства, сервис лишь проксирует байты.
 */
object LiveTunnel {
    private const val TAG = "nokcam"
    private const val DEFAULT_TTL_MS = 5 * 60_000L

    @Volatile private var session: Session? = null
    @Volatile private var expiresAtMs = 0L

    fun isActive(): Boolean =
        session?.isConnected == true && System.currentTimeMillis() < expiresAtMs

    /** Открывает туннель к локальному HTTP-серверу хаба и возвращает публичный HTTPS-адрес. */
    @Synchronized
    fun start(localPort: Int, ttlMs: Long = DEFAULT_TTL_MS): String? {
        stop()
        val endpoints = listOf(
            Endpoint("a.pinggy.io", 443, "nokcam", dynamicPort = true),
            Endpoint("localhost.run", 22, "nokey", dynamicPort = false),
        )
        for (ep in endpoints) {
            val url = tryOpen(ep, localPort, ttlMs)
            if (url != null) return url
        }
        return null
    }

    @Synchronized
    fun stop() {
        runCatching { session?.disconnect() }
        session = null
        expiresAtMs = 0L
    }

    private data class Endpoint(
        val host: String,
        val port: Int,
        val user: String,
        val dynamicPort: Boolean,
    )

    private fun tryOpen(ep: Endpoint, localPort: Int, ttlMs: Long): String? {
        var ssh: Session? = null
        return try {
            val jsch = JSch()
            val s = jsch.getSession(ep.user, ep.host, ep.port)
            ssh = s
            s.setPassword("")
            s.setConfig("StrictHostKeyChecking", "no")
            s.setConfig("PreferredAuthentications", "none,password")
            s.setTimeout(12_000)
            s.connect(12_000)

            if (ep.dynamicPort) {
                s.setPortForwardingR(0, "127.0.0.1", localPort)
            } else {
                s.setPortForwardingR("127.0.0.1", 80, "127.0.0.1", localPort)
            }

            val channel = s.openChannel("shell") as ChannelShell
            channel.setPty(false)
            val output = ByteArrayOutputStream()
            channel.outputStream = output
            channel.connect(8_000)

            val urlRegex = Regex("https://[a-zA-Z0-9.-]+\\.(?:pinggy\\.(?:link|io|net)|pinggy-free\\.link|lhr\\.life)")
            val deadline = System.currentTimeMillis() + 12_000
            var found: String? = null
            while (System.currentTimeMillis() < deadline && s.isConnected) {
                val rawBanner = output.toString(Charsets.UTF_8.name())
                val match = urlRegex.findAll(rawBanner).firstOrNull { m ->
                    !m.value.contains("dashboard.pinggy") && !m.value.endsWith(".pinggy.io")
                }
                if (match != null) {
                    found = match.value
                    break
                }
                Thread.sleep(200)
            }
            if (found == null) {
                Log.i(TAG, "Баннер туннеля ${ep.host}: ${output.toString(Charsets.UTF_8.name()).replace("\r", " ").replace("\n", " | ").take(1500)}")
                s.disconnect()
                Log.w(TAG, "Туннель ${ep.host} не выдал адрес за 12 с")
                return null
            }

            session = s
            expiresAtMs = System.currentTimeMillis() + ttlMs
            Thread {
                Thread.sleep(ttlMs)
                stop()
                Log.i(TAG, "Временный туннель живого просмотра закрыт по таймауту")
            }.start()
            Log.i(TAG, "Живой HTTPS-туннель открыт через ${ep.host}")
            found
        } catch (e: Exception) {
            runCatching { ssh?.disconnect() }
            Log.w(TAG, "Туннель ${ep.host} недоступен: ${e.message}")
            null
        }
    }
}
