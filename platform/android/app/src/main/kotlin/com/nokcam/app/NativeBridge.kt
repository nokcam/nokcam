package com.nokcam.app

/** Bridge to the native nokcam_core library (Rust). */
object NativeBridge {
    init {
        System.loadLibrary("nokcam_core")
    }

    @JvmStatic
    external fun abiVersion(): Int

    @JvmStatic
    external fun initRuntime(rootPath: String, hasFlash: Boolean): Boolean

    @JvmStatic
    external fun homeStateJson(): String

    @JvmStatic
    external fun requestArm(exitDelaySecs: Int): Boolean

    @JvmStatic
    external fun armNow(): Boolean

    @JvmStatic
    external fun cancelArm(): Boolean

    @JvmStatic
    external fun verifyPinAndDisarm(pin: String, hasPin: Boolean): String

    @JvmStatic
    external fun verifyOwnerPin(pin: String, hasPin: Boolean): String

    @JvmStatic
    external fun setConnectionState(online: Boolean, pendingCount: Int)

    @JvmStatic
    external fun evaluateLowBatterySleep(
        hasBattery: Boolean,
        levelPct: Int,
        plugged: Boolean,
        insufficient: Boolean,
        sleeping: Boolean,
    ): Boolean

    /** Feeds a check result into the anti-noise engine; returns a JSON array of decisions. */
    external fun notifyEvaluate(key: String, group: String, ok: Boolean, label: String): String

    /** Classifies an immediate event (tier 1..4) through the engine; returns JSON decisions. */
    external fun notifyEvent(tier: Int, key: String, text: String): String

    /** Sets or clears the owner "never auto-arm" flag on a peer device. */
    external fun setPeerNeverAutoArm(deviceId: String, value: Boolean): Boolean

    @JvmStatic
    external fun configureTamperProfile(profile: Int)

    @JvmStatic
    external fun updateLocalHealth(
        deviceId: String,
        levelPct: Int,
        plugged: Boolean,
        insufficient: Boolean,
        network: String,
        guardArmed: Boolean,
        cameraOk: Boolean,
    ): String

    @JvmStatic
    external fun updateNodeHealth(healthJson: String): Boolean

    @JvmStatic
    external fun recordPeerHealth(peerHealthJson: String): Boolean

    @JvmStatic
    external fun listPeerHealthJson(): String

    @JvmStatic
    external fun autoRankSuccessors(manualHubId: String): String

    @JvmStatic
    external fun setSuccessorOrder(orderJson: String): Boolean

    @JvmStatic
    external fun rankSuccessorCandidates(candidatesJson: String, incumbent: String): String

    @JvmStatic
    external fun pingTelegram(token: String): String

    @JvmStatic
    external fun markFalseAlarm(alertId: String): String

    @JvmStatic
    external fun markAllFalseAlarms(): Int

    @JvmStatic
    external fun undoFalseAlarm(alertId: String): Boolean

    @JvmStatic
    external fun confirmAlert(alertId: String): Boolean

    @JvmStatic
    external fun setSensitivity(percent: Int): Boolean

    @JvmStatic
    external fun setMaskedCells(maskCsv: String): String

    @JvmStatic
    external fun sendTelegramAlert(
        token: String,
        ownerChatId: Long,
        alertId: String,
        caption: String,
        thumbPath: String,
        fullPath: String,
    ): Boolean

    @JvmStatic
    external fun sendTelegramPhoto(token: String, chatId: Long, caption: String, path: String): Boolean

    @JvmStatic
    external fun sendTelegramVideo(token: String, chatId: Long, caption: String, path: String): Boolean

    @JvmStatic
    external fun downloadTelegramVoice(token: String, fileId: String, outDir: String): String?

    @JvmStatic
    external fun setPowerState(json: String)

    @JvmStatic
    external fun createPairingOffer(): String

    @JvmStatic
    external fun profileStateJson(): String

    @JvmStatic
    external fun saveOwnerProfile(displayName: String, email: String): Boolean

    @JvmStatic
    external fun syncProfileSite(defaultName: String, ssid: String, bssid: String, gatewayIp: String, hubIp: String, hubP2p: String): Boolean

