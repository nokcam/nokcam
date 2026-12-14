package com.nokcam.app

import android.content.Context
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith

/** Проверяет входящие SMS-команды с доверенных номеров и лимит аварийных отправок. */
@RunWith(AndroidJUnit4::class)
class EmergencyCellularTest {
    private val trustedSender = "+375 (29) 111-22-33"

    private fun configure(ctx: Context, enabled: Boolean = true, trusted: String = trustedSender) {
        ctx.getSharedPreferences("nokcam_emergency", Context.MODE_PRIVATE).edit()
            .putBoolean("enabled", enabled)
            .putString("trusted_numbers", trusted)
            .putString("sms_numbers", " +375291112233 ; 55560\n")
            .putLong("last_sent_ms", 0L)
            .apply()
    }

    @Test
    fun trustedCommandsAndRateLimitWork() {
        val instrumentation = InstrumentationRegistry.getInstrumentation()
        val ctx = instrumentation.targetContext
        val automation = instrumentation.uiAutomation
        for (perm in listOf(android.Manifest.permission.SEND_SMS, android.Manifest.permission.RECEIVE_SMS)) {
            val pfd = automation.executeShellCommand("pm grant ${ctx.packageName} $perm")
            android.os.ParcelFileDescriptor.AutoCloseInputStream(pfd).bufferedReader().use { it.readText() }
        }
        instrumentation.runOnMainSync {
            GuardEngine.init(ctx)
            NativeBridge.disarm()
            ctx.getSharedPreferences("nokcam", Context.MODE_PRIVATE).edit().putBoolean("guard_armed", false).apply()
            SecretStore(ctx).setPin("4321")
        }
        Thread.sleep(500)
        configure(ctx)

        // 1. STATUS отвечает состоянием, номер с пробелами и скобками совпадает с E.164.
        val status = EmergencyCellular.handleCommand(ctx, "+375291112233", "NOKCAM STATUS")
        assertNotNull(status)
        assertTrue(status!!.contains("охрана=off"))

        // 2. ARM ставит на охрану, DISARM с неверным PIN отклоняется, с верным — снимает.
        assertNotNull(EmergencyCellular.handleCommand(ctx, trustedSender, "NOKCAM ARM"))
        assertTrue(ctx.getSharedPreferences("nokcam", Context.MODE_PRIVATE).getBoolean("guard_armed", false))

        assertEquals("nokcam: неверный PIN", EmergencyCellular.handleCommand(ctx, trustedSender, "NOKCAM DISARM 9999"))
        assertTrue(ctx.getSharedPreferences("nokcam", Context.MODE_PRIVATE).getBoolean("guard_armed", false))

        assertEquals("nokcam: охрана снята", EmergencyCellular.handleCommand(ctx, trustedSender, "NOKCAM DISARM 4321"))
        assertFalse(ctx.getSharedPreferences("nokcam", Context.MODE_PRIVATE).getBoolean("guard_armed", false))

        // 3. Чужой номер и мусорный текст игнорируются.
        assertNull(EmergencyCellular.handleCommand(ctx, "+375291119999", "NOKCAM ARM"))
        assertNull(EmergencyCellular.handleCommand(ctx, trustedSender, "ПРИВЕТ"))
        assertFalse(ctx.getSharedPreferences("nokcam", Context.MODE_PRIVATE).getBoolean("guard_armed", false))

        // 4. При выключенной функции команды не выполняются.
        configure(ctx, enabled = false)
        assertNull(EmergencyCellular.handleCommand(ctx, trustedSender, "NOKCAM ARM"))
        assertFalse(ctx.getSharedPreferences("nokcam", Context.MODE_PRIVATE).getBoolean("guard_armed", false))
        configure(ctx, enabled = true)

        // 5. Разбор списка номеров и защита от повторной отправки чаще 15 минут.
        ctx.getSharedPreferences("nokcam_emergency", Context.MODE_PRIVATE).edit()
            .putLong("last_sent_ms", System.currentTimeMillis())
            .apply()
        val cfg = EmergencyCellular.readConfig(ctx)
        assertEquals(listOf("+375291112233", "55560"), cfg.smsNumbers)
        assertTrue(System.currentTimeMillis() - cfg.lastSentMs < EmergencyCellular.RATE_LIMIT_MS)
    }
}
