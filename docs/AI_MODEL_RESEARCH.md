# B8 (#55). Research on lightweight person / pet detection models for legacy devices

> Date: 18.12.2026. Goal: identify which off-the-shelf models nokcam can use without fine-tuning, whether the ASUS Z301MFL tablet (Android 7.0, 1.5 GB RAM) can run them, and how to avoid overloading the device.

## 1. Target hardware (measured over ADB)

- **ASUS P00L (ZenPad Z301MFL):** MediaTek **MT8735A**, 4× Cortex-A53 @ 1.3 GHz (ARMv8-A, NEON `asimd`, no `dotprod`), **MemTotal 1,557,896 kB (~1.5 GB)**, MemAvailable ~490 MB, Android **7.0 (API 24)**, `arm64-v8a`.
- **POCO F3:** Snapdragon 870, 8 GB RAM, Android 11 (API 30).
- **Key platform constraint:** NNAPI was introduced only in Android 8.1 (API 27), so acceleration on the ASUS is possible only via **CPU + NEON (XNNPACK delegate)**. In addition, in newer TensorFlow releases the NNAPI/Hexagon delegates are marked as deprecated — XNNPACK INT8 on CPU is the baseline path across all Android versions.

## 2. Selected off-the-shelf models

### Primary COCO class detector: EfficientDet-Lite0 (INT8)
- **Task:** distinguish `person`, `cat`, and `dog` on an event frame from other motion (shadows, curtains, cars, rain). There is no "pet" class — `cat` and `dog` are used instead.
- **Specs:** input **320×320**, ~3.2M parameters, **~1.9 GFLOPs**, quantized INT8 file **~4.4–4.6 MB** (FP32 ~12.9 MB), COCO mAP 25.69%. License: **Apache-2.0**.
- **Speed on Cortex-A53:** on a Raspberry Pi 3 (4× A53, a class close to the MT8735A), TFLite EfficientDet-Lite0 benchmarks at **165–194 ms** (XNNPACK) and **~629 ms** (older runtime without modern optimizations). On the ASUS, budgeting **0.2–0.8 s per event frame** is reasonable — to be refined with an on-device measurement.
- **Memory:** model + TFLite working buffer ≈ **15–30 MB** — a safe peak footprint for a tablet with 1.5 GB RAM.
- **Fallback model:** SSD MobileNetV2 (COCO, quantized ~3.5–7 MB) — if EfficientDet-Lite0 turns out to be slower than 1 s per frame or loses accuracy on a real ASUS.

### Recognizing familiar people from photos: embedding approach (MobileFaceNet)
- **How it works:** nothing is trained on the device. The user uploads 3–10 photos of a person; the detector finds a face (e.g., BlazeFace TFLite ~230 KB), and an embedder model outputs a **112×112 → 128 float** vector (~4 MB in FP32). Similarity is computed as cosine similarity between vectors — "known / stranger".
- **0.1 constraint (licensing):** many public MobileFaceNet / InsightFace weights (VGGFace2, MS1MV3, `buffalo_*`) are distributed under a **non-commercial research only** license, which conflicts with nokcam's commercial (freemium) model. For 0.1, the basic person/pet filter uses EfficientDet-Lite0; recognizing specific faces is added only after finding a model with a clean commercial license (otherwise — 0.2).

### Recognizing a specific pet from photos
- There is no lightweight off-the-shelf "this specific cat/dog" model suitable for an old tablet's CPU: it requires a fine-tuned model or embedding classification sensitive to angle and lighting. **Decision: defer to 0.2+** — do not stretch the 0.1 scope.

## 3. Architecture that avoids overheating and heavy power draw

1. **No background AI loop:** the model is loaded lazily (on the first motion event if the AI filter is enabled) and unloaded from memory after ~30–60 s of inactivity.
2. **Strictly event-triggered:** 1 frame out of 3–5 detector events, downscaled to 320×320, INT8 via XNNPACK (1–2 threads so as not to wake all cores).
3. **Hard time budget:** no more than 3–5 s per event; on timeout or low confidence (<90%), **fail-safe triggers a regular loud alarm** rather than missing a threat.
4. **Thermals:** one 0.2–0.8 s call versus continuous 24/7 sensor capture (which is already running) — the added heat is practically negligible. To be confirmed by a temperature measurement on the ASUS.

## 4. Rejected options

- **MediaPipe Tasks (`com.google.mediapipe:tasks-vision`):** recent AARs raised `minSdkVersion` to **28**, breaking compatibility with Android 7.0 (API 24). We use **TFLite Task Vision (`org.tensorflow:tensorflow-lite-task-vision`, minSdk 21)** or the raw `Interpreter`.
- **YOLOv5/v8/v11 (Ultralytics):** AGPL-3.0 license (risks for closed paid nokcam features) + NCNN. Not adopted.
- **NNAPI delegate:** API 27+ and deprecated by Google. Not needed for either old or new devices.

## 5. Real hardware measurement (18.12.2026, EfficientDet-Lite0 INT8, 4 XNNPACK threads)

Run via the native TFLite 2.16.1 binary over ADB (no app changes), 20 inferences after 3 warm-up runs:

| Node | Chip | Time per 320×320 frame (mean / min / max) | Peak RSS | Battery temp before/after |
|---|---|---|---|---|
| **ASUS P00L** (Android 7.0, API 24) | MT8735A (4× A53 @ 1.3 GHz) | **364.5 ms** / 362.5 / 370.0 | **~49.8 MB** | **24.0 °C → 24.0 °C** |
| **POCO F3** (Android 11, API 30) | Snapdragon 870 | **36.8 ms** / 36.7 / 37.0 | — | — |

In the model, 253 of 267 nodes were delegated to XNNPACK. Conclusion: **the ASUS handles the event-driven filter comfortably** — 0.36 s per trigger with zero temperature rise and ~50 MB peak memory (3% of the tablet's RAM).

## 6. Quality validation and rollout plan

1. Validate classification quality (`person` / `cat` / `dog` / background) on real camera frames (person, cat, dog, empty room, fast motion).
2. If quality holds up, integrate into `GuardEngine` behind a "Smart alert filter" toggle (lazy model loading, unload after 60 s of inactivity, 1 frame out of 3–5 events, fail-safe toward a loud alarm).
