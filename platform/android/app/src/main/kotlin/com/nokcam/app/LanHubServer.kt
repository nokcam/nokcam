package com.nokcam.app

import android.content.Context
import android.util.Base64
import android.util.Log
import org.json.JSONObject
import java.io.BufferedReader
import java.io.File
import java.io.InputStreamReader
import java.io.OutputStream
import java.net.Inet4Address
import java.net.NetworkInterface
import java.net.ServerSocket
import java.net.Socket
import java.util.concurrent.Executors

/**
 * Локальный сервер «мозга» в домашней Wi-Fi сети (ТЗ, 4.4 и 5.5):
 * принимает сопряжение по одноразовому коду и события от подключённых камер.
 * Наружу роутера не открывается; каждый запрос проверяется по коду или ключу системы.
 */
object LanHubServer {
    const val PORT = 47833
    private val executor = Executors.newCachedThreadPool()
    private var serverSocket: ServerSocket? = null
    @Volatile var sharedSecret: String = ""
        private set
    @Volatile var localIp: String = ""
        private set

    fun start(context: Context) {
        if (serverSocket != null) return
        val app = context.applicationContext
        try {
            localIp = findLocalIpv4()
            val offer = JSONObject(NativeBridge.createPairingOffer() ?: "{}")
            sharedSecret = offer.optString("secret", "")
            val srv = ServerSocket(PORT)
            serverSocket = srv
            Thread {
                Log.i("nokcam", "Локальный сервер «мозга» слушает $localIp:$PORT")
                while (!srv.isClosed) {
                    try {
                        val client = srv.accept()
                        executor.execute { handle(app, client) }
                    } catch (e: Exception) {
                        if (!srv.isClosed) Log.w("nokcam", "Ошибка accept локального сервера", e)
                    }
                }
            }.start()
        } catch (e: Exception) {
            Log.e("nokcam", "Не удалось запустить локальный сервер «мозга»", e)
        }
    }

    fun setSecret(secret: String) {
        sharedSecret = secret
    }

