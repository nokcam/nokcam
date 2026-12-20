package com.nokcam.app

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
import android.content.Context
import android.os.Build
import android.util.Base64
import android.util.Log
import org.json.JSONObject
import java.io.ByteArrayOutputStream
import java.nio.ByteBuffer
import java.util.UUID

/**
 * Offline alarm relay over Bluetooth LE without a router or GMS (spec, 3.4).
 * When Wi-Fi fails, nodes forward signed alarm packets with snapshots to the nearest node with internet access.
 */
@SuppressLint("MissingPermission")
object BluetoothRelay {
    private const val TAG = "nokcam"
    val SERVICE_UUID: UUID = UUID.fromString("6e6f6b63-616d-4000-8000-000000000001")
    val WRITE_UUID: UUID = UUID.fromString("6e6f6b63-616d-4000-8000-000000000002")
    val STATUS_UUID: UUID = UUID.fromString("6e6f6b63-616d-4000-8000-000000000003")

    @Volatile private var appContext: Context? = null
    @Volatile private var server: BluetoothGattServer? = null
    @Volatile private var advertising = false
    @Volatile var lastError: String = ""
        private set
    @Volatile var receivedCount: Int = 0
        private set
    private val rxBuffers = java.util.concurrent.ConcurrentHashMap<String, Pair<Int, ByteArrayOutputStream>>()

    fun start(ctx: Context) {
        val app = ctx.applicationContext
        appContext = app
        val mgr = app.getSystemService(Context.BLUETOOTH_SERVICE) as? BluetoothManager
        val adapter = mgr?.adapter
        val enabled = try {
            adapter?.isEnabled == true
        } catch (e: SecurityException) {
            Log.w(TAG, "Нет разрешения на проверку состояния Bluetooth", e)
            false
        }
        if (adapter == null || !enabled) {
            lastError = "Bluetooth выключен"
            return
        }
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
                            if (existing == null || existing.second.size() >= existing.first) {
                                if (value.size >= 4) {
                                    val total = ByteBuffer.wrap(value, 0, 4).int
                                    if (total in 1..131_072) {
                                        rxBuffers[key] = total to ByteArrayOutputStream().apply {
                                            write(value, 4, value.size - 4)
                                        }
                                    }
                                }
                            } else {
                                existing.second.write(value, 0, value.size)
                                if (existing.second.size() >= existing.first) {
                                    val bytes = rxBuffers.remove(key)?.second?.toByteArray()
                                    if (bytes != null) handleIncoming(bytes)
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
                    .addServiceUuid(android.os.ParcelUuid(SERVICE_UUID))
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
    }

    fun stop() {
        try { server?.close() } catch (e: Exception) { Log.w(TAG, "Ошибка закрытия GATT", e) }
        server = null
        advertising = false
        rxBuffers.clear()
    }

    private fun handleIncoming(bytes: ByteArray) {
        val raw = String(bytes, Charsets.UTF_8)
        try {
            val verified = JSONObject(NativeBridge.verifyRelayPacket(raw))
            if (verified.has("error")) {
                Log.w(TAG, "Отклонён Bluetooth-пакет: ${verified.optString("error")}")
                return
            }
            val origin = verified.optString("origin")
            val kind = verified.optString("kind", "motion")
            val b64 = verified.optString("thumb_b64", "")
            if (kind == "hotspot_cfg" && b64.isNotEmpty()) {
                val cfg = JSONObject(String(Base64.decode(b64, Base64.DEFAULT), Charsets.UTF_8))
                appContext?.let { HotspotManager.join(it, cfg) }
                receivedCount++
                return
            }
            var thumbPath = ""
            if (b64.isNotEmpty()) {
                val file = java.io.File(appContext?.cacheDir, "relay_${origin.hashCode()}.jpg")
                file.writeBytes(Base64.decode(b64, Base64.DEFAULT))
                thumbPath = file.absolutePath
            }
            NativeBridge.ingestPeerEvent(origin, kind, thumbPath)
            receivedCount++
            Log.i(TAG, "Принята тревога по Bluetooth от $origin (seq=${verified.optLong("seq")})")
        } catch (e: Exception) {
            Log.w(TAG, "Ошибка обработки Bluetooth-пакета", e)
        }
    }

    /** Sends a signed packet to a known peer MAC address without scanning or location access. */
    fun sendToPeer(ctx: Context, mac: String, packetJson: String, onResult: (Boolean) -> Unit) {
        val app = ctx.applicationContext
        val mgr = app.getSystemService(Context.BLUETOOTH_SERVICE) as? BluetoothManager
        val adapter = mgr?.adapter
        if (adapter == null || !adapter.isEnabled) {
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
                    val len = minOf(mtu - 4, payload.size - offset)
                    val buf = ByteArray(4 + len)
                    ByteBuffer.wrap(buf, 0, 4).putInt(payload.size)
                    System.arraycopy(payload, offset, buf, 4, len)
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
            android.os.Handler(android.os.Looper.getMainLooper()).postDelayed({
                if (!done.get()) {
                    gattRef?.disconnect()
                    finish(false)
                }
            }, 12_000L)
        } catch (e: Exception) {
            Log.w(TAG, "Ошибка отправки по Bluetooth на $mac", e)
            finish(false)
        }
    }

    fun statusJson(): JSONObject = JSONObject()
        .put("ok", true)
        .put("advertising", advertising)
        .put("gattServer", server != null)
        .put("received", receivedCount)
        .put("error", lastError)
}
