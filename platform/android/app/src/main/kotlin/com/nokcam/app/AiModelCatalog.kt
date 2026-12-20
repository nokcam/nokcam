package com.nokcam.app

/** Descriptor of a downloadable TFLite model for "person / cat / dog" detection (COCO, Apache-2.0). */
data class AiModelSpec(
    val id: String,
    val title: String,
    val sizeBytes: Long,
    val sha256: String,
    /** Mirrors in priority order: own site/domain (at launch), GitHub Release, Kaggle Models. */
    val downloadUrls: List<String>,
    val minRamMb: Int,
    val maxLite0Ms: Int,
    val summaryRu: String,
    val summaryEn: String,
)

object AiModelCatalog {
    private const val KAGGLE = "https://www.kaggle.com/api/v1/models/tensorflow/efficientdet/tfLite"
    private const val GITHUB = "https://github.com/nokcam/nokcam/releases/download/models-v1"

    val models = listOf(
        AiModelSpec(
            id = "efficientdet_lite0",
            title = "EfficientDet-Lite0 (INT8)",
            sizeBytes = 4_563_519L,
            sha256 = "2e04c53bfeac0ac2a30c057c7e2a777594ce39baaac35a92f74fb1e8c4fc4e0b",
            downloadUrls = listOf("$GITHUB/efficientdet_lite0.tflite", "$KAGGLE/lite0-detection-metadata/1/download"),
            minRamMb = 1024,
            maxLite0Ms = Int.MAX_VALUE,
            summaryRu = "Лёгкая: для старых телефонов и планшетов (от 1 ГБ ОЗУ)",
            summaryEn = "Lightweight: for older phones and tablets (1 GB+ RAM)",
        ),
        AiModelSpec(
            id = "efficientdet_lite2",
            title = "EfficientDet-Lite2 (INT8)",
            sizeBytes = 7_557_887L,
            sha256 = "6fd32c84ab1eb0f7e7f3a7a20a20d7df1530daa8378728f7c79571096286bd52",
            downloadUrls = listOf("$GITHUB/efficientdet_lite2.tflite", "$KAGGLE/lite2-detection-metadata/1/download"),
            minRamMb = 2560,
            maxLite0Ms = 1_200,
            summaryRu = "Точнее распознаёт мелкие и быстрые объекты; нужно от 2,5 ГБ ОЗУ",
            summaryEn = "Better on small and fast objects; requires 2.5 GB+ RAM",
        ),
        AiModelSpec(
            id = "efficientdet_lite4",
            title = "EfficientDet-Lite4 (INT8)",
            sizeBytes = 20_406_935L,
            sha256 = "988f2295dd67cc2a1a87ea7035413fefa9b78dc97cd44b28bc8b8848741acff5",
            downloadUrls = listOf("$GITHUB/efficientdet_lite4.tflite", "$KAGGLE/lite4-detection-metadata/1/download"),
            minRamMb = 3584,
            maxLite0Ms = 400,
            summaryRu = "Максимальная точность для мощных устройств; от 3,5 ГБ ОЗУ",
            summaryEn = "Highest accuracy for powerful devices; 3.5 GB+ RAM",
        ),
    )

    fun byId(id: String): AiModelSpec = models.firstOrNull { it.id == id } ?: models.first()
}
