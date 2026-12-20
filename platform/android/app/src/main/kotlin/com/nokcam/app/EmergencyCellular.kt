package com.nokcam.app

import android.Manifest
import android.annotation.SuppressLint
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.net.ConnectivityManager
import android.net.NetworkCapabilities
import android.net.Uri
import android.provider.Telephony
import android.telephony.SmsManager
import android.telephony.TelephonyManager
import android.util.Log
import androidx.core.content.ContextCompat

/** Last-resort offline channel: outgoing SMS, voice call, and incoming SMS commands. */
object EmergencyCellular {
    private const val TAG = "nokcam"
    const val RATE_LIMIT_MS = 15 * 60_000L

    data class Config(
        val enabled: Boolean,
        val smsNumbers: List<String>,
        val callNumber: String,
        val trustedNumbers: List<String>,
        val lastSentMs: Long,
    )

    fun readConfig(ctx: Context): Config {
        val p = ctx.getSharedPreferences("nokcam_emergency", Context.MODE_PRIVATE)
        fun parseNumbers(raw: String?) = raw.orEmpty().split(",", ";", " ", "\n").map { it.trim() }.filter { it.length >= 5 }
        return Config(
            enabled = p.getBoolean("enabled", false),
            smsNumbers = parseNumbers(p.getString("sms_numbers", "")),
            callNumber = p.getString("call_number", "").orEmpty().trim(),
            trustedNumbers = parseNumbers(p.getString("trusted_numbers", "")),
            lastSentMs = p.getLong("last_sent_ms", 0L),
        )
    }

    @Suppress("DEPRECATION") // Synchronous network snapshot is required without registering a callback.
    fun hasInternet(ctx: Context): Boolean {
        val cm = ctx.getSystemService(Context.CONNECTIVITY_SERVICE) as ConnectivityManager
        // VALIDATED distinguishes real internet access from a router without WAN or a local hotspot.
        return cm.allNetworks.any { net ->
            cm.getNetworkCapabilities(net)?.hasCapability(NetworkCapabilities.NET_CAPABILITY_VALIDATED) == true
        }
    }

