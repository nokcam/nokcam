package com.nokcam.app

import android.os.Build
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith

/** Проверяет, что база устройств и правила производителей упакованы в APK и корректно читаются. */
@RunWith(AndroidJUnit4::class)
class DeviceAdvisorTest {
    @Test
    fun loadsBundledDeviceDatabaseAndOemRules() {
        val ctx = InstrumentationRegistry.getInstrumentation().targetContext
        val advice = DeviceAdvisor.adviceJson(ctx)
        assertEquals(Build.VERSION.SDK_INT, advice.optInt("sdkInt"))
        assertTrue("Модель устройства пуста", advice.optString("model").isNotBlank())
        assertTrue("Семейство производителя не определено", advice.optString("family").isNotBlank())
        assertTrue("Пояснение по настройкам отсутствует", advice.optString("notes").isNotBlank())
        if (Build.MANUFACTURER.equals("Xiaomi", ignoreCase = true)) {
            assertEquals("xiaomi", advice.optString("family"))
            assertTrue("Для Xiaomi должно требоваться разрешение автозапуска", advice.optBoolean("autostartRequired"))
        }
    }
}
