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

/** Супераварийный канал без интернета: исходящие SMS, голосовой звонок и входящие SMS-команды. */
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

    fun hasInternet(ctx: Context): Boolean {
        val cm = ctx.getSystemService(Context.CONNECTIVITY_SERVICE) as ConnectivityManager
        val caps = cm.getNetworkCapabilities(cm.activeNetwork) ?: return false
        return caps.hasCapability(NetworkCapabilities.NET_CAPABILITY_INTERNET)
    }

    /** Отправка аварийного SMS и/или звонка, если функция включена и есть сотовая сеть без интернета. */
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
                    val sms = SmsManager.getDefault()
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
}

/** Принимает команды STATUS / ARM / DISARM <пин> только с доверенных номеров. */
class SmsCommandReceiver : BroadcastReceiver() {
    private val tag = "nokcam"

    override fun onReceive(context: Context, intent: Intent?) {
        if (intent?.action != Telephony.Sms.Intents.SMS_RECEIVED_ACTION) return
        if (ContextCompat.checkSelfPermission(context, Manifest.permission.RECEIVE_SMS) != PackageManager.PERMISSION_GRANTED) return
        val messages = Telephony.Sms.Intents.getMessagesFromIntent(intent) ?: return
        val cfg = EmergencyCellular.readConfig(context)
        if (!cfg.enabled || cfg.trustedNumbers.isEmpty()) return
        for (msg in messages) {
            val sender = msg.originatingAddress ?: continue
            if (cfg.trustedNumbers.none { sender.endsWith(it.takeLast(10)) }) {
                Log.w(tag, "Отклонено SMS от неизвестного номера")
                continue
            }
            val body = msg.messageBody?.trim().orEmpty()
            val parts = body.split(" ", limit = 3)
            if (!parts[0].equals("NOKCAM", ignoreCase = true) || parts.size < 2) continue
            val cmd = parts[1].uppercase()
            val reply = when (cmd) {
                "STATUS" -> {
                    val pwr = GuardEngine.readPowerStatus()
                    val guard = org.json.JSONObject(NativeBridge.homeStateJson()).optString("guard", "off")
                    "nokcam: охрана=$guard, заряд=${pwr.levelPct}%, сеть=${if (EmergencyCellular.hasInternet(context)) "онлайн" else "без интернета"}"
                }
                "ARM" -> {
                    NativeBridge.armNow()
                    context.getSharedPreferences("nokcam", Context.MODE_PRIVATE).edit().putBoolean("guard_armed", true).apply()
                    GuardService.start(context)
                    "nokcam: охрана включена"
                }
                "DISARM" -> {
                    val pin = parts.getOrNull(2).orEmpty()
                    if (pin.length == 4 && SecretStore(context).verifyPin(pin)) {
                        NativeBridge.cancelArm()
                        NativeBridge.disarm()
                        context.getSharedPreferences("nokcam", Context.MODE_PRIVATE).edit().putBoolean("guard_armed", false).apply()
                        "nokcam: охрана снята"
                    } else {
                        "nokcam: неверный PIN"
                    }
                }
                else -> "nokcam: команды STATUS, ARM, DISARM <пин>"
            }
            if (ContextCompat.checkSelfPermission(context, Manifest.permission.SEND_SMS) == PackageManager.PERMISSION_GRANTED) {
                try {
                    SmsManager.getDefault().sendTextMessage(sender, null, reply, null, null)
                } catch (e: Exception) {
                    Log.w(tag, "SMS-01: не удалось ответить на команду: ${e.message}", e)
                }
            }
        }
    }
}
