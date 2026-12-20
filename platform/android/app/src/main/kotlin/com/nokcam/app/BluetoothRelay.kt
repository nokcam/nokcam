package com.nokcam.app

import android.Manifest
import android.annotation.SuppressLint
import android.bluetooth.BluetoothDevice
import android.bluetooth.BluetoothGatt
import android.bluetooth.BluetoothGattCallback
import android.bluetooth.BluetoothGattCharacteristic
import android.bluetooth.BluetoothGattServer
import android.bluetooth.BluetoothGattServerCallback
import android.bluetooth.BluetoothGattService
import android.bluetooth.BluetoothManager
import android.bluetooth.BluetoothProfile
import android.bluetooth.le.AdvertiseCallback
import android.bluetooth.le.AdvertiseData
import android.bluetooth.le.AdvertiseSettings
import android.bluetooth.le.ScanCallback
import android.bluetooth.le.ScanFilter
import android.bluetooth.le.ScanResult
import android.bluetooth.le.ScanSettings
import android.content.Context
import android.content.pm.PackageManager
import android.os.Build
import android.os.Handler
import android.os.Looper
import android.os.ParcelUuid
import android.util.Base64
import android.util.Log
import androidx.core.content.ContextCompat
import org.json.JSONObject
import java.io.ByteArrayOutputStream
import java.nio.ByteBuffer
import java.util.UUID
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.atomic.AtomicInteger

/**
 * Offline Bluetooth LE mesh relay without a router or GMS (spec, 3.4).
 * Every node advertises [SERVICE_UUID] and periodically scans for peers. Each node fans out to its
 * top 3 strongest neighbors and forwards signed packets up to 4 hops (corridor relay), deduplicating
 * by `origin:seq`. Wi-Fi hotspot credentials travel inside the signed `hotspot_cfg` payload so
 * neighbors can join the emergency AP without typing passwords or using OS Bluetooth pairing.
 */
@SuppressLint("MissingPermission")
object BluetoothRelay {
    private const val TAG = "nokcam"
    private const val MAX_HOPS = 4
    private const val FAN_OUT = 3
    private const val SCAN_INTERVAL_MS = 60_000L
    private const val SCAN_WINDOW_MS = 12_000L
    private const val PEER_TTL_MS = 3 * 60_000L
    val SERVICE_UUID: UUID = UUID.fromString("6e6f6b63-616d-4000-8000-000000000001")
    val WRITE_UUID: UUID = UUID.fromString("6e6f6b63-616d-4000-8000-000000000002")
    val STATUS_UUID: UUID = UUID.fromString("6e6f6b63-616d-4000-8000-000000000003")

    data class Neighbor(
        val mac: String,
        @Volatile var rssi: Int,
        @Volatile var lastSeenMs: Long,
        @Volatile var deviceId: String = "",
    )

    @Volatile private var appContext: Context? = null
    @Volatile private var server: BluetoothGattServer? = null
    @Volatile private var advertising = false
    @Volatile private var scanning = false
    @Volatile var lastError: String = ""
        private set
    @Volatile var receivedCount: Int = 0
        private set
    @Volatile var relayedCount: Int = 0
        private set

    private val mainHandler = Handler(Looper.getMainLooper())
    private val seqCounter = AtomicInteger((System.currentTimeMillis() % 100_000L).toInt())
    private val neighbors = ConcurrentHashMap<String, Neighbor>()
    private val rxBuffers = ConcurrentHashMap<String, Pair<Int, ByteArrayOutputStream>>()
    private val seenPackets = object : LinkedHashMap<String, Long>(256, 0.75f, true) {
        override fun removeEldestEntry(eldest: MutableMap.MutableEntry<String, Long>?): Boolean = size > 256
    }

    private val stopScanRunnable = Runnable {
        scanning = false
        runCatching {
            val scanner = bluetoothManager(appContext)?.adapter?.bluetoothLeScanner
            scanner?.stopScan(scanCallback)
        }.onFailure { Log.w(TAG, "Ошибка остановки BLE-сканирования", it) }
    }

