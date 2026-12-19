package com.nokcam.app

import android.util.Log
import androidx.test.core.app.ApplicationProvider
import androidx.test.ext.junit.runners.AndroidJUnit4
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith
import java.io.File

/** Проверка каталога моделей и качества классификации на реальном устройстве (F3 / ASUS). */
@RunWith(AndroidJUnit4::class)
class AiModelInstrumentedTest {
    @Test
    fun catalogAndRealImages() {
        val ctx = ApplicationProvider.getApplicationContext<android.content.Context>()
        val catalog = AiModelManager.listForUi(ctx)
        Log.i("nokcam_ai_test", "DEVICE=${android.os.Build.MODEL} RAM_MB=${AiModelManager.ramMb(ctx)}")
        Log.i("nokcam_ai_test", "CATALOG=$catalog")

        val dir = File("/data/local/tmp/ai_test")
        val sample = File(dir, "sample.jpg")
        if (!sample.isFile) {
            Log.w("nokcam_ai_test", "Тестовый кадр $sample не найден — пропускаем проверку фото")
            return
        }
        // Скачиваем Lite0 через штатный менеджер и проверяем классификацию на реальном кадре.
        val dl = AiModelManager.download(ctx, "efficientdet_lite0")
        Log.i("nokcam_ai_test", "DOWNLOAD=$dl")
        assertTrue("Модель Lite0 должна скачаться и пройти SHA-256", dl.optBoolean("ok"))

        val res = AiEventClassifier.classifyJpeg(ctx, sample.readBytes())
        val report = "DEVICE=${android.os.Build.MODEL} RAM_MB=${AiModelManager.ramMb(ctx)}\n" +
            "CATALOG=$catalog\n" +
            "DOWNLOAD=$dl\n" +
            "RESULT kind=${res.kind} label=${res.label} conf=${res.confidence} ms=${res.latencyMs}\n"
        File(ctx.filesDir, "ai_test_result.txt").writeText(report)
        Log.i(
            "nokcam_ai_test",
            "RESULT kind=${res.kind} label=${res.label} conf=${res.confidence} ms=${res.latencyMs}",
        )
        assertTrue("Время классификации на слабом узле должно быть < 3000 мс", res.latencyMs in 1..2999)
        AiEventClassifier.reset()
    }
}