    @JvmStatic
    external fun createSite(name: String, systemId: String): String

    @JvmStatic
    external fun renameSite(siteId: String, name: String): Boolean

    @JvmStatic
    external fun deleteSite(siteId: String): Boolean

    @JvmStatic
    external fun setActiveSite(siteId: String): Boolean

    @JvmStatic
    external fun createProfileTicket(hubIp: String, hubP2p: String): String

    @JvmStatic
    external fun parseProfileTicket(token: String): String

    @JvmStatic
    external fun assignUnassigned(deviceId: String, siteId: String, name: String, zone: String): String

    @JvmStatic
    external fun removeUnassigned(deviceId: String): Boolean

    @JvmStatic
    external fun getHubSyncJson(): String

    @JvmStatic
    external fun notePeerGuard(deviceId: String, armed: Boolean, nowMs: Long): Int
    external fun armNowWithReason(reason: String): Boolean
    external fun disarmWithReason(reason: String): Boolean
    external fun noteHubAlive(epoch: Long, nowMs: Long): Boolean

    @JvmStatic
    external fun checkHubFailover(localDeviceId: String, reachableJson: String, nowMs: Long): Boolean

    @JvmStatic
    external fun checkCameraWatchdog(nowMs: Long, timeoutMs: Long): String

    @JvmStatic
    external fun adoptSystemTicket(role: String, systemId: String, sharedSecret: String, epoch: Long, successorJson: String, nowMs: Long): Boolean

    @JvmStatic
    external fun configureP2pRelay(relayUrl: String, relayToken: String): Int

    @JvmStatic
    external fun exportArchiveBatch(limit: Int): String

    @JvmStatic
    external fun updateRemoteSitePeers(systemId: String, peersJson: String, placeName: String, guardArmed: Boolean): Boolean

    @JvmStatic
    external fun movePeerBetweenSites(deviceId: String, fromSiteId: String, toSiteId: String, zone: String): String

    @JvmStatic
    external fun switchActiveSiteHub(siteId: String): String

    @JvmStatic
    external fun activeSitePeersJson(): String

    @JvmStatic
    external fun importProfileSites(sitesJson: String): Boolean

    @JvmStatic
    external fun importHubDevices(peersJson: String): Int

    @JvmStatic
    external fun setZoneGuard(zone: String, armed: Boolean): Boolean

    @JvmStatic
    external fun syncFromHub(localDeviceId: String, fromDeviceId: String, epoch: Long, orderJson: String, nowMs: Long): Boolean

    @JvmStatic
    external fun resumePreviousHub(remoteEpoch: Long, nowMs: Long): Long

    @JvmStatic
    external fun adoptRemoteEpoch(epoch: Long): Boolean

    @JvmStatic
    external fun setLocalModel(model: String, freeStorageMb: Long)

    @JvmStatic
    external fun updatePeerTelemetry(deviceId: String, telemetryJson: String)

    @JvmStatic
    external fun setPeerManualGuard(deviceId: String, armed: Boolean)

    @JvmStatic
    external fun shouldAutoArmPeer(deviceId: String): Boolean

    @JvmStatic
    external fun editTelegramGuardPanel(token: String, chatId: Long, messageId: Long): String

    @JvmStatic
    external fun initP2pContext(appContext: android.content.Context)

    @JvmStatic
    external fun startP2pHub(localPort: Int): String
    @JvmStatic
    external fun startP2pClient(hubAddrJson: String): String

    @JvmStatic
    external fun allowHubRecoveryWindow(durationMs: Long)

    @JvmStatic
    external fun getP2pStatus(): String

    @JvmStatic
    external fun stopP2p()

    @JvmStatic
    external fun stopP2pClient()

    @JvmStatic
    external fun acceptPairing(code: String, name: String, publicKey: String, address: String, p2pAddr: String, profileJson: String): String

    @JvmStatic
    external fun ingestPeerEvent(deviceId: String, kind: String, thumbPath: String): Boolean

    @JvmStatic
    external fun notePeerAddress(deviceId: String, p2pAddr: String): Boolean

