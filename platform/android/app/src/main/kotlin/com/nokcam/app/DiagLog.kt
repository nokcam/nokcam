package com.nokcam.app

import android.app.ActivityManager
import android.content.Context
import android.os.Build
import android.os.SystemClock
import android.util.Log
import org.json.JSONArray
import org.json.JSONObject
import java.io.BufferedWriter
import java.io.File
import java.io.FileOutputStream
import java.io.OutputStreamWriter
import java.security.MessageDigest
import java.text.SimpleDateFormat
import java.util.Date
import java.util.Locale
import java.util.TimeZone
import java.util.UUID
import java.util.concurrent.Executors

/**
 * Persistent on-device technical log (`filesDir/events/diag.jsonl`).
 *
 * Unlike logcat (a small system ring buffer wiped on reboot), this file survives process kills,
 * network loss and reboots so multi-node incidents can be aligned by UTC timestamp and monotonic uptime.
 * Ring size: 4 MiB active + 4 MiB rotated (`diag.jsonl.1`).
 * Never logs tokens, passwords, chat IDs, raw SSIDs, MACs or IP addresses.
 */
object DiagLog {
    private const val TAG = "nokcam"
    private const val MAX_BYTES = 4L * 1024L * 1024L
    private val lock = Any()
    private val executor = Executors.newSingleThreadExecutor { r ->
        Thread(r, "nokcam-diag").apply { isDaemon = true }
    }
    private val isoFormat = SimpleDateFormat("yyyy-MM-dd'T'HH:mm:ss.SSS'Z'", Locale.US).apply {
        timeZone = TimeZone.getTimeZone("UTC")
    }

    @Volatile private var appContext: Context? = null
    @Volatile private var bootId: String = ""
    @Volatile private var cachedDev: String = ""
    @Volatile private var cachedRole: String = ""
    private val sensitiveKey = Regex(
        "(?i)^(.*(token|password|passwd|secret|passphrase|private_key|api_key|chat_id|bot_hint).*)$",
    )

    fun init(context: Context) {
        val app = context.applicationContext
        if (appContext != null) return
        synchronized(lock) {
            if (appContext != null) return
            appContext = app
            bootId = UUID.randomUUID().toString().replace("-", "").take(8)
            val prefs = app.getSharedPreferences(P2pTransport.PREFS, Context.MODE_PRIVATE)
            cachedDev = prefs.getString("device_id", "").orEmpty()
            cachedRole = prefs.getString("local_role", "Hub").orEmpty()
        }
        installCrashHandler()
        val am = app.getSystemService(Context.ACTIVITY_SERVICE) as ActivityManager
        event(
            "boot",
            JSONObject()
                .put("model", "${Build.MANUFACTURER} ${Build.MODEL}")
                .put("sdk", Build.VERSION.SDK_INT)
                .put("os", Build.VERSION.RELEASE)
                .put("ver", BuildConfig.VERSION_NAME)
                .put("low_ram", am.isLowRamDevice),
        )
    }

    /** Schedules a JSONL entry on the background writer thread (never blocks UI or JavaBridge). */
    fun event(name: String, data: JSONObject = JSONObject()) {
        if (appContext == null) return
        executor.execute {
            try {
                writeLine(name, data)
            } catch (e: Exception) {
                Log.w(TAG, "DiagLog: не удалось записать событие $name: ${e.message}")
            }
        }
    }

    fun error(name: String, e: Throwable, extra: JSONObject = JSONObject()) {
        event(
            name,
            extra.put("err_class", e.javaClass.simpleName)
                .put("err_msg", sanitizeValue(e.message ?: "")),
        )
    }

    /** Captures Java stack traces of active worker threads so runaway CPU loops can be identified from diag.jsonl. */
    fun dumpThreadStacks(reason: String) {
        if (appContext == null) return
        executor.execute {
            try {
                val traces = Thread.getAllStackTraces()
                val arr = JSONArray()
                for ((thread, stack) in traces.entries.sortedByDescending { it.key.isAlive }) {
                    if (arr.length() >= 48) break
                    if (!thread.isAlive || thread.isDaemon && thread.name.startsWith("Finalizer")) continue
                    val frames = stack.take(8).joinToString("\n") { "  at $it" }
                    arr.put(
                        JSONObject()
                            .put("name", thread.name)
                            .put("state", thread.state.name)
                            .put("stack", frames),
                    )
                }
                writeLine("thread_dump", JSONObject().put("reason", reason).put("threads", arr))
            } catch (e: Exception) {
                Log.w(TAG, "DiagLog: не удалось снять стеки потоков: ${e.message}")
            }
        }
    }