    /** Sends an emergency SMS and/or places a call if the feature is enabled and cellular service is available without internet. */
    @SuppressLint("MissingPermission")
    fun sendEmergencyAlert(ctx: Context, placeName: String, reason: String) {
        val cfg = readConfig(ctx)
        if (!cfg.enabled || hasInternet(ctx)) return
        val now = System.currentTimeMillis()
        if (now - cfg.lastSentMs < RATE_LIMIT_MS) {
            Log.i(TAG, "Аварийное SMS/звонок пропущен по лимиту 15 минут")
            return
        }
        val tm = ctx.getSystemService(Context.TELEPHONY_SERVICE) as TelephonyManager
        if (tm.simState != TelephonyManager.SIM_STATE_READY) {
            Log.w(TAG, "SMS-01: SIM-карта не готова (state=${tm.simState})")
            return
        }
        val text = "nokcam: тревога ($reason) · $placeName"
        var sent = false
        if (cfg.smsNumbers.isNotEmpty()) {
            if (ContextCompat.checkSelfPermission(ctx, Manifest.permission.SEND_SMS) != PackageManager.PERMISSION_GRANTED) {
                Log.w(TAG, "SMS-01: нет разрешения SEND_SMS")
            } else {
                try {
                    val sms = smsManager(ctx)
                    for (number in cfg.smsNumbers) {
                        sms.sendTextMessage(number, null, text, null, null)
                    }
                    sent = true
                    Log.i(TAG, "Аварийное SMS отправлено на ${cfg.smsNumbers.size} номер(а)")
                } catch (e: Exception) {
                    Log.w(TAG, "SMS-01: ошибка отправки SMS: ${e.message}", e)
                }
            }
        }
        if (cfg.callNumber.isNotEmpty()) {
            if (ContextCompat.checkSelfPermission(ctx, Manifest.permission.CALL_PHONE) != PackageManager.PERMISSION_GRANTED) {
                Log.w(TAG, "CALL-01: нет разрешения CALL_PHONE")
            } else {
                try {
                    ctx.startActivity(
                        Intent(Intent.ACTION_CALL, Uri.parse("tel:${cfg.callNumber}"))
                            .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK),
                    )
                    sent = true
                    Log.i(TAG, "Выполнен аварийный звонок")
                } catch (e: Exception) {
                    Log.w(TAG, "CALL-01: не удалось позвонить: ${e.message}", e)
                }
            }
        }
        if (sent) {
            ctx.getSharedPreferences("nokcam_emergency", Context.MODE_PRIVATE)
                .edit().putLong("last_sent_ms", now).apply()
        }
    }

    internal fun smsManager(ctx: Context): SmsManager =
        if (android.os.Build.VERSION.SDK_INT >= 31) {
            ctx.getSystemService(SmsManager::class.java)
        } else {
            @Suppress("DEPRECATION")
            SmsManager.getDefault()
        }

    private fun normalizeNumber(raw: String): String = raw.filter { it.isDigit() }

    /** Returns the reply text for a STATUS / ARM / DISARM <pin> command, or null if the SMS should be ignored. */
    fun handleCommand(ctx: Context, rawSender: String, rawBody: String): String? {
        val cfg = readConfig(ctx)
        if (!cfg.enabled || cfg.trustedNumbers.isEmpty()) return null
        val sender = normalizeNumber(rawSender)
        if (sender.isEmpty()) return null
        val trusted = cfg.trustedNumbers.map { normalizeNumber(it) }.filter { it.isNotEmpty() }
        if (trusted.none { t -> sender.endsWith(t.takeLast(10)) || t.endsWith(sender.takeLast(10)) }) {
            Log.w(TAG, "Отклонено SMS от неизвестного номера")
            return null
        }
        val parts = rawBody.trim().split(" ", limit = 3)
        if (parts.isEmpty() || !parts[0].equals("NOKCAM", ignoreCase = true) || parts.size < 2) return null
        return when (parts[1].uppercase()) {
            "STATUS" -> {
                val pwr = GuardEngine.readPowerStatus()
                val guard = org.json.JSONObject(NativeBridge.homeStateJson()).optString("guard", "off")
                "nokcam: охрана=$guard, заряд=${pwr.levelPct}%, сеть=${if (hasInternet(ctx)) "онлайн" else "без интернета"}"
            }
            "ARM" -> {
                NativeBridge.armNowWithReason("sms_command")
                ctx.getSharedPreferences("nokcam", Context.MODE_PRIVATE).edit().putBoolean("guard_armed", true).apply()
                GuardFlags.setArmed(ctx, true)
                try {
                    GuardService.start(ctx)
                } catch (e: IllegalStateException) {
                    Log.w(TAG, "Фоновый запуск сервиса из SMS отложен системой", e)
                    GuardWatchdog.schedule(ctx)
                } catch (e: SecurityException) {
                    Log.w(TAG, "Нет права на фоновый запуск сервиса из SMS", e)
                    GuardWatchdog.schedule(ctx)
                }
                "nokcam: охрана включена"
            }
            "DISARM" -> {
                val pin = parts.getOrNull(2).orEmpty()
                if (pin.length == 4 && SecretStore(ctx).verifyPin(pin)) {
                    NativeBridge.cancelArm()
                    NativeBridge.disarmWithReason("sms_command")
                    ctx.getSharedPreferences("nokcam", Context.MODE_PRIVATE).edit().putBoolean("guard_armed", false).apply()
                    GuardFlags.setArmed(ctx, false)
                    "nokcam: охрана снята"
                } else {
                    "nokcam: неверный PIN"
                }
            }
            else -> "nokcam: команды STATUS, ARM, DISARM <пин>"
        }
    }
}

/** Accepts STATUS / ARM / DISARM <pin> commands only from trusted numbers. */
class SmsCommandReceiver : BroadcastReceiver() {
    private val tag = "nokcam"

    override fun onReceive(context: Context, intent: Intent?) {
        if (intent?.action != Telephony.Sms.Intents.SMS_RECEIVED_ACTION) return
        if (ContextCompat.checkSelfPermission(context, Manifest.permission.RECEIVE_SMS) != PackageManager.PERMISSION_GRANTED) return
        val messages = Telephony.Sms.Intents.getMessagesFromIntent(intent) ?: return
        for (msg in messages) {
            val sender = msg.originatingAddress ?: continue
            val reply = EmergencyCellular.handleCommand(context, sender, msg.messageBody.orEmpty()) ?: continue
            if (ContextCompat.checkSelfPermission(context, Manifest.permission.SEND_SMS) == PackageManager.PERMISSION_GRANTED) {
                try {
                    EmergencyCellular.smsManager(context).sendTextMessage(sender, null, reply, null, null)
                } catch (e: Exception) {
                    Log.w(tag, "SMS-01: не удалось ответить на команду: ${e.message}", e)
                }
            }
        }
    }
}
