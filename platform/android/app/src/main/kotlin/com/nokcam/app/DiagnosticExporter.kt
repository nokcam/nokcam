package com.nokcam.app

import android.content.Context
import android.content.Intent
import android.os.Build
import android.util.Log
import androidx.core.content.FileProvider
import java.io.BufferedReader
import java.io.File
import java.io.FileOutputStream
import java.io.InputStreamReader
import java.text.SimpleDateFormat
import java.util.Date
import java.util.Locale
import java.util.zip.ZipEntry
import java.util.zip.ZipOutputStream

/** Secret-free diagnostic bundle for the "Report a bug" button (spec, sec. 5.18). */
object DiagnosticExporter {

    fun share(context: Context) {
        try {
            val dir = File(context.cacheDir, "diag").apply { mkdirs() }
            val stamp = SimpleDateFormat("yyyyMMdd_HHmmss", Locale.US).format(Date())
            val zipFile = File(dir, "nokcam_diag_$stamp.zip")
            val token = context.getSharedPreferences("nokcam", Context.MODE_PRIVATE)
                .getString("last_bot_hint", null)

            ZipOutputStream(FileOutputStream(zipFile)).use { zip ->
                zip.putNextEntry(ZipEntry("device.txt"))
                val info = buildString {
                    appendLine("model=${Build.MANUFACTURER} ${Build.MODEL}")
                    appendLine("os=Android ${Build.VERSION.RELEASE} (SDK ${Build.VERSION.SDK_INT})")
                    appendLine("patch=${Build.VERSION.SECURITY_PATCH}")
                    appendLine("app=${BuildConfig.VERSION_NAME}")
                }
                zip.write(redact(info, token).toByteArray())
                zip.closeEntry()

                zip.putNextEntry(ZipEntry("logcat.txt"))
                val logs = readLogcatTail(300)
                zip.write(redact(logs, token).toByteArray())
                zip.closeEntry()

                // Persistent on-device logs survive reboots and network loss; redact line by line.
                val eventsDir = File(context.filesDir, "events")
                for (name in listOf("diag.jsonl", "diag.jsonl.1", "journal.jsonl", "peer_health.json")) {
                    val file = File(eventsDir, name)
                    if (!file.isFile) continue
                    zip.putNextEntry(ZipEntry(name))
                    file.bufferedReader(Charsets.UTF_8).useLines { lines ->
                        lines.forEach { line -> zip.write((redact(line, token) + "\n").toByteArray(Charsets.UTF_8)) }
                    }
                    zip.closeEntry()
                }
            }

            val uri = FileProvider.getUriForFile(context, "${context.packageName}.files", zipFile)
            val intent = Intent(Intent.ACTION_SEND).apply {
                type = "application/zip"
                putExtra(Intent.EXTRA_STREAM, uri)
                addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
            }
            context.startActivity(Intent.createChooser(intent, "Отправить отчёт nokcam"))
        } catch (e: Exception) {
            Log.e("nokcam", "Не удалось собрать отчёт об ошибке", e)
        }
    }

    private fun readLogcatTail(lines: Int): String {
        return try {
            val process = Runtime.getRuntime().exec(arrayOf("logcat", "-d", "-t", lines.toString()))
            val reader = BufferedReader(InputStreamReader(process.inputStream))
            val out = StringBuilder()
            var line: String?
            while (reader.readLine().also { line = it } != null) {
                if (line!!.contains("nokcam") || line.contains("AndroidRuntime")) {
                    out.appendLine(line)
                }
            }
            out.toString()
        } catch (e: Exception) {
            Log.w("nokcam", "Не удалось прочитать журнал для отчёта", e)
            "logcat unavailable"
        }
    }

    private fun redact(text: String, token: String?): String {
        var out = text
        if (!token.isNullOrBlank()) out = out.replace(token, "[redacted]")
        out = out.replace(Regex("\\b\\d{6,12}:[A-Za-z0-9_-]{30,}\\b"), "[redacted]")
        out = out.replace(Regex("(?i)(pin|token|password|chat_id)[=: ]+\\S+"), "$1=[redacted]")
        out = out.replace(Regex("\\b(?:\\d{1,3}\\.){3}\\d{1,3}(?::\\d+)?\\b"), "[redacted_ip]")
        return out
    }
}