    private fun handle(ctx: Context, socket: Socket) {
        try {
            socket.use { s ->
                s.soTimeout = 5_000
                // Читаем заголовки и тело через один BufferedInputStream: Content-Length
                // задан в байтах, поэтому CharArray/BufferedReader искажал длину UTF-8 тела.
                val input = java.io.BufferedInputStream(s.getInputStream())
                val requestLine = readLineBytes(input) ?: return
                val parts = requestLine.split(" ")
                if (parts.size < 2) return
                val method = parts[0]
                val path = parts[1]
                var contentLength = 0
                var chunked = false
                var token = ""
                while (true) {
                    val line = readLineBytes(input) ?: break
                    if (line.isEmpty()) break
                    val lower = line.lowercase()
                    if (lower.startsWith("content-length:")) contentLength = line.substringAfter(":").trim().toIntOrNull() ?: 0
                    if (lower.startsWith("transfer-encoding:") && lower.contains("chunked")) chunked = true
                    if (lower.startsWith("x-nokcam-token:")) token = line.substringAfter(":").trim()
                }
                val bodyBytes = if (chunked) {
                    readChunkedBytes(input)
                } else {
                    readExactBytes(input, contentLength.coerceAtMost(2_000_000))
                }
                val body = bodyBytes.toString(Charsets.UTF_8)

                when {
                    method == "GET" && path == "/ping" -> {
                        val state = JSONObject(NativeBridge.homeStateJson())
                        respond(s.getOutputStream(), 200, JSONObject().put("ok", true).put("guard", state.optString("guard")))
                    }
                    method == "POST" && path == "/pair" -> {
                        val json = JSONObject(body)
                        val remoteAddr = s.inetAddress?.hostAddress ?: ""
                        val result = JSONObject(
                            NativeBridge.acceptPairing(
                                json.optString("code"),
                                json.optString("name"),
                                json.optString("public_key"),
                                remoteAddr,
                            )
                        )
                        if (result.optBoolean("ok")) {
                            val ticket = result.optJSONObject("ticket")
                            setSecret(ticket?.optString("shared_secret") ?: "")
                            respond(s.getOutputStream(), 200, result)
                        } else {
                            respond(s.getOutputStream(), 403, result)
                        }
                    }
                    method == "POST" && path == "/event" -> {
                        if (sharedSecret.isEmpty() || token != sharedSecret) {
                            respond(s.getOutputStream(), 401, JSONObject().put("ok", false).put("error", "unauthorized"))
                            return
                        }
                        val json = JSONObject(body)
                        val deviceId = json.optString("device_id")
                        val kind = json.optString("kind", "motion")
                        val b64 = json.optString("thumb_b64")
                        var thumbPath = ""
                        if (b64.isNotEmpty()) {
                            val bytes = Base64.decode(b64, Base64.DEFAULT)
                            val file = File(ctx.cacheDir, "peer_${deviceId.hashCode()}.jpg")
                            file.writeBytes(bytes)
                            thumbPath = file.absolutePath
                        }
                        NativeBridge.ingestPeerEvent(deviceId, kind, thumbPath)
                        respond(s.getOutputStream(), 200, JSONObject().put("ok", true))
                    }
                    method == "GET" && path == "/preview" -> {
                        val html = """
                            <!doctype html><html><head><meta charset="utf-8">
                            <style>html,body{margin:0;height:100%;background:#0b0f12;overflow:hidden}
                            img{width:100%;height:100%;object-fit:cover;display:block}</style></head>
                            <body><img src="/preview/stream" alt=""></body></html>
                        """.trimIndent()
                        respondHtml(s.getOutputStream(), 200, html)
                    }
                    method == "GET" && path == "/preview/stream" -> {
                        GuardEngine.setHomePreviewActive(true)
                        streamMjpeg(s, onFinish = { GuardEngine.setHomePreviewActive(false) }) {
                            GuardEngine.isHomePreviewActive()
                        }
                    }
                    method == "GET" && path.startsWith("/live/") -> {
                        val segments = path.removePrefix("/live/").split("/")
                        val liveToken = segments.firstOrNull().orEmpty()
                        if (!NativeBridge.validateLiveToken(liveToken)) {
                            respond(s.getOutputStream(), 403, JSONObject().put("ok", false).put("error", "Сеанс просмотра истёк"))
                        } else if (segments.size == 1) {
                            val html = """
                                <!doctype html><html><head><meta charset="utf-8">
                                <meta name="viewport" content="width=device-width,initial-scale=1">
                                <style>body{margin:0;background:#0b1220;color:#e2e8f0;font-family:sans-serif;display:flex;flex-direction:column;align-items:center;justify-content:center;min-height:100vh}
                                img{width:100%;height:100vh;object-fit:cover;display:block;background:#000}p{position:fixed;bottom:4px;left:0;right:0;text-align:center;font-size:13px;opacity:.75;margin:0}</style></head>
                                <body><img src="/live/$liveToken/stream" alt="live"><p>nokcam · прямой эфир · сеанс до 60 секунд</p></body></html>
                            """.trimIndent()
                            respondHtml(s.getOutputStream(), 200, html)
                        } else if (segments.size == 2 && segments[1] == "stream") {
                            streamLive(s, liveToken)
                        } else {
                            respond(s.getOutputStream(), 404, JSONObject().put("ok", false))
                        }
                    }
                    else -> respond(s.getOutputStream(), 404, JSONObject().put("ok", false))
                }
            }
        } catch (e: Exception) {
            Log.w("nokcam", "Ошибка обработки локального запроса", e)
        }
    }

    private fun readLineBytes(input: java.io.InputStream): String? {
        val out = java.io.ByteArrayOutputStream()
        while (true) {
            val b = input.read()
            if (b < 0) return if (out.size() == 0) null else out.toString(Charsets.UTF_8.name())
            if (b == '\n'.code) return out.toString(Charsets.UTF_8.name())
            if (b != '\r'.code) out.write(b)
        }
    }

    private fun readExactBytes(input: java.io.InputStream, size: Int): ByteArray {
        val out = ByteArray(size)
        var offset = 0
        while (offset < size) {
            val n = input.read(out, offset, size - offset)
            if (n < 0) break
            offset += n
        }
        return if (offset == size) out else out.copyOf(offset)
    }

