# Декларации разрешений Google Play (nokcam 0.1)

> Черновик ответов для формы **Google Play Console → Policy → Permissions Declaration Form** и модерации. Заполняется перед загрузкой релиза `v0.1.0` (блок В3). Все формулировки соответствуют фактическому коду: никаких скрытых функций и сбора персональных данных.

## Общие сведения о приложении

- **Назначение:** открытая (AGPLv3) система охранного видеонаблюдения из старого Android-телефона или планшета (Android 7.0+) без обязательного облака и подписки.
- **Ключевой сценарий:** стационарная камера в квартире/магазине работает круглосуточно с выключенным экраном, обнаруживает движение/звук, сохраняет зашифрованные копии на личное хранилище владельца и отправляет оповещения в Telegram.

---

## 1. Foreground Service: Camera (`android.permission.FOREGROUND_SERVICE_CAMERA`) и Microphone (`RECORD_AUDIO`, `FOREGROUND_SERVICE_MICROPHONE`)

**Где заполняется:** Play Console → App content → Foreground service permissions → Video demonstration + описание.

**Текст для формы (EN):**
> NokCam turns a spare Android phone into a stationary security camera. When the user explicitly arms the guard, the app must continuously analyze the camera preview for motion/tamper detection and record event clips even with the screen turned off or the app in the background. If "Guard with sound" is enabled by the user, the microphone is used only for local sound-level detection (night sound alert) and event audio recording; raw ambient audio is never streamed to our servers. The service starts only after an explicit user action (arming) or after a device reboot if the guard was armed before reboot. A persistent notification with a Stop action is always shown while the service is active.

**Что показать на видео (60–90 сек, без склейки логина):**
1. Открытие приложения → предполётная проверка → «Включить охрану» → появление постоянного уведомления сервиса с кнопкой остановки.
2. Блокировка экрана → проход перед камерой → уведомление в Telegram/шторке со снимком → остановка охраны.
3. Перезагрузка устройства с активной охраной → автоматический подъём сервиса и восстановление записи.
4. Отдельно (если включён «Ночной слух»): включение переключателя звука → срабатывание на резкий звук → отключение звука.

**Точки соответствия политике:**
- Типы `camera` и `microphone` заявлены в манифесте явно (`foregroundServiceType="camera|connectedDevice|microphone"`).
- Микрофон включается только по отдельному переключателю пользователя; звук не уходит на сторонний сервер.
- В магазинной сборке (`play`) реклама и сторонняя аналитика отсутствуют; IP-адреса и история событий на сервер не отправляются.

---

## 2. Отображение поверх других окон (`android.permission.SYSTEM_ALERT_WINDOW`)

**Текст для формы (EN):**
> SYSTEM_ALERT_WINDOW is used solely for reliable background recovery after a device reboot on Android 14+. Android 14 blocks starting a camera foreground service from the background unless the app has a visible window or an exemption. A 1×1 fully transparent, non-interactive helper window (added only for a few milliseconds during BOOT_COMPLETED recovery and immediately removed) satisfies Android's background-activity-launch rule so the previously user-enabled security guard can resume without leaving the camera unprotected. The app never draws ads, overlays on other apps, or reads screen content.

**Что показать на видео:**
1. Системный экран «Поверх других окон» с включённым переключателем для NokCam.
2. Перезагрузка Android 14/15+ → через несколько секунд охрана снова активна (уведомление сервиса) без ручного открытия приложения.

---

## 3. Точные будильники (`android.permission.SCHEDULE_EXACT_ALARM`)

- Используется только `SCHEDULE_EXACT_ALARM` (без `USE_EXACT_ALARM`, который разрешён только будильникам).
- **Назначение:** сторож самовосстановления сервиса охраны раз в 15 минут и режим «Фотоловушка» (энергосберегающий цикл съёмки).
- **Фолбэк:** при отзыве разрешения приложение автоматически переходит на неточный будильник (`setAndAllowWhileIdle`) и продолжает работу.

---

## 4. SMS и телефонные разрешения (`RECEIVE_SMS`, `SEND_SMS`, `CALL_PHONE`, `READ_PHONE_STATE`)

> ⚠️ **Зона риска модерации.** Google Play по умолчанию одобряет SMS/Call-разрешения только для приложений, являющихся основным SMS/телефонным клиентом, либо для узкого списка исключений (включая проверенные устройства безопасности). Поэтому функция «Резерв без интернета: SMS и звонок» **выключена по умолчанию** и включается пользователем вручную.

**Текст для формы (EN):**
> NokCam protects homes and small shops even when internet connectivity is completely lost (e.g., router failure or cellular-only locations). As an optional user-enabled fallback (off by default, Settings → Autonomy & background → SMS & call backup), the device can: (1) send an emergency SMS alert to the owner's trusted number when motion is detected and no internet connection is available; (2) receive a strictly formatted command (e.g., `NOKCAM STATUS`, `NOKCAM DISARM <PIN>`) from the owner's verified phone number; (3) place an automated voice/data call alert when configured. All messages are processed locally on the device; SMS content is never uploaded to any server.

**Что показать на видео:**
1. Переключатель «Резерв без интернета: SMS и звонок» в настройках (по умолчанию выключен).
2. Включение функции → отключение Wi-Fi/мобильных данных → срабатывание тревоги → получение SMS владельцем на втором телефоне.
3. Ответное SMS `NOKCAM STATUS` с номера владельца → получение статуса охраны.

**Запасной план (если модерация отклонит SMS/Call-разрешения):**
- В `play`-сборку добавляется `platform/android/app/src/play/AndroidManifest.xml`, который через `tools:node="remove"` убирает `RECEIVE_SMS`, `SEND_SMS`, `CALL_PHONE` и `SmsCommandReceiver` (и пункт меню «Резерв без интернета» скрывается для `BuildConfig.DISTRIBUTION_CHANNEL == "play"`).
- В `direct`-сборке (GitHub Releases / сайт) полный резервный SMS-канал сохраняется без ограничений.

---

## 5. Защита от StrandHogg / StrandHogg 2.0 (уже в коде)

- `MainActivity` имеет `android:launchMode="singleTop"` и `android:taskAffinity=""`.
- `android:allowBackup="false"`, WebView ограничен локальными файлами (`allowFileAccessFromFileURLs=false`, `allowUniversalAccessFromFileURLs=false`), открытый HTTP разрешён только для локальных устройств в LAN.
