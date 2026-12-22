/* Settings, device capabilities, help, routing, and NokcamUI handlers. */
(function () {
  "use strict";
  var NK = window.NK, state = NK.state, bridge = NK.bridge;
  var t = NK.t, esc = NK.esc, ic = NK.ic, fmtTime = NK.fmtTime, toggleHtml = NK.toggleHtml;

  function accItem(id, title, body) {
    return '<details class="accordion"><summary><span>' + title + '</span><span class="chev">' + ic("chevron", true) + '</span></summary><div class="accordion-body">' + body + "</div></details>";
  }

  function cameraRowHtml(currentId) {
    if (!bridge || !bridge.getCameraList) return "";
    try {
      var cams = JSON.parse(bridge.getCameraList());
      if (!cams || cams.length <= 1) return "";
      var opts = cams.map(function (c) {
        var sel = (c.id === currentId) || (!currentId && c.label === "Задняя");
        return '<option value="' + esc(c.id) + '"' + (sel ? " selected" : "") + '>' + esc(c.label) + "</option>";
      }).join("");
      return '<div class="row"><span class="label">' + (state.lang === "ru" ? "Камера" : "Camera") + '</span><select onchange="NokcamUI.switchCamera(this.value)" style="padding:8px;border-radius:8px;background:var(--surface-low);color:var(--on-surface);border:1px solid var(--outline-variant)">' + opts + "</select></div>";
    } catch (e) { return ""; }
  }

  function capabilitiesHtml() {
    var lang = state.lang;
    if (!bridge || !bridge.getDeviceCapabilities) return "";
    try {
      var caps = JSON.parse(bridge.getDeviceCapabilities(state.lang));
      var rows = caps.items.map(function (it) {
        var icon = it.status === "ok" ? '<span class="ok-text">' + ic("check", true) + '</span>'
          : it.status === "warn" ? '<span class="warn-text">' + ic("alert", true) + '</span>'
          : '<span class="muted">' + ic("x", true) + "</span>";
        return '<div class="row"><span class="label">' + esc(it.title) + '<span class="sub">' + esc(it.detail) + '</span></span>' + icon + "</div>";
      }).join("");
      return '<div class="card"><h2>' + (lang === "ru" ? "Возможности устройства" : "Device capabilities") + '</h2>' +
        '<p class="muted">' + esc(caps.device) + "</p>" + rows + "</div>";
    } catch (e) { return ""; }
  }

  function aiFilterCardHtml(lang) {
    var ru = lang === "ru";
    var enabled = bridge.isAiFilterEnabled();
    var modelTitle = "";
    try {
      var list = JSON.parse(bridge.getAiModelCatalog() || "[]");
      for (var i = 0; i < list.length; i++) if (list[i].selected) modelTitle = list[i].title;
    } catch (e) {}
    return '<div class="card"><h2>' + (ru ? "Умный фильтр тревог (ИИ, экспериментально)" : "Smart alert filter (AI, experimental)") + '</h2>' +
      '<div class="row"><span class="label">' + (ru ? "Распознавать человека и питомцев" : "Recognize people and pets") + '<span class="sub">' + (ru ? "Локально, только по событию движения; при сомнении — обычная громкая тревога" : "On-device, only on motion events; falls back to a loud alert when unsure") + '</span></span>' +
      toggleHtml(enabled, "NokcamUI.toggleAiFilter()") + '</div>' +
      '<button class="btn secondary" onclick="NokcamUI.openAiModelSheet()">' + (ru ? "Модель: " : "Model: ") + esc(modelTitle || "EfficientDet-Lite0") + '</button></div>';
  }

  function autonomyCardHtml(lang) {
    if (!bridge || !bridge.getDeviceAdvice) return "";
    var ru = lang === "ru";
    try {
      var adv = JSON.parse(bridge.getDeviceAdvice());
      var em = bridge.getEmergencyConfig ? JSON.parse(bridge.getEmergencyConfig()) : {};
      var statusIcon = adv.backgroundProtected ? '<span class="standby-conn ok"><i></i></span>' : '<span class="standby-conn warn"><i></i></span>';
      var statusText = adv.backgroundProtected
        ? (ru ? "Базовая защита фона включена" : "Basic background protection is on")
        : (ru ? "Проверьте автозапуск и батарею" : "Check autostart and battery settings");
      var emBody = '<div class="row"><span class="label">' + (ru ? "Аварийные SMS и звонок" : "Emergency SMS & call") + '<span class="sub">' +
        (ru ? "Если нет интернета, но есть сотовая сеть. Не чаще 1 раза в 15 мин." : "When internet is down but cellular works. Max once per 15 min.") + '</span></span>' +
        toggleHtml(!!em.enabled, "NokcamUI.toggleEmergency()") + '</div>' +
        (em.enabled
          ? '<label class="field-label">' + (ru ? "Номера для SMS (через запятую)" : "SMS numbers (comma-separated)") + '</label>' +
            '<input type="text" id="emSmsNumbers" value="' + esc(em.smsNumbers || "") + '" placeholder="+375..." onchange="NokcamUI.saveEmergency()">' +
            '<label class="field-label">' + (ru ? "Номер для автозвонка" : "Auto-call number") + '</label>' +
            '<input type="text" id="emCallNumber" value="' + esc(em.callNumber || "") + '" onchange="NokcamUI.saveEmergency()">' +
            '<label class="field-label">' + (ru ? "Доверенные номера для SMS-команд" : "Trusted numbers for SMS commands") + '</label>' +
            '<input type="text" id="emTrustedNumbers" value="' + esc(em.trustedNumbers || "") + '" onchange="NokcamUI.saveEmergency()">' +
            '<p class="muted" style="margin:6px 0 0">' + (ru
              ? "Команды по SMS: NOKCAM STATUS, NOKCAM ARM, NOKCAM DISARM <пин>. Для работы разрешите отправку и чтение SMS в настройках Android."
              : "SMS commands: NOKCAM STATUS, NOKCAM ARM, NOKCAM DISARM <pin>. Grant SMS permissions in Android settings.") + '</p>'
          : "");
      var permRows = "";
      function permItem(title, ok, kind, actionLabel) {
        if (ok === undefined || ok === null) return "";
        var icon = ok ? '<span class="ok-text">' + ic("check", true) + '</span>'
          : '<span class="warn-text">' + ic("alert", true) + '</span>';
        var btn = (!ok && kind)
          ? '<button class="btn sm secondary" style="margin:4px 0 0" onclick="NokcamUI.openOem(\'' + kind + '\')">' + esc(actionLabel || (ru ? "Открыть" : "Open")) + '</button>'
          : "";
        return '<div class="row"><span class="label">' + esc(title) + btn + '</span>' + icon + "</div>";
      }
      permRows += permItem(ru ? "Уведомления и полноэкранный вызов" : "Notifications & full-screen intent", adv.notificationsEnabled, "notifications");
      if (adv.sdkInt >= 34) permRows += permItem(ru ? "Полноэкранный вызов восстановления (Android 14+)" : "Full-screen recovery intent (Android 14+)", adv.canFullScreenIntent, "fullscreen");
      if (adv.sdkInt >= 23) permRows += permItem(ru ? "Поверх других окон (автоподъём после ребута)" : "Display over other apps (auto-recovery)", adv.canOverlay, "overlay");
      if (adv.sdkInt >= 31) permRows += permItem(ru ? "Точные будильники сторожа (Android 12+)" : "Exact alarms for watchdog (Android 12+)", adv.canExactAlarm, "exact_alarm");
      permRows += permItem(ru ? "Без ограничений оптимизации батареи" : "Exempt from battery optimization", adv.batteryExempt, "battery", ru ? "Отключить оптимизацию" : "Disable optimization");
      var pinWarn = (adv.sdkInt >= 34 && adv.deviceSecure)
        ? '<p class="warn-text" style="margin:6px 0">' + (ru
          ? "⚠️ Установлен PIN/биометрия экрана: Android 14+ требует одной разблокировки после перезагрузки. Для стационарной камеры рекомендуем «Свайп без PIN» (внутренний PIN nokcam сохранится)."
          : "⚠️ Screen PIN/biometrics set: Android 14+ requires one unlock after reboot. For a stationary camera, use swipe-only lock.") + '</p>'
        : "";
      var apBody = "";
      if (bridge.getOfflinePerimeterConfig) {
        var ap = JSON.parse(bridge.getOfflinePerimeterConfig());
        var tierText = {
          ble_plus_silent_hotspot: ru ? "BLE + автоматическая локальная точка (Android 8–9)" : "BLE + automatic local hotspot (Android 8–9)",
          ble_plus_preapproved_hotspot: ru ? "BLE + точка доступа после разового согласования (Android 10+)" : "BLE + hotspot after one-time approval (Android 10+)",
          ble_only: ru ? "Только BLE-координация и локальная запись" : "BLE coordination + local recording only",
          local_only: ru ? "Только локальная запись с синхронизацией после возврата сети" : "Local recording with deferred sync only"
        }[ap.tier] || ap.tier;
        apBody = '<p class="muted" style="margin:0 0 6px">' + esc(tierText) + '</p>' +
          permItem(ru ? "Bluetooth LE для резервных тревог" : "Bluetooth LE for fallback alerts", !!ap.ble_supported) +
          permItem(ru ? "Разрешения «Устройства поблизости» / геолокация" : "Nearby devices / location permission", !!ap.permissions_granted) +
          (ap.needs_location_toggle ? permItem(ru ? "Системная геолокация включена (нужна для точки на Android 8–12)" : "System location enabled (required on Android 8–12)", false, "location", ru ? "Включить" : "Enable") : "") +
          '<div class="row"><span class="label">' + (ru ? "Включить экспериментальный резерв" : "Enable experimental fallback") + '</span>' +
          toggleHtml(!!ap.enabled, "NokcamUI.toggleOfflinePerimeter()") + '</div>' +
          (ap.enabled
            ? '<div class="row"><span class="label">' + (ru ? "Делиться обезличенной статистикой совместимости" : "Share anonymous compatibility stats") +
              '<span class="sub">' + (ru ? "Только модель, Android и факт успеха/сбоя. Без имён сетей, паролей и IP." : "Model, Android version and success/failure only. No SSIDs, passwords or IPs.") + '</span></span>' +
              toggleHtml(!!ap.shareStats, "NokcamUI.toggleOfflineStats()") + '</div>' +
              '<p class="muted" style="margin:6px 0 0">' + (ru
                ? "При пропадании роутера более чем на 10 минут старший узел поднимет локальную сеть для связи камер. На Android 10+ система может запросить однократное подтверждение сети."
                : "After 10 min of router loss, the senior node hosts a local network for the cameras. Android 10+ may ask for one-time network approval.") + '</p>'
            : "");
      }
      return '<div class="card"><h2>' + (ru ? "Автономность и фоновая работа" : "Autonomy & background") + '</h2>' +
        '<div class="row"><span class="label">' + statusIcon + ' ' + statusText + '<span class="sub">' + esc(adv.manufacturer + " " + adv.model) +
        (adv.knownModel ? " · " + (ru ? "в базе" : "known") : "") + (adv.rooted ? " · root" : "") + '</span></span></div>' +
        '<p class="muted" style="margin:4px 0 8px">' + esc(adv.family === "generic"
          ? (ru ? "Стандартные настройки Android: отключите оптимизацию батареи для nokcam." : "Standard Android settings: exclude nokcam from battery optimization.")
          : adv.notes) + '</p>' +
        pinWarn + permRows +
        '<div class="flex-gap-8 flex-wrap-btns" style="flex-wrap:wrap;margin-top:8px">' +
          '<button class="btn sm secondary" onclick="NokcamUI.requestBattery()">' + (ru ? "Без ограничений батареи" : "Unrestricted battery") + '</button>' +
          (adv.autostartRequired ? '<button class="btn sm secondary" onclick="NokcamUI.openOem(\'autostart\')">' + (ru ? "Открыть автозапуск" : "Open autostart") + '</button>' : "") +
          (bridge && bridge.getDiagnosticReport ? '<button class="btn sm ghost" onclick="NokcamUI.previewDiagnostic()">' + (ru ? "Отчёт о совместимости" : "Compatibility report") + '</button>' : "") +
        '</div>' + accItem("em", ru ? "Резерв без интернета: SMS и звонок" : "Offline fallback: SMS & call", emBody) +
          (apBody ? accItem("offlineAp", ru ? "Локальная точка доступа с интернетом или без него (экспериментально)" : "Local hotspot with or without internet (experimental)", apBody) : "") + '</div>';
    } catch (e) { return ""; }
  }

  function namedPinsHtml(lang) {
    if (!bridge || !bridge.listNamedPins) return "";
    try {
      var ru = lang === "ru";
      var pins = JSON.parse(bridge.listNamedPins() || "[]");
      var rows = pins.map(function (p) {
        var rights = [
          p.can_arm ? (ru ? "постановка" : "arm") : "",
          p.can_disarm ? (ru ? "снятие" : "disarm") : "",
          p.can_dismiss ? (ru ? "ложная тревога" : "dismiss") : ""
        ].filter(Boolean).join(" · ");
        return '<div class="row"><span class="label">' + esc(p.label) + '<span class="sub">' + esc(rights || (ru ? "только просмотр" : "view only")) + '</span></span>' +
          '<button class="btn sm ghost" onclick="NokcamUI.deleteNamedPin(\'' + esc(p.id) + '\')">' + (ru ? "Отозвать" : "Revoke") + '</button></div>';
      }).join("");
      return '<div style="margin-top:12px"><b>' + (ru ? "Именованные коды" : "Named PIN codes") + '</b>' + rows +
        '<button class="btn sm secondary" style="margin-top:6px" onclick="NokcamUI.openNamedPinSheet()">' + ic("plus", true) + (ru ? "Добавить код" : "Add code") + '</button></div>';
    } catch (e) { return ""; }
  }

  window.onCloudOAuthResult = function (res) {
    if (res && res.ok) {
      NK.closeSheet();
      NK.toast(state.lang === "ru" ? "Облако подключено: пробная копия записана" : "Cloud connected");
      NK.render();
    } else {
      NK.toast((res && res.error) || (state.lang === "ru" ? "Вход в облако не удался" : "Cloud sign-in failed"));
    }
  };

  function backupSectionHtml(lang) {    if (!bridge || !bridge.listBackupTargets) return "";
    try {
      var data = JSON.parse(bridge.listBackupTargets());
      var targets = data.targets || [];
      var rows = targets.map(function (t) {
        var kindName = t.kind === "WebDav" ? "WebDAV" : t.kind === "Smb" ? "SMB" : t.kind === "OAuth2" ? "OAuth" : t.kind === "TelegramChannel" ? "Telegram-канал" : "S3";
        var h = t.health || {};
        var healthTxt = h.status === "Healthy" ? (lang === "ru" ? "🟢 работает" : "🟢 healthy")
          : h.status === "Full" ? (lang === "ru" ? "🔴 переполнено" : "🔴 full")
          : h.status === "AuthError" ? (lang === "ru" ? "🔴 ошибка входа" : "🔴 auth error")
          : h.status === "Degraded" ? (lang === "ru" ? "🟡 нестабильно" : "🟡 degraded") : "";
        var sub = t.last_error
          ? '<span class="warn-text">' + esc(t.last_error) + "</span>"
          : (t.queue_count > 0
            ? (lang === "ru" ? "Очередь: " : "Queue: ") + t.queue_count + " (" + Math.round(t.queue_bytes / 1048576) + " " + (lang === "ru" ? "МБ" : "MB") + ")"
            : (lang === "ru" ? "Копий: " : "Copies: ") + t.copies_count + (t.last_success_ms ? " · " + fmtTime(t.last_success_ms) : ""));
        var poolTxt = t.pool_id ? " · " + (lang === "ru" ? "пул «" : "pool «") + esc(t.pool_id) + "»" : "";
        return '<div class="row"><span class="label">' + esc(t.name) + '<span class="sub">' + kindName + (t.encrypted ? ' · ' + ic("lock", true) : "") + poolTxt + (healthTxt ? " · " + healthTxt : "") + " · " + sub + '</span></span>' +
          '<button class="btn sm ghost" style="min-height:30px" onclick="NokcamUI.editBackupPool(\'' + esc(t.id) + '\',\'' + esc(t.pool_id || "") + '\')">' + (lang === "ru" ? "Пул" : "Pool") + '</button>' +
          (t.encrypted ? '<button class="btn sm secondary" onclick="NokcamUI.showRecoveryPhrase(\'' + esc(t.id) + '\')">' + (lang === "ru" ? "24 слова" : "24 words") + '</button>' : "") +
          '<button class="btn sm ghost" onclick="NokcamUI.removeBackupTarget(\'' + esc(t.id) + '\')">' + (lang === "ru" ? "Убрать" : "Remove") + "</button></div>";
      }).join("");
      return rows + '<div class="chips"><button class="btn secondary" style="margin-top:8px" onclick="NokcamUI.openBackupSheet()">' +
        ic("plus", true) + (lang === "ru" ? "Куда ещё сохранять копии" : "Add copy destination") + '</button>' +
        (targets.length > 1 ? '<button class="btn ghost" style="margin-top:8px" onclick="NokcamUI.checkCloudHealth()">' + (lang === "ru" ? "Проверить здоровье" : "Check health") + '</button>' : "") + '</div>';
    } catch (e) { return ""; }
  }

  function webhookSectionHtml(lang) {
    if (!bridge || !bridge.listWebhooks) return "";
    try {
      var list = JSON.parse(bridge.listWebhooks()).webhooks || [];
      var rows = list.map(function (w) {
        return '<div class="row"><span class="label">' + esc(w.name) + '<span class="sub">' + esc(w.kind) + (w.queue_count ? ' · ' + (lang === "ru" ? "в очереди: " : "queued: ") + w.queue_count : "") + '</span></span>' +
          '<button class="btn sm ghost" onclick="NokcamUI.removeWebhook(\'' + esc(w.id) + '\')">' + (lang === "ru" ? "Убрать" : "Remove") + '</button></div>';
      }).join("");
      return rows + '<div class="row"><span class="label">' + (lang === "ru" ? "Вебхуки (HA, Discord, ntfy)" : "Webhooks (HA, Discord, ntfy)") + '<span class="sub">' + (lang === "ru" ? "Тревоги и сервисные сообщения на ваши эндпоинты" : "Alerts and service notices to your endpoints") + '</span></span>' +
        '<button class="btn sm secondary" onclick="NokcamUI.openWebhookSheet()">' + (lang === "ru" ? "Настроить" : "Configure") + '</button></div>';
    } catch (e) { return ""; }
  }

  function emailSectionHtml(lang) {
    if (!bridge || !bridge.getEmailStatus) return "";
    try {
      var e = JSON.parse(bridge.getEmailStatus()).email || {};
      var sub = e.enabled
        ? (e.smtp_host + " → " + (e.to_addrs || []).join(", ") + (e.last_error ? " · ⚠️ " + e.last_error.slice(0, 60) : ""))
        : (lang === "ru" ? "Тревоги и ежедневная сводка через VPS" : "Alerts and daily digest via VPS");
      return '<div class="row"><span class="label">Email<span class="sub">' + esc(sub) + '</span></span>' +
        '<button class="btn sm secondary" onclick="NokcamUI.openEmailSheet()">' + (lang === "ru" ? "Настроить" : "Configure") + '</button></div>';
    } catch (e) { return ""; }
  }

  NK.renderSettings = function (core) {
    var lang = state.lang;
    var st = core.settings || {};
    var sens = core.sensitivity != null ? core.sensitivity : 50;
    var night = st.night_schedule || { start_min: 1320, end_min: 420 };
    function hm(m) { return (m < 600 ? "0" : "") + Math.floor(m / 60) + ":" + (m % 60 < 10 ? "0" : "") + (m % 60); }
    var masked = core.masked_count || 0;
    var store = state.storage || {};
    var usedMb = Math.round((store.used_bytes || 0) / 1048576);
    var freeMb = Math.round((store.free_bytes || 0) / 1048576);
    var quota = store.quota_mb || st.quota_mb || 512;

    return '<h1 style="margin:0 0 10px">' + t("nav_settings") + '</h1>' +
      '<div class="card"><h2>' + (lang === "ru" ? "Профиль и объекты" : "Profile & sites") + '</h2>' +
      '<p class="muted" style="font-size:13px">' + (lang === "ru" ? "Вход по QR на других устройствах, несколько объектов и нераспределённые камеры без геолокации." : "QR sign-in on other devices, multiple sites and unassigned cameras without geolocation.") + '</p>' +
      '<button class="btn secondary" onclick="NokcamUI.openProfileSheet()">' + (lang === "ru" ? "Профиль и QR-вход" : "Profile & QR sign-in") + '</button>' +
      '<button class="btn ghost" onclick="NokcamUI.openSitesSheet()">' + (lang === "ru" ? "Объекты и нераспределённые устройства" : "Sites & unassigned devices") + '</button></div>' +
      '<div class="card"><h2>' + (lang === "ru" ? "Место и детектор" : "Place & detector") + '</h2>' +
      cameraRowHtml(st.camera_id) +
      '<div class="row"><div><span class="label">' + (lang === "ru" ? "Название места" : "Place name") + '</span><span class="sub">' + esc(core.place_name || state.place) + '</span></div>' +
        '<button class="btn sm secondary" onclick="NokcamUI.editPlaceName()">' + (lang === "ru" ? "Изменить" : "Edit") + "</button></div>" +
      '<div class="row"><span class="label">' + (lang === "ru" ? "Чувствительность" : "Sensitivity") + '</span><span class="value">' + sens + '%</span></div>' +
      '<input type="range" min="0" max="100" value="' + sens + '" onchange="NokcamUI.setSensitivity(this.value)">' +
      '<div class="row"><span class="label">' + (lang === "ru" ? "Только крупное движение" : "Large motion only") + '<span class="sub">' + (lang === "ru" ? "Игнорировать мелкие блики и тени" : "Ignore small glints and shadows") + '</span></span>' +
        toggleHtml(!!st.large_only, "NokcamUI.toggleLargeOnly()") + "</div>" +
      '<div class="row"><span class="label">' + (lang === "ru" ? "Время на выход" : "Exit delay") + '<span class="sub">' + (lang === "ru" ? "Сколько секунд есть, чтобы уйти до старта тревог" : "Time to leave before alerts start") + '</span></span><div class="chips exit-delay-chips" style="margin:0">' +
        [30, 60, 120].map(function (s) { var cur = st.exit_delay_secs || 60; return '<button class="chip ' + (cur === s ? "active" : "") + '" onclick="NokcamUI.setExitDelay(' + s + ')">' + (s < 60 ? s + " " + (lang === "ru" ? "с" : "s") : (s / 60) + " " + (lang === "ru" ? "мин" : "min")) + "</button>"; }).join("") + "</div></div>" +
      '<div class="row"><span class="label">' + (lang === "ru" ? "Зоны «не следить»" : "Ignored zones") + '<span class="sub">' + (lang === "ru" ? "Закрыто клеток: " : "Masked cells: ") + masked + " / 144</span></span>" +
        '<button class="btn sm secondary" onclick="NokcamUI.openZones()">' + (lang === "ru" ? "Настроить" : "Edit") + "</button></div></div>" +

      '<div class="card"><h2>' + (lang === "ru" ? "Ночной режим" : "Night mode") + '</h2>' +
      '<div class="row"><span class="label">' + (lang === "ru" ? "По расписанию" : "Scheduled") + '</span>' + toggleHtml(st.night_enabled !== false, "NokcamUI.toggleSetting(\'night_enabled\')") + "</div>" +
      '<div class="row"><span class="label">' + (lang === "ru" ? "Время ночи" : "Night hours") + '</span><div class="flex-gap-6" style="align-items:center">' +
        '<input type="time" style="width:96px;margin:0" value="' + hm(night.start_min) + '" onchange="NokcamUI.setNightTime(\'start\',this.value)">' +
        '<span>—</span><input type="time" style="width:96px;margin:0" value="' + hm(night.end_min) + '" onchange="NokcamUI.setNightTime(\'end\',this.value)"></div></div>' +
      '<div class="row"><span class="label">' + (lang === "ru" ? "Ночной слух" : "Night hearing") + '<span class="sub">' + (lang === "ru" ? "Реагировать на резкий звук, не сохраняя аудио" : "React to sharp sounds without saving audio") + '</span></span>' +
        toggleHtml(!!st.night_hearing, "NokcamUI.toggleSetting(\'night_hearing\')") + "</div>" +
      (core.has_flash ? '<div class="row"><span class="label">' + (lang === "ru" ? "Подсвечивать в темноте" : "Flash in the dark") + '<span class="sub">' + (lang === "ru" ? "Вспышка при тревоге или шорохе ночью" : "Torch on alert or night sound") + '</span></span>' + toggleHtml(!!st.flash_in_dark, "NokcamUI.toggleSetting(\'flash_in_dark\')") + "</div>" +
        '<div class="row"><span class="label">' + (lang === "ru" ? "Свечение фонарика" : "Torch duration") + '</span><div class="flex-gap-6" style="align-items:center"><input type="number" min="2" max="30" style="width:72px;margin:0" value="' + Math.round(((st.night_config && st.night_config.torch_duration_ms) || 7000) / 1000) + '" onchange="NokcamUI.setNightParam(\'torch_duration_ms\',this.value)"><span class="muted">' + (lang === "ru" ? "с" : "s") + '</span></div></div>' : "") + "</div>" +

      '<div class="card"><h2>' + (lang === "ru" ? "Звук и сирена" : "Sound & siren") + '</h2>' +
      '<div class="row"><span class="label">' + (lang === "ru" ? "Звук в записях" : "Record audio") + '<span class="sub">' + (lang === "ru" ? "В ряде стран требует предупреждения людей" : "May require notifying people by law") + '</span></span>' +
        toggleHtml(!!st.record_audio, "NokcamUI.toggleRecordAudio()") + "</div>" +
      '<div class="row"><span class="label">' + (lang === "ru" ? "Сирена по умолчанию" : "Default siren") + '</span><span class="value">' + (st.siren_default_secs || 30) + " " + (lang === "ru" ? "с" : "s") + '</span></div>' +
      '<div class="row"><span class="label">' + (lang === "ru" ? "Ролик события" : "Event clip length") + '<span class="sub">' + (lang === "ru" ? "Короткий ролик сразу открывается в Telegram" : "Short clip plays right in Telegram") + '</span></span><div class="chips" style="margin:0">' +
        [10, 15, 30].map(function (s) { var cur = st.event_clip_secs || 15; return '<button class="chip ' + (cur === s ? "active" : "") + '" onclick="NokcamUI.setEventClip(' + s + ')">' + s + " " + (lang === "ru" ? "с" : "s") + "</button>"; }).join("") + "</div></div>" +
      '<button class="btn secondary" onclick="NokcamUI.testSiren()">' + (lang === "ru" ? "Проверить тихо (3 с)" : "Quiet test (3 s)") + '</button></div>' +

      (bridge && bridge.isAiFilterEnabled ? aiFilterCardHtml(lang) : "") +
      autonomyCardHtml(lang) +

      '<div class="card"><h2>' + (lang === "ru" ? "Хранение" : "Storage") + '</h2>' +
      '<div class="row"><span class="label">' + (lang === "ru" ? "Занято записей" : "Used by recordings") + '</span><span class="value">' + usedMb + " / " + quota + " " + (lang === "ru" ? "МБ" : "MB") + '</span></div>' +
      '<div class="row"><span class="label">' + (lang === "ru" ? "Свободно на устройстве" : "Free on device") + '</span><span class="value">' + freeMb + " " + (lang === "ru" ? "МБ" : "MB") + '</span></div>' +
      '<label class="field-label" style="display:flex;justify-content:space-between">' + (lang === "ru" ? "Квота записей" : "Recording quota") + " <b>" + quota + " " + (lang === "ru" ? "МБ" : "MB") + '</b></label>' +
      '<input type="range" min="128" max="4096" step="64" value="' + quota + '" onchange="NokcamUI.setQuota(this.value)">' +
      '<p class="muted" style="margin:2px 0 8px">' + (lang === "ru"
        ? "При обычной активности оставшегося места хватит примерно на " + Math.max(1, Math.round((quota - usedMb) / (st.power_saving !== false ? 120 : 350))) + " дн. (зависит от числа тревог)"
        : "At typical activity the remaining quota lasts about " + Math.max(1, Math.round((quota - usedMb) / (st.power_saving !== false ? 120 : 350))) + " days") + '</p>' +
      '<div class="row"><span class="label">' + (lang === "ru" ? "Копия записей в папку" : "Copy recordings to folder") + '<span class="sub">' + esc((bridge && bridge.getExportFolderName && bridge.getExportFolderName()) || (lang === "ru" ? "По умолчанию — только в приложении" : "Default — inside the app")) + '</span></span>' +
        '<button class="btn sm secondary" onclick="NokcamUI.chooseExportFolder()">' + (lang === "ru" ? "Выбрать" : "Choose") + '</button></div>' +
      backupSectionHtml(lang) +
      webhookSectionHtml(lang) +
      emailSectionHtml(lang) +
      '<div class="row"><span class="label">' + (lang === "ru" ? "Обновления программы" : "App updates") + '</span><button class="btn sm secondary" onclick="NokcamUI.checkUpdates()">' + (lang === "ru" ? "Проверить" : "Check") + '</button></div>' +
      '<div class="row"><span class="label">' + (lang === "ru" ? "Экономить батарею без розетки" : "Save battery on battery power") + '</span>' + toggleHtml(st.power_saving !== false, "NokcamUI.toggleSetting(\'power_saving\')") + "</div>" +
      '<div class="row"><span class="label">' + (lang === "ru" ? "Режим «Фотоловушка»" : "Camera trap mode") + '<span class="sub">' + (lang === "ru" ? "Глубокий сон между снимками раз в минуту. В Doze пробуждение может задержаться до 5–9 минут." : "Deep sleep between 1-min shots. In Doze, wake-up may be delayed 5–9 min.") + '</span></span>' + toggleHtml(!!state.cameraTrap, "NokcamUI.toggleCameraTrap()") + "</div></div>" +

      '<div class="card"><h2>' + (lang === "ru" ? "Дополнительно" : "Advanced") + '</h2>' +
        accItem("tg", "Telegram", '<div class="row"><span class="label">' + (lang === "ru" ? "Ключ бота" : "Bot token") + '</span><button class="btn sm secondary" onclick="NokcamUI.go(\'telegram\')">' + (lang === "ru" ? "Заменить" : "Replace") + '</button></div>' +
          '<div class="row"><span class="label">' + (lang === "ru" ? "Отметка жизни раз в сутки" : "Daily heartbeat") + '</span>' + toggleHtml(st.heartbeat_enabled !== false, "NokcamUI.toggleSetting(\'heartbeat_enabled\')") + "</div>" +
          (bridge && bridge.isTechSilent ? '<div class="row"><span class="label">' + (lang === "ru" ? "Тихие технические уведомления" : "Silent technical alerts") + '<span class="sub">' + (lang === "ru" ? "Связь, питание и сторож камер — без звука; тревоги остаются громкими" : "Connectivity, power and watchdog stay silent; alarms stay loud") + '</span></span>' + toggleHtml(bridge.isTechSilent(), "NokcamUI.toggleTechSilent()") + '</div>' : "")) +
        accItem("sec", lang === "ru" ? "Безопасность и PIN" : "Security & PIN",
          '<button class="btn secondary" onclick="NokcamUI.changePin()">' + (lang === "ru" ? "Задать / изменить PIN" : "Set / change PIN") + "</button>" +
          namedPinsHtml(lang) +
          (bridge && bridge.getLocalRole && bridge.getLocalRole() === "Camera" && bridge.isAllowLocalDisarm
            ? '<div class="row" style="margin-top:10px"><span class="label">' + (lang === "ru" ? "Разрешать локальное снятие" : "Allow local disarm") + '<span class="sub">' + (lang === "ru" ? "Если выключено, при снятии на месте экран покажет «снята», но камера продолжит охранять и сообщит хабу" : "If off, local disarm shows as off on screen, but the camera keeps guarding and alerts the hub") + '</span></span>' + toggleHtml(bridge.isAllowLocalDisarm(), "NokcamUI.toggleLocalDisarmAllowed()") + '</div>'
            : "") +
          '<div class="row" style="margin-top:10px"><span class="label">' + (lang === "ru" ? "Полный сброс системы" : "Factory reset") + '<span class="sub">' + (lang === "ru" ? "Удаляет ключ бота, настройки и связи с камерами" : "Wipes bot token, settings and pairings") + '</span></span><button class="btn sm danger" onclick="NokcamUI.factoryReset()">' + (lang === "ru" ? "Сбросить" : "Reset") + '</button></div>') +
        accItem("cams", lang === "ru" ? "Камеры системы" : "System cameras", '<p class="muted">' + (lang === "ru" ? "Подключено дополнительных камер: " : "Extra cameras connected: ") + ((core.devices || []).length) + '</p><button class="btn secondary" onclick="NokcamUI.openPairSheet()">' + (lang === "ru" ? "Добавить камеру по QR или коду" : "Add camera via QR or code") + '</button>' +
          (bridge && bridge.testVpsSsh ? '<button class="btn secondary" style="margin-top:8px" onclick="NokcamUI.openVpsSheet()">' + ic("wifi", true) + (lang === "ru" ? "Головной на свой VPS (SSH)" : "Hub on your VPS (SSH)") + '</button>' : "") +
          ((core.devices || []).filter(function (d) { return d.role !== "Console"; }).length > 0 && state.role !== "Camera"
            ? '<div class="row" style="margin-top:10px"><span class="label">' + (lang === "ru" ? "Передать управление" : "Transfer control") + '<span class="sub">' + (lang === "ru" ? "Назначить другую камеру головной по PIN" : "Make another camera the hub with PIN") + '</span></span><button class="btn sm secondary" onclick="NokcamUI.openHubTransfer()">' + (lang === "ru" ? "Выбрать" : "Choose") + '</button></div>'
            : "") +
          (function () {
            // Show transfer only when the connection to the hub is actually lost (>5 min).
            if (!bridge || !bridge.getPairedHubInfo || !bridge.exportHubRecoveryCode || state.role !== "Camera") return "";
            try {
              var hi = JSON.parse(bridge.getPairedHubInfo() || "{}");
              if (!hi.paired || !hi.lastSeenMs || (Date.now() - hi.lastSeenMs) < 5 * 60 * 1000) return "";
            } catch (e) { return ""; }
            return '<div class="row" style="margin-top:10px"><span class="label">' + (lang === "ru" ? "Головное устройство не отвечает" : "Main device is offline") + '<span class="sub">' + (lang === "ru" ? "Если вы его заменили или сбросили, перенесите систему на новое" : "If you replaced or reset it, move the system to the new one") + '</span></span><button class="btn sm secondary" onclick="NokcamUI.showHubRecoveryCode()">' + (lang === "ru" ? "Перенести" : "Move") + '</button></div>';
          })()) +
        accItem("app", lang === "ru" ? "Приложение и тема" : "App & theme",
          '<div class="row"><span class="label">' + (lang === "ru" ? "Язык" : "Language") + '</span><div class="chips" style="margin:0"><button class="chip ' + (lang === "ru" ? "active" : "") + '" onclick="NokcamUI.setLang(\'ru\')">RU</button><button class="chip ' + (lang === "en" ? "active" : "") + '" onclick="NokcamUI.setLang(\'en\')">EN</button></div></div>' +
          '<div class="row"><span class="label">' + (lang === "ru" ? "Тема оформления" : "Theme") + '</span><div class="chips" style="margin:0">' +
            [["auto", "Auto"], ["light", "☀"], ["dark", "◐"]].map(function (th) { return '<button class="chip ' + (state.theme === th[0] ? "active" : "") + '" onclick="NokcamUI.setTheme(\'' + th[0] + '\')">' + th[1] + "</button>"; }).join("") + "</div></div>" +
          '<div class="row"><span class="label">' + (lang === "ru" ? "Цветовое направление" : "Color palette") + '</span><div class="chips" style="margin:0">' +
            [["forest", lang === "ru" ? "Лес" : "Forest"], ["graphite", lang === "ru" ? "Графит" : "Graphite"], ["home", lang === "ru" ? "Очаг" : "Home"]].map(function (pl) {
              return '<button class="chip ' + ((state.palette || "forest") === pl[0] ? "active" : "") + '" onclick="NokcamUI.setPalette(\'' + pl[0] + '\')">' + pl[1] + '</button>';
            }).join("") + "</div></div>" +
          '<div class="row"><span class="label">' + (lang === "ru" ? "Режим «Незаметно»" : "Stealth mode") + '</span>' + toggleHtml(!!st.stealth_mode, "NokcamUI.toggleStealth()") + "</div>" +
          '<div class="row"><span class="label">' + (lang === "ru" ? "Перенос настроек" : "Transfer settings") + '</span><div class="flex-gap-6"><button class="btn sm secondary" onclick="NokcamUI.exportSettings()">' + (lang === "ru" ? "Выгрузить" : "Export") + '</button><button class="btn sm secondary" onclick="NokcamUI.importSettings()">' + (lang === "ru" ? "Загрузить" : "Import") + "</button></div></div>" +
          '<p class="muted">nokcam 0.1.0 · AGPL-3.0 · github.com/nokcam/nokcam</p>') +
      "</div>";
  };

  NK.renderHelp = function () {
    var lang = state.lang;
    var healthHtml = "";
    if (state.health && state.health.links) {
      healthHtml = state.health.links.map(function (l) {
        var icon = l.idle ? '<span class="muted">' + ic("check", true) + '</span>'
          : l.ok ? '<span class="ok-text">' + ic("check", true) + '</span>'
          : '<span class="warn-text">' + ic("alert", true) + "</span>";
        var action = (!l.ok && l.code && l.code.indexOf("TG-") === 0)
          ? '<button class="btn sm secondary" onclick="NokcamUI.go(\'telegram\')">' + (lang === "ru" ? "Подключить" : "Connect") + "</button>"
          : (l.code ? '<span class="warn-text">' + l.code + "</span>" : icon);
        return '<div class="row"><span class="label">' + esc(l.kind) + '<span class="sub">' + esc(l.detail) + '</span></span>' + action + "</div>";
      }).join("");
    }
    var faq = (NK.FAQ[lang] || NK.FAQ.ru).map(function (f) { return accItem("faq", f[0], "<p>" + f[1] + "</p>"); }).join("");
    var errs = (NK.ERRORS[lang] || NK.ERRORS.ru).map(function (e) { return accItem("err", "<b>" + e[0] + "</b> · " + e[1], "<p>" + e[2] + "</p>"); }).join("");
    return '<h1 style="margin:0 0 10px">' + t("nav_help") + '</h1>' + capabilitiesHtml() +
      '<div class="card"><h2>' + (lang === "ru" ? "Самодиагностика" : "Self-diagnostics") + '</h2>' +
      (healthHtml || '<p class="muted">' + (lang === "ru" ? "Проверим камеру, память, сеть, Telegram и туннель." : "Checks camera, storage, network, Telegram and tunnel.") + "</p>") +
      '<button class="btn" onclick="NokcamUI.runHealth()">' + t("check_all") + '</button>' +
      '<button class="btn secondary" onclick="NokcamUI.shareDiag()">' + ic("share", true) + t("export_diag") + "</button></div>" +
      '<div class="card"><h2>' + (lang === "ru" ? "Коды неполадок" : "Error codes") + '</h2>' + errs + "</div>" +
      '<div class="card"><h2>FAQ</h2>' + faq + "</div>";
  };

  NK.render = function () {
    NK.applyTheme();
    NK.refreshCore();
    var app = document.getElementById("app");
    var top = document.getElementById("topBar");
    var tabs = document.getElementById("tabs");
    var inWizard = state.step !== "main";
    var showStandby = !inWizard && !state.subScreen && state.tab === "home" &&
      state.core && state.core.guard === "armed" && Date.now() > state.controlUnlockedUntil;
    if (document.body.classList) document.body.classList.toggle("standby-active", !!showStandby);

    top.style.display = inWizard ? "flex" : "none";
    tabs.style.display = inWizard ? "none" : "flex";
    app.style.paddingTop = "";
    for (var b in NK.STR.ru) {
      if (state.appliedLang === state.lang) break;
      var nodes = document.querySelectorAll('[data-i18n="' + b + '"]');
      for (var i = 0; i < nodes.length; i++) nodes[i].textContent = t(b);
    }
    state.appliedLang = state.lang;

    if (inWizard) {
      NK.renderWizard();
      return;
    }
    if (showStandby) {
      top.style.display = "none";
      tabs.style.display = "none";
      app.style.paddingTop = "0";
      app.innerHTML = NK.renderStandby(state.core);
      if (bridge && bridge.setPreviewEnabled) bridge.setPreviewEnabled(false);
      return;
    }
    if (state.subScreen === "zones") {
      top.style.display = "flex";
      document.getElementById("stepLabel").textContent = "";
      var back = document.getElementById("backBtn");
      back.style.display = "inline-flex";
      back.innerHTML = ic("chevron", true) + "<span>" + t("back") + "</span>";
      back.onclick = function () { NokcamUI.closeZones(); };
      tabs.style.display = "none";
      app.innerHTML = '<div class="screen">' + NK.renderZones() + "</div>";
      NK.startPreview();
      return;
    }

    var tabBtns = tabs.querySelectorAll("button[data-tab]");
    for (var j = 0; j < tabBtns.length; j++) {
      tabBtns[j].className = tabBtns[j].getAttribute("data-tab") === state.tab ? "active" : "";
    }
    var staticHtml = "";
    if (state.tab === "events") {
      if (bridge && bridge.setPreviewEnabled) bridge.setPreviewEnabled(false);
      staticHtml = '<div class="screen">' + NK.renderEvents(state.core || {}) + "</div>";
    } else if (state.tab === "settings") {
      if (bridge && bridge.setPreviewEnabled) bridge.setPreviewEnabled(false);
      NK.refreshStorage();
      staticHtml = '<div class="screen">' + NK.renderSettings(state.core || {}) + "</div>";
    } else if (state.tab === "help") {
      if (bridge && bridge.setPreviewEnabled) bridge.setPreviewEnabled(false);
      staticHtml = '<div class="screen">' + NK.renderHelp() + "</div>";
    }
    if (staticHtml) {
      // Skip layout and image re-decoding when neither the state nor the tab changed.
      if (staticHtml !== state.lastStaticHtml || !app.firstChild) {
        app.innerHTML = staticHtml;
        state.lastStaticHtml = staticHtml;
      }
      return;
    }
    state.lastStaticHtml = "";
    var structKey = NK.homeStructureKey(state.core || {});
    // If the home structure has not changed, update text only: recreating the DOM
    // reloads the MJPEG iframe and turns the local preview into a slideshow.
    if (state.lastHomeStructKey === structKey && document.querySelector(".home-screen")) {
      NK.patchHomeDynamic(state.core || {});
      NK.updateRecBadge();
      return;
    }
    state.lastHomeStructKey = structKey;
    app.innerHTML = '<div class="screen">' + NK.renderHome(state.core || {}) + "</div>";
    NK.patchHomeDynamic(state.core || {});
    NK.startPreview();
    NK.refreshWifi();
    NK.updateRecBadge();
  };

  window.onCameraPermission = function (granted) {
    if (granted) { state.cameraGranted = true; NK.persist(); if (state.step === "permissions") NK.render(); }
  };
  window.onReliabilityState = function (s) {
    var changed = false;
    if (s.notifications && !state.notificationsGranted) { state.notificationsGranted = true; changed = true; }
    if (s.batteryExempt && !state.batteryExempt) { state.batteryExempt = true; changed = true; }
    if (changed) { NK.persist(); if (state.step === "permissions") NK.render(); }
  };
  // Periodic permission re-check (owner decision 21.12): revoked permissions downgrade guard reliability.
  window.onGuardReadiness = function (j) {
    state.guardReadiness = j;
    if (state.tab === "home" || state.step === "permissions") NK.render();
  };
  window.onPreviewFrame = function (base64, motion) {
    NK.setLastCamFrame(base64);
    var img = document.getElementById("camFrame");
    if (img) {
      img.src = "data:image/jpeg;base64," + base64;
      var ph = document.getElementById("previewPh");
      if (ph) ph.style.display = "none";
    }
    var grid = document.getElementById("motionGrid");
    if (grid && grid.getAttribute("data-hits") === "1" && bridge && bridge.status) {
      try {
        var st = JSON.parse(bridge.status());
        var map = st.changed_map || "";
        var cells = grid.children;
        for (var i = 0; i < cells.length && i < map.length; i++) {
          if (cells[i].className !== "cell-mask") cells[i].className = map.charAt(i) === "1" ? "hit" : "";
        }
      } catch (e) {}
    }
    if (motion >= 1 && state.step === "test" && !state.motionOk) {
      state.motionOk = true;
      var el = document.getElementById("testStatus");
      if (el) { el.className = "ok-text"; el.innerHTML = ic("check", true) + " " + t("test_ok"); }
    }
  };
  window.onDisarmResult = function (res) {
    if (res.result === "disarmed") {
      NK.closeSheet();
      NK.toast(state.lang === "ru" ? "Охрана снята" : "Guard disarmed");
      NK.render();
    } else if (res.result === "wrong") {
      NK.openPinSheet(res.pause_ms > 0 ? (state.lang === "ru" ? "Неверный PIN. Пауза " : "Wrong PIN. Wait ") + Math.ceil(res.pause_ms / 1000) + " " + (state.lang === "ru" ? "с" : "s") : (state.lang === "ru" ? "Неверный PIN" : "Wrong PIN"));
    } else if (res.result === "wait") {
      NK.openPinSheet((state.lang === "ru" ? "Подождите " : "Wait ") + Math.ceil(res.remaining_ms / 1000) + " " + (state.lang === "ru" ? "с" : "s"));
    }
  };

  var painting = false;
  var paintVal = "1";

  window.onWebRtcFallback = function () {
    if (window.NokcamUI && state.lastLiveCamId) NokcamUI.openRemoteMjpeg(state.lastLiveCamId);
  };

  window.NokcamUI = {
    pullGuardReadiness: function () {
      if (bridge && bridge.guardReadinessJson) {
        try { window.onGuardReadiness(JSON.parse(bridge.guardReadinessJson())); } catch (e) { /* keep previous */ }
      }
    },
    acceptConfirm: NK.acceptConfirm,
    openPairSheet: function () { state.pairTab = "host"; NK.openPairSheet(); },
    openJoinSheet: function () { state.pairTab = "join"; state.pairBusy = false; NK.openPairSheet(); },
    togglePairManual: function () { state.pairManual = !state.pairManual; NK.openPairSheet(); },
    setPairTab: function (tab) { state.pairTab = tab; NK.openPairSheet(); },
    setPairRole: function (role) {
      var z = document.getElementById("pairZone");
      if (z) state.pairZone = z.value;
      state.pairRole = role; NK.openPairSheet();
    },
    scanQr: function () {
      state.pairBusy = true;
      NK.openPairSheet();
      if (bridge && bridge.startQrScan) bridge.startQrScan();
    },
    submitManualPair: function () {
      var ip = document.getElementById("pairIp");
      var code = document.getElementById("pairCode");
      var zone = document.getElementById("pairZone");
      if (!code || !code.value.trim()) { NK.toast(state.lang === "ru" ? "Введите 6-значный код с экрана хаба" : "Enter the 6-digit code from the hub screen"); return; }
      state.pairBusy = true;
      NK.openPairSheet();
      setTimeout(function () {
        if (bridge && bridge.pairWithCode) window.onLanPaired(JSON.parse(bridge.pairWithCode(
          (ip && ip.value.trim() ? ip.value.trim() : ""), code.value.trim(), state.qrP2pAddr || "",
          state.pairRole || "Camera", zone && zone.value.trim() ? zone.value.trim() : "Основная"
        )));
      }, 60);
    },
    toggleCamTile: function (id) { state.expandedCam = state.expandedCam === id ? null : id; NK.render(); },
    toggleLocalGuard: function () {
      var g = state.core && state.core.guard;
      if (g === "armed" || g === "arming") NokcamUI.requestDisarm();
      else NokcamUI.startPreFlight();
    },
    toggleLocalDisarmAllowed: function () {
      if (!bridge || !bridge.isAllowLocalDisarm || !bridge.setAllowLocalDisarm) return;
      bridge.setAllowLocalDisarm(!bridge.isAllowLocalDisarm());
      NK.render();
    },
    toggleAiFilter: function () {
      if (!bridge || !bridge.isAiFilterEnabled) return;
      bridge.setAiFilterEnabled(!bridge.isAiFilterEnabled());
      NK.render();
    },
    openAiModelSheet: function () {
      var ru = state.lang === "ru";
      var list = [];
      try { list = JSON.parse(bridge.getAiModelCatalog() || "[]"); } catch (e) {}
      var rows = list.map(function (m) {
        var dis = !m.enabled;
        var action = m.downloading
          ? '<span class="muted">' + (ru ? "Загрузка…" : "Downloading…") + '</span>'
          : dis
            ? '<span class="muted">🔒</span>'
            : m.selected
              ? '<span class="ok-text">✓</span>'
              : m.downloaded
                ? '<button class="btn sm secondary" onclick="NokcamUI.selectAiModel(\'' + m.id + '\')">' + (ru ? "Выбрать" : "Select") + '</button>'
                : '<button class="btn sm secondary" onclick="NokcamUI.downloadAiModel(\'' + m.id + '\')">' + (ru ? "Скачать" : "Download") + ' (' + m.size_mb + ' МБ)</button>';
        return '<div class="row" style="' + (dis ? "opacity:0.45" : "") + '"><span class="label">' + esc(m.title) +
          '<span class="sub">' + esc(dis ? m.reason : (ru ? m.summary_ru : m.summary_en)) + '</span></span>' + action + '</div>';
      }).join("");
      NK.openSheet('<h2>' + (ru ? "Модель ИИ-фильтра" : "AI filter model") + '</h2>' +
        '<p class="muted">' + (ru ? "Модели распознают человека, кошку и собаку локально по событию движения. На слабых устройствах тяжёлые модели недоступны." : "Models detect person, cat and dog locally on motion events. Heavy models are disabled on weak devices.") + '</p>' +
        rows + '<button class="btn ghost" onclick="NokcamUI.closeSheet()">' + (ru ? "Закрыть" : "Close") + '</button>');
    },
    selectAiModel: function (id) {
      if (bridge && bridge.selectAiModel(id)) { NK.closeSheet(); NK.toast(state.lang === "ru" ? "Модель выбрана" : "Model selected"); NK.render(); }
    },
    downloadAiModel: function (id) {
      if (bridge && bridge.downloadAiModel) { bridge.downloadAiModel(id); NK.openAiModelSheet(); }
    },
    toggleTechSilent: function () {
      if (bridge && bridge.setTechSilent && bridge.isTechSilent) {
        bridge.setTechSilent(!bridge.isTechSilent());
        NK.render();
      }
    },
    previewDiagnostic: function () {
      if (!bridge || !bridge.getDiagnosticReport) return;
      var ru = state.lang === "ru";
      var report = bridge.getDiagnosticReport();
      NK.openSheet(
        '<h2>' + (ru ? "Анонимный отчёт о совместимости" : "Anonymous compatibility report") + '</h2>' +
        '<p class="muted">' + (ru ? "В отчёт не входят IP-адрес, серийный номер, название места или ключи. Отправка — только через выбранное вами приложение." : "No IP, serial number, place name or keys. Shared only via the app you choose.") + '</p>' +
        '<pre style="white-space:pre-wrap;font-size:11px;background:var(--surface-container);padding:10px;border-radius:8px;max-height:260px;overflow:auto">' + esc(report) + '</pre>' +
        '<button class="btn" onclick="bridge.shareDiagnosticReport()">' + (ru ? "Поделиться отчётом" : "Share report") + '</button>' +
        '<button class="btn ghost" onclick="NokcamUI.closeSheet()">' + t("cancel") + '</button>'
      );
    },
    openVpsSheet: function () {
      var ru = state.lang === "ru";
      state.vpsAuthMode = state.vpsAuthMode || "password";
      var byPass = state.vpsAuthMode !== "key";
      var vpsActive = false;
      try { vpsActive = !!(bridge && bridge.isVpsHubActive && bridge.isVpsHubActive()); } catch (e) { vpsActive = false; }
      NK.openSheet(
        '<h2>' + (ru ? "Головной узел на своём VPS" : "Hub on your own VPS") + '</h2>' +
        (vpsActive
          ? '<p class="ok-text">' + (ru ? "VPS активен: бот Telegram опрашивается только с VPS, статусы камер синхронизируются сюда каждые 15 с." : "VPS active: Telegram bot is polled on the VPS only; camera states sync every 15 s.") + '</p>' +
            '<div class="chips">' +
              '<button class="btn sm secondary" onclick="NokcamUI.vpsManage(\'status\')">' + (ru ? "Статус" : "Status") + '</button>' +
              '<button class="btn sm secondary" onclick="NokcamUI.vpsManage(\'update\')">' + (ru ? "Обновить" : "Update") + '</button>' +
              '<button class="btn sm secondary" onclick="NokcamUI.vpsManage(\'restart\')">' + (ru ? "Перезапустить" : "Restart") + '</button>' +
            '</div>' +
            '<div class="chips" style="margin-top:6px">' +
              '<button class="btn sm ghost" onclick="NokcamUI.vpsConfirm(\'reboot\')">' + (ru ? "Перезагрузить VPS" : "Reboot VPS") + '</button>' +
              '<button class="btn sm danger" onclick="NokcamUI.vpsConfirm(\'uninstall\')">' + (ru ? "Удалить nokcam с VPS" : "Uninstall nokcam") + '</button>' +
            '</div>' +
            '<div id="vpsManageMsg" class="muted" style="margin-top:8px;white-space:pre-wrap"></div>' +
            '<div class="row" style="margin-top:6px"><span class="label">' + (ru ? "Собственный релей P2P (фолбэк на n0)" : "Own P2P relay (fallback to n0)") + '</span>' + toggleHtml(state.vpsRelayOn !== false, 'NokcamUI.toggleVpsRelay()') + '</div>' +
            '<button class="btn secondary" onclick="NokcamUI.openVpsBufferSheet()">' + (ru ? "Буфер медиа на VPS" : "VPS media buffer") + '</button>' +
            '<button class="btn ghost" onclick="NokcamUI.reclaimBot()">' + (ru ? "Вернуть опрос бота на этот телефон" : "Poll bot on this phone again") + '</button>'
          : '<p class="muted">' + (ru ? "Три шага: введите данные → проверим SSH и Docker → установим стек в ~/nokcam с автоматическим откатом при сбое. Данные хранятся в защищённом хранилище Android." : "Three steps: enter credentials → test SSH & Docker → deploy into ~/nokcam with automatic rollback. Credentials stay in Android Keystore.") + '</p>') +
        '<div id="vpsStep1">' +
          '<div class="chips"><button class="chip ' + (byPass ? "active" : "") + '" onclick="NokcamUI.setVpsAuth(\'password\')">' + (ru ? "По паролю" : "Password") + '</button>' +
          '<button class="chip ' + (!byPass ? "active" : "") + '" onclick="NokcamUI.setVpsAuth(\'key\')">' + (ru ? "По ключу" : "SSH key") + '</button>' +
          '<button class="chip" onclick="NokcamUI.toggleVpsTokenImport()">' + (ru ? "Импорт токеном" : "Import token") + '</button></div>' +
          (state.vpsTokenImport
            ? '<label class="field-label">NOKVPS1:…</label><textarea id="vpsToken" rows="3" style="width:100%" placeholder="NOKVPS1:eyJ..."></textarea><button class="btn sm secondary" onclick="NokcamUI.importVpsToken()">' + (ru ? "Заполнить из токена" : "Fill from token") + '</button>'
            : "") +
          '<label class="field-label">' + (ru ? "Адрес VPS (IP или домен)" : "VPS address (IP or domain)") + '</label><input type="text" id="vpsHost" placeholder="203.0.113.10" value="' + esc(state.vpsDraft && state.vpsDraft.host || "") + '">' +
          '<label class="field-label">' + (ru ? "SSH-порт" : "SSH port") + '</label><input type="number" id="vpsPort" value="' + esc(state.vpsDraft && state.vpsDraft.port || "22") + '" min="1" max="65535">' +
          '<label class="field-label">' + (ru ? "Пользователь" : "User") + '</label><input type="text" id="vpsUser" placeholder="root" value="' + esc(state.vpsDraft && state.vpsDraft.user || "") + '">' +
          (byPass
            ? '<label class="field-label">' + (ru ? "Пароль SSH" : "SSH password") + '</label><input type="password" id="vpsPassword" autocomplete="off" value="' + esc(state.vpsDraft && state.vpsDraft.password || "") + '">'
            : '<label class="field-label">' + (ru ? "Приватный ключ (PEM / OpenSSH)" : "Private key (PEM / OpenSSH)") + '</label><textarea id="vpsKey" rows="5" style="width:100%" placeholder="-----BEGIN OPENSSH PRIVATE KEY-----">' + esc(state.vpsDraft && state.vpsDraft.key || "") + '</textarea>' +
              '<label class="field-label">' + (ru ? "Парольная фраза ключа (если задана)" : "Key passphrase (if set)") + '</label><input type="password" id="vpsPassphrase" autocomplete="off">') +
          '<p id="vpsMsg" class="muted"></p>' +
          '<button class="btn" onclick="NokcamUI.testVps()">' + (ru ? "1. Проверить SSH и Docker" : "1. Test SSH & Docker") + '</button>' +
          '<button class="btn ghost" onclick="NokcamUI.closeSheet()">' + t("cancel") + '</button>' +
        '</div>' +
        '<div id="vpsStep2" style="display:none">' +
          '<p class="ok-text" id="vpsDockerInfo"></p>' +
          '<p class="muted">' + (ru ? "Скачаем готовый образ nokcam-server, перенесём камеры и запустим бота. Обычно занимает 1–3 минуты." : "Pulls the prebuilt nokcam-server image, imports cameras and starts the bot. Usually takes 1–3 minutes.") + '</p>' +
          '<button class="btn" onclick="NokcamUI.deployVps()">' + (ru ? "2. Установить головной узел" : "2. Deploy hub") + '</button>' +
          '<button class="btn ghost" onclick="NokcamUI.openVpsSheet()">' + t("back") + '</button>' +
        '</div>'
      );
    },
    setVpsAuth: function (mode) { state.vpsAuthMode = mode; NokcamUI.openVpsSheet(); },
    toggleVpsTokenImport: function () { state.vpsTokenImport = !state.vpsTokenImport; NokcamUI.openVpsSheet(); },
    importVpsToken: function () {
      var ru = state.lang === "ru";
      var raw = ((document.getElementById("vpsToken") || {}).value || "").trim();
      try {
        if (raw.indexOf("NOKVPS1:") !== 0) throw new Error("bad prefix");
        var b64 = raw.substring(8).replace(/-/g, "+").replace(/_/g, "/");
        while (b64.length % 4) b64 += "=";
        var bin = atob(b64);
        var bytes = new Uint8Array(bin.length);
        for (var i = 0; i < bin.length; i++) bytes[i] = bin.charCodeAt(i);
        var obj = JSON.parse(new TextDecoder("utf-8").decode(bytes));
        state.vpsDraft = obj;
        state.vpsAuthMode = obj.key ? "key" : "password";
        state.vpsTokenImport = false;
        NokcamUI.openVpsSheet();
      } catch (e) { NK.toast(ru ? "Не удалось прочитать токен NOKVPS1" : "Invalid NOKVPS1 token"); }
    },
    testVps: function () {
      var ru = state.lang === "ru";
      var host = (document.getElementById("vpsHost") || {}).value || "";
      var port = parseInt((document.getElementById("vpsPort") || {}).value || "22", 10);
      var user = (document.getElementById("vpsUser") || {}).value || "";
      var keyEl = document.getElementById("vpsKey");
      var passEl = document.getElementById("vpsPassword");
      var key = keyEl ? keyEl.value : "";
      var password = passEl ? passEl.value : "";
      var passphrase = (document.getElementById("vpsPassphrase") || {}).value || "";
      var msg = document.getElementById("vpsMsg");
      if (msg) msg.textContent = ru ? "Подключаемся…" : "Connecting…";
      setTimeout(function () {
        var res = JSON.parse(bridge.testVpsSsh(host.trim(), port, user.trim(), key, passphrase, password));
        if (res.ok) {
          document.getElementById("vpsStep1").style.display = "none";
          document.getElementById("vpsStep2").style.display = "block";
          document.getElementById("vpsDockerInfo").textContent = "✓ " + (res.docker || "Docker OK");
        } else if (msg) {
          msg.innerHTML = esc(res.error || "Error") +
            (res.step === "docker" && res.canInstall
              ? '<br><button class="btn sm secondary" style="margin-top:8px" onclick="NokcamUI.installVpsDocker()">' + (ru ? "Установить Docker автоматически" : "Install Docker automatically") + '</button>'
              : "");
        }
      }, 50);
    },
    installVpsDocker: function () {
      var ru = state.lang === "ru";
      NK.openSheet('<h2>' + (ru ? "Установка Docker…" : "Installing Docker…") + '</h2><p class="muted">' + (ru ? "Скачиваем и запускаем официальный установщик get.docker.com. Это займёт 1–3 минуты." : "Downloading and running the official get.docker.com installer. This takes 1–3 minutes.") + '</p>');
      setTimeout(function () {
        var res = JSON.parse(bridge.installVpsDocker());
        NK.openSheet(
          '<h2>' + (res.ok ? (ru ? "Docker готов" : "Docker ready") : (ru ? "Ошибка установки Docker" : "Docker install failed")) + '</h2>' +
          '<p class="' + (res.ok ? "ok-text" : "warn-text") + '">' + esc(res.ok ? (res.docker || "Docker OK") : (res.error || "Error")) + '</p>' +
          (res.ok
            ? '<button class="btn" onclick="NokcamUI.openVpsSheet()">' + (ru ? "Перейти к установке nokcam" : "Continue to nokcam deploy") + '</button>'
            : '<button class="btn ghost" onclick="NokcamUI.openVpsSheet()">' + t("back") + '</button>')
        );
      }, 50);
    },
    deployVps: function () {
      var ru = state.lang === "ru";
      NK.openSheet('<h2>' + (ru ? "Установка на VPS…" : "Deploying to VPS…") + '</h2><p class="muted">' + (ru ? "Клонируем репозиторий, собираем Docker-образ и запускаем coturn. Это может занять до 8 минут." : "Cloning repo, building Docker image and starting coturn. Up to 8 minutes.") + '</p>');
      setTimeout(function () {
        var res = JSON.parse(bridge.deployVps());
        NK.openSheet(
          '<h2>' + (res.ok ? (ru ? "Головной узел установлен" : "Hub deployed") : (ru ? "Ошибка установки" : "Deployment failed")) + '</h2>' +
          '<p class="' + (res.ok ? "ok-text" : "warn-text") + '">' + esc(res.ok ? (ru ? "Сервер отвечает на /api/status. Реестр камер перенесён, бот Telegram теперь опрашивается только с VPS — конфликта 409 не будет." : "Server responds on /api/status. Camera registry imported; Telegram bot now polls only on the VPS.") : (res.error || "Error")) + '</p>' +
          (res.ok ? '<p class="muted">' + esc(res.status || "") + '</p>' : "") +
          '<button class="btn" onclick="NokcamUI.closeSheet()">' + t("save") + '</button>'
        );
      }, 50);
    },
    reclaimBot: function () {
      var ru = state.lang === "ru";
      if (bridge && bridge.setVpsHubActive) bridge.setVpsHubActive(false);
      NK.toast(ru ? "Опрос бота возвращён на этот телефон" : "Bot polling returned to this phone");
      NokcamUI.closeSheet();
    },
    vpsConfirm: function (action) {
      var ru = state.lang === "ru";
      var label = action === "reboot"
        ? (ru ? "Перезагрузить VPS? VPN и сервисы поднимутся автоматически через ~1 минуту." : "Reboot VPS? VPN and services will auto-start in ~1 minute.")
        : (ru ? "Удалить контейнеры nokcam с VPS? VPN и другие сервисы не пострадают. Данные хранилища будут удалены." : "Remove nokcam containers from VPS? VPN and other services stay untouched. Stored data will be wiped.");
      NK.openSheet(
        '<h2>' + (ru ? "Подтверждение" : "Confirm") + '</h2><p>' + esc(label) + '</p>' +
        '<button class="btn danger" onclick="NokcamUI.vpsManage(\'' + action + '\', true)">' + (ru ? "Подтвердить" : "Confirm") + '</button>' +
        '<button class="btn ghost" onclick="NokcamUI.openVpsSheet()">' + t("cancel") + '</button>'
      );
    },
    vpsManage: function (action, confirmed) {
      var ru = state.lang === "ru";
      if ((action === "reboot" || action === "uninstall") && !confirmed) { NokcamUI.vpsConfirm(action); return; }
      var workingText = action === "update"
        ? (ru ? "Сервер временно передаёт управление приложению и обновляется. Камеры продолжают работать." : "The server is handing over control and updating. Cameras keep working.")
        : action;
      NK.openSheet('<h2>' + (ru ? "Выполняется…" : "Working…") + '</h2><p class="muted">' + esc(workingText) + '</p>');
      setTimeout(function () {
        var res = JSON.parse(bridge.manageVps(action, action === "uninstall"));
        var okText = action === "update"
          ? esc(res.output || (ru ? "Сервер обновлён" : "Server updated"))
          : esc(res.output || "OK");
        var errText = res.rolled_back
          ? (ru ? "Не удалось проверить новую версию — возвращена предыдущая. " : "Health check failed — rolled back. ") + esc(res.error || "")
          : esc(res.error || "Error");
        NK.openSheet(
          '<h2>' + (res.ok ? (ru ? "Готово" : "Done") : (ru ? "Ошибка" : "Error")) + '</h2>' +
          '<p class="muted" style="white-space:pre-wrap">' + (res.ok ? okText : errText) + '</p>' +
          '<button class="btn" onclick="NokcamUI.openVpsSheet()">' + (ru ? "Назад к VPS" : "Back to VPS") + '</button>'
        );
      }, 50);
    },
    shareRemoteCamViaVps: function (id) {
      var ru = state.lang === "ru";
      if (!bridge || !bridge.shareRemoteCamViaVps) return;
      var res = JSON.parse(bridge.shareRemoteCamViaVps(id, 600));
      if (!res.ok) { NK.toast(res.error || "VPS offline"); return; }
      var url = res.full_url || res.url;
      var mins = Math.round((res.expires_in_secs || 600) / 60);
      NK.openSheet(
        '<h2>' + (ru ? "Гостевая ссылка на камеру" : "Guest camera link") + '</h2>' +
        '<p class="muted">' + (ru ? "Действует " + mins + " мин. Открывает только живой эфир этой камеры без доступа к настройкам и архиву." : "Valid for " + mins + " min. Grants live view of this camera only, without settings or archive access.") + '</p>' +
        '<input type="text" id="guestLinkInput" readonly value="' + esc(url) + '" style="width:100%;padding:10px;border-radius:8px;background:var(--surface-container);color:var(--on-surface)" onclick="this.select()">' +
        '<button class="btn" style="margin-top:10px" onclick="NokcamUI.copyGuestLink()">' + ic("share", true) + (ru ? "Скопировать ссылку" : "Copy link") + '</button>' +
        '<button class="btn ghost" onclick="NokcamUI.closeSheet()">' + t("close") + '</button>'
      );
    },
    copyGuestLink: function () {
      var el = document.getElementById("guestLinkInput");
      if (!el) return;
      var done = function () { NK.toast(state.lang === "ru" ? "Ссылка скопирована" : "Link copied"); };
      if (navigator.clipboard && navigator.clipboard.writeText) {
        navigator.clipboard.writeText(el.value).then(done, function () { el.select(); document.execCommand("copy"); done(); });
      } else {
        el.select(); document.execCommand("copy"); done();
      }
    },
    toggleVpsRelay: function () {
      var ru = state.lang === "ru";
      state.vpsRelayOn = !(state.vpsRelayOn !== false);
      NokcamUI.vpsManage(state.vpsRelayOn ? "relay_on" : "relay_off");
    },
    toggleDeviceGuard: function (id, armed) {
      if (!bridge || !bridge.setDeviceGuard) return;
      var res = JSON.parse(bridge.setDeviceGuard(id, armed));
      if (res.ok) NK.toast(armed ? (state.lang === "ru" ? "Ставлю камеру на охрану…" : "Arming camera…") : (state.lang === "ru" ? "Снимаю камеру с охраны…" : "Disarming camera…"));
      else NK.toast(res.error || "Error");
    },
    zoomStep: function (dir) {
      if (!bridge || !bridge.setZoom) return;
      var cur = state.zoomRatio || 1.0;
      var next = Math.round((cur + (dir > 0 ? 0.5 : -0.5)) * 10) / 10;
      try {
        var res = JSON.parse(bridge.setZoom(next));
        if (res && res.ok) {
          state.zoomRatio = res.ratio;
          var lbl = document.getElementById("zoomVal");
          if (lbl) lbl.textContent = Number(res.ratio).toFixed(1) + "×";
        } else if (state.zoomRatio !== 1.0 && bridge.getZoomState) {
          state.zoomRatio = 1.0;
        }
      } catch (e) { console.warn("zoomStep failed", e); }
    },
    unlockScreen: function () {
      if (!state.pinSet) {
        state.controlUnlockedUntil = Date.now() + 120000;
        NK.render();
        return;
      }
      NK.openPinSheet("");
    },
    lockScreen: function () {
      state.controlUnlockedUntil = 0;
      NK.closeSheet();
      NK.render();
    },
    go: NK.go,
    closeSheet: NK.closeSheet,
    tab: function (tab) {
      state.step = "main";
      if (tab === "home") state.onboarded = true;
      state.tab = tab; state.subScreen = null;
      NK.persist(); NK.render();
    },
    openSettings: function () { this.tab("settings"); },
    setLang: function (l) { state.lang = l; NK.persist(); NK.render(); },
    setTheme: function (th) { state.theme = th; NK.persist(); NK.applyTheme(); NK.render(); },
    setPalette: function (pl) { state.palette = pl; NK.persist(); NK.applyTheme(); NK.render(); },
    refreshCovers: function () {
      if (bridge && bridge.refreshRemoteCovers) {
        bridge.refreshRemoteCovers();
        NK.toast(state.lang === "ru" ? "Запрашиваем свежие кадры с камер…" : "Requesting fresh frames from cameras…");
        setTimeout(function () { NK.refreshCore(); NK.render(); }, 3000);
      }
    },
    toggleZoneGuard: function (zone, armed) {      if (bridge && bridge.setZoneGuard) {
        var ok = bridge.setZoneGuard(zone, !!armed);
        if (ok) {
          NK.toast(armed
            ? (state.lang === "ru" ? "Зона «" + zone + "» поставлена на охрану" : "Zone \"" + zone + "\" armed")
            : (state.lang === "ru" ? "Зона «" + zone + "» снята с охраны" : "Zone \"" + zone + "\" disarmed"));
          NK.refreshCore();
          NK.render();
        }
      }
    },
    enableCam: function () { if (bridge) bridge.startCamera(); else { state.cameraGranted = true; NK.persist(); NK.render(); } },
    enableMic: function () { if (bridge && bridge.requestMicrophonePermission) bridge.requestMicrophonePermission(); },
    startPreFlight: function () {
      if (!bridge || !bridge.runPreFlightCheck) { NokcamUI.confirmArm(); return; }
      state.armScheduled = false;
      try { state.preFlight = JSON.parse(bridge.runPreFlightCheck(state.lang)); } catch (e) { state.preFlight = { checks: [] }; }
      NK.renderPreFlight();
    },
    enableNotif: function () { if (bridge && bridge.requestNotificationPermission) bridge.requestNotificationPermission(); else { state.notificationsGranted = true; NK.persist(); NK.render(); } },
    enableBattery: function () { if (bridge && bridge.requestBatteryExemption) bridge.requestBatteryExemption(); else { state.batteryExempt = true; NK.persist(); NK.render(); } },
    pickDest: function (d) { state.dest = d; NK.persist(); NK.go(d === "telegram" ? "telegram" : "nowhere"); },
    openUrl: function (url) { if (bridge && bridge.openUrl) bridge.openUrl(url); else window.open(url, "_blank"); },
    saveToken: function () {
      var input = document.getElementById("tgToken");
      var val = input ? input.value.trim() : "";
      var ok = false;
      if (bridge && bridge.saveBotToken && val) ok = bridge.saveBotToken(val);
      else if (val) ok = /^\d{6,12}:[A-Za-z0-9_-]{30,}$/.test(val);
      if (!ok) {
        var err = document.getElementById("tokenError");
        if (err) { err.style.display = "block"; err.textContent = state.lang === "ru" ? "Ключ вставлен не полностью. Скопируйте его из @BotFather ещё раз." : "The token looks incomplete. Copy it from @BotFather again."; }
        return;
      }
      if (ok) { state.dest = "telegram"; NK.persist(); }
      NK.go("place");
    },
    setKind: function (k) {
      var el = document.getElementById("placeName");
      if (el && el.value.trim()) state.place = el.value.trim();
      state.placeKind = k; NK.persist(); NK.render();
    },
    pickPlace: function (p) {
      var el = document.getElementById("placeName");
      state.place = el && el.value.trim() ? el.value.trim() : p;
      NK.persist();
    },
    savePlace: function () {
      var el = document.getElementById("placeName");
      state.place = el && el.value.trim() ? el.value.trim() : (state.lang === "en" ? "Camera 1" : "Камера 1");
      NK.persist();
      if (bridge && bridge.updateSettings) bridge.updateSettings(JSON.stringify({ place_name: state.place, place_outside: state.placeKind === "outside" }));
      NK.go("test");
    },
    confirmArm: function () {
      NK.haptic(12);
      NK.closeSheet();
      state.preFlight = null;
      state.armScheduled = false;
      var pin = document.getElementById("pinInput");
      if (pin && pin.value) {
        if (!/^\d{4}$/.test(pin.value)) { NK.toast(state.lang === "ru" ? "PIN должен быть из 4 цифр" : "PIN must be 4 digits"); return; }
        if (bridge && bridge.setPin) bridge.setPin(pin.value);
        state.pinSet = true;
      }
      var exitDelay = (state.core && state.core.settings && state.core.settings.exit_delay_secs != null) ? state.core.settings.exit_delay_secs : 60;
      if (bridge && bridge.requestArm) bridge.requestArm(exitDelay);
      state.step = "main"; state.tab = "home"; state.onboarded = true; NK.persist();
      setTimeout(NK.render, 150);
    },
    skipPin: function () {
      var ru = state.lang === "ru";
      NK.confirmAction({
        title: ru ? "Охрана без PIN" : "Guard without PIN",
        body: ru ? "Без PIN снять охрану сможет любой человек рядом с устройством." : "Without a PIN anyone near the device can disarm it.",
        confirmLabel: ru ? "Продолжить" : "Continue",
        onOk: function () { NokcamUI.confirmArm(); }
      });
    },
    armNow: function () {
      var devices = (state.core && state.core.devices) || [];
      if (devices.length > 0 && bridge && bridge.hubCameraRequest) {
        var delay = (state.core.settings && state.core.settings.exit_delay_secs) || 60;
        var res = JSON.parse(bridge.hubCameraRequest("guard", "", true, delay));
        NK.toast(res.ok
          ? (state.lang === "ru" ? "Камеры ставятся на охрану · выход через " + delay + " с" : "Cameras arming · exit in " + delay + " s")
          : (res.error || "Error"));
      } else if (bridge && bridge.armNow) bridge.armNow();
      NK.render();
    },
    hubCamLive: function () {
      var lang = state.lang;
      if (bridge && bridge.startHubCameraLive) {
        if (bridge.startHubCameraLive()) {
          NK.toast(lang === "ru" ? "H.264 · камера головного устройства" : "H.264 · hub camera");
          return;
        }
      }
      NK.toast(lang === "ru" ? "Хаб недоступен по сети" : "Hub unreachable");
    },
    peerCamLive: function (peerId) {
      var lang = state.lang;
      if (bridge && bridge.startPeerCameraLive) {
        if (bridge.startPeerCameraLive(peerId)) {
          NK.toast(lang === "ru" ? "H.264 · прямой эфир с камеры через P2P" : "H.264 · direct P2P camera live");
          return;
        }
      }
      NK.toast(lang === "ru" ? "Камера недоступна по P2P" : "Camera unreachable over P2P");
    },
    showHubRecoveryCode: function () {
      var lang = state.lang;
      if (!bridge || !bridge.exportHubRecoveryCode) return;
      var res = JSON.parse(bridge.exportHubRecoveryCode());
      if (!res.ok) { NK.toast(res.error || (lang === "ru" ? "Код недоступен" : "Code unavailable")); return; }
      NK.openSheet('<h2>' + (lang === "ru" ? "Перенос системы на новое устройство" : "Move system to a new device") + '</h2>' +
        '<p class="muted">' + (lang === "ru"
          ? "На новом устройстве откройте «Подключиться к системе» → «Головное устройство заменено?» и введите этот код. Записи и настройки камеры сохранятся."
          : "On the new device open “Join system” → “Main device replaced?” and enter this code. Camera recordings and settings stay intact.") + '</p>' +
        '<textarea id="hubRecoveryCodeText" class="input" rows="4" readonly style="font-size:11px;word-break:break-all">' + esc(res.code) + '</textarea>' +
        '<button class="btn" style="margin-top:8px" onclick="NokcamUI.copyHubRecoveryCode()">' + (lang === "ru" ? "Скопировать код" : "Copy code") + '</button>' +
        '<button class="btn ghost" onclick="NokcamUI.closeSheet()">' + (lang === "ru" ? "Закрыть" : "Close") + '</button>');
    },
    copyHubRecoveryCode: function () {
      var el = document.getElementById("hubRecoveryCodeText");
      if (!el) return;
      el.select();
      try { document.execCommand("copy"); NK.toast(state.lang === "ru" ? "Код скопирован" : "Code copied"); } catch (e) {}
    },
    openHubRestoreSheet: function () {
      var lang = state.lang;
      NK.openSheet('<h2>' + (lang === "ru" ? "Перенос системы на это устройство" : "Move system to this device") + '</h2>' +
        '<p class="muted">' + (lang === "ru"
          ? "Введите код, который показывает камера. Это устройство станет головным, и камеры подключатся к нему сами."
          : "Enter the code shown on the camera. This device will become the main one, and cameras will connect to it automatically.") + '</p>' +
        '<textarea id="hubRestoreInput" class="input" rows="4" style="font-size:11px;word-break:break-all" placeholder="NOKREC1.…"></textarea>' +
        '<button class="btn" style="margin-top:8px" onclick="NokcamUI.submitHubRestore()">' + (lang === "ru" ? "Перенести систему" : "Move system") + '</button>' +
        '<button class="btn ghost" onclick="NokcamUI.closeSheet()">' + (lang === "ru" ? "Отмена" : "Cancel") + '</button>');
    },
    submitHubRestore: function () {
      var lang = state.lang;
      var el = document.getElementById("hubRestoreInput");
      if (!el || !bridge || !bridge.restoreHubFromCode) return;
      var val = el.value.trim();
      el.value = "";
      if (!val) return;
      var res = JSON.parse(bridge.restoreHubFromCode(val));
      if (res.ok) {
        NK.closeSheet();
        state.role = "Hub";
        state.step = "main";
        state.tab = "home";
        state.onboarded = true;
        NK.persist();
        NK.toast((lang === "ru" ? "Система перенесена, камер: " : "System moved, cameras: ") + (res.cameras || 0));
        NK.render();
      } else {
        NK.toast(res.error || (lang === "ru" ? "Не удалось перенести систему — проверьте код" : "Could not move the system — check the code"));
      }
    },
    openHubTransfer: function () {
      var lang = state.lang;
      var cams = ((state.core && state.core.devices) || []).filter(function (d) { return d.role !== "Console"; });
      if (!cams.length) { NK.toast(lang === "ru" ? "Нет доступных камер для передачи управления" : "No cameras available"); return; }
      var opts = cams.map(function (d) {
        return '<option value="' + esc(d.id) + '">' + esc(d.name || d.id) + (d.online ? "" : (lang === "ru" ? " (нет связи)" : " (offline)")) + '</option>';
      }).join("");
      NK.openSheet('<h2>' + (lang === "ru" ? "Передать управление" : "Transfer control") + '</h2>' +
        '<p class="warn-text">' + (lang === "ru"
          ? "На время переключения (5–15 секунд) управление системой будет частично деградировано: локальная охрана камер продолжит работать, но просмотр и команды могут кратковременно прерваться."
          : "During the switch (5–15 seconds) system control will be partially degraded: local guard keeps working, but live view and commands may briefly pause.") + '</p>' +
        '<label class="field-label">' + (lang === "ru" ? "Новое головное устройство" : "New hub device") + '</label>' +
        '<select id="transferHubTarget" class="input">' + opts + '</select>' +
        '<label class="field-label">PIN</label>' +
        '<input type="password" id="transferHubPin" class="input" maxlength="4" inputmode="numeric" placeholder="••••">' +
        '<button class="btn" onclick="NokcamUI.submitHubTransfer()">' + (lang === "ru" ? "Подтвердить передачу" : "Confirm transfer") + '</button>' +
        '<button class="btn ghost" onclick="NokcamUI.closeSheet()">' + (lang === "ru" ? "Отмена" : "Cancel") + '</button>');
    },
    submitHubTransfer: function () {
      var lang = state.lang;
      var sel = document.getElementById("transferHubTarget");
      var pin = document.getElementById("transferHubPin");
      if (!sel || !pin || !bridge || !bridge.assignNewHub) return;
      var res = JSON.parse(bridge.assignNewHub(sel.value, pin.value.trim()));
      pin.value = "";
      if (res.ok) {
        NK.closeSheet();
        NK.toast(lang === "ru" ? "Управление передано новому головному устройству" : "Control transferred to the new hub");
        if (bridge.getHubSyncJson) state.role = "Camera";
        NK.render();
      } else {
        NK.toast(res.error || (lang === "ru" ? "Не удалось передать управление" : "Transfer failed"));
      }
    },
    remoteCamLive: function (id) {
      var lang = state.lang;
      state.lastLiveCamId = id;
      if (bridge && bridge.startWebRtcLive) {
        var wr = JSON.parse(bridge.startWebRtcLive(id));
        if (wr.ok) {
          NK.toast(lang === "ru" ? "WebRTC · 🔊 звук, удерживайте 🎤 чтобы сказать, ✕ — закрыть" : "WebRTC · 🔊 audio, hold 🎤 to talk, ✕ to close");
          return;
        }
      }
      NokcamUI.openRemoteMjpeg(id);
    },
    openRemoteMjpeg: function (id) {
      var lang = state.lang;
      var res = JSON.parse(bridge.hubCameraRequest("live", id, false, 0));
      if (!res.ok) { NK.toast(res.error || "Error"); return; }
      NK.openSheet('<h2>' + (lang === "ru" ? "Камера · прямой эфир (MJPEG)" : "Camera · live (MJPEG)") + '</h2>' +
        '<iframe src="' + esc(res.proxy_url) + '" style="display:block;width:100%;aspect-ratio:16/9;height:220px;border:0;border-radius:12px;background:#0b1220" title="live"></iframe>' +
        '<button class="btn secondary" style="user-select:none;-webkit-user-select:none;touch-action:none" ' +
          'onpointerdown="NokcamUI.megaphone(\'' + esc(id) + '\',true,event)" ' +
          'onpointerup="NokcamUI.megaphone(\'' + esc(id) + '\',false,event)" ' +
          'onpointercancel="NokcamUI.megaphone(\'' + esc(id) + '\',false,event)" ' +
          'onpointerleave="NokcamUI.megaphone(\'' + esc(id) + '\',false,event)">' + ic("mic", true) + ' ' + (lang === "ru" ? "Удерживайте для разговора" : "Hold to talk") + '</button>' +
        '<button class="btn ghost" onclick="NokcamUI.closeSheet()">' + (lang === "ru" ? "Закрыть" : "Close") + '</button>');
    },
    megaphone: function (id, active, ev) {
      if (ev && ev.preventDefault) ev.preventDefault();
      if (!bridge || !bridge.setMegaphone) return;
      var ok = bridge.setMegaphone(active, id);
      if (active && !ok) NK.toast(state.lang === "ru" ? "Разрешите доступ к микрофону" : "Allow microphone access");
    },
    checkHubLink: function () {
      var lang = state.lang;
      var t0 = Date.now();
      NK.openSheet('<h2>' + ic("wifi", true) + ' ' + (lang === "ru" ? "Связь с хабом" : "Hub connection") + '</h2>' +
        '<p class="muted"><span class="spinner"></span> ' + (lang === "ru" ? "Проверяем соединение…" : "Checking connection…") + '</p>');
      setTimeout(function () {
        var st = {};
        try { st = JSON.parse(bridge.getRemoteHubState()); } catch (e) {}
        var rtt = Date.now() - t0;
        var ok = st && st.initialized && st.console_error !== "hub_unreachable";
        var info = {};
        try { info = JSON.parse(bridge.getPairedHubInfo()); } catch (e) {}
        var path = info.on_wifi ? (lang === "ru" ? "Локальная Wi-Fi сеть" : "Local Wi-Fi network") : (lang === "ru" ? "P2P-туннель (4G/интернет)" : "P2P tunnel (4G/internet)");
        NK.openSheet('<h2>' + ic("wifi", true) + ' ' + (lang === "ru" ? "Связь с хабом" : "Hub connection") + '</h2>' +
          '<div class="row"><span class="label">' + (lang === "ru" ? "Состояние" : "Status") + '</span><span class="value"><span class="standby-conn ' + (ok ? "ok" : "err") + '"><i></i>' + (ok ? (lang === "ru" ? "Хаб на связи" : "Hub online") : (lang === "ru" ? "Хаб недоступен" : "Hub unreachable")) + '</span></span></div>' +
          '<div class="row"><span class="label">' + (lang === "ru" ? "Задержка ответа" : "Response latency") + '</span><span class="value">' + (ok ? rtt + " мс" : "—") + '</span></div>' +
          '<div class="row"><span class="label">' + (lang === "ru" ? "Путь соединения" : "Connection path") + '</span><span class="value" style="font-size:13px">' + path + '</span></div>' +
          '<button class="btn" onclick="NokcamUI.checkHubLink()">' + (lang === "ru" ? "Проверить снова" : "Check again") + '</button>' +
          '<button class="btn ghost" onclick="NokcamUI.closeSheet()">' + t("close") + '</button>');
      }, 80);
    },
    checkCamLink: function (id) {
      var lang = state.lang;
      NK.openSheet('<h2>' + ic("wifi", true) + ' ' + (lang === "ru" ? "Диагностика связи" : "Connection diagnostics") + '</h2>' +
        '<p class="muted"><span class="spinner"></span> ' + (lang === "ru" ? "Измеряем задержку и проверяем туннель…" : "Measuring latency and checking tunnel…") + '</p>');
      setTimeout(function () {
        var d = {};
        try { d = JSON.parse(bridge.getCameraDiagnostics(id)); } catch (e) {}
        var levelCls = d.level === "good" ? "ok" : d.level === "fair" ? "warn" : d.level === "offline" ? "err" : "warn";
        var levelText = '<span class="standby-conn ' + levelCls + '"><i></i>' + (d.level === "good" ? (lang === "ru" ? "Отличная" : "Good") : d.level === "fair" ? (lang === "ru" ? "Средняя" : "Fair") : d.level === "offline" ? (lang === "ru" ? "Нет связи" : "Offline") : (lang === "ru" ? "Слабая" : "Poor")) + '</span>';
        var pathText = d.has_lan ? (lang === "ru" ? "Локальная Wi-Fi сеть" : "Local Wi-Fi network") : d.has_p2p ? (lang === "ru" ? "Зашифрованный P2P-туннель (4G/интернет)" : "Encrypted P2P tunnel (4G/internet)") : "—";
        NK.openSheet('<h2>' + ic("wifi", true) + ' ' + (lang === "ru" ? "Диагностика связи" : "Connection diagnostics") + '</h2>' +
          '<div class="row"><span class="label">' + (lang === "ru" ? "Состояние" : "Status") + '</span><span class="value">' + levelText + '</span></div>' +
          '<div class="row"><span class="label">' + (lang === "ru" ? "Задержка ответа" : "Response latency") + '</span><span class="value">' + (d.rtt_ms >= 0 ? d.rtt_ms + " мс" : "—") + '</span></div>' +
          '<div class="row"><span class="label">' + (lang === "ru" ? "Путь соединения" : "Connection path") + '</span><span class="value" style="font-size:13px">' + pathText + '</span></div>' +
          (d.rssi_dbm ? '<div class="row"><span class="label">Wi-Fi RSSI</span><span class="value">' + d.rssi_dbm + ' дБм</span></div>' : "") +
          (!d.reachable ? '<p class="warn-text" style="margin-top:8px">' + esc(d.error || (lang === "ru" ? "Камера не ответила на запрос" : "Camera did not respond")) + '</p>' : "") +
          '<button class="btn" onclick="NokcamUI.checkCamLink(\'' + esc(id) + '\')">' + (lang === "ru" ? "Проверить снова" : "Check again") + '</button>' +
          '<button class="btn ghost" onclick="NokcamUI.closeSheet()">' + t("close") + '</button>');
      }, 80);
    },
    remoteCamVoice: function (id) {
      var ru = state.lang === "ru";
      if (!state.voiceRecording) {
        if (!bridge || !bridge.startVoiceClip || !bridge.startVoiceClip()) {
          NK.toast(ru ? "Разрешите доступ к микрофону и нажмите ещё раз" : "Allow microphone access and tap again");
          return;
        }
        state.voiceRecording = id;
        NK.toast(ru ? "🎤 Идёт запись… Нажмите «Голосовое» ещё раз для отправки" : "🎤 Recording… Tap Voice again to send");
        return;
      }
      if (state.voiceRecording !== id) {
        if (bridge && bridge.cancelVoiceClip) bridge.cancelVoiceClip();
        state.voiceRecording = null;
        NK.toast(ru ? "Запись отменена" : "Recording cancelled");
        return;
      }
      var res = JSON.parse(bridge.stopVoiceClip(id));
      state.voiceRecording = null;
      NK.toast(res.ok ? (ru ? "Голосовое воспроизводится на камере" : "Voice clip playing on camera") : (res.error || "Error"));
    },
    remoteCamSnapshot: function (id) {
      var res = JSON.parse(bridge.hubCameraRequest("snapshot", id, false, 0));
      NK.toast(res.ok ? (state.lang === "ru" ? "Снимок запрошен — появится на плитке" : "Snapshot requested") : (res.error || "Error"));
    },
    remoteCamSwitch: function (id) {
      var lang = state.lang;
      var res = JSON.parse(bridge.hubCameraRequest("switch", id, false, 0));
      NK.toast(res.ok
        ? (lang === "ru" ? "Объектив переключён: " + (res.facing === 0 ? "фронтальный" : "задний") : "Lens switched")
        : (res.error || (lang === "ru" ? "Не удалось переключить камеру" : "Switch failed")));
    },
    renameRemoteCam: function (id) {
      var lang = state.lang;
      var dev = ((state.core && state.core.devices) || []).filter(function (d) { return d.id === id; })[0] || {};
      var neverArm = !!dev.never_auto_arm;
      NK.openSheet(
        '<h2>' + (lang === "ru" ? "Настроить камеру" : "Camera settings") + '</h2>' +
        '<label class="field-label">' + (lang === "ru" ? "Название камеры" : "Camera name") + '</label>' +
        '<input type="text" id="renameCamName" maxlength="60" value="' + esc(dev.name || "") + '">' +
        '<label class="field-label">' + (lang === "ru" ? "Зона / область" : "Zone / area") + '</label>' +
        '<input type="text" id="renameCamZone" maxlength="40" value="' + esc(dev.zone || "") + '" placeholder="' + (lang === "ru" ? "Гараж, Крыльцо..." : "Garage, Porch...") + '">' +
        '<label class="check-row" style="display:flex;align-items:center;gap:8px;margin:12px 0;cursor:pointer">' +
        '<input type="checkbox" id="neverAutoArm"' + (neverArm ? " checked" : "") + '>' +
        '<span>' + (lang === "ru" ? "Не ставить на охрану автоматически (пульт просмотра)" : "Never arm automatically (viewing pult)") + '</span></label>' +
        '<p class="muted" style="margin:0 0 10px">' + (lang === "ru" ? "Кнопка «Включить все» и общая постановка в Telegram пропустят это устройство. Вручную его всё равно можно поставить на охрану." : "\"Arm all\" skips this device; you can still arm it manually.") + '</p>' +
        '<button class="btn" onclick="NokcamUI.saveRemoteCamName(\'' + esc(id) + '\')">' + t("save") + '</button>' +
        '<button class="btn ghost" onclick="NokcamUI.closeSheet()">' + t("cancel") + '</button>'
      );
    },
    saveRemoteCamName: function (id) {
      var nameEl = document.getElementById("renameCamName");
      var zoneEl = document.getElementById("renameCamZone");
      var neverEl = document.getElementById("neverAutoArm");
      var name = nameEl && nameEl.value.trim();
      if (!name) return;
      var ok = bridge && bridge.renameCamera ? bridge.renameCamera(id, name, zoneEl ? zoneEl.value.trim() : "") : false;
      var neverOk = true;
      if (neverEl && bridge && bridge.setPeerNeverAutoArm) {
        neverOk = bridge.setPeerNeverAutoArm(id, neverEl.checked);
      }
      if (ok && neverOk) {
        NK.closeSheet();
        NK.refreshCore();
        NK.render();
        NK.toast(state.lang === "ru" ? "Настройки камеры сохранены" : "Camera settings saved");
      } else {
        NK.toast(state.lang === "ru" ? "Не удалось сохранить настройки" : "Could not save settings");
      }
    },
    remoteCamRemove: function (id) {
      var lang = state.lang;
      NK.openSheet('<h2>' + (lang === "ru" ? "Удалить камеру из системы?" : "Remove camera?") + '</h2>' +
        '<p class="muted">' + (lang === "ru" ? "Устройство перестанет присылать события на этот «мозг». На самой камере охрана останется локальной." : "The hub will stop receiving events from this camera.") + '</p>' +
        '<button class="btn danger" onclick="NokcamUI.remoteCamRemoveConfirm(\'' + esc(id) + '\')">' + (lang === "ru" ? "Удалить" : "Remove") + '</button>' +
        '<button class="btn ghost" onclick="NokcamUI.closeSheet()">' + (lang === "ru" ? "Отмена" : "Cancel") + '</button>');
    },
    remoteCamRemoveConfirm: function (id) {
      bridge.hubCameraRequest("remove", id, false, 0);
      state.expandedCam = null;
      NK.closeSheet();
      NK.render();
    },
    setExitDelay: function (secs) { if (bridge && bridge.updateSettings) bridge.updateSettings(JSON.stringify({ exit_delay_secs: secs })); NK.render(); },
    setEventClip: function (secs) { if (bridge && bridge.updateSettings) bridge.updateSettings(JSON.stringify({ event_clip_secs: secs })); NK.render(); },
    cancelArm: function () { if (bridge && bridge.cancelArm) bridge.cancelArm(); NK.render(); },
    requestDisarm: function () {
      if (state.pinSet) { state.unlockIntent = "disarm"; NK.openPinSheet(""); }
      else if (bridge && bridge.requestDisarm) bridge.requestDisarm("");
      else { state.unlockIntent = "disarm"; NK.openPinSheet(""); }
    },
    submitPin: function () {
      var el = document.getElementById("pinSheetInput");
      var val = el ? el.value.trim() : "";
      var intent = state.unlockIntent;
      state.unlockIntent = null;
      if (intent === "disarm") {
        if (bridge && bridge.requestDisarm) bridge.requestDisarm(val);
        else { NK.closeSheet(); NK.toast(state.lang === "ru" ? "Охрана снята" : "Disarmed"); }
      } else if (bridge && bridge.requestControlUnlock) {
        bridge.requestControlUnlock(val);
      } else {
        NK.closeSheet();
      }
    },
    dismissTgNudge: function () {
      try { localStorage.setItem("tg_nudge_dismissed", "1"); } catch (e) {}
      NK.render();
    },
    markFalse: function (id) {
      NK.haptic(10);
      var res = bridge && bridge.markFalseAlarm ? JSON.parse(bridge.markFalseAlarm(id)) : { ok: true };
      if (!res.ok) { NK.toast(res.error || "Error"); return; }
      NK.render();
      NK.toast(state.lang === "ru" ? "Событие закрыто. В этот час учтём ложную помеху" : "Event closed. Sensitivity adjusted for this hour", state.lang === "ru" ? "Отменить" : "Undo", function () { NokcamUI.undoFalse(id); });
    },
    markAllFalse: function () {
      var ids = ((state.core && state.core.active_alerts) || []).map(function (a) { return a.id; });
      if (!ids.length) return;
      var n = bridge && bridge.markAllFalseAlarms ? bridge.markAllFalseAlarms() : ids.length;
      NK.render();
      NK.toast((state.lang === "ru" ? "Закрыто событий: " : "Events closed: ") + n, state.lang === "ru" ? "Отменить" : "Undo", function () {
        if (bridge && bridge.undoFalseAlarm) ids.forEach(function (id) { bridge.undoFalseAlarm(id); });
        NK.toast(state.lang === "ru" ? "Закрытие отменено" : "Undo complete");
        NK.render();
      });
    },
    runToastAction: function () {
      var fn = state.toastAction;
      state.toastAction = null;
      if (!state.overlay) document.getElementById("overlay").innerHTML = "";
      if (fn) fn();
    },
    undoFalse: function (id) {
      if (bridge && bridge.undoFalseAlarm) bridge.undoFalseAlarm(id);
      NK.closeSheet(); NK.toast(state.lang === "ru" ? "Отметка отменена" : "Mark undone"); NK.render();
    },
    confirmAlert: function (id) {
      if (bridge && bridge.confirmAlert) bridge.confirmAlert(id);
      NK.toast(state.lang === "ru" ? "Идёт непрерывная запись" : "Continuous recording started"); NK.render();
    },
    openSirenSheet: function () {
      var lang = state.lang;
      var active = state.sirenActiveUntil && state.sirenActiveUntil > Date.now();
      NK.openSheet('<h2>' + ic("alert", true) + " " + t("siren") + '</h2>' +
        '<p class="muted">' + (lang === "ru" ? "Звук пойдёт через Bluetooth-колонку или динамик телефона." : "Sound plays via Bluetooth speaker or phone speaker.") + '</p>' +
        '<button class="btn danger" onpointerdown="NokcamUI.sirenHoldStart(30)" onpointerup="NokcamUI.sirenHoldEnd()" onpointerleave="NokcamUI.sirenHoldEnd()">' +
        (lang === "ru" ? "Удерживайте 2 сек, чтобы включить на 30 сек" : "Hold for 2 sec to start a 30-sec siren") + '</button>' +
        (active ? '<button class="btn secondary" onclick="NokcamUI.stopSiren()">' + t("stop_siren") + "</button>" : "") +
        '<button class="btn ghost" onclick="NokcamUI.closeSheet()">' + (lang === "ru" ? "Закрыть" : "Close") + "</button>");
    },
    sirenHoldStart: function (secs) {
      var self = this;
      this._sirenTimer = setTimeout(function () {
        state.sirenActiveUntil = Date.now() + secs * 1000;
        if (bridge && bridge.startSiren) bridge.startSiren(secs);
        NK.closeSheet(); NK.toast(state.lang === "ru" ? "Сирена звучит 30 сек" : "Siren on for 30 sec");
      }, 2000);
    },
    sirenHoldEnd: function () { if (this._sirenTimer) { clearTimeout(this._sirenTimer); this._sirenTimer = null; } },
    stopSiren: function () { state.sirenActiveUntil = 0; if (bridge && bridge.stopSiren) bridge.stopSiren(); NK.closeSheet(); NK.toast(t("stop_siren")); },
    testSiren: function () { if (bridge && bridge.testSirenQuiet) bridge.testSirenQuiet(); NK.toast(state.lang === "ru" ? "Тихая проверка 3 с" : "3 s quiet test"); },
    setFilter: function (f) { state.eventFilter = f; state.eventLimit = 30; NK.render(); },
    moreEvents: function () { state.eventLimit = (state.eventLimit || 30) + 30; NK.render(); },
    openEvent: function (id) {
      var lang = state.lang;
      var ru = lang === "ru";
      var events = (state.core && state.core.recent_events) || [];
      var e = null;
      for (var i = 0; i < events.length; i++) if (events[i].id === id) e = events[i];
      if (!e) return;
      // Group events into a single incident within ±3 minutes of the selected event.
      var windowMs = 3 * 60 * 1000;
      var group = events.filter(function (x) { return Math.abs(x.started_at_ms - e.started_at_ms) <= windowMs; })
        .sort(function (a, b) { return a.started_at_ms - b.started_at_ms; });
      var cams = {};
      group.forEach(function (x) { if (x.place) cams[x.place] = true; });
      var camCount = Object.keys(cams).length;
      var timeRange = fmtTime(group[0].started_at_ms) + (group.length > 1 ? "–" + fmtTime(group[group.length - 1].started_at_ms) : "");

      var gallery = group.map(function (x, idx) {
        var thumb = x.snapshot && bridge && bridge.getSnapshotThumb ? bridge.getSnapshotThumb(x.snapshot) : "";
        if (!thumb) return "";
        var cap = fmtTime(x.started_at_ms) + (x.place ? " · " + esc(x.place) : "");
        return '<div class="incident-shot"><img src="' + thumb + '" onclick="NokcamUI.openEventPhoto(\'' + esc(x.snapshot) + '\')" alt="">' +
          '<span class="muted">' + cap + '</span></div>';
      }).join("");
      var clips = [];
      group.forEach(function (x) {
        (x.videos || []).forEach(function (v) { clips.push({ path: v, at: x.started_at_ms, place: x.place }); });
      });
      var media = clips.map(function (c, idx) {
        return '<button class="btn sm secondary" onclick="NokcamUI.shareMedia(\'' + esc(c.path) + '\')">' + ic("share", true) +
          (ru ? "Ролик " + (idx + 1) + " · " : "Clip " + (idx + 1) + " · ") + fmtTime(c.at) + '</button>';
      }).join("");
      var timeline = group.map(function (x) {
        var st = x.status === "false_alarm" ? (ru ? "ложная" : "false") : x.status === "confirmed" ? (ru ? "подтверждена" : "confirmed") : x.status === "active" ? (ru ? "ждёт реакции" : "active") : (ru ? "закрыта" : "closed");
        return '<div class="row" style="padding:5px 0"><span class="label">' + fmtTime(x.started_at_ms) + ' · ' + esc(x.place || (ru ? "Движение" : "Motion")) +
          '<span class="sub">' + (x.kind || "motion") + ' · ' + st + '</span></span></div>';
      }).join("");
      var pendingIds = group.filter(function (x) { return x.status === "active" || x.status === "confirmed"; }).map(function (x) { return x.id; });
      var lastAt = group[group.length - 1].started_at_ms;
      var isFresh = (Date.now() - lastAt) < 2 * 60 * 60 * 1000;
      var hasOpen = group.some(function (x) { return x.status !== "false_alarm" && x.status !== "disarmed"; });
      var showLiveActions = pendingIds.length > 0 || (isFresh && hasOpen);

      NK.openSheet(
        '<h2>' + (ru ? "Инцидент" : "Incident") + ' · ' + timeRange + '</h2>' +
        '<p class="muted" style="margin:0 0 8px">' + (ru ? "Событий: " : "Events: ") + group.length + (camCount > 1 ? " · " + (ru ? "камер: " : "cameras: ") + camCount : "") + '</p>' +
        (gallery ? '<div class="incident-gallery">' + gallery + '</div>' : '<p class="muted">' + (ru ? "Снимки удалены по кругу." : "Snapshots cleaned up.") + '</p>') +
        (media ? '<div class="flex-gap-6 flex-wrap-btns" style="margin:8px 0">' + media + '</div>' : "") +
        '<b style="font-size:13px">' + (ru ? "Хронология" : "Timeline") + '</b>' + timeline +
        '<div class="incident-actions">' +
          (pendingIds.length ? '<button class="btn" onclick="NokcamUI.markIncidentFalse(\'' + pendingIds.join(",") + '\')">' + ic("check", true) + (ru ? "Всё в порядке (весь инцидент)" : "All clear (incident)") + '</button>' : "") +
          (showLiveActions ? '<button class="btn secondary" onclick="NokcamUI.openSirenSheet()">' + ic("alert", true) + (ru ? "Сирена" : "Siren") + '</button>' +
          '<button class="btn secondary" onclick="NokcamUI.closeSheet();NokcamUI.startLiveView()">' + ic("mic", true) + (ru ? "Микрофон / эфир" : "Mic / live") + '</button>' : "") +
        '</div>' +
        (showLiveActions && (state.core && state.core.guard) === "armed" ? '<button class="btn ghost" onclick="NokcamUI.closeSheet();NokcamUI.requestDisarm()">' + (ru ? "Снять охрану (все устройства)" : "Disarm all devices") + '</button>' : "") +
        '<button class="btn ghost" onclick="NokcamUI.closeSheet()">' + (ru ? "Закрыть" : "Close") + '</button>'
      );
    },
    openEventPhoto: function (path) {
      if (bridge && bridge.shareMedia) bridge.shareMedia(path);
    },
    markIncidentFalse: function (idsCsv) {
      var ids = idsCsv.split(",");
      for (var i = 0; i < ids.length; i++) {
        if (bridge && bridge.markFalseAlarm) bridge.markFalseAlarm(ids[i]);
      }
      NK.closeSheet(); NK.render();
      NK.toast(state.lang === "ru" ? "Инцидент закрыт как ложный, охрана продолжает работать" : "Incident dismissed, guard stays on");
    },
    shareMedia: function (path) { if (bridge && bridge.shareMedia) bridge.shareMedia(path); },
    editPlaceName: function () {
      var cur = (state.core && state.core.place_name) || state.place;
      NK.openSheet('<h2>' + (state.lang === "ru" ? "Название места" : "Place name") + '</h2><input type="text" id="newPlace" value="' + esc(cur) + '" maxlength="40">' +
        '<button class="btn" onclick="NokcamUI.savePlaceName()">' + t("save") + '</button><button class="btn ghost" onclick="NokcamUI.closeSheet()">' + t("cancel") + "</button>");
    },
    savePlaceName: function () {
      var el = document.getElementById("newPlace");
      var name = el && el.value.trim();
      if (!name) return;
      if (bridge && bridge.updateSettings) bridge.updateSettings(JSON.stringify({ place_name: name }));
      state.place = name; NK.persist(); NK.closeSheet(); NK.toast(t("save")); NK.render();
    },
    setSensitivity: function (v) {
      if (bridge && bridge.setSensitivity) bridge.setSensitivity(Number(v));
      NK.toast((state.lang === "ru" ? "Чувствительность: " : "Sensitivity: ") + v + "%");
    },
    toggleLargeOnly: function () {
      var cur = !!(state.core && state.core.settings && state.core.settings.large_only);
      if (bridge && bridge.updateSettings) bridge.updateSettings(JSON.stringify({ large_only: !cur }));
      setTimeout(NK.render, 120);
    },
    toggleSetting: function (key) {
      var cur = state.core && state.core.settings ? state.core.settings[key] : false;
      if (!cur && (key === "night_hearing" || key === "record_audio") && bridge && bridge.requestMicrophonePermission && !bridge.hasMicrophonePermission()) {
        bridge.requestMicrophonePermission();
      }
      var patch = {}; patch[key] = !cur;
      if (bridge && bridge.updateSettings) bridge.updateSettings(JSON.stringify(patch));
      setTimeout(NK.render, 120);
    },
    factoryReset: function () {
      var lang = state.lang;
      NK.openSheet('<h2>' + (lang === "ru" ? "Полный сброс системы" : "Factory reset") + '</h2>' +
        '<p class="muted">' + (lang === "ru" ? "Будут удалены ключ бота, настройки и привязки камер. Записи можно сохранить." : "Bot token, settings and camera pairings will be erased.") + '</p>' +
        '<button class="btn danger" onclick="NokcamUI.factoryResetConfirm(true)">' + (lang === "ru" ? "Стереть всё вместе с записями" : "Erase everything including recordings") + '</button>' +
        '<button class="btn secondary" onclick="NokcamUI.factoryResetConfirm(false)">' + (lang === "ru" ? "Стереть настройки, оставить записи" : "Keep recordings") + '</button>' +
        '<button class="btn ghost" onclick="NokcamUI.closeSheet()">' + (lang === "ru" ? "Отмена" : "Cancel") + '</button>');
    },
    factoryResetConfirm: function (wipeMedia) {
      NK.closeSheet();
      localStorage.clear();
      if (bridge && bridge.factoryReset) bridge.factoryReset(wipeMedia);
    },
    toggleCamera: function () {
      if (!bridge || !bridge.getCameraList) return;
      try {
        var cams = JSON.parse(bridge.getCameraList());
        var list = Array.isArray(cams) ? cams : (cams.cameras || []);
        if (list.length < 2) return;
        var cur = JSON.parse(NK.bridge.getHomeState()).settings.camera_id || (list[0] && list[0].id);
        var idx = -1;
        for (var i = 0; i < list.length; i++) if (String(list[i].id) === String(cur)) idx = i;
        var next = list[(idx + 1) % list.length];
        NokcamUI.switchCamera(String(next.id));
      } catch (e) {}
    },
    switchCamera: function (id) {
      var wrap = document.querySelector(".preview-wrap");
      if (wrap) wrap.classList.add("switching");
      state.torchOn = false;
      if (bridge && bridge.switchCamera) bridge.switchCamera(id);
      setTimeout(function () { NK.render(); }, 700);
    },
    toggleTorch: function () {
      state.torchOn = !state.torchOn;
      if (bridge && bridge.setTorch) bridge.setTorch(state.torchOn);
      NK.render();
    },
    startLiveView: function () {
      var lang = state.lang;
      if (!bridge || !bridge.startLiveView) return;
      var res = JSON.parse(bridge.startLiveView());
      if (!res.ok) { NK.toast(res.error || "Error"); return; }
      state.liveToken = res.token;
      state.onSheetClosed = function () { NokcamUI.stopLiveView(); };
      NK.openSheet('<h2>' + (lang === "ru" ? "Прямой эфир" : "Live view") + '</h2>' +
        '<iframe src="http://127.0.0.1:' + res.port + '/live/' + encodeURIComponent(res.token) + '" style="display:block;width:100%;height:220px;aspect-ratio:16/9;border:0;border-radius:12px;background:#0b1220" title="live"></iframe>' +
        '<p class="muted">' + (lang === "ru" ? "Сеанс на 60 секунд. При закрытии окна трансляция остановится." : "60-second session. Closing this sheet stops the stream.") + '</p>' +
        '<button class="btn ghost" onclick="NokcamUI.closeSheet()">' + (lang === "ru" ? "Закрыть" : "Close") + '</button>');
    },
    stopLiveView: function () {
      if (state.liveToken && bridge && bridge.stopLiveView) bridge.stopLiveView(state.liveToken);
      state.liveToken = null;
    },
    takeSnapshot: function () {
      var path = bridge && bridge.takeManualSnapshot ? bridge.takeManualSnapshot() : "";
      if (path) {
        NK.openSheet('<h2>' + (state.lang === "ru" ? "Снимок сохранён" : "Snapshot saved") + '</h2><p class="muted">' + esc(path.split("/").pop()) + '</p>' +
          '<button class="btn" onclick="NokcamUI.shareMedia(\'' + esc(path) + '\')">' + ic("share", true) + t("share") + '</button><button class="btn ghost" onclick="NokcamUI.closeSheet()">' + (state.lang === "ru" ? "Закрыть" : "Close") + "</button>");
      } else {
        NK.toast(state.lang === "ru" ? "Камера ещё не готова к снимку" : "Camera is not ready yet");
      }
    },
    setNightParam: function (key, val) {
      var nc = (state.core && state.core.settings && state.core.settings.night_config) || {};
      var patch = {};
      patch[key] = Math.max(1000, Number(val) * 1000);
      for (var k in nc) if (!(k in patch)) patch[k] = nc[k];
      if (bridge && bridge.updateSettings) bridge.updateSettings(JSON.stringify({ night_config: patch }));
      NK.toast(t("save"));
    },
    exportSettings: function () { if (bridge && bridge.exportSettings) bridge.exportSettings(); },
    chooseExportFolder: function () { if (bridge && bridge.chooseExportFolder) bridge.chooseExportFolder(); },
    openBackupSheet: function (proto) {
      var lang = state.lang;
      var kind = proto || state.backupProto || "webdav";
      state.backupProto = kind;
      var tabs = [["webdav", "WebDAV / Яндекс"], ["smb", "SMB / Папка"], ["s3", "S3"], ["tgchannel", "Telegram-канал"], ["cloud", "Облако (OAuth)"]].map(function (p) {
        return '<button class="chip ' + (kind === p[0] ? "active" : "") + '" onclick="NokcamUI.openBackupSheet(\'' + p[0] + '\')">' + p[1] + "</button>";
      }).join("");
      var fields = "";
      if (kind === "cloud") {
        var prov = state.oauthProvider || "google_drive";
        var provBtns = [["google_drive", "Google Диск"], ["dropbox", "Dropbox"], ["onedrive", "OneDrive"], ["yandex_disk", "Яндекс"]].map(function (p) {
          return '<button class="chip ' + (prov === p[0] ? "active" : "") + '" onclick="NokcamUI.setOAuthProvider(\'' + p[0] + '\')">' + p[1] + "</button>";
        }).join("");
        fields = '<label class="field-label">' + (lang === "ru" ? "Сервис" : "Provider") + '</label><div class="chips">' + provBtns + '</div>' +
          '<label class="field-label">OAuth Client ID</label><input id="bkClientId" type="text" placeholder="123456789-abcdef.apps.googleusercontent.com">' +
          '<label class="field-label">Client Secret (' + (lang === "ru" ? "если есть" : "optional") + ')</label><input id="bkClientSecret" type="password">' +
          '<label class="field-label">' + (lang === "ru" ? "Название" : "Name") + '</label><input id="bkName" type="text" placeholder="' + (lang === "ru" ? "Моё облако" : "My cloud") + '">' +
          '<div class="row"><span class="label">' + (lang === "ru" ? "Шифровать копии" : "Encrypt copies") + '</span>' + toggleHtml(!!state.backupEncrypt, 'NokcamUI.toggleBackupEncrypt()') + '</div>' +
          '<div id="bkTestOut" class="muted" style="margin:8px 0"></div>' +
          '<button class="btn" onclick="NokcamUI.startCloudLogin(\'' + prov + '\')">' + (lang === "ru" ? "Войти через браузер" : "Sign in via browser") + "</button>" +
          '<button class="btn ghost" onclick="NokcamUI.closeSheet()">' + t("cancel") + "</button>";
        NK.openSheet('<h2>' + (lang === "ru" ? "Облачная копия записей" : "Cloud recording copy") + '</h2>' +
          '<div class="chips">' + tabs + "</div>" + fields);
        return;
      }
      if (kind === "webdav") {
        fields = '<label class="field-label">URL WebDAV</label><input id="bkUrl" type="text" placeholder="https://webdav.yandex.ru">' +
          '<label class="field-label">' + (lang === "ru" ? "Папка" : "Folder") + '</label><input id="bkRoot" type="text" placeholder="/nokcam">' +
          '<label class="field-label">' + (lang === "ru" ? "Логин" : "Login") + '</label><input id="bkUser" type="text">' +
          '<label class="field-label">' + (lang === "ru" ? "Пароль (или пароль приложения)" : "Password / app password") + '</label><input id="bkPass" type="password">';
      } else if (kind === "smb") {
        fields = '<label class="field-label">' + (lang === "ru" ? "Адрес ПК или NAS" : "Host") + '</label><input id="bkHost" type="text" placeholder="192.168.31.50">' +
          '<label class="field-label">' + (lang === "ru" ? "Общая папка (share)" : "Share name") + '</label><input id="bkShare" type="text" placeholder="camera">' +
          '<label class="field-label">' + (lang === "ru" ? "Папка внутри" : "Subfolder") + '</label><input id="bkRoot" type="text" placeholder="nokcam">' +
          '<label class="field-label">' + (lang === "ru" ? "Логин" : "Login") + '</label><input id="bkUser" type="text">' +
          '<label class="field-label">' + (lang === "ru" ? "Пароль" : "Password") + '</label><input id="bkPass" type="password">';
      } else if (kind === "tgchannel") {
        fields = '<p class="muted">' + (lang === "ru" ? "Снимки и ролики до 50 МБ будут копироваться в ваш Telegram-канал. Бот должен быть администратором канала." : "Copies snapshots and clips up to 50 MB to your Telegram channel.") + '</p>' +
          '<label class="field-label">ID ' + (lang === "ru" ? "канала" : "channel ID") + '</label><input id="bkChatId" type="number" placeholder="-1001234567890">' +
          '<label class="field-label">' + (lang === "ru" ? "Токен бота (пусто — использовать основного)" : "Bot token (empty — use main bot)") + '</label><input id="bkBotToken" type="password">';
      } else {
          '<label class="field-label">Bucket</label><input id="bkBucket" type="text">' +
          '<label class="field-label">Region</label><input id="bkRegion" type="text" value="us-east-1">' +
          '<label class="field-label">Access key</label><input id="bkKey" type="text">' +
          '<label class="field-label">Secret key</label><input id="bkSecret" type="password">';
      }
      fields += '<label class="field-label">' + (lang === "ru" ? "Название (для себя)" : "Display name") + '</label><input id="bkName" type="text" placeholder="' + (lang === "ru" ? "Домашнее хранилище" : "Home storage") + '">' +
        '<label class="field-label">' + (lang === "ru" ? "Хранить копии, дней (0 — без срока)" : "Keep copies, days (0 — forever)") + '</label><input id="bkDays" type="number" value="0" min="0" max="3650">' +
        '<div class="row"><span class="label">' + (lang === "ru" ? "Только по Wi-Fi" : "Wi-Fi only") + '</span>' + toggleHtml(!!state.backupWifiOnly, 'NokcamUI.toggleBackupWifi()') + '</div>' +
        '<div class="row"><span class="label">' + (lang === "ru" ? "Шифровать копии" : "Encrypt copies") + '<span class="sub">' + (lang === "ru" ? "Облако не увидит записи. Сохраните 24 слова восстановления — без них записи не откроет никто." : "Cloud cannot read copies. Keep the 24-word recovery phrase safe.") + '</span></span>' + toggleHtml(!!state.backupEncrypt, 'NokcamUI.toggleBackupEncrypt()') + '</div>' +
        '<div id="bkTestOut" class="muted" style="margin:8px 0"></div>' +
        '<button class="btn" onclick="NokcamUI.saveBackupTarget(\'' + kind + '\')">' + (lang === "ru" ? "Проверить и подключить" : "Test & connect") + "</button>" +
        '<button class="btn ghost" onclick="NokcamUI.closeSheet()">' + t("cancel") + "</button>";
      NK.openSheet('<h2>' + (lang === "ru" ? "Внешняя копия записей" : "External recording copy") + '</h2>' +
        '<div class="chips">' + tabs + "</div>" + fields);
    },
    toggleBackupWifi: function () { state.backupWifiOnly = !state.backupWifiOnly; },
    setOAuthProvider: function (p) { state.oauthProvider = p; NokcamUI.openBackupSheet("cloud"); },
    startCloudLogin: function (provider) {
      var lang = state.lang;
      function val(id) { var el = document.getElementById(id); return el ? el.value.trim() : ""; }
      var res = bridge && bridge.startCloudOAuth
        ? JSON.parse(bridge.startCloudOAuth(provider, val("bkClientId"), val("bkClientSecret"), val("bkName"), !!state.backupEncrypt))
        : { ok: false, error: "unavailable" };
      if (!res.ok) {
        var out = document.getElementById("bkTestOut");
        if (out) out.textContent = res.error || "Error";
        NK.toast(res.error || "Error");
      } else {
        NK.closeSheet();
        NK.toast(lang === "ru" ? "Завершите вход в открывшемся окне браузера" : "Finish sign-in in the browser");
      }
    },
    toggleBackupEncrypt: function () { state.backupEncrypt = !state.backupEncrypt; },
    showRecoveryPhrase: function (id) {
      var lang = state.lang;
      var words = bridge && bridge.getBackupRecoveryPhrase ? bridge.getBackupRecoveryPhrase(id) : "";
      NK.openSheet('<h2>' + (lang === "ru" ? "Ключ восстановления (24 слова)" : "Recovery phrase (24 words)") + '</h2>' +
        '<p class="muted">' + (lang === "ru" ? "Запишите на бумаге и храните отдельно от телефона. Эти слова открывают зашифрованные копии, даже если устройство утеряно." : "Write these words down on paper. They unlock your encrypted copies if the device is lost.") + '</p>' +
        '<div class="pair-code" style="font-size:15px;line-height:1.6;word-break:break-word">' + esc(words) + '</div>' +
        '<button class="btn ghost" onclick="NokcamUI.closeSheet()">' + (lang === "ru" ? "Закрыть" : "Close") + "</button>");
    },
    saveBackupTarget: function (kind) {
      var lang = state.lang;
      function val(id) { var el = document.getElementById(id); return el ? el.value.trim() : ""; }
      var cfg;
      if (kind === "webdav") {
        if (!val("bkUrl")) { NK.toast("URL?"); return; }
        cfg = { type: "web_dav", config: { url: val("bkUrl"), username: val("bkUser"), password: val("bkPass"), root_path: val("bkRoot") } };
      } else if (kind === "smb") {
        if (!val("bkHost") || !val("bkShare")) { NK.toast(lang === "ru" ? "Укажите адрес и папку" : "Enter host and share"); return; }
        cfg = { type: "smb", config: { host: val("bkHost"), port: 445, share: val("bkShare"), username: val("bkUser"), password: val("bkPass"), root_path: val("bkRoot") } };
      } else if (kind === "tgchannel") {
        if (!val("bkChatId")) { NK.toast("ID канала?"); return; }
        cfg = { type: "telegram_channel", config: { bot_token: val("bkBotToken"), chat_id: parseInt(val("bkChatId"), 10) } };
      } else {
      }
      var target = {
        id: "",
        name: val("bkName") || (kind === "webdav" ? "WebDAV" : kind === "smb" ? "SMB" : kind === "tgchannel" ? "Telegram-канал" : "S3"),
        config: cfg,
        retention_days: Math.max(0, parseInt(val("bkDays"), 10) || 0),
        copy_videos: true,
        copy_snapshots: true,
        wifi_only: !!state.backupWifiOnly,
        enabled: true,
        encrypt: !!state.backupEncrypt
      };
      var out = document.getElementById("bkTestOut");
      if (out) out.textContent = lang === "ru" ? "Проверяем запись и чтение…" : "Testing write & read…";
      var res = bridge && bridge.addBackupTarget ? JSON.parse(bridge.addBackupTarget(JSON.stringify(target), true)) : { ok: false, error: "unavailable" };
      if (res.ok) {
        NK.closeSheet();
        NK.toast(lang === "ru" ? "Хранилище подключено: копии пойдут автоматически" : "Storage connected");
        NK.render();
      } else {
        if (out) out.textContent = (res.code ? res.code + ": " : "") + (res.error || "Error");
        NK.toast((res.code ? res.code + " · " : "") + (res.error || "Error"));
      }
    },
    editBackupPool: function (id, currentPool) {
      var ru = state.lang === "ru";
      NK.openSheet(
        '<h2>' + (ru ? "Пул хранилищ" : "Storage pool") + '</h2>' +
        '<p class="muted" style="font-size:13px">' + (ru ? "Укажите одинаковое имя пула для нескольких аккаунтов (например, два Google-диска). При заполнении одного новые копии автоматически уйдут в следующее здоровое хранилище пула." : "Use the same pool name for multiple accounts (e.g. two Google Drives). When one fills up, new copies spill over to the next healthy pool member.") + '</p>' +
        '<input type="text" id="poolNameInput" value="' + esc(currentPool) + '" maxlength="40" placeholder="' + (ru ? "Например: google-family" : "e.g. google-family") + '">' +
        '<div class="row"><span class="label">' + (ru ? "Переливать при переполнении" : "Spill over when full") + '</span>' + toggleHtml(true, 'NokcamUI.togglePoolSpill()') + '</div>' +
        '<button class="btn" onclick="NokcamUI.saveBackupPool(\'' + esc(id) + '\')">' + t("save") + '</button>' +
        '<button class="btn ghost" onclick="NokcamUI.closeSheet()">' + t("cancel") + '</button>'
      );
      state.poolSpill = true;
    },
    togglePoolSpill: function () { state.poolSpill = !state.poolSpill; },
    saveBackupPool: function (id) {
      var el = document.getElementById("poolNameInput");
      var pool = el ? el.value.trim() : "";
      if (bridge.setBackupPool(id, pool, !!state.poolSpill)) {
        NK.closeSheet();
        NK.toast(state.lang === "ru" ? "Пул сохранён" : "Pool saved");
        NK.render();
      }
    },
    checkCloudHealth: function () {
      if (!bridge.checkBackupHealth) return;
      var res = JSON.parse(bridge.checkBackupHealth());
      var alerts = res.alerts || [];
      if (alerts.length) {
        NK.openSheet('<h2>' + (state.lang === "ru" ? "Состояние облаков" : "Cloud health") + '</h2>' +
          alerts.map(function (a) { return '<p>' + esc(a.message) + '</p>'; }).join("") +
          '<button class="btn ghost" onclick="NokcamUI.closeSheet()">' + t("close") + '</button>');
      } else {
        NK.toast(state.lang === "ru" ? "Все хранилища проверены — изменений нет" : "All storages checked — no changes");
      }
      NK.render();
    },
    removeBackupTarget: function (id) {
      var ru = state.lang === "ru";
      NK.confirmAction({
        title: ru ? "Отключить копирование?" : "Stop copying?",
        body: ru ? "Уже загруженные копии останутся на диске." : "Existing copies stay on the drive.",
        confirmLabel: ru ? "Отключить" : "Disable",
        danger: true,
        onOk: function () {
          if (bridge && bridge.removeBackupTarget) bridge.removeBackupTarget(id);
          NK.render();
        }
      });
    },
    openVpsBufferSheet: function () {
      var ru = state.lang === "ru";
      var st = JSON.parse(bridge.getVpsBuffer());
      var b = (st && st.buffer) || {};
      var mode = b.mode || "transit_only";
      var opts = [["transit_only", ru ? "Только перевалка (удалять после облака)" : "Transit only (delete after cloud)"],
                  ["primary_storage", ru ? "Единственное хранилище на VPS" : "Primary storage on VPS"],
                  ["hybrid", ru ? "Облако + временная копия на VPS" : "Cloud + temporary VPS copy"]].map(function (m) {
        return '<option value="' + m[0] + '"' + (mode === m[0] ? " selected" : "") + '>' + m[1] + '</option>';
      }).join("");
      var usedMb = ((b.used_bytes || 0) / 1048576).toFixed(1);
      var quotaMb = Math.round((b.quota_bytes || 67108864) / 1048576);
      NK.openSheet(
        '<h2>' + (ru ? "Буфер медиа на VPS" : "VPS media buffer") + '</h2>' +
        '<p class="muted" style="font-size:13px">' + (ru ? "Сейчас: файлов " + (b.item_count || 0) + ", занято " + usedMb + " МБ. В режиме перевалки VPS удаляет файл сразу после подтверждённой доставки в облако." : "Now: " + (b.item_count || 0) + " files, " + usedMb + " MB used. In transit mode VPS deletes files right after confirmed cloud delivery.") + '</p>' +
        '<div class="row"><span class="label">' + (ru ? "Буфер включён" : "Buffer enabled") + '</span>' + toggleHtml(b.enabled !== false, 'NokcamUI.toggleVpsBuffer()') + '</div>' +
        '<label class="field-label">' + (ru ? "Режим" : "Mode") + '</label><select id="bufMode" style="width:100%;padding:10px;border-radius:8px;background:var(--surface-container);color:var(--on-surface)">' + opts + '</select>' +
        '<label class="field-label">' + (ru ? "Квота буфера (МБ)" : "Buffer quota (MB)") + '</label><input type="number" id="bufQuota" min="50" max="20480" value="' + quotaMb + '">' +
        '<label class="field-label">' + (ru ? "Пул для снимков (необязательно)" : "Snapshot pool (optional)") + '</label><input type="text" id="bufSnapPool" maxlength="40">' +
        '<label class="field-label">' + (ru ? "Пул для видео (необязательно)" : "Video pool (optional)") + '</label><input type="text" id="bufVidPool" maxlength="40">' +
        '<p id="bufMsg" class="danger-text" style="font-size:12.5px"></p>' +
        '<button class="btn" onclick="NokcamUI.saveVpsBuffer()">' + t("save") + '</button>' +
        '<button class="btn secondary" onclick="NokcamUI.enableVpsBufferTarget()">' + (ru ? "Добавить VPS-буфер в цели копий" : "Add VPS buffer to copy targets") + '</button>' +
        '<button class="btn ghost" onclick="NokcamUI.openVpsSheet()">' + (ru ? "Назад" : "Back") + '</button>'
      );
      state.vpsBufferEnabled = b.enabled !== false;
    },
    toggleVpsBuffer: function () { state.vpsBufferEnabled = !state.vpsBufferEnabled; },
    enableVpsBufferTarget: function () {
      var res = JSON.parse(bridge.enableVpsBufferTarget());
      if (res.ok) {
        NK.closeSheet();
        NK.toast(state.lang === "ru" ? "VPS-буфер добавлен в копии записей" : "VPS buffer added to recording copies");
        NK.render();
      } else {
        document.getElementById("bufMsg").textContent = res.error || "Error";
      }
    },
    saveVpsBuffer: function () {
      var res = JSON.parse(bridge.saveVpsBuffer(
        !!state.vpsBufferEnabled,
        document.getElementById("bufMode").value,
        parseInt(document.getElementById("bufQuota").value, 10) || 256,
        document.getElementById("bufSnapPool").value,
        document.getElementById("bufVidPool").value
      ));
      if (res.ok) {
        NK.toast(state.lang === "ru" ? "Буфер медиа настроен" : "Media buffer saved");
        NokcamUI.openVpsSheet();
      } else {
        document.getElementById("bufMsg").textContent = res.error || "Error";
      }
    },
    openEmailSheet: function () {
      var ru = state.lang === "ru";
      var e = JSON.parse(bridge.getEmailStatus()).email || {};
      NK.openSheet(
        '<h2>' + (ru ? "Email-уведомления с VPS" : "VPS email alerts") + '</h2>' +
        '<div class="row"><span class="label">' + (ru ? "Включить отправку" : "Enable email") + '</span>' + toggleHtml(!!e.enabled, 'NokcamUI.toggleEmailEnabled()') + '</div>' +
        '<label class="field-label">SMTP ' + (ru ? "сервер" : "host") + '</label><input type="text" id="emHost" value="' + esc(e.smtp_host || "smtp.gmail.com") + '">' +
        '<label class="field-label">' + (ru ? "Порт (465 TLS / 587 STARTTLS)" : "Port (465 TLS / 587 STARTTLS)") + '</label><input type="number" id="emPort" value="' + (e.smtp_port || 465) + '">' +
        '<label class="field-label">' + (ru ? "Логин" : "Login") + '</label><input type="text" id="emUser" value="' + esc(e.username || "") + '" autocomplete="off">' +
        '<label class="field-label">' + (ru ? "Пароль приложения" : "App password") + (e.has_password ? " (" + (ru ? "сохранён" : "saved") + ")" : "") + '</label><input type="password" id="emPass" value="" autocomplete="new-password">' +
        '<label class="field-label">' + (ru ? "Получатели (через запятую)" : "Recipients (comma-separated)") + '</label><input type="text" id="emTo" value="' + esc((e.to_addrs || []).join(", ")) + '">' +
        '<label style="display:block;margin:10px 0"><input type="checkbox" id="emAlerts" ' + (e.alerts_enabled !== false ? "checked" : "") + '> ' + (ru ? "Критические тревоги" : "Critical alerts") + '</label>' +
        '<label style="display:block;margin:10px 0"><input type="checkbox" id="emDaily" ' + (e.daily_digest_enabled !== false ? "checked" : "") + '> ' + (ru ? "Ежедневный дайджест" : "Daily digest") + '</label>' +
        '<label style="display:block;margin:10px 0"><input type="checkbox" id="emWeekly" ' + (e.weekly_digest_enabled ? "checked" : "") + '> ' + (ru ? "Еженедельный дайджест" : "Weekly digest") + '</label>' +
        (e.last_error ? '<p class="err-text" style="font-size:12px;word-break:break-word">' + esc(e.last_error) + '</p>' : "") +
        '<button class="btn" onclick="NokcamUI.saveEmailSheet()">' + t("save") + '</button>' +
        '<button class="btn secondary" onclick="NokcamUI.testEmailFromSheet()">' + (ru ? "Отправить тест" : "Send test") + '</button>' +
        '<button class="btn ghost" onclick="NokcamUI.closeSheet()">' + t("cancel") + '</button>'
      );
    },
    toggleEmailEnabled: function () {
      var e = JSON.parse(bridge.getEmailStatus()).email || {};
      var res = JSON.parse(bridge.saveEmailConfig(JSON.stringify({
        enabled: !e.enabled, smtp_host: e.smtp_host || "smtp.gmail.com", smtp_port: e.smtp_port || 465,
        username: e.username || "", password: "", from_addr: e.from_addr || "", to_addrs: e.to_addrs || [],
        alerts_enabled: e.alerts_enabled !== false, daily_digest_enabled: e.daily_digest_enabled !== false,
        weekly_digest_enabled: !!e.weekly_digest_enabled
      })));
      if (!res.ok && e.enabled === false && (!e.to_addrs || !e.to_addrs.length)) NK.toast(state.lang === "ru" ? "Сначала заполните получателя и сохраните" : "Fill recipient and save first");
      NokcamUI.openEmailSheet();
    },
    saveEmailSheet: function () {
      var to = document.getElementById("emTo").value.split(",").map(function (s) { return s.trim(); }).filter(Boolean);
      var cfg = {
        enabled: true,
        smtp_host: document.getElementById("emHost").value.trim(),
        smtp_port: parseInt(document.getElementById("emPort").value, 10) || 465,
        username: document.getElementById("emUser").value.trim(),
        password: document.getElementById("emPass").value,
        from_addr: document.getElementById("emUser").value.trim(),
        to_addrs: to,
        alerts_enabled: document.getElementById("emAlerts").checked,
        daily_digest_enabled: document.getElementById("emDaily").checked,
        weekly_digest_enabled: document.getElementById("emWeekly").checked
      };
      var res = JSON.parse(bridge.saveEmailConfig(JSON.stringify(cfg)));
      NK.toast(res.ok ? (state.lang === "ru" ? "Почта сохранена" : "Email saved") : (res.error || "Error"));
      if (res.ok) NokcamUI.closeSheet();
    },
    testEmailFromSheet: function () {
      NK.toast(state.lang === "ru" ? "Отправляю тестовое письмо…" : "Sending test email…");
      setTimeout(function () {
        var res = JSON.parse(bridge.testEmail());
        NK.toast(res.ok ? (state.lang === "ru" ? "Тестовое письмо отправлено" : "Test email sent") : (res.error || "Error"));
        if (!res.ok) NokcamUI.openEmailSheet();
      }, 50);
    },
    openWebhookSheet: function () {
      var ru = state.lang === "ru";
      NK.openSheet(
        '<h2>' + (ru ? "Вебхук для уведомлений" : "Notification webhook") + '</h2>' +
        '<label class="field-label">' + (ru ? "Название" : "Name") + '</label><input type="text" id="whName" maxlength="40" placeholder="' + (ru ? "Дом / Discord" : "Home / Discord") + '">' +
        '<label class="field-label">URL</label><input type="url" id="whUrl" placeholder="https://discord.com/api/webhooks/...">' +
        '<label class="field-label">' + (ru ? "Тип" : "Type") + '</label><select id="whKind" style="width:100%;padding:10px;border-radius:8px;background:var(--surface-container);color:var(--on-surface)">' +
          '<option value="generic_json">HTTP JSON (Home Assistant)</option><option value="discord">Discord</option><option value="slack">Slack</option>' +
          '<option value="mattermost">Mattermost</option><option value="ntfy">ntfy</option><option value="apprise">Apprise</option></select>' +
        '<label class="field-label">HMAC Secret (' + (ru ? "необязательно" : "optional") + ')</label><input type="password" id="whSecret" autocomplete="off">' +
        '<p class="muted" style="font-size:12px">' + (ru ? "Перед сохранением отправим тестовое уведомление." : "A test notification is sent before saving.") + '</p>' +
        '<p id="whMsg" class="danger-text" style="font-size:12.5px"></p>' +
        '<button class="btn" onclick="NokcamUI.saveWebhook()">' + (ru ? "Проверить и подключить" : "Test & connect") + '</button>' +
        '<button class="btn ghost" onclick="NokcamUI.closeSheet()">' + t("cancel") + '</button>'
      );
    },
    saveWebhook: function () {
      var ru = state.lang === "ru";
      var res = JSON.parse(bridge.addWebhook(
        document.getElementById("whName").value,
        document.getElementById("whUrl").value,
        document.getElementById("whKind").value,
        document.getElementById("whSecret").value
      ));
      if (res.ok) {
        NK.closeSheet();
        NK.toast(ru ? "Вебхук подключён: тест доставлен" : "Webhook connected: test delivered");
        NK.render();
      } else {
        document.getElementById("whMsg").textContent = res.error || "Error";
      }
    },
    removeWebhook: function (id) {
      if (bridge.removeWebhook(id)) NK.render();
    },
    checkUpdates: function () {
      var res = bridge && bridge.checkUpdatesNow ? JSON.parse(bridge.checkUpdatesNow()) : { available: false };
      if (res.available) {
        NK.openSheet('<h2>' + (state.lang === "ru" ? "Доступна версия " : "Version ") + esc(res.version) + '</h2><p class="muted">' + esc(res.notes || "") + '</p>' +
          '<button class="btn" onclick="NokcamUI.openUrl(\'' + esc(res.url) + '\')">' + (state.lang === "ru" ? "Скачать APK" : "Download APK") + '</button><button class="btn ghost" onclick="NokcamUI.closeSheet()">' + t("cancel") + "</button>");
      } else {
        NK.toast(state.lang === "ru" ? "У вас последняя версия или проверка ещё не завершена" : "You are up to date or check is still running");
      }
    },
    importSettings: function () { if (bridge && bridge.importSettings) bridge.importSettings(); },
    toggleRecordAudio: function () {
      var cur = !!(state.core && state.core.settings && state.core.settings.record_audio);
      var apply = function () {
        if (bridge && bridge.updateSettings) bridge.updateSettings(JSON.stringify({ record_audio: !cur }));
        setTimeout(NK.render, 120);
      };
      if (!cur) {
        var ru = state.lang === "ru";
        NK.confirmAction({
          title: ru ? "Запись звука" : "Audio recording",
          body: ru ? "Запись звука без предупреждения людей может быть незаконна в вашем регионе." : "Recording audio without consent may be illegal in your region.",
          confirmLabel: ru ? "Включить" : "Enable",
          onOk: apply
        });
        return;
      }
      apply();
    },
    toggleStealth: function () {
      var cur = !!(state.core && state.core.settings && state.core.settings.stealth_mode);
      var apply = function () {
        if (bridge && bridge.updateSettings) bridge.updateSettings(JSON.stringify({ stealth_mode: !cur }));
        setTimeout(NK.render, 120);
      };
      if (!cur) {
        var ru = state.lang === "ru";
        NK.confirmAction({
          title: ru ? "Скрытая запись" : "Hidden recording",
          body: ru ? "Скрытая запись без предупреждения может быть незаконна. Уведомление Android в шторке останется, значок приложения не прячется." : "Hidden recording may be illegal. The Android notification stays visible and the app icon is not hidden.",
          confirmLabel: ru ? "Включить" : "Enable",
          onOk: apply
        });
        return;
      }
      apply();
    },
    setNightTime: function (which, val) {
      var parts = val.split(":");
      if (parts.length !== 2) return;
      var mins = Number(parts[0]) * 60 + Number(parts[1]);
      var st = state.core.settings.night_schedule;
      var patch = { night_schedule: { start_min: which === "start" ? mins : st.start_min, end_min: which === "end" ? mins : st.end_min } };
      if (patch.night_schedule.start_min === patch.night_schedule.end_min) { NK.toast(state.lang === "ru" ? "Начало и конец совпадают" : "Start and end match"); return; }
      if (bridge && bridge.updateSettings) bridge.updateSettings(JSON.stringify(patch));
      NK.toast(t("save"));
    },
    setQuota: function (mb) {
      if (bridge && bridge.updateSettings) bridge.updateSettings(JSON.stringify({ quota_mb: Number(mb) }));
      NK.toast((state.lang === "ru" ? "Квота: " : "Quota: ") + mb + " MB");
      setTimeout(function () { NK.refreshStorage(); NK.render(); }, 150);
    },
    changePin: function () {
      NK.openSheet('<h2>' + (state.lang === "ru" ? "Новый PIN (4 цифры)" : "New PIN (4 digits)") + '</h2><input type="password" id="newPin" inputmode="numeric" maxlength="4">' +
        '<button class="btn" onclick="NokcamUI.saveNewPin()">' + t("save") + '</button><button class="btn ghost" onclick="NokcamUI.closeSheet()">' + t("cancel") + "</button>");
    },
    saveNewPin: function () {
      var el = document.getElementById("newPin");
      var val = el ? el.value.trim() : "";
      if (!/^\d{4}$/.test(val)) { NK.toast(state.lang === "ru" ? "Введите ровно 4 цифры" : "Enter exactly 4 digits"); return; }
      if (bridge && bridge.setPin) bridge.setPin(val);
      state.pinSet = true; NK.persist(); NK.closeSheet(); NK.toast("PIN " + (state.lang === "ru" ? "сохранён" : "saved"));
    },
    openNamedPinSheet: function () {
      var ru = state.lang === "ru";
      state.namedPinDraft = { arm: true, disarm: false, dismiss: true };
      function chip(key, label) {
        return '<button class="chip' + (state.namedPinDraft[key] ? " active" : "") + '" onclick="NokcamUI.toggleNamedRight(\'' + key + '\')">' + label + '</button>';
      }
      NK.openSheet(
        '<h2>' + (ru ? "Именованный код доступа" : "Named access code") + '</h2>' +
        '<label class="field-label">' + (ru ? "Метка (например, Маша или Смена 1)" : "Label (e.g. Alex or Shift 1)") + '</label>' +
        '<input type="text" id="namedPinLabel" maxlength="40" placeholder="' + (ru ? "Без ФИО" : "No full names") + '">' +
        '<label class="field-label">PIN (4 ' + (ru ? "цифры" : "digits") + ')</label>' +
        '<input type="password" id="namedPinValue" inputmode="numeric" maxlength="4">' +
        '<label class="field-label">' + (ru ? "Права кода" : "Permissions") + '</label>' +
        '<div class="chips" style="flex-wrap:wrap">' +
          chip("arm", ru ? "Ставить на охрану" : "Arm") +
          chip("disarm", ru ? "Снимать охрану" : "Disarm") +
          chip("dismiss", ru ? "Закрывать ложные" : "Dismiss alerts") +
        '</div>' +
        '<button class="btn" style="margin-top:12px" onclick="NokcamUI.saveNamedPin()">' + t("save") + '</button>' +
        '<button class="btn ghost" onclick="NokcamUI.closeSheet()">' + t("cancel") + '</button>'
      );
    },
    toggleNamedRight: function (key) {
      if (!state.namedPinDraft) return;
      state.namedPinDraft[key] = !state.namedPinDraft[key];
      var ru = state.lang === "ru";
      var label = document.getElementById("namedPinLabel");
      var pin = document.getElementById("namedPinValue");
      var savedLabel = label ? label.value : "";
      var savedPin = pin ? pin.value : "";
      NokcamUI.openNamedPinSheet();
      if (document.getElementById("namedPinLabel")) document.getElementById("namedPinLabel").value = savedLabel;
      if (document.getElementById("namedPinValue")) document.getElementById("namedPinValue").value = savedPin;
    },
    saveNamedPin: function () {
      var ru = state.lang === "ru";
      var label = (document.getElementById("namedPinLabel") || {}).value || "";
      var pin = ((document.getElementById("namedPinValue") || {}).value || "").trim();
      if (!label.trim()) { NK.toast(ru ? "Введите метку кода" : "Enter a label"); return; }
      if (!/^\d{4}$/.test(pin)) { NK.toast(ru ? "Введите ровно 4 цифры" : "Enter exactly 4 digits"); return; }
      var d = state.namedPinDraft || { arm: true, disarm: false, dismiss: true };
      var res = JSON.parse(bridge.saveNamedPin("", label.trim(), pin, d.arm, d.disarm, d.dismiss));
      if (!res.ok) { NK.toast(res.error || "Error"); return; }
      state.namedPinDraft = null;
      NK.closeSheet(); NK.render(); NK.toast(ru ? "Код сохранён" : "Code saved");
    },
    deleteNamedPin: function (id) {
      var ru = state.lang === "ru";
      NK.openConfirm({
        title: ru ? "Отозвать код?" : "Revoke code?",
        body: ru ? "Этот PIN-код сразу перестанет работать." : "This PIN code will stop working immediately.",
        confirmLabel: ru ? "Отозвать" : "Revoke",
        danger: true,
        onOk: function () { bridge.deleteNamedPin(id); NK.closeSheet(); NK.render(); }
      });
    },
    openZones: function () {
      var bits = (state.core && state.core.settings && state.core.settings.masked_cells) || [0, 0, 0];
      var map = "";
      for (var i = 0; i < 144; i++) map += ((bits[Math.floor(i / 64)] >> (i % 64)) & 1) ? "1" : "0";
      state.zoneDraft = map; state.subScreen = "zones"; NK.render();
    },
    zonePaint: function (i, ev) {
      if (ev && ev.preventDefault) ev.preventDefault();
      painting = true;
      paintVal = state.zoneDraft.charAt(i) === "1" ? "0" : "1";
      state.zoneDraft = state.zoneDraft.slice(0, i) + paintVal + state.zoneDraft.slice(i + 1);
      var c = document.querySelector('[data-cell="' + i + '"]');
      if (c) c.className = paintVal === "1" ? "cell-mask" : "";
    },
    zoneDrag: function (i) {
      if (!painting) return;
      state.zoneDraft = state.zoneDraft.slice(0, i) + paintVal + state.zoneDraft.slice(i + 1);
      var c = document.querySelector('[data-cell="' + i + '"]');
      if (c) c.className = paintVal === "1" ? "cell-mask" : "";
    },
    saveZones: function () {
      painting = false;
      var count = state.zoneDraft.split("1").length - 1;
      if (count === 144) { NK.toast(state.lang === "ru" ? "Нельзя закрыть все 144 клетки" : "Cannot mask all 144 cells"); return; }
      var doSave = function () {
        var words = [0, 0, 0];
        for (var i = 0; i < 144; i++) if (state.zoneDraft.charAt(i) === "1") words[Math.floor(i / 64)] += Math.pow(2, i % 64);
        var res = bridge && bridge.setMaskedCells ? JSON.parse(bridge.setMaskedCells(words.join(","))) : { ok: true };
        if (!res.ok) { NK.toast(res.error || "Error"); return; }
        state.subScreen = null; state.zoneDraft = null; NK.render(); NK.toast(t("save"));
      };
      if (count >= 123) {
        var ru = state.lang === "ru";
        NK.confirmAction({
          title: ru ? "Закрыто более 85% кадра" : "Over 85% of frame masked",
          body: ru ? "Камера почти ничего не будет видеть. Сохранить?" : "The camera will barely see anything. Save?",
          confirmLabel: t("save"),
          onOk: doSave
        });
        return;
      }
      doSave();
    },
    closeZones: function () { painting = false; state.subScreen = null; state.zoneDraft = null; NK.render(); },
    runHealth: function () {
      if (bridge && bridge.runHealthCheck) {
        try { state.health = JSON.parse(bridge.runHealthCheck()); } catch (e) {}
      } else {
        state.health = { links: [{ kind: "camera", ok: true, detail: "Preview" }, { kind: "storage", ok: true, detail: "512 MB" }] };
      }
      NK.render();
    },
    shareDiag: function () {
      if (bridge && bridge.shareDiagnostic) bridge.shareDiagnostic();
      else NK.toast(state.lang === "ru" ? "Отчёт формируется в приложении на устройстве" : "Report is built in the device app");
    },
    requestBattery: function () {
      if (bridge && bridge.requestBatteryExemption) bridge.requestBatteryExemption();
    },
    toggleCameraTrap: function () {
      state.cameraTrap = !state.cameraTrap;
      if (bridge && bridge.setCameraTrap) bridge.setCameraTrap(state.cameraTrap);
      NK.render();
    },
    openOem: function (kind) {
      if (bridge && bridge.openDeviceSetting) bridge.openDeviceSetting(kind);
    },
    toggleEmergency: function () {
      var em = bridge && bridge.getEmergencyConfig ? JSON.parse(bridge.getEmergencyConfig()) : {};
      if (bridge && bridge.saveEmergencyConfig) {
        bridge.saveEmergencyConfig(!em.enabled, em.smsNumbers || "", em.callNumber || "", em.trustedNumbers || "");
      }
      NK.render();
    },
    toggleOfflinePerimeter: function () {
      var ap = bridge && bridge.getOfflinePerimeterConfig ? JSON.parse(bridge.getOfflinePerimeterConfig()) : {};
      if (bridge && bridge.setOfflinePerimeterConfig) bridge.setOfflinePerimeterConfig(!ap.enabled, !!ap.shareStats);
      NK.render();
    },
    toggleOfflineStats: function () {
      var ap = bridge && bridge.getOfflinePerimeterConfig ? JSON.parse(bridge.getOfflinePerimeterConfig()) : {};
      if (bridge && bridge.setOfflinePerimeterConfig) bridge.setOfflinePerimeterConfig(!!ap.enabled, !ap.shareStats);
      NK.render();
    },
    saveEmergency: function () {
      var em = bridge && bridge.getEmergencyConfig ? JSON.parse(bridge.getEmergencyConfig()) : {};
      var sms = document.getElementById("emSmsNumbers");
      var call = document.getElementById("emCallNumber");
      var trusted = document.getElementById("emTrustedNumbers");
      if (bridge && bridge.saveEmergencyConfig) {
        bridge.saveEmergencyConfig(!!em.enabled, sms ? sms.value : "", call ? call.value : "", trusted ? trusted.value : "");
        NK.toast(t("save"));
      }
    }
  };

  document.addEventListener("pointerup", function () { painting = false; });
  document.addEventListener("visibilitychange", function () {
    if (document.hidden && state.controlUnlockedUntil) {
      state.controlUnlockedUntil = 0;
      NK.closeSheet();
    }
  });
  NK.applyTheme();
  NK.render();
  NokcamUI.pullGuardReadiness();
  // One-time "What's new" sheet after an update (spec 5.13): no repeated onboarding.
  if (bridge && bridge.getAppUpdateInfo) {
    try {
      var upd = JSON.parse(bridge.getAppUpdateInfo());
      if (upd && upd.should_show) {
        if (!state.onboarded) {
          bridge.markWhatsNewSeen(upd.code);
        } else {
          var notes = (state.lang === "ru" ? upd.notes_ru : upd.notes_en) || [];
          var ru = state.lang === "ru";
          NK.openSheet('<h2>' + (ru ? "nokcam обновлён до " : "nokcam updated to ") + esc(upd.version) + '</h2>' +
            '<ul style="padding-left:20px;margin:8px 0 14px;color:var(--on-surface-variant)">' +
            notes.map(function (n) { return '<li style="margin-bottom:6px">' + esc(n) + '</li>'; }).join("") + '</ul>' +
            '<button class="btn" onclick="NokcamUI.ackWhatsNew(' + upd.code + ',true)">' + (ru ? "Открыть темы оформления" : "Open color themes") + '</button>' +
            '<button class="btn ghost" onclick="NokcamUI.ackWhatsNew(' + upd.code + ',false)">' + (ru ? "Понятно" : "Got it") + '</button>');
        }
      }
    } catch (e) {}
  }
  window.onAiModelDownloaded = function (res) {
    var ru = state.lang === "ru";
    if (res && res.ok) NK.toast(ru ? "Модель загружена и проверена" : "Model downloaded and verified");
    else NK.toast((res && res.error) || (ru ? "Ошибка загрузки модели" : "Model download failed"));
    if (state.overlay) NokcamUI.openAiModelSheet();
    NK.render();
  };

  NokcamUI.ackWhatsNew = function (code, openThemes) {    if (bridge && bridge.markWhatsNewSeen) bridge.markWhatsNewSeen(code);
    NK.closeSheet();
    if (openThemes) { state.tab = "settings"; NK.render(); }
  };
  setInterval(function () {
    // Do not poll the JS bridge in the background or with the screen off: state updates on the first tick after returning.
    if (document.hidden || state.step !== "main" || state.subScreen === "zones" || state.overlay) return;
    var prev = state.core ? state.core.guard + ":" + (state.core.active_alerts || []).length + ":" + !!(state.core.recording) + ":" + state.core.connection_online : "";
    NK.refreshCore();
    var next = state.core ? state.core.guard + ":" + (state.core.active_alerts || []).length + ":" + !!(state.core.recording) + ":" + state.core.connection_online : "";
    NK.updateRecBadge();
    if (Date.now() > state.controlUnlockedUntil && state.core && state.core.guard === "armed" && state.controlUnlockedUntil > 0) {
      state.controlUnlockedUntil = 0;
      NK.render();
    } else if (prev !== next) {
      NK.render();
    } else if (state.core && state.core.guard === "arming") {
      var sec = document.getElementById("countdownSec");
      if (sec) sec.textContent = Math.max(0, Math.ceil((state.core.arming_remaining_ms || 0) / 1000));
    }
  }, 1000);
})();