    private val scanRunnable = object : Runnable {
        override fun run() {
            val ctx = appContext ?: return
            if (!hasBlePermissions(ctx)) return
            if (!isBluetoothEnabled(ctx)) return
            val armed = ctx.getSharedPreferences("nokcam", Context.MODE_PRIVATE).getBoolean("guard_armed", false)
            if (!armed) {
                mainHandler.postDelayed(this, SCAN_INTERVAL_MS)
                return
            }
            try {
                val scanner = bluetoothManager(ctx)?.adapter?.bluetoothLeScanner
                if (scanner != null && !scanning) {
                    val filter = ScanFilter.Builder().setServiceUuid(ParcelUuid(SERVICE_UUID)).build()
                    val settings = ScanSettings.Builder()
                        .setScanMode(ScanSettings.SCAN_MODE_LOW_POWER)
                        .build()
                    scanner.startScan(listOf(filter), settings, scanCallback)
                    scanning = true
                    mainHandler.postDelayed(stopScanRunnable, SCAN_WINDOW_MS)
                }
            } catch (e: SecurityException) {
                Log.w(TAG, "Нет разрешения на BLE-сканирование", e)
            } catch (e: IllegalStateException) {
                Log.w(TAG, "BLE-сканер недоступен: ${e.message}")
            }
            mainHandler.postDelayed(this, SCAN_INTERVAL_MS)
        }
    }

    private val scanCallback = object : ScanCallback() {
        override fun onScanResult(callbackType: Int, result: ScanResult?) {
            val device = result?.device ?: return
            val mac = device.address ?: return
            val now = System.currentTimeMillis()
            val existing = neighbors[mac]
            if (existing == null) {
                neighbors[mac] = Neighbor(mac, result.rssi, now)
                Log.i(TAG, "Обнаружен BLE-сосед nokcam (rssi=${result.rssi})")
                DiagLog.event("ble_peer_found", JSONObject().put("mac_hash", DiagLog.hashIdentifier(mac)).put("rssi", result.rssi))
            } else {
                existing.rssi = result.rssi
                existing.lastSeenMs = now
            }
        }

        override fun onScanFailed(errorCode: Int) {
            scanning = false
            lastError = "Ошибка BLE-сканирования: $errorCode"
            Log.w(TAG, lastError)
        }
    }

    private fun bluetoothManager(ctx: Context?): BluetoothManager? =
        ctx?.getSystemService(Context.BLUETOOTH_SERVICE) as? BluetoothManager

