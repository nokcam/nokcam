package com.nokcam.app

import android.util.Log
import com.jcraft.jsch.ChannelExec
import com.jcraft.jsch.JSch
import com.jcraft.jsch.Session
import org.json.JSONObject
import java.io.ByteArrayOutputStream
import java.security.SecureRandom

/**
 * Installer wizard for the nokcam head node on a self-hosted VPS over SSH (B7).
 * Runs in the user's home directory ~/nokcam without requesting root privileges;
 * rolls back with `docker compose down` if deployment fails.
 */
object SshDeployer {
    private const val TAG = "nokcam"

    private fun openSession(
        host: String,
        port: Int,
        user: String,
        privateKeyPem: String,
        passphrase: String,
        password: String = "",
        pinnedHostKey: String? = null,
        onHostKey: (String) -> Unit = {},
    ): Session {
        val jsch = JSch()
        if (privateKeyPem.isNotBlank()) {
            val passBytes = passphrase.takeIf { it.isNotEmpty() }?.toByteArray(Charsets.UTF_8)
            jsch.addIdentity("nokcam-vps", privateKeyPem.toByteArray(Charsets.UTF_8), null, passBytes)
        }
        val session = jsch.getSession(user, host, port)
        if (privateKeyPem.isBlank() && password.isNotEmpty()) {
            session.setPassword(password)
        }
        // Trust on first use (TOFU): the VPS key fingerprint is stored in the Keystore and verified on subsequent connections.
        val repo = object : com.jcraft.jsch.HostKeyRepository {
            override fun check(host: String?, key: ByteArray?): Int {
                if (host == null || key == null) return com.jcraft.jsch.HostKeyRepository.CHANGED
                val fp = com.jcraft.jsch.HostKey(host, key).getFingerPrint(jsch)
                return if (pinnedHostKey.isNullOrBlank()) {
                    onHostKey(fp)
                    com.jcraft.jsch.HostKeyRepository.OK
                } else if (pinnedHostKey == fp) {
                    com.jcraft.jsch.HostKeyRepository.OK
                } else {
                    com.jcraft.jsch.HostKeyRepository.CHANGED
                }
            }
            override fun getHostKey() = emptyArray<com.jcraft.jsch.HostKey>()
            override fun getHostKey(host: String?, type: String?) = emptyArray<com.jcraft.jsch.HostKey>()
            override fun add(hostkey: com.jcraft.jsch.HostKey?, ui: com.jcraft.jsch.UserInfo?) = Unit
            override fun remove(host: String?, type: String?) = Unit
            override fun remove(host: String?, type: String?, key: ByteArray?) = Unit
            override fun getKnownHostsRepositoryID() = "nokcam-tofu"
        }
        session.setHostKeyRepository(repo)
        session.setConfig("StrictHostKeyChecking", "yes")
        session.setConfig("PreferredAuthentications", if (privateKeyPem.isNotBlank()) "publickey,password" else "password")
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

    /** Checks the SSH key and whether Docker with Compose is installed on the VPS. */
    fun testConnection(
        host: String,
        port: Int,
        user: String,
        privateKeyPem: String,
        passphrase: String = "",
        password: String = "",
        pinnedHostKey: String? = null,
        onHostKey: (String) -> Unit = {},
    ): String {
        var session: Session? = null
        return try {
            session = openSession(host, port, user, privateKeyPem, passphrase, password, pinnedHostKey, onHostKey)
            val (osCode, osOut) = exec(session, "uname -srm")
            if (osCode != 0) return JSONObject().put("ok", false).put("step", "ssh").put("error", osOut).toString()
            val (dockerCode, dockerOut) = exec(session, "docker --version && docker compose version")
            if (dockerCode != 0) {
                // Check whether we can install Docker automatically via the official get.docker.com script.
                val (privCode, privOut) = exec(session, "id -u; command -v sudo || true; . /etc/os-release 2>/dev/null && echo \"\$ID\" || uname -s")
                val lines = privOut.lines().map { it.trim() }.filter { it.isNotEmpty() }
                val isRoot = lines.firstOrNull() == "0"
                val hasSudo = lines.getOrNull(1).orEmpty().endsWith("sudo")
                val canInstall = osOut.startsWith("Linux") && (isRoot || hasSudo)
                return JSONObject().put("ok", false).put("step", "docker")
                    .put("canInstall", canInstall)
                    .put("os", osOut)
                    .put("error", if (canInstall) {
                        "На VPS не найден Docker с плагином Compose — можно установить автоматически одной кнопкой."
                    } else {
                        "На VPS не найден Docker и нет root/sudo для автоматической установки. Установите Docker Engine вручную."
                    }).toString()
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

    /** Installs Docker Engine + Compose via the official get.docker.com script when missing (Amnezia-style). */
    fun installDocker(
        host: String,
        port: Int,
        user: String,
        privateKeyPem: String,
        passphrase: String = "",
        password: String = "",
        pinnedHostKey: String? = null,
    ): String {
        var session: Session? = null
        return try {
            session = openSession(host, port, user, privateKeyPem, passphrase, password, pinnedHostKey)
            val (existingCode, existingOut) = exec(session, "docker --version && docker compose version")
            if (existingCode == 0) {
                return JSONObject().put("ok", true).put("alreadyInstalled", true).put("docker", existingOut).toString()
            }
            val isRoot = exec(session, "id -u").second.trim() == "0"
            val sudo = if (isRoot) "" else if (password.isNotEmpty()) "echo '${password.replace("'", "'\\''")}' | sudo -S" else "sudo -n"
            if (!isRoot && exec(session, "command -v sudo").first != 0) {
                return JSONObject().put("ok", false).put("error", "Для установки Docker нужен root или пользователь с sudo").toString()
            }
            val hasEngine = exec(session, "docker --version").first == 0
            if (!hasEngine) {
                val script = "curl -fsSL https://get.docker.com -o /tmp/get-docker.sh || wget -qO /tmp/get-docker.sh https://get.docker.com"
                val (dlCode, dlOut) = exec(session, script, timeoutMs = 60_000)
                if (dlCode != 0) return JSONObject().put("ok", false).put("error", "Не удалось скачать get.docker.com: $dlOut").toString()
                val (installCode, installOut) = exec(
                    session,
                    "$sudo sh /tmp/get-docker.sh && rm -f /tmp/get-docker.sh && $sudo systemctl enable --now docker",
                    timeoutMs = 420_000,
                )
                if (installCode != 0) {
                    return JSONObject().put("ok", false).put("error", "Ошибка установки Docker: ${installOut.takeLast(600)}").toString()
                }
                if (!isRoot) exec(session, "$sudo usermod -aG docker ${session.userName}", timeoutMs = 15_000)
            }
            // If only the Compose plugin is missing, install the official verified binary without replacing Docker.
            if (exec(session, "docker compose version").first != 0) {
                val arch = if (exec(session, "uname -m").second.trim() == "aarch64") "aarch64" else "x86_64"
                val base = "https://github.com/docker/compose/releases/download/v5.8.1/docker-compose-linux-$arch"
                val installCompose = "$sudo mkdir -p /usr/local/lib/docker/cli-plugins && " +
                    "(curl -fsSL '$base' -o /tmp/docker-compose && curl -fsSL '$base.sha256' -o /tmp/docker-compose.sha256) && " +
                    "(cd /tmp && echo \"\$(cat /tmp/docker-compose.sha256 | awk '{print \$1}')  /tmp/docker-compose\" | sha256sum -c -) && " +
                    "$sudo install -m 0755 /tmp/docker-compose /usr/local/lib/docker/cli-plugins/docker-compose && " +
                    "rm -f /tmp/docker-compose /tmp/docker-compose.sha256"
                val (compCode, compOut) = exec(session, installCompose, timeoutMs = 120_000)
                if (compCode != 0) {
                    return JSONObject().put("ok", false).put("error", "Не удалось установить плагин Docker Compose: ${compOut.takeLast(400)}").toString()
                }
            }
            val dockerCmd = if (isRoot) "docker" else "sudo -n docker"
            val (verifyCode, verifyOut) = exec(session, "$dockerCmd --version && $dockerCmd compose version")
            if (verifyCode != 0) {
                return JSONObject().put("ok", false).put("error", "Docker установлен, но проверка версии не прошла: $verifyOut").toString()
            }
            Log.i(TAG, "Docker успешно установлен на VPS")
            JSONObject().put("ok", true).put("docker", verifyOut).toString()
        } catch (e: Exception) {
            Log.w(TAG, "Ошибка установки Docker: ${e.javaClass.simpleName}: ${e.message}")
            JSONObject().put("ok", false).put("error", "Сбой установки Docker: ${e.message}").toString()
        } finally {
            session?.disconnect()
        }
    }

    /** Deploys the deploy/docker-compose.yml stack on the VPS with rollback on failure. */
    fun deploy(
        host: String,
        port: Int,
        user: String,
        privateKeyPem: String,
        passphrase: String = "",
        password: String = "",
        pinnedHostKey: String? = null,
        tgToken: String = "",
        tgOwnerId: Long = 0L,
        hubSnapshotB64: String = "",
    ): String {
        var session: Session? = null
        var composeStarted = false
        var docker = "docker"
        return try {
            session = openSession(host, port, user, privateKeyPem, passphrase, password, pinnedHostKey)
            val turnSecret = ByteArray(24).also { SecureRandom().nextBytes(it) }.joinToString("") { "%02x".format(it) }
            val relayToken = ByteArray(24).also { SecureRandom().nextBytes(it) }.joinToString("") { "%02x".format(it) }
            val externalIp = host.trim()
            // A freshly added non-root user may not have the docker group in this SSH session yet.
            docker = if (exec(session, "docker compose version").first == 0) "docker" else "sudo -n docker"

            val (cloneCode, cloneOut) = exec(
                session,
                "mkdir -p ~/nokcam && cd ~/nokcam && " +
                    "if [ -d .git ]; then git pull --ff-only; else git clone --depth 1 https://github.com/nokcam/nokcam.git .; fi",
                timeoutMs = 180_000,
            )
            if (cloneCode != 0) {
                return JSONObject().put("ok", false).put("step", "clone").put("error", cloneOut).toString()
            }

            val envContent = "NOKCAM_TURN_USER=nokcam\nNOKCAM_TURN_SECRET=$turnSecret\nNOKCAM_TURN_EXTERNAL_IP=$externalIp\n" +
                "NOKCAM_PUBLIC_HOST=$externalIp\n" +
                "NOKCAM_RELAY_URL=http://$externalIp:3340\nNOKCAM_RELAY_TOKEN=$relayToken\n" +
                "NOKCAM_TG_TOKEN=$tgToken\nNOKCAM_TG_OWNER_ID=$tgOwnerId\nNOKCAM_HUB_IMPORT_B64=$hubSnapshotB64\n"
            val b64Env = android.util.Base64.encodeToString(envContent.toByteArray(Charsets.UTF_8), android.util.Base64.NO_WRAP)
            val (envCode, envOut) = exec(
                session,
                "cd ~/nokcam/deploy && echo '$b64Env' | base64 -d > .env && chmod 600 .env && $docker compose down",
                timeoutMs = 60_000,
            )
            if (envCode != 0) {
                return JSONObject().put("ok", false).put("step", "env").put("error", envOut).toString()
            }

            composeStarted = true
            // Prefer the prebuilt CI image (seconds instead of a 20-minute Rust compile on a small VPS).
            val prebuilt = "cd ~/nokcam/deploy && NOKCAM_SERVER_IMAGE=ghcr.io/nokcam/nokcam/nokcam-server:latest " +
                "$docker compose --profile relay pull nokcam iroh-relay && NOKCAM_SERVER_IMAGE=ghcr.io/nokcam/nokcam/nokcam-server:latest $docker compose --profile relay up -d --no-build"
            val pulled = exec(session, prebuilt, timeoutMs = 180_000)
            val (upCode, upOut) = if (pulled.first == 0) {
                Log.i(TAG, "Использован готовый образ nokcam-server из GHCR")
                pulled
            } else {
                Log.w(TAG, "Готовый образ недоступен — собираем на VPS: ${pulled.second.takeLast(200)}")
                exec(session, "cd ~/nokcam/deploy && $docker compose --profile relay up -d --build", timeoutMs = 1_800_000)
            }
            if (upCode != 0) {
                exec(session, "cd ~/nokcam/deploy && $docker compose down", timeoutMs = 60_000)
                composeStarted = false
                return JSONObject().put("ok", false).put("step", "up")
                    .put("error", "Развёртывание не удалось, выполнен откат: $upOut").toString()
            }

            Thread.sleep(3_000)
            val (healthCode, healthOut) = exec(session, "curl -fsS --max-time 8 http://127.0.0.1:8080/api/status || wget -qO- http://127.0.0.1:8080/api/status")
            if (healthCode != 0 || !healthOut.contains("\"ok\":true")) {
                exec(session, "cd ~/nokcam/deploy && $docker compose down", timeoutMs = 60_000)
                composeStarted = false
                return JSONObject().put("ok", false).put("step", "health")
                    .put("error", "Сервер не ответил на /api/status, выполнен откат: $healthOut").toString()
            }

            Log.i(TAG, "VPS-развёртывание завершено успешно")
            JSONObject().put("ok", true).put("turn_secret", turnSecret).put("status", healthOut).toString()
        } catch (e: Exception) {
            Log.w(TAG, "Ошибка SSH-развёртывания: ${e.javaClass.simpleName}: ${e.message}")
            if (composeStarted && session?.isConnected == true) {
                runCatching { exec(session, "cd ~/nokcam/deploy && $docker compose down", timeoutMs = 30_000) }
            }
            JSONObject().put("ok", false).put("step", "ssh")
                .put("error", "Сбой установки: ${e.message}").toString()
        } finally {
            session?.disconnect()
        }
    }

    /** Server management from the app UI: status, restart, update, reboot or uninstall of nokcam only. */
    fun manage(
        host: String,
        port: Int,
        user: String,
        privateKeyPem: String,
        passphrase: String = "",
        password: String = "",
        pinnedHostKey: String? = null,
        action: String,
        hubSnapshotB64: String = "",
        tgToken: String = "",
        tgOwnerId: Long = 0L,
        purge: Boolean = false,
    ): String {
        var session: Session? = null
        return try {
            session = openSession(host, port, user, privateKeyPem, passphrase, password, pinnedHostKey)
            val docker = if (exec(session, "docker compose version").first == 0) "docker" else "sudo -n docker"
            when (action) {
                "status" -> {
                    val (code, out) = exec(
                        session,
                        "uptime -p; $docker ps --filter name=nokcam --format '{{.Names}}: {{.Status}}'; " +
                            "curl -fsS --max-time 5 http://127.0.0.1:8080/api/status || echo api_offline",
                    )
                    return JSONObject().put("ok", code == 0).put("output", out).toString()
                }
                "restart" -> {
                    val (code, out) = exec(session, "cd ~/nokcam/deploy && $docker compose restart && sleep 3 && curl -fsS --max-time 8 http://127.0.0.1:8080/api/status", timeoutMs = 90_000)
                    return JSONObject().put("ok", code == 0).put("output", out).put("error", if (code == 0) "" else out).toString()
                }
                "update" -> {
                    // Capture the current image ID so we can roll back if the new build fails its health check.
                    val prevImage = exec(session, "docker inspect -f '{{.Image}}' nokcam-server 2>/dev/null || true").second.trim()
                    if (hubSnapshotB64.isNotEmpty()) {
                        // Patch only the updated keys in .env instead of overwriting the file,
                        // so TURN secret, relay token and custom variables stay intact.
                        val patch = "NOKCAM_PUBLIC_HOST=$host\n" +
                            "NOKCAM_TG_TOKEN=$tgToken\nNOKCAM_TG_OWNER_ID=$tgOwnerId\nNOKCAM_HUB_IMPORT_B64=$hubSnapshotB64\n"
                        val b64Patch = android.util.Base64.encodeToString(patch.toByteArray(Charsets.UTF_8), android.util.Base64.NO_WRAP)
                        val patchCmd = "cd ~/nokcam/deploy && cp .env .env.bak-update && " +
                            "echo '$b64Patch' | base64 -d > /tmp/nokcam_update.env && " +
                            "while IFS='=' read -r k v; do [ -z \"\$k\" ] && continue; " +
                            "if grep -q \"^\$k=\" .env; then sed -i \"s|^\$k=.*|\$k=\$v|\" .env; " +
                            "else printf '%s=%s\\n' \"\$k\" \"\$v\" >> .env; fi; done < /tmp/nokcam_update.env && " +
                            "rm -f /tmp/nokcam_update.env && chmod 600 .env"
                        val (envCode, envOut) = exec(session, patchCmd, timeoutMs = 30_000)
                        if (envCode != 0) {
                            return JSONObject().put("ok", false).put("error", "Не удалось обновить конфигурацию: ${envOut.takeLast(200)}").toString()
                        }
                    }
                    val image = "NOKCAM_SERVER_IMAGE=ghcr.io/nokcam/nokcam/nokcam-server:latest"
                    val (code, out) = exec(
                        session,
                        "cd ~/nokcam && git pull --ff-only && cd deploy && " +
                            "$image $docker compose pull nokcam && $image $docker compose up -d --no-build nokcam && " +
                            "sleep 4 && curl -fsS --max-time 8 http://127.0.0.1:8080/api/status",
                        timeoutMs = 240_000,
                    )
                    val healthy = code == 0 && out.contains("\"ok\":true")
                    if (!healthy && prevImage.isNotBlank()) {
                        Log.w(TAG, "Обновление VPS не прошло проверку здоровья — откат на предыдущий образ")
                        exec(
                            session,
                            "cd ~/nokcam/deploy && cp .env.bak-update .env 2>/dev/null; " +
                                "docker tag $prevImage ghcr.io/nokcam/nokcam/nokcam-server:latest && " +
                                "$image $docker compose up -d --force-recreate --no-build nokcam",
                            timeoutMs = 90_000,
                        )
                    }
                    val statusJson = if (healthy) {
                        runCatching { JSONObject(out.trim().substring(out.indexOf("{"))) }.getOrNull()
                    } else null
                    return JSONObject().put("ok", healthy)
                        .put("output", if (healthy) "Обновлено до версии ${statusJson?.optString("version", "0.1")}" else out.takeLast(300))
                        .put("status", statusJson ?: JSONObject())
                        .put("rolled_back", !healthy && prevImage.isNotBlank())
                        .put("error", if (healthy) "" else out.takeLast(400)).toString()
                }
                "relay_on" -> {
                    val (code, out) = exec(
                        session,
                        "cd ~/nokcam/deploy && $docker compose --profile relay up -d --no-build iroh-relay && sleep 2 && $docker ps --filter name=nokcam-iroh-relay --format '{{.Status}}'",
                        timeoutMs = 90_000,
                    )
                    return JSONObject().put("ok", code == 0).put("output", out).put("error", if (code == 0) "" else out.takeLast(300)).toString()
                }
                "relay_off" -> {
                    val (code, out) = exec(
                        session,
                        "cd ~/nokcam/deploy && $docker compose stop iroh-relay",
                        timeoutMs = 45_000,
                    )
                    return JSONObject().put("ok", code == 0).put("output", out).put("error", if (code == 0) "" else out.takeLast(300)).toString()
                }
                "uninstall" -> {
                    // Stops and removes only nokcam containers/network; VPN and other services are untouched.
                    val extra = if (purge) " && $docker volume rm deploy_nokcam-data >/dev/null 2>&1 || true" else ""
                    val (code, out) = exec(session, "cd ~/nokcam/deploy && $docker compose down$extra", timeoutMs = 60_000)
                    return JSONObject().put("ok", code == 0).put("output", out).put("error", if (code == 0) "" else out).toString()
                }
                "reboot" -> {
                    val isRoot = exec(session, "id -u").second.trim() == "0"
                    val sudo = if (isRoot) "" else if (password.isNotEmpty()) "echo '${password.replace("'", "'\\''")}' | sudo -S" else "sudo -n"
                    exec(session, "(sleep 1 && $sudo reboot) >/dev/null 2>&1 &", timeoutMs = 5_000)
                    return JSONObject().put("ok", true).put("output", "rebooting").toString()
                }
                else -> return JSONObject().put("ok", false).put("error", "Неизвестное действие").toString()
            }
        } catch (e: Exception) {
            Log.w(TAG, "Ошибка управления VPS: ${e.javaClass.simpleName}: ${e.message}")
            JSONObject().put("ok", false).put("error", e.message ?: "error").toString()
        } finally {
            session?.disconnect()
        }
    }
}