    private fun installCrashHandler() {
        val previous = Thread.getDefaultUncaughtExceptionHandler()
        Thread.setDefaultUncaughtExceptionHandler { thread, throwable ->
            try {
                // Write synchronously: the process is about to die and the executor would never run.
                val trace = throwable.stackTrace.take(12).joinToString("\n") { "  at $it" }
                writeLine(
                    "crash",
                    JSONObject()
                        .put("thread", thread.name)
                        .put("err_class", throwable.javaClass.name)
                        .put("err_msg", sanitizeValue(throwable.message ?: ""))
                        .put("trace", sanitizeValue(trace)),
                )
            } catch (e: Exception) {
                Log.e(TAG, "DiagLog: не удалось записать crash перед завершением", e)
            } finally {
                previous?.uncaughtException(thread, throwable)
            }
        }
    }

    private fun writeLine(name: String, data: JSONObject) {
        val ctx = appContext ?: return
        val prefs = ctx.getSharedPreferences(P2pTransport.PREFS, Context.MODE_PRIVATE)
        val dev = prefs.getString("device_id", cachedDev).orEmpty()
        val role = prefs.getString("local_role", cachedRole).orEmpty()
        cachedDev = dev
        cachedRole = role
        val epoch = prefs.getLong("epoch", 0L)
        val now = System.currentTimeMillis()
        val entry = JSONObject()
            .put("ts", synchronized(isoFormat) { isoFormat.format(Date(now)) })
            .put("wall_ms", now)
            .put("mono_ms", SystemClock.elapsedRealtime())
            .put("boot", bootId)
            .put("ver", BuildConfig.VERSION_NAME)
            .put("dev", dev)
            .put("role", role)
            .put("epoch", epoch)
            .put("event", name)
            .put("data", sanitizeJson(data))
        val line = entry.toString() + "\n"
        synchronized(lock) {
            val file = diagFile(ctx)
            file.parentFile?.mkdirs()
            if (file.length() > MAX_BYTES) {
                val rotated = File(file.parentFile, "diag.jsonl.1")
                if (rotated.exists()) rotated.delete()
                if (!file.renameTo(rotated)) {
                    Log.w(TAG, "DiagLog: не удалось ротировать diag.jsonl")
                }
            }
            FileOutputStream(file, true).use { fos ->
                BufferedWriter(OutputStreamWriter(fos, Charsets.UTF_8)).use { it.write(line) }
            }
        }
    }

    fun diagFile(ctx: Context): File = File(ctx.filesDir, "events/diag.jsonl")

    /** Hashes network identifiers (SSID/BSSID/IP) so we can detect a change without storing the value. */
    fun hashIdentifier(raw: String): String {
        if (raw.isBlank()) return ""
        val digest = MessageDigest.getInstance("SHA-256").digest(raw.toByteArray(Charsets.UTF_8))
        return digest.joinToString("") { "%02x".format(it) }.take(8)
    }

    private fun sanitizeValue(raw: String): String {
        var out = raw
        out = out.replace(Regex("\\b\\d{6,12}:[A-Za-z0-9_-]{30,}\\b"), "[redacted_token]")
        out = out.replace(Regex("(?i)(token|password|passwd|secret)=[^\\s,;]+"), "$1=[redacted]")
        out = out.replace(Regex("(?i)https?://\\S+"), "[redacted_url]")
        out = out.replace(Regex("\\b(?:\\d{1,3}\\.){3}\\d{1,3}(?::\\d+)?\\b"), "[redacted_ip]")
        out = out.replace(Regex("\\b(?:[0-9A-Fa-f]{2}:){5}[0-9A-Fa-f]{2}\\b"), "[redacted_mac]")
        return out.take(2_000)
    }

    private fun sanitizeJson(obj: JSONObject): JSONObject {
        val out = JSONObject()
        val keys = obj.keys()
        while (keys.hasNext()) {
            val key = keys.next()
            val value = obj.opt(key) ?: continue
            out.put(key, sanitizeField(key, value))
        }
        return out
    }

    private fun sanitizeField(key: String, value: Any): Any {
        if (sensitiveKey.matches(key)) return "[redacted]"
        return when (value) {
            is String -> {
                if (key.equals("ssid", ignoreCase = true) || key.equals("ip", ignoreCase = true)) {
                    hashIdentifier(value)
                } else {
                    sanitizeValue(value)
                }
            }
            is JSONObject -> sanitizeJson(value)
            is JSONArray -> JSONArray((0 until value.length()).map { sanitizeField(key, value.opt(it) ?: "") })
            else -> value
        }
    }
}