    private fun hasBlePermissions(ctx: Context): Boolean {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.S) return true
        val scan = ContextCompat.checkSelfPermission(ctx, Manifest.permission.BLUETOOTH_SCAN) == PackageManager.PERMISSION_GRANTED
        val connect = ContextCompat.checkSelfPermission(ctx, Manifest.permission.BLUETOOTH_CONNECT) == PackageManager.PERMISSION_GRANTED
        val advertise = ContextCompat.checkSelfPermission(ctx, Manifest.permission.BLUETOOTH_ADVERTISE) == PackageManager.PERMISSION_GRANTED
        return scan && connect && advertise
    }

    private fun isBluetoothEnabled(ctx: Context): Boolean = try {
        bluetoothManager(ctx)?.adapter?.isEnabled == true
    } catch (e: SecurityException) {
        Log.w(TAG, "Нет разрешения на проверку состояния Bluetooth", e)
        false
    }

    fun start(ctx: Context) {
        val app = ctx.applicationContext
        appContext = app
        if (!hasBlePermissions(app)) {
            lastError = "Нет разрешения «Устройства поблизости»"
            Log.w(TAG, lastError)
            return
        }
        if (!isBluetoothEnabled(app)) {
            lastError = "Bluetooth выключен"
            return
        }
        val mgr = bluetoothManager(app)
        val adapter = mgr?.adapter ?: return
        if (server == null) {
            try {
                val gatt = mgr.openGattServer(app, object : BluetoothGattServerCallback() {
                    override fun onCharacteristicWriteRequest(
                        device: BluetoothDevice?,
                        requestId: Int,
                        characteristic: BluetoothGattCharacteristic?,
                        preparedWrite: Boolean,
                        responseNeeded: Boolean,
                        offset: Int,
                        value: ByteArray?,
                    ) {
                        if (characteristic?.uuid == WRITE_UUID && value != null && value.isNotEmpty()) {
                            val key = device?.address ?: "unknown"
                            val existing = rxBuffers[key]
                            if (existing == null) {
                                // First chunk of a message carries the 4-byte total length prefix.
                                if (value.size >= 4) {
                                    val total = ByteBuffer.wrap(value, 0, 4).int
                                    if (total in 1..131_072) {
                                        val buf = ByteArrayOutputStream().apply { write(value, 4, value.size - 4) }
                                        if (buf.size() >= total) {
                                            rxBuffers.remove(key)
                                            handleIncoming(key, buf.toByteArray())
                                        } else {
                                            rxBuffers[key] = total to buf
                                        }
                                    }
                                }
                            } else {
                                // Continuation chunks are raw payload bytes without a length header.
                                existing.second.write(value, 0, value.size)
                                if (existing.second.size() >= existing.first) {
                                    val bytes = rxBuffers.remove(key)?.second?.toByteArray()
                                    if (bytes != null) handleIncoming(key, bytes)
                                }
                            }
                        }
                        if (responseNeeded) {
                            server?.sendResponse(device, requestId, BluetoothGatt.GATT_SUCCESS, 0, null)
                        }
                    }

                    override fun onCharacteristicReadRequest(
                        device: BluetoothDevice?,
                        requestId: Int,
                        offset: Int,
                        characteristic: BluetoothGattCharacteristic?,
                    ) {
                        if (characteristic?.uuid == STATUS_UUID) {
                            val payload = statusJson().toString().toByteArray(Charsets.UTF_8)
                            server?.sendResponse(device, requestId, BluetoothGatt.GATT_SUCCESS, offset, payload)
                        } else {
                            server?.sendResponse(device, requestId, BluetoothGatt.GATT_READ_NOT_PERMITTED, 0, null)
                        }
                    }
                })
                val service = BluetoothGattService(SERVICE_UUID, BluetoothGattService.SERVICE_TYPE_PRIMARY)
                service.addCharacteristic(
                    BluetoothGattCharacteristic(
                        WRITE_UUID,
                        BluetoothGattCharacteristic.PROPERTY_WRITE or BluetoothGattCharacteristic.PROPERTY_WRITE_NO_RESPONSE,
                        BluetoothGattCharacteristic.PERMISSION_WRITE,
                    )
                )
                service.addCharacteristic(
                    BluetoothGattCharacteristic(
                        STATUS_UUID,
                        BluetoothGattCharacteristic.PROPERTY_READ,
                        BluetoothGattCharacteristic.PERMISSION_READ,
                    )
                )
                gatt.addService(service)
                server = gatt
            } catch (e: Exception) {
                lastError = "Ошибка GATT-сервера: ${e.message}"
                Log.w(TAG, lastError, e)
                return
            }
        }
        if (!advertising) {
            try {
                val settings = AdvertiseSettings.Builder()
                    .setAdvertiseMode(AdvertiseSettings.ADVERTISE_MODE_LOW_POWER)
                    .setTxPowerLevel(AdvertiseSettings.ADVERTISE_TX_POWER_MEDIUM)
                    .setConnectable(true)
                    .build()
                val data = AdvertiseData.Builder()
                    .setIncludeDeviceName(false)
                    .addServiceUuid(ParcelUuid(SERVICE_UUID))
                    .build()
                adapter.bluetoothLeAdvertiser?.startAdvertising(settings, data, object : AdvertiseCallback() {
                    override fun onStartSuccess(settingsInEffect: AdvertiseSettings?) {
                        advertising = true
                        lastError = ""
                        Log.i(TAG, "Bluetooth-ретранслятор nokcam активен")
                    }

                    override fun onStartFailure(errorCode: Int) {
                        lastError = "Ошибка BLE-анонса: $errorCode"
                        Log.w(TAG, lastError)
                    }
                }) ?: run { lastError = "BLE-анонс не поддерживается чипом" }
            } catch (e: Exception) {
                lastError = "Ошибка запуска BLE: ${e.message}"
            }
        }
        mainHandler.removeCallbacks(scanRunnable)
        mainHandler.post(scanRunnable)
    }

    fun stop() {
        mainHandler.removeCallbacks(scanRunnable)
        mainHandler.removeCallbacks(stopScanRunnable)
        runCatching {
            if (scanning) bluetoothManager(appContext)?.adapter?.bluetoothLeScanner?.stopScan(scanCallback)
        }.onFailure { Log.w(TAG, "Ошибка остановки сканера при stop()", it) }
        scanning = false
        try { server?.close() } catch (e: Exception) { Log.w(TAG, "Ошибка закрытия GATT", e) }
        server = null
        advertising = false
        rxBuffers.clear()
    }

    /** Top 3 recently seen peers by signal strength, optionally excluding the packet sender. */
    private fun topNeighbors(excludeMac: String? = null, limit: Int = FAN_OUT): List<Neighbor> {
        val now = System.currentTimeMillis()
        return neighbors.values
            .filter { it.mac != excludeMac && now - it.lastSeenMs <= PEER_TTL_MS }
            .sortedByDescending { it.rssi }
            .take(limit)
    }

    /** Seals a locally originated packet (hop=0) and fans it out to the 3 strongest neighbors. */
    fun broadcastLocal(ctx: Context, kind: String, thumbB64: String = "") {
        val prefs = ctx.getSharedPreferences(P2pTransport.PREFS, Context.MODE_PRIVATE)
        val localId = prefs.getString("device_id", "").orEmpty()
        if (localId.isEmpty()) return
        val seq = seqCounter.incrementAndGet().toLong()
        val sealed = NativeBridge.sealRelayPacket(localId, seq, kind, thumbB64, 0)
        if (sealed.contains("\"error\"")) {
            Log.w(TAG, "Не удалось подписать BLE-пакет: $sealed")
            return
        }
        markSeen("$localId:$seq")
        val peers = topNeighbors()
        if (peers.isNotEmpty()) DiagLog.event("ble_broadcast", JSONObject().put("kind", kind).put("peers", peers.size))
        for (peer in peers) {
            sendToPeer(ctx, peer.mac, sealed) { ok ->
                if (!ok) Log.w(TAG, "BLE-отправка соседу ${peer.mac.takeLast(4)} не удалась")
            }
        }
    }

    /** Publishes emergency hotspot credentials so nearby nodes can join the AP automatically. */
    fun broadcastHotspotConfig(ctx: Context, creds: JSONObject) {
        val payload = JSONObject(creds.toString())
            .put("hub_id", ctx.getSharedPreferences(P2pTransport.PREFS, Context.MODE_PRIVATE).getString("device_id", ""))
            .put("epoch", ctx.getSharedPreferences(P2pTransport.PREFS, Context.MODE_PRIVATE).getLong("epoch", 0L))
        val b64 = Base64.encodeToString(payload.toString().toByteArray(Charsets.UTF_8), Base64.NO_WRAP)
        broadcastLocal(ctx, "hotspot_cfg", b64)
    }

    private fun handleIncoming(senderMac: String, bytes: ByteArray) {
        val raw = String(bytes, Charsets.UTF_8)
        try {
            val verified = JSONObject(NativeBridge.verifyRelayPacket(raw))
            if (verified.has("error")) {
                Log.w(TAG, "Отклонён Bluetooth-пакет: ${verified.optString("error")}")
                return
            }
            val origin = verified.optString("origin")
            val seq = verified.optLong("seq")
            val key = "$origin:$seq"
            synchronized(seenPackets) {
                if (seenPackets.containsKey(key)) return
                markSeen(key)
            }
            val hop = verified.optInt("hop", 0)
            neighbors[senderMac]?.let { it.deviceId = origin; it.lastSeenMs = System.currentTimeMillis() }
            val kind = verified.optString("kind", "motion")
            val b64 = verified.optString("thumb_b64", "")
            if (kind == "hotspot_cfg" && b64.isNotEmpty()) {
                val cfg = JSONObject(String(Base64.decode(b64, Base64.DEFAULT), Charsets.UTF_8))
                appContext?.let { HotspotManager.join(it, cfg) }
                receivedCount++
                DiagLog.event("ble_hotspot_cfg", JSONObject().put("origin", origin).put("hop", hop))
            } else if (kind != "heartbeat") {
                var thumbPath = ""
                if (b64.isNotEmpty()) {
                    val file = java.io.File(appContext?.cacheDir, "relay_${origin.hashCode()}.jpg")
                    file.writeBytes(Base64.decode(b64, Base64.DEFAULT))
                    thumbPath = file.absolutePath
                }
                NativeBridge.ingestPeerEvent(origin, kind, thumbPath)
                receivedCount++
                Log.i(TAG, "Принята тревога по Bluetooth от $origin (seq=$seq, hop=$hop)")
                DiagLog.event("ble_packet_rx", JSONObject().put("origin", origin).put("kind", kind).put("hop", hop))
            } else {
                receivedCount++
            }

            // Corridor relay: forward to our other neighbors, keeping origin+seq so duplicates are dropped.
            if (hop < MAX_HOPS) {
                val ctx = appContext ?: return
                val forwarded = NativeBridge.sealRelayPacket(origin, seq, kind, b64, hop + 1)
                if (forwarded.contains("\"error\"")) return
                val nextPeers = topNeighbors(excludeMac = senderMac)
                if (nextPeers.isNotEmpty()) {
                    relayedCount++
                    for (peer in nextPeers) {
                        sendToPeer(ctx, peer.mac, forwarded) { ok ->
                            if (!ok) Log.w(TAG, "BLE-ретрансляция соседу ${peer.mac.takeLast(4)} не удалась")
                        }
                    }
                }
            }
        } catch (e: Exception) {
            Log.w(TAG, "Ошибка обработки Bluetooth-пакета", e)
            DiagLog.error("ble_packet_error", e)
        }
    }

    private fun markSeen(key: String) {
        synchronized(seenPackets) { seenPackets[key] = System.currentTimeMillis() }
    }

    /** Sends a signed packet to a known peer MAC address without OS-level Bluetooth pairing. */
    fun sendToPeer(ctx: Context, mac: String, packetJson: String, onResult: (Boolean) -> Unit) {
        val app = ctx.applicationContext
        val adapter = bluetoothManager(app)?.adapter
        if (adapter == null || !isBluetoothEnabled(app) || !hasBlePermissions(app)) {
            onResult(false)
            return
        }
        val payload = packetJson.toByteArray(Charsets.UTF_8)
        val done = java.util.concurrent.atomic.AtomicBoolean(false)
        val finish: (Boolean) -> Unit = { ok ->
            if (done.compareAndSet(false, true)) onResult(ok)
        }
        try {
            val device = adapter.getRemoteDevice(mac)
            var mtu = 185
            var offset = 0
            var gattRef: BluetoothGatt? = null
            val callback = object : BluetoothGattCallback() {
                override fun onConnectionStateChange(gatt: BluetoothGatt?, status: Int, newState: Int) {
                    if (newState == BluetoothProfile.STATE_CONNECTED) {
                        gatt?.requestMtu(512)
                    } else if (newState == BluetoothProfile.STATE_DISCONNECTED) {
                        gatt?.close()
                        if (!done.get()) finish(false)
                    }
                }

                override fun onMtuChanged(gatt: BluetoothGatt?, newMtu: Int, status: Int) {
                    mtu = (newMtu - 7).coerceIn(20, 500)
                    gatt?.discoverServices()
                }

                override fun onServicesDiscovered(gatt: BluetoothGatt?, status: Int) {
                    val ch = gatt?.getService(SERVICE_UUID)?.getCharacteristic(WRITE_UUID)
                    if (ch == null) {
                        gatt?.disconnect()
                        finish(false)
                        return
                    }
                    writeNext(gatt, ch)
                }

                private fun writeNext(gatt: BluetoothGatt, ch: BluetoothGattCharacteristic) {
                    if (offset >= payload.size) {
                        gatt.disconnect()
                        finish(true)
                        return
                    }
                    val isFirst = offset == 0
                    val headerSize = if (isFirst) 4 else 0
                    val len = minOf(mtu - headerSize, payload.size - offset)
                    val buf = ByteArray(headerSize + len)
                    if (isFirst) ByteBuffer.wrap(buf, 0, 4).putInt(payload.size)
                    System.arraycopy(payload, offset, buf, headerSize, len)
                    offset += len
                    val ok = if (Build.VERSION.SDK_INT >= 33) {
                        gatt.writeCharacteristic(ch, buf, BluetoothGattCharacteristic.WRITE_TYPE_DEFAULT) ==
                            android.bluetooth.BluetoothStatusCodes.SUCCESS
                    } else {
                        @Suppress("DEPRECATION")
                        ch.value = buf
                        @Suppress("DEPRECATION")
                        ch.writeType = BluetoothGattCharacteristic.WRITE_TYPE_DEFAULT
                        @Suppress("DEPRECATION")
                        gatt.writeCharacteristic(ch)
                    }
                    if (!ok) {
                        gatt.disconnect()
                        finish(false)
                    }
                }

                override fun onCharacteristicWrite(gatt: BluetoothGatt?, characteristic: BluetoothGattCharacteristic?, status: Int) {
                    if (status == BluetoothGatt.GATT_SUCCESS && characteristic?.uuid == WRITE_UUID) {
                        writeNext(gatt ?: return, characteristic)
                    } else {
                        gatt?.disconnect()
                        finish(false)
                    }
                }
            }
            gattRef = device.connectGatt(app, false, callback, BluetoothDevice.TRANSPORT_LE)
            mainHandler.postDelayed({
                if (!done.get()) {
                    gattRef?.disconnect()
                    finish(false)
                }
            }, 12_000L)
        } catch (e: Exception) {
            Log.w(TAG, "Ошибка отправки по Bluetooth: ${e.javaClass.simpleName}: ${e.message}")
            finish(false)
        }
    }

    fun statusJson(): JSONObject = JSONObject()
        .put("ok", true)
        .put("advertising", advertising)
        .put("scanning", scanning)
        .put("gattServer", server != null)
        .put("neighbors", topNeighbors().size)
        .put("received", receivedCount)
        .put("relayed", relayedCount)
        .put("error", lastError)
}
