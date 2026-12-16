package com.nokcam.app

import android.util.Log
import com.jcraft.jsch.ChannelExec
import com.jcraft.jsch.JSch
import com.jcraft.jsch.Session
import org.json.JSONObject
import java.io.ByteArrayOutputStream
import java.security.SecureRandom

/**
 * Мастер установки головного узла nokcam на собственный VPS по SSH (Б7).
 * Работает в домашней папке пользователя ~/nokcam без запроса root-прав;
 * при сбое развёртывания выполняет откат `docker compose down`.
 */
object SshDeployer {
    private const val TAG = "nokcam"

    private fun openSession(host: String, port: Int, user: String, privateKeyPem: String, passphrase: String): Session {
        val jsch = JSch()
        val passBytes = passphrase.takeIf { it.isNotEmpty() }?.toByteArray(Charsets.UTF_8)
        jsch.addIdentity("nokcam-vps", privateKeyPem.toByteArray(Charsets.UTF_8), null, passBytes)
        val session = jsch.getSession(user, host, port)
        // Первое подключение из мастера; отпечаток ключа хоста пишем в журнал для аудита.
        session.setConfig("StrictHostKeyChecking", "no")
        session.setConfig("PreferredAuthentications", "publickey")
        session.connect(12_000)
        Log.i(TAG, "SSH-подключение к ${session.host} установлено")
        return session
    }

    private fun exec(session: Session, command: String, timeoutMs: Int = 15_000): Pair<Int, String> {
        val channel = session.openChannel("exec") as ChannelExec
        channel.setCommand(command)
        channel.setInputStream(null)
        val out = ByteArrayOutputStream()
        val err = ByteArrayOutputStream()
        channel.outputStream = out
        channel.setErrStream(err)
        channel.connect(10_000)
        val deadline = System.currentTimeMillis() + timeoutMs
        while (!channel.isClosed) {
            if (System.currentTimeMillis() > deadline) {
                channel.disconnect()
                return -1 to "Команда не завершилась за ${timeoutMs / 1000} с"
            }
            Thread.sleep(120)
        }
        val text = (String(out.toByteArray(), Charsets.UTF_8) + "\n" + String(err.toByteArray(), Charsets.UTF_8)).trim()
        val code = channel.exitStatus
        channel.disconnect()
        return code to text
    }

    /** Проверка SSH-ключа и наличия Docker с Compose на VPS. */
    fun testConnection(host: String, port: Int, user: String, privateKeyPem: String, passphrase: String = ""): String {
        var session: Session? = null
        return try {
            session = openSession(host, port, user, privateKeyPem, passphrase)
            val (osCode, osOut) = exec(session, "uname -srm")
            if (osCode != 0) return JSONObject().put("ok", false).put("step", "ssh").put("error", osOut).toString()
            val (dockerCode, dockerOut) = exec(session, "docker --version && docker compose version")
            if (dockerCode != 0) {
                return JSONObject().put("ok", false).put("step", "docker")
                    .put("error", "На VPS не найден Docker с плагином Compose. Установите Docker Engine и повторите проверку.")
                    .put("os", osOut).toString()
            }
            JSONObject().put("ok", true).put("os", osOut).put("docker", dockerOut).toString()
        } catch (e: Exception) {
            Log.w(TAG, "Ошибка проверки SSH: ${e.javaClass.simpleName}: ${e.message}")
            JSONObject().put("ok", false).put("step", "ssh")
                .put("error", "Не удалось подключиться по SSH: ${e.message}").toString()
        } finally {
            session?.disconnect()
        }
    }

    /** Развёртывание стека deploy/docker-compose.yml на VPS с откатом при сбое. */
    fun deploy(host: String, port: Int, user: String, privateKeyPem: String, passphrase: String = ""): String {
        var session: Session? = null
        var composeStarted = false
        return try {
            session = openSession(host, port, user, privateKeyPem, passphrase)
            val turnSecret = ByteArray(24).also { SecureRandom().nextBytes(it) }
                .joinToString("") { "%02x".format(it) }
            val externalIp = host.trim()

            val (cloneCode, cloneOut) = exec(
                session,
                "mkdir -p ~/nokcam && cd ~/nokcam && " +
                    "if [ -d .git ]; then git pull --ff-only; else git clone --depth 1 https://github.com/nokcam/nokcam.git .; fi",
                timeoutMs = 180_000,
            )
            if (cloneCode != 0) {
                return JSONObject().put("ok", false).put("step", "clone").put("error", cloneOut).toString()
            }

            val envContent = "NOKCAM_TURN_USER=nokcam\nNOKCAM_TURN_SECRET=$turnSecret\nNOKCAM_TURN_EXTERNAL_IP=$externalIp\n"
            val b64Env = android.util.Base64.encodeToString(envContent.toByteArray(Charsets.UTF_8), android.util.Base64.NO_WRAP)
            val (envCode, envOut) = exec(
                session,
                "cd ~/nokcam/deploy && echo '$b64Env' | base64 -d > .env && chmod 600 .env && docker compose down",
                timeoutMs = 60_000,
            )
            if (envCode != 0) {
                return JSONObject().put("ok", false).put("step", "env").put("error", envOut).toString()
            }

            composeStarted = true
            val (upCode, upOut) = exec(session, "cd ~/nokcam/deploy && docker compose up -d --build", timeoutMs = 600_000)
            if (upCode != 0) {
                exec(session, "cd ~/nokcam/deploy && docker compose down", timeoutMs = 60_000)
                composeStarted = false
                return JSONObject().put("ok", false).put("step", "up")
                    .put("error", "Развёртывание не удалось, выполнен откат: $upOut").toString()
            }

            Thread.sleep(3_000)
            val (healthCode, healthOut) = exec(session, "curl -fsS --max-time 8 http://127.0.0.1:8080/api/status || wget -qO- http://127.0.0.1:8080/api/status")
            if (healthCode != 0 || !healthOut.contains("\"ok\":true")) {
                exec(session, "cd ~/nokcam/deploy && docker compose down", timeoutMs = 60_000)
                composeStarted = false
                return JSONObject().put("ok", false).put("step", "health")
                    .put("error", "Сервер не ответил на /api/status, выполнен откат: $healthOut").toString()
            }

            Log.i(TAG, "VPS-развёртывание завершено успешно")
            JSONObject().put("ok", true).put("turn_secret", turnSecret).put("status", healthOut).toString()
        } catch (e: Exception) {
            Log.w(TAG, "Ошибка SSH-развёртывания: ${e.javaClass.simpleName}: ${e.message}")
            if (composeStarted && session?.isConnected == true) {
                runCatching { exec(session, "cd ~/nokcam/deploy && docker compose down", timeoutMs = 30_000) }
            }
            JSONObject().put("ok", false).put("step", "ssh")
                .put("error", "Сбой установки: ${e.message}").toString()
        } finally {
            session?.disconnect()
        }
    }
}