    private fun readChunkedBytes(input: java.io.InputStream): ByteArray {
        val out = java.io.ByteArrayOutputStream()
        while (true) {
            val sizeLine = readLineBytes(input)?.substringBefore(";")?.trim() ?: break
            val size = sizeLine.toIntOrNull(16) ?: break
            if (size == 0) {
                readLineBytes(input)
                break
            }
            out.write(readExactBytes(input, size))
            readLineBytes(input) // завершающий CRLF чанка
        }
        return out.toByteArray()
    }

    /** MJPEG-поток на время жизни одноразового токена (ТЗ, п. 5.5). */
    private fun streamLive(socket: Socket, token: String) {
        val deadline = System.currentTimeMillis() + 60_000L
        streamMjpeg(
            socket,
            onFinish = {
                NativeBridge.stopLiveSession(token)
                GuardEngine.onLiveSessionChanged(false)
            },
        ) {
            System.currentTimeMillis() < deadline && NativeBridge.validateLiveToken(token)
        }
    }

    private fun streamMjpeg(socket: Socket, onFinish: () -> Unit, shouldContinue: () -> Boolean) {
        val out = socket.getOutputStream()
        try {
            out.write(
                ("HTTP/1.1 200 OK\r\nContent-Type: multipart/x-mixed-replace; boundary=nokcamframe\r\n" +
                    "Cache-Control: no-cache, no-store\r\nCross-Origin-Resource-Policy: cross-origin\r\n" +
                    "Access-Control-Allow-Origin: *\r\nX-Content-Type-Options: nosniff\r\nConnection: close\r\n\r\n").toByteArray(Charsets.UTF_8)
            )
            out.flush()
            var lastSentAt = 0L
            while (shouldContinue()) {
                val frame = GuardEngine.latestLiveFrame()
                if (frame != null && frame.second > lastSentAt) {
                    lastSentAt = frame.second
                    val jpeg = frame.first
                    out.write(
                        ("--nokcamframe\r\nContent-Type: image/jpeg\r\nContent-Length: ${jpeg.size}\r\n\r\n").toByteArray(Charsets.UTF_8)
                    )
                    out.write(jpeg)
                    out.write("\r\n".toByteArray(Charsets.UTF_8))
                    out.flush()
                } else {
                    Thread.sleep(40)
                }
            }
        } catch (e: java.io.IOException) {
            Log.i("nokcam", "MJPEG-поток завершён: ${e.javaClass.simpleName}")
        } finally {
            onFinish()
            if (socket.isClosed.not()) {
                try { socket.close() } catch (_: java.io.IOException) {}
            }
        }
    }

    private fun respondHtml(out: OutputStream, code: Int, html: String) {
        val bytes = html.toByteArray(Charsets.UTF_8)
        val reason = if (code == 200) "OK" else "Error"
        out.write(
            ("HTTP/1.1 $code $reason\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: ${bytes.size}\r\nConnection: close\r\n\r\n").toByteArray(Charsets.UTF_8)
        )
        out.write(bytes)
        out.flush()
    }

    private fun respond(out: OutputStream, code: Int, json: JSONObject) {
        val bytes = json.toString().toByteArray(Charsets.UTF_8)
        val reason = if (code == 200) "OK" else "Error"
        out.write(
            ("HTTP/1.1 $code $reason\r\nContent-Type: application/json; charset=utf-8\r\nContent-Length: ${bytes.size}\r\nConnection: close\r\n\r\n").toByteArray(Charsets.UTF_8)
        )
        out.write(bytes)
        out.flush()
    }

    fun findLocalIpv4(): String {
        return try {
            NetworkInterface.getNetworkInterfaces().toList()
                .flatMap { it.inetAddresses.toList() }
                .firstOrNull { !it.isLoopbackAddress && it is Inet4Address }
                ?.hostAddress ?: "127.0.0.1"
        } catch (e: Exception) {
            "127.0.0.1"
        }
    }
}
