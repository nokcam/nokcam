# Сторонние компоненты и лицензии

Перед добавлением каждой зависимости проверяется её лицензия (ТЗ, п. 4.8). Основной код nokcam распространяется под **AGPL-3.0-or-later**, профили устройств — под **CC BY 4.0**.

## Ядро (Rust)

| Компонент | Назначение | Лицензия |
| --- | --- | --- |
| `serde`, `serde_json` | Сериализация событий, настроек и отчётов | MIT OR Apache-2.0 |
| `ureq` + `rustls` | HTTPS-клиент Bot API без OpenSSL, свои корневые сертификаты | MIT OR Apache-2.0 |
| `jni` | Мост Kotlin ↔ Rust на Android | MIT OR Apache-2.0 |
| `ed25519-dalek`, `sha2` | Проверка подписи и хешей пакетов RAM | BSD-3-Clause / MIT OR Apache-2.0 |
| `tar`, `flate2`, `zip` | Архивы пакетов данных и диагностических отчётов | MIT OR Apache-2.0 |
| `tempfile` | Атомарная запись и изоляция тестов | MIT OR Apache-2.0 |

## Android

| Компонент | Назначение | Лицензия |
| --- | --- | --- |
| AndroidX Core / Activity | Совместимость с Android 7.0+ | Apache-2.0 |
| AndroidX Fragment (`1.8.6`) | Хост `FragmentActivity` для системных диалогов и совместимость с ActivityResultRegistry | Apache-2.0 |
| AndroidX Biometric (`1.1.0`) | Подтверждение личности (отпечаток / код устройства) при снятии охраны | Apache-2.0 |
| CameraX (`core`, `camera2`, `lifecycle`, `video`, `view`) | Предпросмотр, анализ кадров, аппаратная запись H.264 в MP4 | Apache-2.0 |
| Kotlin / Kotlinx | Язык тонкой прослойки | Apache-2.0 |

## Идеи и паттерны (без копирования кода)

- **Frigate / Motion / ZoneMinder** — сеточная фоновая модель детектора движения.
- **TUF / Minisign / Nyam RRM** — подписанные манифесты, `current / previous / baseline`, отзыв версий.
- **Matter / Home Assistant** — явный список `Capabilities` прослойки.
- **fail2ban** — нарастающая пауза при неверном вводе PIN/пароля.

Полное дерево транзитивных зависимостей фиксируется в `Cargo.lock` и Gradle-файлах.