    @JvmStatic
    external fun renameDevice(deviceId: String, name: String, zone: String): Boolean

    @JvmStatic
    external fun sealRelayPacket(origin: String, seq: Long, kind: String, thumbB64: String, hop: Int = 0): String

    @JvmStatic
    external fun verifyRelayPacket(raw: String): String

    @JvmStatic
    external fun checkUpdateJson(githubJson: String): String

    @JvmStatic
    external fun getAvailableUpdate(): String

    @JvmStatic
    external fun pollTelegram(token: String, ownerChatId: Long, offset: Long): String

    @JvmStatic
    external fun configureTelegramMenu(token: String): String

    @JvmStatic
    external fun processGrayFrame(data: ByteArray, width: Int, height: Int, localHour: Int): Int

    @JvmStatic
    external fun takeLastAlertId(): String?

    @JvmStatic
    external fun markSnapshot(alertId: String, path: String): Boolean

    @JvmStatic
    external fun markVideo(alertId: String, path: String): Boolean

    @JvmStatic
    external fun testBackupTarget(targetJson: String): String

    @JvmStatic
    external fun addBackupTarget(targetJson: String, testFirst: Boolean): String

    @JvmStatic
    external fun removeBackupTarget(targetId: String): Boolean

    @JvmStatic
    external fun getBackupRecoveryPhrase(targetId: String): String?

    @JvmStatic
    external fun restoreBackupKey(targetId: String, words: String): String

    @JvmStatic
    external fun startOAuthFlow(provider: String, clientId: String, clientSecret: String, redirectUri: String): String

    @JvmStatic
    external fun completeOAuthFlow(name: String, code: String, state: String, encrypt: Boolean): String

    @JvmStatic
    external fun startLiveSession(viewer: String): String

    @JvmStatic
    external fun validateLiveToken(token: String): Boolean

    @JvmStatic
    external fun stopLiveSession(token: String)

    @JvmStatic
    external fun removeDevice(deviceId: String): Boolean

    @JvmStatic
    external fun disarm(): Boolean

    @JvmStatic
    external fun getP2pAddr(): String

    @JvmStatic
    external fun getP2pClientAddr(): String

    @JvmStatic
    external fun getP2pClientStatus(): String

    @JvmStatic
    external fun notifyP2pNetworkChange()

    @JvmStatic
    external fun startPeerTunnel(deviceId: String, peerAddrJson: String): String

    @JvmStatic
    external fun stopPeerTunnel(deviceId: String)

    @JvmStatic
    external fun listBackupTargets(): String

    @JvmStatic
    external fun setBackupPool(targetId: String, poolId: String, spillover: Boolean): Boolean

    @JvmStatic
    external fun checkBackupHealth(): String

    @JvmStatic
    external fun listWebhooks(): String

    @JvmStatic
    external fun addWebhook(name: String, url: String, kind: String, secret: String): String

    @JvmStatic
    external fun removeWebhook(id: String): Boolean

    @JvmStatic
    external fun enqueueWebhooks(title: String, body: String, priority: String): Int

    @JvmStatic
    external fun processWebhooks(maxTasks: Int): String

    @JvmStatic
    external fun processBackupQueue(onWifi: Boolean, maxTasks: Int): String

    @JvmStatic
    external fun updateSettingsJson(json: String): String

    @JvmStatic
    external fun storageInfoJson(): String

    @JvmStatic
    external fun enforceStorageQuota(): String

    @JvmStatic
    external fun telegramAlertMessagesJson(): String

    @JvmStatic
    external fun processSoundLevel(levelDb: Float, localHour: Int): Boolean

    @JvmStatic
    external fun processMotionSensor(x: Float, y: Float, z: Float): Int

    @JvmStatic
    external fun statusJson(): String

    @JvmStatic
    external fun setRecordingState(active: Boolean, startedAtMs: Long)

    @JvmStatic
    external fun setTelegramResolvedIp(ip: String)

    @JvmStatic
    external fun sendTelegramMessage(token: String, chatId: Long, text: String, silent: Boolean): Boolean
    external fun sendTelegramUrlButton(token: String, chatId: Long, text: String, url: String, buttonText: String): Boolean
}
