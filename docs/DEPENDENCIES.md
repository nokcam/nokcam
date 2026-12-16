# Сторонние компоненты и лицензии

Перед добавлением каждой зависимости проверяется её лицензия (ТЗ, п. 4.8). Основной код nokcam распространяется под **AGPL-3.0-or-later**, профили устройств — под **CC BY 4.0**.

## Ядро (Rust)

| Компонент | Назначение | Лицензия |
| --- | --- | --- |
| `serde`, `serde_json`, `base64` | Сериализация событий, настроек, QR-пакетов и отчётов | MIT OR Apache-2.0 |
| `iroh` (`1.7`, `tls-ring`) | P2P-транспорт: QUIC, NAT hole-punching, миграция сети и резервные релеи | MIT OR Apache-2.0 |
| `tokio` | Асинхронный рантайм для P2P-туннелей и фоновых задач | MIT |
| `ureq` (`3`) + `rustls` | HTTPS-клиент Bot API и облачных копий без OpenSSL | MIT OR Apache-2.0 |
| `chacha20poly1305` (XChaCha20-Poly1305) | Потоковое сквозное шифрование облачных копий | MIT OR Apache-2.0 |
| `ed25519-dalek`, `sha2`, `hmac`, `getrandom` | Подпись пакетов RAM, HMAC-подписи тревог BLE, криптостойкие ключи и коды | MIT OR Apache-2.0 / BSD-3-Clause |
| `bip39` (`3`) | Генерация и проверка 24 слов восстановления ключа шифрования | MIT |
| `smb2` (`0.44`) | Запись резервных копий на SMB2/3-шары | MIT |
| `tar`, `flate2`, `zip` (`4`) | Архивы пакетов данных и диагностических отчётов | MIT OR Apache-2.0 |
| `jni` (`0.21`, только Android) | Мост Kotlin ↔ Rust | MIT OR Apache-2.0 |
| `tempfile` (dev) | Атомарная запись и изоляция тестов | MIT OR Apache-2.0 |

## Серверный стенд / headless-узел (`platform/desktop`)

| Компонент | Назначение | Лицензия |
| --- | --- | --- |
| `axum` (`0.8`), `tower-http` | HTTP-интерфейс серверного узла и отдача статики | MIT |
| `turn`, `webrtc-util` (`0.17`) | Встроенный TURN-сервер для сквозного WebRTC | MIT OR Apache-2.0 |

## Android

| Компонент | Назначение | Лицензия |
| --- | --- | --- |
| AndroidX Core / Activity / SplashScreen (`core-splashscreen:1.0.1`) | Совместимость с Android 7.0+ и фирменная заставка на Android 7–16 | Apache-2.0 |
| JSch (`com.github.mwiede:jsch:0.2.20`) | SSH/SFTP-подключение мастера установки головного узла на VPS пользователя | BSD-3-Clause |
| AndroidX Fragment (`1.8.6`) | Хост `FragmentActivity` для системных диалогов и совместимость с ActivityResultRegistry | Apache-2.0 |
| AndroidX Biometric (`1.1.0`) | Подтверждение личности (отпечаток / код устройства) при снятии охраны | Apache-2.0 |
| CameraX (`core`, `camera2`, `lifecycle`, `video`, `view`) | Предпросмотр, анализ кадров, аппаратная запись H.264 в MP4 | Apache-2.0 |
| WebRTC (`io.github.webrtc-sdk:android:150.7871.10`) | Аппаратный H.264 + Opus, адаптивный битрейт и двусторонний звук (minSdk 21) | BSD-3-Clause |
| ZXing (`core:3.5.3`, `zxing-android-embedded:4.3.0`) | Генерация и сканирование QR-кодов сопряжения | Apache-2.0 |
| AppAuth (`0.11.1`) | OAuth 2.0 + PKCE для Google Drive, Dropbox, OneDrive и Яндекс.Диска | Apache-2.0 |
| Kotlin / Kotlinx | Язык тонкой прослойки | Apache-2.0 |

## Идеи и паттерны (без копирования кода)

- **Frigate / Motion / ZoneMinder** — сеточная фоновая модель детектора движения.
- **Myzel394/Alibi (GPL-3.0) и Animesh-Varma/Atropos (GPL-3.0)** — паттерны непрерывной ротации сегментов и скрытого буфера записи (код не копировался).
- **judemanutd/AutoStarter и urbandroid-team/dont-kill-my-app** — справочные Intent'ы экранов автозапуска производителей.
- **TUF / Minisign / Nyam RRM** — подписанные манифесты, `current / previous / baseline`, отзыв версий.
- **Matter / Home Assistant** — явный список `Capabilities` прослойки.
- **fail2ban** — нарастающая пауза при неверном вводе PIN/пароля.

Полное дерево транзитивных зависимостей фиксируется в `Cargo.lock` и Gradle-файлах.
