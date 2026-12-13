/* Логика интерфейса nokcam 0.1 (ES5-совместимость для старых Android WebView). */
(function () {
  "use strict";

  var bridge = window.NokcamBridge || null;
  var saved = {};
  try { saved = JSON.parse(localStorage.getItem("nokcam_wizard") || "{}"); } catch (e) { saved = {}; }

  var STR = {
    ru: {
      nav_home: "Главная", nav_events: "События", nav_settings: "Настройки", nav_help: "Помощь",
      welcome_title: "Охрана из устройства, которое уже у вас",
      welcome_body: "Старый телефон станет камерой за 5 минут. Записи остаются у вас, без обязательной подписки и чужого облака.",
      start_new: "Начать новую систему", back: "Назад", next: "Продолжить", cancel: "Отмена", save: "Сохранить",
      perm_title: "Доступы для охраны", perm_body: "Запрашиваем только то, что нужно камере. Каждое разрешение — по нажатию.",
      cam_req: "Камера", cam_sub: "Обязательно: видеть движение и записывать", allow: "Разрешить",
      notif_title: "Уведомления", notif_sub: "Статус охраны и тревоги на экране",
      batt_title: "Работа в фоне", batt_sub: "Чтобы система не усыпляла камеру через час",
      dest_title: "Куда присылать тревоги?", dest_tg: "В Telegram", dest_tg_sub: "Через вашего личного бота — фото и кнопки",
      dest_no: "Только на этом устройстве", dest_no_sub: "Без отправки наружу, записи остаются здесь",
      place_title: "Где стоит камера?", place_done: "Стоит на месте", inside: "Внутри", outside: "Снаружи",
      test_title: "Проверка обзора",
      test_body: "Янтарные клетки показывают, где камера видит движение. Если ракурс устраивает — можно сразу идти дальше, никуда ходить не нужно.",
      test_wait: "Движение пока не поймано. Можно проверить позже или просто пройти перед камерой.",
      test_ok: "Движение распознано", test_next: "Всё видно, далее",
      ready_title: "Готово к охране", arm_60: "Включить охрану", arm_now: "Включить сейчас", not_now: "Пока не включать",
      disarm: "Снять охрану", unlock: "Разблокировать", siren: "Сирена", stop_siren: "Остановить сирену", ok_alert: "Всё в порядке",
      confirm_alert: "Подтвердить тревогу (запись)", false_mark: "Это было ложное", undo: "Отменить",
      share: "Поделиться", check_all: "Проверить всю систему", export_diag: "Собрать и поделиться отчётом"
    },
    en: {
      nav_home: "Home", nav_events: "Events", nav_settings: "Settings", nav_help: "Help",
      welcome_title: "Security from the device you already have",
      welcome_body: "Turn an old phone into a security camera in 5 minutes. Recordings stay with you, with no mandatory subscription or third-party cloud.",
      start_new: "Start a new system", back: "Back", next: "Continue", cancel: "Cancel", save: "Save",
      perm_title: "Permissions for security", perm_body: "Only what the camera needs. Each permission is requested on tap.",
      cam_req: "Camera", cam_sub: "Required: detect motion and record", allow: "Allow",
      notif_title: "Notifications", notif_sub: "Guard status and alerts on screen",
      batt_title: "Background activity", batt_sub: "Stop the system from putting the camera to sleep",
      dest_title: "Where should alerts go?", dest_tg: "To Telegram", dest_tg_sub: "Via your own bot — photos and action buttons",
      dest_no: "Only on this device", dest_no_sub: "Nothing leaves the device, recordings stay local",
      place_title: "Where is the camera?", place_done: "It is in place", inside: "Indoors", outside: "Outdoors",
      test_title: "Check the view",
      test_body: "Amber cells show where the camera detects motion. If the framing is right, you can continue right away — no need to walk anywhere.",
      test_wait: "No motion yet. You can check later or simply walk in front of the camera.",
      test_ok: "Motion detected", test_next: "Looks good, continue",
      ready_title: "Ready to guard", arm_60: "Arm guard", arm_now: "Arm now", not_now: "Not now",
      disarm: "Disarm", unlock: "Unlock", siren: "Siren", stop_siren: "Stop siren", ok_alert: "All clear",
      confirm_alert: "Confirm alarm (record)", false_mark: "Mark as false alarm", undo: "Undo",
      share: "Share", check_all: "Run full system check", export_diag: "Build and share diagnostic report"
    }
  };

  var lang = saved.lang || ((navigator.language || "ru").slice(0, 2) === "en" ? "en" : "ru");
  function t(key) { return (STR[lang] && STR[lang][key]) || STR.ru[key] || key; }

  var state = {
    step: saved.step || "welcome",
    tab: saved.tab || "home",
    subScreen: null,
    cameraGranted: !!saved.cameraGranted,
    notificationsGranted: !!saved.notificationsGranted,
    batteryExempt: !!saved.batteryExempt,
    dest: saved.dest || null,
    placeKind: saved.placeKind || "inside",
    place: saved.place || "Камера 1",
    motionOk: false,
    settings: saved.settings || {
      nightFrom: "22:00", nightTo: "07:00", quotaMb: 512
    },
    theme: saved.theme || "auto",
    core: null,
    storage: null,
    health: null,
    eventFilter: "all",
    selectedEvent: null,
    zoneDraft: null,
    overlay: null,
    toastMsg: "",
    wifiText: "",
    onboarded: !!saved.onboarded,
    pinSet: !!saved.pinSet,
    controlUnlockedUntil: 0
  };

  if (bridge && bridge.getHomeState) {
    try {
      var bootCore = JSON.parse(bridge.getHomeState());
      if (bootCore && bootCore.initialized && bootCore.guard && bootCore.guard !== "off") {
        state.step = "main";
        state.onboarded = true;
      }
    } catch (e) {}
  }
  if (state.onboarded && state.step === "welcome") state.step = "main";

  function persist() {
    var copy = {};
    for (var k in state) {
      if (k !== "core" && k !== "storage" && k !== "health" && k !== "overlay" && k !== "zoneDraft") copy[k] = state[k];
    }
    try { localStorage.setItem("nokcam_wizard", JSON.stringify(copy)); } catch (e) {}
  }

  function esc(s) {
    return String(s == null ? "" : s).replace(/[&<>"']/g, function (c) {
      return { "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" }[c];
    });
  }
  function ic(name, sm) { return '<svg class="ic' + (sm ? " ic-sm" : "") + '"><use href="#i-' + name + '"/></svg>'; }
  function go(step) { state.step = step; persist(); render(); }
  function toggleHtml(on, handler) { return '<button class="toggle' + (on ? " on" : "") + '" role="switch" aria-checked="' + !!on + '" onclick="' + handler + '"></button>'; }

  function applyTheme() {
    var dark = state.theme === "dark" || (state.theme === "auto" && window.matchMedia && window.matchMedia("(prefers-color-scheme: dark)").matches);
    document.documentElement.setAttribute("data-theme", dark ? "dark" : "light");
  }
  if (window.matchMedia) {
    var mq = window.matchMedia("(prefers-color-scheme: dark)");
    if (mq.addEventListener) mq.addEventListener("change", function () { if (state.theme === "auto") applyTheme(); });
  }

  var toastTimer = null;
  function toast(msg, actionLabel, actionFn) {
    state.toastMsg = msg;
    var el = document.getElementById("overlay");
    if (!state.overlay) {
      var btn = actionLabel ? '<button class="toast-action" onclick="NokcamUI.runToastAction()">' + esc(actionLabel) + "</button>" : "";
      el.innerHTML = '<div class="toast"><span>' + esc(msg) + "</span>" + btn + "</div>";
      state.toastAction = actionFn || null;
    }
    if (toastTimer) clearTimeout(toastTimer);
    var delay = actionLabel ? 6000 : 2600;
    toastTimer = setTimeout(function () { state.toastMsg = ""; state.toastAction = null; if (!state.overlay) el.innerHTML = ""; }, delay);
  }

  function openSheet(html) {
    state.overlay = html;
    document.getElementById("overlay").innerHTML = '<div class="sheet-backdrop" onclick="if(event.target===this)NokcamUI.closeSheet()"><div class="sheet"><div class="sheet-handle"></div>' + html + "</div></div>";
  }
  function closeSheet() {
    state.overlay = null;
    document.getElementById("overlay").innerHTML = "";
  }

  function refreshCore() {
    if (!bridge || !bridge.getHomeState) return;
    try {
      var c = JSON.parse(bridge.getHomeState());
      if (c && c.initialized) state.core = c;
    } catch (e) {}
  }

  function refreshStorage() {
    if (!bridge || !bridge.getStorageInfo) return;
    try { state.storage = JSON.parse(bridge.getStorageInfo()); } catch (e) {}
  }

  function refreshWifi() {
    if (!bridge || !bridge.wifiDbm) return;
    var dbm = bridge.wifiDbm();
    var q = dbm >= -60 ? "отлично" : dbm >= -70 ? "хорошо" : dbm >= -80 ? "слабо" : "плохо";
    state.wifiText = (lang === "ru" ? "Сигнал: " : "Signal: ") + q;
    state.wifiDetail = dbm + " дБм · " + q;
    var el = document.getElementById("wifiVal");
    if (el) el.textContent = state.wifiText;
  }

  function startPreview() {
    if (bridge && bridge.setPreviewEnabled) bridge.setPreviewEnabled(true);
    if (bridge && bridge.startCamera) bridge.startCamera();
  }

  function fmtTime(ms) {
    return new Date(ms).toLocaleString(lang === "ru" ? "ru-RU" : "en-US", { day: "numeric", month: "short", hour: "2-digit", minute: "2-digit" });
  }

  var FAQ = [
    ["Обязательно ли платить?", "Нет. Одно устройство работает бесплатно: запись и детектор движения идут на самом телефоне."],
    ["Что будет без интернета?", "Охрана продолжит писать локально, а при возврате связи пришлёт сводку пропущенных событий."],
    ["Кто видит мои записи?", "Только вы. Код открытый, записи лежат на вашем устройстве, а ключ бота хранится в защищённом хранилище Android."],
    ["Безопасно ли держать на зарядке 24/7?", "Осматривайте батарею раз в полгода: при вздутии экрана или задней крышки замените батарею."],
    ["Куда лучше направить камеру?", "Высота 1,5–2 м, без прямого попадания уличных фар в объектив. Окна и вентиляторы можно закрыть зонами «не следить»."]
  ];
  var ERRORS = [
    ["NET", "Нет связи или слабый сигнал", "Записи сохраняются на устройстве, уведомления досылаются при появлении сети."],
    ["PERM", "Отозвано разрешение камеры", "Охрана слепая: откройте системные настройки и верните доступ к камере."],
    ["PWR", "Нет зарядки или перегрев", "Проверьте кабель и уберите устройство с прямого солнца."],
    ["MEM", "Память почти заполнена", "Старые ролики стираются по кругу, снимки событий хранятся дольше."],
    ["TG", "Бот не отвечает или заблокирован", "Проверьте ключ бота и нажмите /start в диалоге с ботом."],
    ["TIME", "Часы устройства расходятся", "Включите автоматическое время и часовой пояс в настройках Android."]
  ];

  function fmtElapsed(ms) {
    var s = Math.max(0, Math.floor(ms / 1000));
    return (s < 600 ? "0" : "") + Math.floor(s / 60) + ":" + (s % 60 < 10 ? "0" : "") + (s % 60);
  }

  function updateRecBadge() {
    var badge = document.getElementById("recBadge");
    if (!badge) return;
    var c = state.core || {};
    if (c.recording && c.recording_since_ms) {
      badge.style.display = "inline-flex";
      var t = document.getElementById("recTime");
      if (t) t.textContent = fmtElapsed(Date.now() - c.recording_since_ms);
    } else {
      badge.style.display = "none";
    }
  }

  var lastCamFrame = "";
  function gridHtml(showHits) {
    var cells = "";
    for (var i = 0; i < 144; i++) cells += "<div></div>";
    var src = lastCamFrame ? ' src="data:image/jpeg;base64,' + lastCamFrame + '"' : "";
    var phStyle = lastCamFrame ? ' style="display:none"' : "";
    return '<div class="preview-wrap"><div class="rec-badge" id="recBadge" style="display:none">● REC <span id="recTime">00:00</span></div><img id="camFrame"' + src + ' alt=""><div class="preview-placeholder" id="previewPh"' + phStyle + '>' + (lang === "ru" ? "Камера подключается…" : "Connecting to camera…") + '</div><div class="grid" id="motionGrid" data-hits="' + (showHits ? "1" : "0") + '">' + cells + "</div></div>";
  }

  // ---------- МАСТЕР ПЕРВЫХ 5 МИНУТ ----------
  var WIZARD_STEPS = ["welcome", "permissions", "dest", "place", "test", "summary"];
  function stepIndex(step) {
    if (step === "telegram" || step === "nowhere") return 2;
    return WIZARD_STEPS.indexOf(step);
  }

  function renderWizard() {
    var idx = stepIndex(state.step);
    var back = document.getElementById("backBtn");
    var label = document.getElementById("stepLabel");
    label.textContent = idx > 0 ? (lang === "ru" ? "Шаг " : "Step ") + (idx + 1) + " / 6" : "";
    back.style.display = idx > 0 ? "inline-flex" : "none";
    back.innerHTML = ic("chevron", true) + "<span>" + t("back") + "</span>";
    back.onclick = function () {
      if (state.step === "telegram" || state.step === "nowhere") go("dest");
      else if (idx > 0) go(WIZARD_STEPS[idx - 1]);
    };

    var h = '<div class="progress-track"><div class="progress-fill" style="width:' + Math.round(((idx + 1) / 6) * 100) + '%"></div></div>';
    if (state.step === "welcome") {
      h = '<div class="card"><h1>' + t("welcome_title") + "</h1><p>" + t("welcome_body") + "</p>" +
        '<div class="flow-diagram"><div class="flow-step">' + ic("camera") + "<span>" + (lang === "ru" ? "Старый телефон" : "Old phone") + '</span></div><span>→</span>' +
        '<div class="flow-step">' + ic("eye") + "<span>" + (lang === "ru" ? "Движение" : "Motion") + '</span></div><span>→</span>' +
        '<div class="flow-step">' + ic("bell") + "<span>" + (lang === "ru" ? "Тревога в Telegram" : "Telegram alert") + "</span></div></div>" +
        '<button class="btn" onclick="NokcamUI.go(\'permissions\')">' + (lang === "ru" ? "Настроить камеру" : "Set up camera") + "</button></div>" +
        '<div class="chips" style="justify-content:center"><button class="chip ' + (lang === "ru" ? "active" : "") + '" onclick="NokcamUI.setLang(\'ru\')">Русский</button>' +
        '<button class="chip ' + (lang === "en" ? "active" : "") + '" onclick="NokcamUI.setLang(\'en\')">English</button></div>';
    } else if (state.step === "permissions") {
      if (bridge && bridge.hasCameraPermission && bridge.hasCameraPermission()) state.cameraGranted = true;
      if (bridge && bridge.hasNotificationPermission && bridge.hasNotificationPermission()) state.notificationsGranted = true;
      if (bridge && bridge.isBatteryExempt && bridge.isBatteryExempt()) state.batteryExempt = true;
      persist();
      var permRow = function (title, sub, granted, fn) {
        return '<div class="row"><span class="label">' + title + '<span class="sub">' + sub + "</span></span>" +
          (granted ? '<span class="ok-text" style="display:inline-flex;gap:4px;align-items:center">' + ic("check", true) + (lang === "ru" ? "Выдано" : "Granted") + "</span>"
            : '<button class="btn sm secondary" onclick="' + fn + '">' + t("allow") + "</button>") + "</div>";
      };
      h = '<div class="card"><h1>' + t("perm_title") + "</h1><p>" + t("perm_body") + "</p>" +
        permRow(t("cam_req"), t("cam_sub"), state.cameraGranted, "NokcamUI.enableCam()") +
        permRow(t("notif_title"), t("notif_sub"), state.notificationsGranted, "NokcamUI.enableNotif()") +
        permRow(t("batt_title"), t("batt_sub"), state.batteryExempt, "NokcamUI.enableBattery()") +
        (!state.batteryExempt ? '<p class="muted">' + (lang === "ru" ? "Рекомендуем разрешить всё сразу — меньше минуты. Иначе Android может останавливать запись в фоне." : "Allow all now — under a minute. Otherwise Android may stop background recording.") + "</p>" : "") +
        '<button class="btn" ' + (state.cameraGranted ? "" : "disabled") + ' onclick="NokcamUI.go(\'dest\')">' + t("next") + "</button></div>";
    } else if (state.step === "dest") {
      h = '<div class="card"><h1>' + t("dest_title") + "</h1>" +
        '<button class="btn" onclick="NokcamUI.pickDest(\'telegram\')">' + t("dest_tg") + "</button>" +
        '<p class="muted" style="margin:4px 4px 10px">' + t("dest_tg_sub") + "</p>" +
        '<button class="btn secondary" onclick="NokcamUI.pickDest(\'nowhere\')">' + t("dest_no") + "</button>" +
        '<p class="muted" style="margin:4px 4px 0">' + t("dest_no_sub") + "</p></div>";
    } else if (state.step === "telegram") {
      h = '<div class="card"><h1>Telegram</h1><p>' + (lang === "ru" ? "Бот принадлежит только вам. Ключ хранится в защищённом хранилище на этом устройстве." : "The bot belongs only to you. The token stays in Android Keystore on this device.") + "</p>" +
        '<button class="btn secondary" onclick="NokcamUI.openUrl(\'https://t.me/BotFather?text=/newbot\')">1. @BotFather → /newbot</button>' +
        '<label class="field-label">2. API Token</label>' +
        '<input type="password" id="tgToken" placeholder="123456789:AA..." autocomplete="off">' +
        '<p id="tokenError" class="danger-text" style="display:none;font-size:13px"></p>' +
        '<button class="btn" onclick="NokcamUI.saveToken()">' + t("save") + "</button></div>";
    } else if (state.step === "nowhere") {
      h = '<div class="card"><h1>' + t("dest_no") + "</h1><p>" + (lang === "ru" ? "Тревоги никто не получит. Снимки и ролики останутся на этом устройстве — заберёте их лично." : "Nobody will receive alerts. Snapshots and clips stay on this device.") + "</p>" +
        '<button class="btn" onclick="NokcamUI.go(\'place\')">' + t("next") + "</button></div>";
    } else if (state.step === "place") {
      var presets = state.placeKind === "inside" ? ["Прихожая", "Входная дверь", "Гостиная", "Детская"] : ["Двор", "Крыльцо", "Балкон", "Ворота"];
      h = '<div class="card"><h1>' + t("place_title") + "</h1>" + gridHtml(true) +
        '<div class="row"><span class="label">Wi-Fi</span><span class="value" id="wifiVal">' + esc(state.wifiDetail || state.wifiText || "…") + '</span></div>' +
        '<div class="chips"><button class="chip ' + (state.placeKind === "inside" ? "active" : "") + '" onclick="NokcamUI.setKind(\'inside\')">' + t("inside") + '</button>' +
        '<button class="chip ' + (state.placeKind === "outside" ? "active" : "") + '" onclick="NokcamUI.setKind(\'outside\')">' + t("outside") + '</button></div>' +
        '<div class="chips">' + presets.map(function (p) { return '<button class="chip" onclick="NokcamUI.pickPlace(\'' + p + '\')">' + p + "</button>"; }).join("") + "</div>" +
        '<label class="field-label">' + (lang === "ru" ? "Название места" : "Place name") + '</label>' +
        '<input type="text" id="placeName" value="' + esc(state.place) + '" maxlength="40">' +
        '<button class="btn" onclick="NokcamUI.savePlace()">' + t("place_done") + "</button></div>";
    } else if (state.step === "test") {
      h = '<div class="card"><h1>' + t("test_title") + "</h1>" + gridHtml(true) +
        "<p>" + t("test_body") + "</p>" +
        '<p id="testStatus" class="' + (state.motionOk ? "ok-text" : "muted") + '">' + (state.motionOk ? ic("check", true) + " " + t("test_ok") : t("test_wait")) + "</p>" +
        '<button class="btn" onclick="NokcamUI.go(\'summary\')">' + t("test_next") + "</button></div>";
    } else if (state.step === "summary") {
      h = '<div class="card"><h1>' + t("ready_title") + "</h1>" +
        '<div class="row"><span class="label">' + (lang === "ru" ? "Место" : "Place") + '</span><span class="value">' + esc(state.place) + "</span></div>" +
        '<div class="row"><span class="label">Telegram</span><span class="value">' + (state.dest === "telegram" ? (lang === "ru" ? "Подключён" : "Connected") : t("dest_no")) + "</span></div>" +
        '<p class="muted" style="margin-top:10px">' + (state.dest === "nowhere"
          ? (lang === "ru" ? "Тревоги никуда не отправляются: записи хранятся только на этом устройстве." : "Alerts are not sent anywhere: recordings stay on this device.")
          : (lang === "ru" ? "Если устройство потеряет интернет, сообщить само оно не сможет — продолжит записывать у себя." : "If the device loses internet, it cannot notify you itself — it will keep recording locally.")) + "</p>" +
        (state.dest === "nowhere"
          ? '<label class="field-label">PIN (4 ' + (lang === "ru" ? "цифры" : "digits") + ')</label><input type="password" id="pinInput" inputmode="numeric" maxlength="4" placeholder="••••">' +
            '<button class="btn ghost" onclick="NokcamUI.skipPin()">' + (lang === "ru" ? "Без PIN — снять сможет любой" : "No PIN — anyone can disarm") + "</button>"
          : "") +
        '<button class="btn" onclick="NokcamUI.startPreFlight()">' + t("arm_60") + "</button>" +
        '<button class="btn ghost" onclick="NokcamUI.tab(\'home\')">' + t("not_now") + "</button></div>";
    }
    document.getElementById("app").innerHTML = '<div class="screen">' + h + "</div>";
    if (state.step === "telegram" && bridge && bridge.readClipboardToken) {
      try {
        var clipToken = bridge.readClipboardToken();
        if (clipToken) {
          var tgInput = document.getElementById("tgToken");
          if (tgInput) {
            tgInput.value = clipToken;
            var errEl = document.getElementById("tokenError");
            if (errEl) { errEl.style.display = "block"; errEl.className = "ok-text"; errEl.style.fontSize = "13px"; errEl.textContent = lang === "ru" ? "✓ Ключ найден в буфере обмена — нажмите «Сохранить»" : "✓ Token found in clipboard — tap Save"; }
          }
        }
      } catch (e) {}
    }
    if (state.step === "place") { refreshWifi(); startPreview(); }
    else if (state.step === "test") startPreview();
    else if (bridge && bridge.setPreviewEnabled) bridge.setPreviewEnabled(false);
  }

  // ---------- ВКЛАДКИ ПОСЛЕ НАСТРОЙКИ ----------
  // ---------- МУЛЬТИКАМЕРА И СОПРЯЖЕНИЕ ----------
  function cameraGridHtml(core) {
    var devices = core.devices || [];
    var tiles = [];
    tiles.push('<div class="cam-tile' + (state.expandedCam === "local" ? " expanded" : "") + '" onclick="NokcamUI.toggleCamTile(\'local\')">' +
      gridHtml() +
      '<div class="cam-tile-meta"><b>' + esc(core.place_name || state.place) + '</b>' +
      '<span class="standby-conn ' + (core.connection_online !== false ? "ok" : "warn") + '"><i></i>' + (lang === "ru" ? "Это устройство" : "This device") + "</span></div></div>");
    for (var i = 0; i < devices.length; i++) {
      var d = devices[i];
      var thumb = bridge && bridge.getPeerThumb ? bridge.getPeerThumb(d.id) : "";
      tiles.push('<div class="cam-tile' + (state.expandedCam === d.id ? " expanded" : "") + '" onclick="NokcamUI.toggleCamTile(\'' + esc(d.id) + '\')">' +
        (thumb ? '<img src="' + thumb + '" alt="">' : '<div class="cam-tile-empty">' + ic("camera") + '<span>' + (lang === "ru" ? "Ждём снимок" : "Waiting for snapshot") + "</span></div>") +
        '<div class="cam-tile-meta"><b>' + esc(d.name) + '</b>' +
        '<span class="standby-conn ' + (d.online ? "ok" : "warn") + '"><i></i>' + (d.online ? (lang === "ru" ? "На связи" : "Online") : (lang === "ru" ? "Нет связи" : "Offline")) + "</span></div></div>");
    }
    return '<div class="cam-grid">' + tiles.join("") + "</div>";
  }

  function openPairSheet() {
    var qr = null;
    try { qr = bridge && bridge.getPairingQr ? JSON.parse(bridge.getPairingQr()) : null; } catch (e) {}
    var qrBlock = qr && qr.ok
      ? '<p class="muted">' + (lang === "ru" ? "Отсканируйте этот код камерой второго телефона в приложении nokcam (или введите код вручную)." : "Scan this code from the second phone in nokcam.") + '</p>' +
        '<img class="qr-img" src="' + qr.png + '" alt="QR"><div class="pair-code">' + esc(qr.code) + '</div><p class="muted" style="text-align:center">' + esc(qr.ip) + '</p>'
      : '<p class="muted">' + (lang === "ru" ? "QR доступен в приложении на устройстве." : "QR is available in the device app.") + '</p>';
    openSheet('<h2>' + ic("camera", true) + " " + (lang === "ru" ? "Добавить камеру" : "Add camera") + '</h2>' +
      '<div class="chips"><button class="chip ' + (state.pairTab !== "join" ? "active" : "") + '" onclick="NokcamUI.setPairTab(\'host\')">' + (lang === "ru" ? "Показать QR" : "Show QR") + '</button>' +
      '<button class="chip ' + (state.pairTab === "join" ? "active" : "") + '" onclick="NokcamUI.setPairTab(\'join\')">' + (lang === "ru" ? "Подключиться к системе" : "Join system") + "</button></div>" +
      (state.pairTab === "join"
        ? '<button class="btn secondary" onclick="NokcamUI.scanQr()">' + ic("camera", true) + (lang === "ru" ? "Сканировать QR-код" : "Scan QR code") + '</button>' +
          '<label class="field-label">' + (lang === "ru" ? "Адрес головного устройства" : "Hub IP address") + '</label><input type="text" id="pairIp" placeholder="192.168.1.10" inputmode="decimal">' +
          '<label class="field-label">' + (lang === "ru" ? "6-значный код" : "6-digit code") + '</label><input type="password" id="pairCode" maxlength="6" inputmode="numeric" placeholder="••••••">' +
          '<button class="btn" onclick="NokcamUI.submitManualPair()">' + (lang === "ru" ? "Подключить" : "Connect") + "</button>"
        : qrBlock) +
      '<button class="btn ghost" onclick="NokcamUI.closeSheet()">' + (lang === "ru" ? "Закрыть" : "Close") + "</button>");
  }

  window.onLanPaired = function (res) {
    if (res && res.ok) {
      closeSheet();
      toast(lang === "ru" ? "Устройство подключено к системе" : "Device joined the system");
      render();
    } else {
      toast((res && res.error) || (lang === "ru" ? "Не удалось подключиться" : "Pairing failed"));
    }
  };

  function renderHome(core) {
    var guard = core.guard || "off";
    var alerts = core.active_alerts || [];
    var place = core.place_name || state.place || "Камера 1";
    var last = core.last_event;

    var hero = "";
    var hasAlert = alerts.length > 0;
    if (hasAlert) {
      var a = alerts[0];
      var nowCore = core.now_ms || Date.now();
      var lastSeen = a.last_seen_ms || a.started_at_ms;
      var isFresh = (nowCore - lastSeen) < 90_000;
      var title = isFresh
        ? (lang === "ru" ? "Движение" : "Motion") + " · " + esc(place)
        : (lang === "ru" ? "Движение было" : "Motion earlier") + " · " + esc(place);
      var sub = a.emergency_recording
        ? (lang === "ru" ? "Идёт непрерывная запись" : "Continuous recording")
        : isFresh
          ? fmtTime(a.started_at_ms) + " · " + (lang === "ru" ? "Ожидает реакции" : "Awaiting response")
          : fmtTime(a.started_at_ms) + " · " + (lang === "ru" ? "Уже не длится — проверьте и закройте" : "No longer active — review and close");
      hero = '<div class="hero alert"><div class="hero-top"><div class="hero-icon">' + ic("alert") + '</div><div>' +
        '<div class="hero-title">' + title + '</div>' +
        '<div class="hero-sub">' + sub + "</div></div></div>" +
        '<button class="btn" onclick="NokcamUI.markFalse(\'' + a.id + '\')">' + ic("check", true) + (lang === "ru" ? "Всё в порядке" : "All clear") + "</button>" +
        '<button class="btn secondary" onclick="NokcamUI.openSirenSheet()">' + ic("alert", true) + t("siren") + "</button></div>";
    } else if (guard === "arming") {
      var rem = Math.max(0, Math.ceil((core.arming_remaining_ms || 0) / 1000));
      hero = '<div class="hero"><div class="hero-top"><div class="hero-icon">' + ic("shield") + '</div><div>' +
        '<div class="hero-title">' + (lang === "ru" ? "Выходите из комнаты" : "Please leave the room") + '</div>' +
        '<div class="hero-sub">' + (lang === "ru" ? "Запись уже идёт, тревоги — после отсчёта" : "Recording is on, alerts start after countdown") + '</div></div></div>' +
        '<div class="countdown"><span id="countdownSec">' + rem + '</span> ' + (lang === "ru" ? "с" : "s") + '</div>' +
        '<button class="btn" onclick="NokcamUI.armNow()">' + t("arm_now") + '</button>' +
        '<button class="btn secondary" onclick="NokcamUI.cancelArm()">' + t("cancel") + "</button></div>";
    } else {
      var armed = guard === "armed";
      var since = core.armed_since_ms ? fmtTime(core.armed_since_ms) : "";
      hero = '<div class="hero' + (armed ? " armed" : "") + '"><div class="hero-top" style="margin-bottom:0"><div class="hero-icon">' + ic(armed ? "shield" : "eye") + '</div><div>' +
        '<div class="hero-title">' + (armed ? (lang === "ru" ? "Охрана активна" : "Guard is active") : (lang === "ru" ? "Наблюдение" : "Monitoring")) + '</div>' +
        '<div class="hero-sub">' + (armed ? (lang === "ru" ? "Детектор и запись работают · с " : "Detector and recording on · since ") + since : (lang === "ru" ? "Камера смотрит, тревоги не отправляются" : "Camera is watching, alerts are off")) + "</div></div></div></div>";
    }

    var lastHtml = "";
    if (last && !(hasAlert && last.id === alerts[0].id)) {
      var stKey = last.status === "false_alarm" ? (lang === "ru" ? "Ложная" : "False alarm") : last.status === "confirmed" ? (lang === "ru" ? "Подтверждена" : "Confirmed") : last.status === "active" ? (lang === "ru" ? "Ждёт реакции" : "Active") : (lang === "ru" ? "Закрыта" : "Closed");
      lastHtml = '<div class="card"><h2>' + (lang === "ru" ? "Последнее событие" : "Last event") + '</h2>' +
        '<div class="row" style="border:0;padding:4px 0"><div style="display:flex;gap:12px;align-items:center">' + thumbFor(last) +
        '<div><b>' + fmtTime(last.started_at_ms) + '</b><div class="muted">' + stKey + '</div></div></div>' +
        '<button class="btn sm secondary" onclick="NokcamUI.tab(\'events\')">' + ic("chevron", true) + '</button></div></div>';
    }

    var alertActions = "";
    if (hasAlert) {
      var al = alerts[0];
      var recStatus = core.recording
        ? '<div class="rec-line">● ' + (lang === "ru" ? "Запись" : "REC") + ' ' + fmtElapsed(Date.now() - (core.recording_since_ms || Date.now())) + '</div>'
        : ((al.videos && al.videos.length) ? '<span class="muted">✓ ' + (lang === "ru" ? "Ролик сохранён" : "Clip saved") + '</span>' : "");
      alertActions = '<div class="card compact-actions"><div class="row" style="border:0;padding:0">' + recStatus +
        '<button class="btn sm secondary" onclick="NokcamUI.tab(\'events\')">' + (lang === "ru" ? "В события" : "Events") + '</button></div>' +
        (al.after_false_alarm ? '<p class="muted" style="margin:6px 0 0">' + (lang === "ru" ? "Повтор после отметки «ложное»" : "Motion after a false-alarm mark") + "</p>" : "") +
        (al.status !== "confirmed" ? '<button class="btn sm secondary" style="margin-top:8px" onclick="NokcamUI.confirmAlert(\'' + al.id + '\')">' + (lang === "ru" ? "Подтвердить угрозу — непрерывная запись" : "Confirm threat — continuous recording") + "</button>" : "") +
        "</div>";
    }

    var noTgWarn = (guard === "armed" && state.dest === "nowhere")
      ? '<div class="card filled" style="background:var(--warning-container);color:var(--on-warning-container)"><p style="color:inherit;margin:0">' +
        (lang === "ru" ? "Тревоги сохраняются только на устройстве — Telegram не подключён. " : "Alerts are stored locally only — Telegram is not connected. ") +
        '<a href="#" onclick="NokcamUI.go(\'telegram\');return false" style="color:inherit;font-weight:600">' + (lang === "ru" ? "Подключить" : "Connect") + "</a></p></div>"
      : "";

    var bulkClear = (alerts.length > 1)
      ? '<button class="btn tonal" style="margin:-4px 0 14px" onclick="NokcamUI.markAllFalse()">' + ic("check", true) + (lang === "ru" ? "Закрыть все события (" : "Close all events (") + alerts.length + ")</button>"
      : "";

    return '<div class="home-top"><b>' + esc(place) + '</b>' +
      '<span class="standby-conn ' + (core.connection_online !== false ? "ok" : "warn") + '"><i></i>' +
      (core.connection_online !== false ? (lang === "ru" ? "На связи" : "Online") : (lang === "ru" ? "Нет связи" : "Offline")) + "</span>" +
      (guard === "armed" ? '<button class="btn sm secondary" onclick="NokcamUI.lockScreen()">' + ic("lock", true) + "</button>" : "") + "</div>" +
      noTgWarn + hero +
      ((core.devices || []).length > 0 && !hasAlert
        ? '<div class="card"><div style="display:flex;justify-content:space-between;align-items:center;margin-bottom:4px"><b>' + (lang === "ru" ? "Камеры системы" : "System cameras") + '</b><button class="btn sm secondary" onclick="NokcamUI.openPairSheet()">+ ' + (lang === "ru" ? "Добавить" : "Add") + '</button></div>' + cameraGridHtml(core) + "</div>"
        : "") +
      (guard !== "armed" || hasAlert ? '<div class="card ' + (hasAlert ? "alert-preview" : "") + '">' + gridHtml() +
        '<div style="display:flex;gap:8px;margin-top:6px">' +
          '<button class="btn sm secondary" onclick="NokcamUI.takeSnapshot()">' + ic("camera", true) + (lang === "ru" ? "Снимок" : "Snapshot") + "</button>" +
          (core.has_flash ? '<button class="btn sm ' + (state.torchOn ? "tonal" : "secondary") + '" onclick="NokcamUI.toggleTorch()">' + (state.torchOn ? (lang === "ru" ? "Фонарик вкл" : "Torch on") : (lang === "ru" ? "Фонарик" : "Torch")) + "</button>" : "") +
        "</div></div>" : "") +
      bulkClear + alertActions + (!hasAlert ? lastHtml : "") +
      '<div class="home-actions">' +
        '<button class="btn secondary" style="margin:0" onclick="NokcamUI.openSirenSheet()">' + ic("alert", true) + t("siren") + "</button>" +
        (guard === "armed"
          ? '<button class="btn" style="margin:0" onclick="NokcamUI.requestDisarm()">' + ic("lock", true) + t("disarm") + "</button>"
          : '<button class="btn" style="margin:0" onclick="NokcamUI.startPreFlight()">' + ic("shield", true) + t("arm_60") + "</button>") +
      "</div>";
  }

  function thumbFor(e) {
    var src = e.snapshot && bridge && bridge.getSnapshotThumb ? bridge.getSnapshotThumb(e.snapshot) : "";
    return src ? '<img class="thumb" src="' + src + '" alt="">' : '<div class="thumb-empty">' + ic("camera") + "</div>";
  }

  function renderEvents(core) {
    var events = core.recent_events || [];
    var weekAgo = Date.now() - 7 * 86400 * 1000;
    var week = events.filter(function (e) { return e.started_at_ms >= weekAgo; });
    var falseN = week.filter(function (e) { return e.status === "false_alarm"; }).length;
    var confN = week.filter(function (e) { return e.status === "confirmed"; }).length;
    var f = state.eventFilter;
    var filtered = events.filter(function (e) {
      if (f === "confirmed") return e.status === "confirmed";
      if (f === "false") return e.status === "false_alarm";
      if (f === "active") return e.status === "active";
      return true;
    });

    var summary = week.length === 0
      ? '<p style="margin:0"><b>' + (lang === "ru" ? "За последние 7 дней:" : "Last 7 days:") + '</b> ' + (lang === "ru" ? "тревог не было — всё спокойно." : "no alarms — all calm.") + "</p>"
      : '<p style="margin:0"><b>' + (lang === "ru" ? "За последние 7 дней:" : "Last 7 days:") + '</b> ' + (lang === "ru" ? "тревог" : "alarms") + ": <b>" + week.length + "</b> · " + (lang === "ru" ? "ложных" : "false") + ": <b>" + falseN + "</b> · " + (lang === "ru" ? "подтверждено" : "confirmed") + ": <b>" + confN + "</b></p>";

    var chips = [["all", lang === "ru" ? "Все" : "All"], ["confirmed", lang === "ru" ? "Подтверждённые" : "Confirmed"], ["active", lang === "ru" ? "Ждут реакции" : "Unanswered"], ["false", lang === "ru" ? "Ложные" : "False"]]
      .map(function (c) { return '<button class="chip ' + (f === c[0] ? "active" : "") + '" onclick="NokcamUI.setFilter(\'' + c[0] + '\')">' + c[1] + "</button>"; }).join("");

    var list = filtered.length === 0
      ? '<p class="muted" style="margin:8px 0 0">' + (lang === "ru" ? "Под выбранный фильтр ничего не попало." : "Nothing matches this filter.") + "</p>"
      : filtered.map(function (e) {
          var st = e.status === "false_alarm" ? '<span class="muted">' + (lang === "ru" ? "Ложная" : "False") + "</span>"
            : e.status === "confirmed" ? '<span class="ok-text">' + (lang === "ru" ? "Подтверждена" : "Confirmed") + "</span>"
            : e.status === "active" ? '<span class="warn-text">' + (lang === "ru" ? "Ждёт реакции" : "Active") + "</span>"
            : '<span class="muted">' + (lang === "ru" ? "Закрыта" : "Closed") + "</span>";
          return '<div class="row" style="cursor:pointer" onclick="NokcamUI.openEvent(\'' + e.id + '\')">' +
            '<div style="display:flex;gap:12px;align-items:center;min-width:0">' + thumbFor(e) +
            '<div><b>' + fmtTime(e.started_at_ms) + ' · ' + (lang === "ru" ? "Движение" : "Motion") + '</b><div style="font-size:13px">' + st + '</div></div></div>' +
            ic("chevron", true) + "</div>";
        }).join("");

    var activeCount = (core.active_alerts || []).length;
    var bulkBtn = activeCount > 0
      ? '<button class="btn tonal" style="margin:0 0 12px" onclick="NokcamUI.markAllFalse()">' + ic("check", true) + (lang === "ru" ? "Закрыть все ждущие (" : "Close all unanswered (") + activeCount + ")</button>"
      : "";

    return '<h1 style="margin:0 0 10px">' + t("nav_events") + '</h1><div class="card filled">' + summary + "</div>" +
      '<div class="chips">' + chips + "</div>" + bulkBtn +
      '<div class="card">' + list + "</div>";
  }

  function renderSettings(core) {
    var st = core.settings || {};
    var sens = core.sensitivity != null ? core.sensitivity : 50;
    var night = st.night_schedule || { start_min: 1320, end_min: 420 };
    function hm(m) { return (m < 600 ? "0" : "") + Math.floor(m / 60) + ":" + (m % 60 < 10 ? "0" : "") + (m % 60); }
    var masked = core.masked_count || 0;
    var store = state.storage || {};
    var usedMb = Math.round((store.used_bytes || 0) / 1048576);
    var freeMb = Math.round((store.free_bytes || 0) / 1048576);
    var quota = store.quota_mb || st.quota_mb || 512;

    return '<h1 style="margin:0 0 10px">' + t("nav_settings") + '</h1><div class="card"><h2>' + (lang === "ru" ? "Место и детектор" : "Place & detector") + '</h2>' +
      cameraRowHtml(st.camera_id) +
      '<div class="row"><div><span class="label">' + (lang === "ru" ? "Название места" : "Place name") + '</span><span class="sub">' + esc(core.place_name || state.place) + '</span></div>' +
        '<button class="btn sm secondary" onclick="NokcamUI.editPlaceName()">' + (lang === "ru" ? "Изменить" : "Edit") + "</button></div>" +
      '<div class="row"><span class="label">' + (lang === "ru" ? "Чувствительность" : "Sensitivity") + '</span><span class="value">' + sens + '%</span></div>' +
      '<input type="range" min="0" max="100" value="' + sens + '" onchange="NokcamUI.setSensitivity(this.value)">' +
      '<div class="row"><span class="label">' + (lang === "ru" ? "Только крупное движение" : "Large motion only") + '<span class="sub">' + (lang === "ru" ? "Игнорировать мелкие блики и тени" : "Ignore small glints and shadows") + '</span></span>' +
        toggleHtml(!!st.large_only, "NokcamUI.toggleLargeOnly()") + "</div>" +
      '<div class="row"><span class="label">' + (lang === "ru" ? "Время на выход" : "Exit delay") + '<span class="sub">' + (lang === "ru" ? "Сколько секунд есть, чтобы уйти до старта тревог" : "Time to leave before alerts start") + '</span></span><div class="chips" style="margin:0">' +
        [30, 60, 120].map(function (s) { var cur = st.exit_delay_secs || 60; return '<button class="chip ' + (cur === s ? "active" : "") + '" onclick="NokcamUI.setExitDelay(' + s + ')">' + (s < 60 ? s + " " + (lang === "ru" ? "с" : "s") : (s / 60) + " " + (lang === "ru" ? "мин" : "min")) + "</button>"; }).join("") + "</div></div>" +
      '<div class="row"><span class="label">' + (lang === "ru" ? "Зоны «не следить»" : "Ignored zones") + '<span class="sub">' + (lang === "ru" ? "Закрыто клеток: " : "Masked cells: ") + masked + " / 144</span></span>" +
        '<button class="btn sm secondary" onclick="NokcamUI.openZones()">' + (lang === "ru" ? "Настроить" : "Edit") + "</button></div></div>" +

      '<div class="card"><h2>' + (lang === "ru" ? "Ночной режим" : "Night mode") + '</h2>' +
      '<div class="row"><span class="label">' + (lang === "ru" ? "По расписанию" : "Scheduled") + '</span>' + toggleHtml(st.night_enabled !== false, "NokcamUI.toggleSetting(\'night_enabled\')") + "</div>" +
      '<div class="row"><span class="label">' + (lang === "ru" ? "Время ночи" : "Night hours") + '</span><div style="display:flex;gap:6px;align-items:center">' +
        '<input type="time" style="width:96px;margin:0" value="' + hm(night.start_min) + '" onchange="NokcamUI.setNightTime(\'start\',this.value)">' +
        '<span>—</span><input type="time" style="width:96px;margin:0" value="' + hm(night.end_min) + '" onchange="NokcamUI.setNightTime(\'end\',this.value)"></div></div>' +
      '<div class="row"><span class="label">' + (lang === "ru" ? "Ночной слух" : "Night hearing") + '<span class="sub">' + (lang === "ru" ? "Реагировать на резкий звук, не сохраняя аудио" : "React to sharp sounds without saving audio") + '</span></span>' +
        toggleHtml(!!st.night_hearing, "NokcamUI.toggleSetting(\'night_hearing\')") + "</div>" +
      (core.has_flash ? '<div class="row"><span class="label">' + (lang === "ru" ? "Подсвечивать в темноте" : "Flash in the dark") + '<span class="sub">' + (lang === "ru" ? "Вспышка при тревоге или шорохе ночью" : "Torch on alert or night sound") + '</span></span>' + toggleHtml(!!st.flash_in_dark, "NokcamUI.toggleSetting(\'flash_in_dark\')") + "</div>" +
        '<div class="row"><span class="label">' + (lang === "ru" ? "Свечение фонарика" : "Torch duration") + '</span><div style="display:flex;gap:6px;align-items:center"><input type="number" min="2" max="30" style="width:72px;margin:0" value="' + Math.round(((st.night_config && st.night_config.torch_duration_ms) || 7000) / 1000) + '" onchange="NokcamUI.setNightParam(\'torch_duration_ms\',this.value)"><span class="muted">' + (lang === "ru" ? "с" : "s") + '</span></div></div>' : "") + "</div>" +

      '<div class="card"><h2>' + (lang === "ru" ? "Звук и сирена" : "Sound & siren") + '</h2>' +
      '<div class="row"><span class="label">' + (lang === "ru" ? "Звук в записях" : "Record audio") + '<span class="sub">' + (lang === "ru" ? "В ряде стран требует предупреждения людей" : "May require notifying people by law") + '</span></span>' +
        toggleHtml(!!st.record_audio, "NokcamUI.toggleRecordAudio()") + "</div>" +
      '<div class="row"><span class="label">' + (lang === "ru" ? "Сирена по умолчанию" : "Default siren") + '</span><span class="value">' + (st.siren_default_secs || 30) + " " + (lang === "ru" ? "с" : "s") + '</span></div>' +
      '<div class="row"><span class="label">' + (lang === "ru" ? "Ролик события" : "Event clip length") + '<span class="sub">' + (lang === "ru" ? "Короткий ролик сразу открывается в Telegram" : "Short clip plays right in Telegram") + '</span></span><div class="chips" style="margin:0">' +
        [10, 15, 30].map(function (s) { var cur = st.event_clip_secs || 15; return '<button class="chip ' + (cur === s ? "active" : "") + '" onclick="NokcamUI.setEventClip(' + s + ')">' + s + " " + (lang === "ru" ? "с" : "s") + "</button>"; }).join("") + "</div></div>" +
      '<button class="btn secondary" onclick="NokcamUI.testSiren()">' + (lang === "ru" ? "Проверить тихо (3 с)" : "Quiet test (3 s)") + '</button></div>' +

      '<div class="card"><h2>' + (lang === "ru" ? "Хранение" : "Storage") + '</h2>' +
      '<div class="row"><span class="label">' + (lang === "ru" ? "Занято записей" : "Used by recordings") + '</span><span class="value">' + usedMb + " / " + quota + " " + (lang === "ru" ? "МБ" : "MB") + '</span></div>' +
      '<div class="row"><span class="label">' + (lang === "ru" ? "Свободно на устройстве" : "Free on device") + '</span><span class="value">' + freeMb + " " + (lang === "ru" ? "МБ" : "MB") + '</span></div>' +
      '<label class="field-label" style="display:flex;justify-content:space-between">' + (lang === "ru" ? "Квота записей" : "Recording quota") + " <b>" + quota + " " + (lang === "ru" ? "МБ" : "MB") + '</b></label>' +
      '<input type="range" min="128" max="4096" step="64" value="' + quota + '" onchange="NokcamUI.setQuota(this.value)">' +
      '<div class="row"><span class="label">' + (lang === "ru" ? "Экономить батарею без розетки" : "Save battery on battery power") + '</span>' + toggleHtml(st.power_saving !== false, "NokcamUI.toggleSetting(\'power_saving\')") + "</div></div>" +

      '<div class="card"><h2>' + (lang === "ru" ? "Дополнительно" : "Advanced") + '</h2>' +
        accItem("tg", "Telegram", '<div class="row"><span class="label">' + (lang === "ru" ? "Ключ бота" : "Bot token") + '</span><button class="btn sm secondary" onclick="NokcamUI.go(\'telegram\')">' + (lang === "ru" ? "Заменить" : "Replace") + '</button></div>' +
          '<div class="row"><span class="label">' + (lang === "ru" ? "Отметка жизни раз в сутки" : "Daily heartbeat") + '</span>' + toggleHtml(st.heartbeat_enabled !== false, "NokcamUI.toggleSetting(\'heartbeat_enabled\')") + "</div>") +
        accItem("sec", lang === "ru" ? "Безопасность и PIN" : "Security & PIN", '<button class="btn secondary" onclick="NokcamUI.changePin()">' + (lang === "ru" ? "Задать / изменить PIN" : "Set / change PIN") + "</button>") +
        accItem("cams", lang === "ru" ? "Камеры системы" : "System cameras", '<p class="muted">' + (lang === "ru" ? "Подключено дополнительных камер: " : "Extra cameras connected: ") + ((core.devices || []).length) + '</p><button class="btn secondary" onclick="NokcamUI.openPairSheet()">' + (lang === "ru" ? "Добавить камеру по QR или коду" : "Add camera via QR or code") + "</button>") +
        accItem("app", lang === "ru" ? "Приложение и тема" : "App & theme",
          '<div class="row"><span class="label">' + (lang === "ru" ? "Язык" : "Language") + '</span><div class="chips" style="margin:0"><button class="chip ' + (lang === "ru" ? "active" : "") + '" onclick="NokcamUI.setLang(\'ru\')">RU</button><button class="chip ' + (lang === "en" ? "active" : "") + '" onclick="NokcamUI.setLang(\'en\')">EN</button></div></div>' +
          '<div class="row"><span class="label">' + (lang === "ru" ? "Тема оформления" : "Theme") + '</span><div class="chips" style="margin:0">' +
            [["auto", "Auto"], ["light", "☀"], ["dark", "◐"]].map(function (th) { return '<button class="chip ' + (state.theme === th[0] ? "active" : "") + '" onclick="NokcamUI.setTheme(\'' + th[0] + '\')">' + th[1] + "</button>"; }).join("") + "</div></div>" +
          '<div class="row"><span class="label">' + (lang === "ru" ? "Режим «Незаметно»" : "Stealth mode") + '</span>' + toggleHtml(!!st.stealth_mode, "NokcamUI.toggleStealth()") + "</div>" +
          '<div class="row"><span class="label">' + (lang === "ru" ? "Перенос настроек" : "Transfer settings") + '</span><div style="display:flex;gap:6px"><button class="btn sm secondary" onclick="NokcamUI.exportSettings()">' + (lang === "ru" ? "Выгрузить" : "Export") + '</button><button class="btn sm secondary" onclick="NokcamUI.importSettings()">' + (lang === "ru" ? "Загрузить" : "Import") + "</button></div></div>" +
          '<p class="muted">nokcam 0.1.0 · AGPL-3.0 · github.com/nokcam/nokcam</p>') +
      "</div>";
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
      return '<div class="row"><span class="label">' + (lang === "ru" ? "Камера" : "Camera") + '</span><select onchange="NokcamUI.switchCamera(this.value)" style="padding:8px;border-radius:8px;background:var(--surface-low);color:var(--on-surface);border:1px solid var(--outline-variant)">' + opts + "</select></div>";
    } catch (e) { return ""; }
  }

  function accItem(id, title, body) {
    return '<details class="accordion"><summary><span>' + title + '</span><span class="chev">' + ic("chevron", true) + '</span></summary><div class="accordion-body">' + body + "</div></details>";
  }

  function renderHelp() {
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
    var faq = FAQ.map(function (f) { return accItem("faq", f[0], "<p>" + f[1] + "</p>"); }).join("");
    var errs = ERRORS.map(function (e) { return accItem("err", "<b>" + e[0] + "</b> · " + e[1], "<p>" + e[2] + "</p>"); }).join("");
    return '<h1 style="margin:0 0 10px">' + t("nav_help") + '</h1><div class="card"><h2>' + (lang === "ru" ? "Самодиагностика" : "Self-diagnostics") + '</h2>' +
      (healthHtml || '<p class="muted">' + (lang === "ru" ? "Проверим камеру, память, сеть, Telegram и туннель." : "Checks camera, storage, network, Telegram and tunnel.") + "</p>") +
      '<button class="btn" onclick="NokcamUI.runHealth()">' + t("check_all") + '</button>' +
      '<button class="btn secondary" onclick="NokcamUI.shareDiag()">' + ic("share", true) + t("export_diag") + "</button></div>" +
      '<div class="card"><h2>' + (lang === "ru" ? "Коды неполадок" : "Error codes") + '</h2>' + errs + "</div>" +
      '<div class="card"><h2>FAQ</h2>' + faq + "</div>";
  }

  // ---------- ПРЕДПОЛЁТНАЯ ДИАГНОСТИКА ----------
  function renderPreFlight() {
    var pf = state.preFlight || { checks: [] };
    var rows = pf.checks.map(function (c) {
      var icon = c.pending ? '<span class="spinner"></span>'
        : c.idle ? '<span class="muted">' + ic("check", true) + '</span>'
        : c.ok ? '<span class="ok-text">' + ic("check", true) + '</span>'
        : (c.required ? '<span class="danger-text">' + ic("x", true) + '</span>' : '<span class="warn-text">' + ic("alert", true) + "</span>");
      var fix = "";
      if (!c.ok && !c.pending) {
        if (c.id === "camera") fix = '<button class="btn sm secondary" onclick="NokcamUI.enableCam()">' + (lang === "ru" ? "Разрешить" : "Allow") + '</button>';
        else if (c.id === "mic") fix = '<button class="btn sm secondary" onclick="NokcamUI.enableMic()">' + (lang === "ru" ? "Разрешить" : "Allow") + '</button>';
        else if (c.code === "TG-02" || c.code === "TG-03") fix = '<button class="btn sm secondary" onclick="NokcamUI.closeSheet();NokcamUI.go(\'telegram\')">' + (lang === "ru" ? "Ключ" : "Token") + '</button>';
        else fix = '<button class="btn sm secondary" onclick="NokcamUI.startPreFlight()">' + (lang === "ru" ? "Снова" : "Retry") + '</button>';
      }
      return '<div class="row preflight-row"><div style="display:flex;gap:10px;align-items:flex-start">' + icon +
        '<span class="label" style="font-size:15px">' + esc(c.title) + '<span class="sub">' + esc(c.detail) + '</span>' +
        (c.code ? '<span class="sub" style="font-family:monospace">' + esc(c.code) + "</span>" : "") + "</span></div>" + fix + "</div>";
    }).join("");

    var pending = pf.checks.some(function (c) { return c.pending; });
    var blocked = pf.checks.some(function (c) { return c.required && !c.ok && !c.pending; });
    var warned = pf.checks.some(function (c) { return !c.required && !c.ok && !c.idle; });
    var actions = "";
    if (pending) {
      actions = '<button class="btn" disabled><span class="spinner"></span> ' + (lang === "ru" ? "Проверяем систему…" : "Checking system…") + "</button>";
    } else if (blocked) {
      actions = '<p class="danger-text" style="margin-top:8px">' + (lang === "ru" ? "В таком состоянии охрана будет слепой. Исправьте пункт с крестиком." : "The camera cannot see. Fix the failed item first.") + "</p>" +
        '<button class="btn ghost" onclick="NokcamUI.closeSheet()">' + t("cancel") + "</button>";
    } else if (warned) {
      actions = '<p class="muted" style="margin-top:8px">' + (lang === "ru" ? "Можно поставить на охрану: записи сохранятся на устройстве, а тревоги дойдут при восстановлении связи." : "You can arm: recordings stay on the device and alerts will be delivered once online.") + "</p>" +
        '<button class="btn" onclick="NokcamUI.confirmArm()">' + (lang === "ru" ? "Принять и поставить на охрану" : "Accept & arm") + '</button>' +
        '<button class="btn ghost" onclick="NokcamUI.closeSheet()">' + (lang === "ru" ? "Отмена — исправить" : "Cancel & fix") + "</button>";
    } else {
      actions = '<p class="ok-text" style="margin-top:8px">' + (lang === "ru" ? "Все системы в порядке. Ставим на охрану…" : "All systems go. Arming…") + "</p>";
      if (!state.armScheduled) {
        state.armScheduled = true;
        setTimeout(function () { state.armScheduled = false; NokcamUI.confirmArm(); }, 600);
      }
    }
    openSheet('<h2>' + ic("shield", true) + " " + (lang === "ru" ? "Проверка перед охраной" : "Pre-arm check") + '</h2>' +
      '<div class="preflight-list">' + rows + "</div>" + actions);
  }

  window.onPreFlightNetworkResult = function (res) {
    if (!state.overlay || !state.preFlight) return;
    var check = null;
    for (var i = 0; i < state.preFlight.checks.length; i++) {
      if (state.preFlight.checks[i].id === "telegram") check = state.preFlight.checks[i];
    }
    if (!check) return;
    check.pending = false;
    check.ok = !!res.ok;
    check.code = res.code || "";
    check.detail = res.ok
      ? (lang === "ru" ? "Бот @" + res.username + " отвечает" : "Bot @" + res.username + " is reachable")
      : res.code === "TG-02" ? (lang === "ru" ? "Бот заблокирован в Telegram — разблокируйте диалог с ботом" : "Bot is blocked in Telegram")
      : res.code === "TG-03" ? (lang === "ru" ? "Ключ бота отозван или неверен — подключите заново" : "Bot token is invalid or revoked")
      : (lang === "ru" ? "Нет связи с Telegram — тревоги сохранятся и дойдут позже" : "Telegram unreachable — alerts will be queued");
    renderPreFlight();
  };

  function renderZones() {
    var draft = state.zoneDraft || "0".repeat(144);
    var count = draft.split("1").length - 1;
    var cells = "";
    for (var i = 0; i < 144; i++) {
      var m = draft.charAt(i) === "1";
      cells += '<div data-cell="' + i + '" class="' + (m ? "cell-mask" : "") + '" onpointerdown="NokcamUI.zonePaint(' + i + ',event)" onpointerenter="NokcamUI.zoneDrag(' + i + ')"></div>';
    }
    return '<div class="card"><h1>' + (lang === "ru" ? "Зоны «не следить»" : "Ignored zones") + '</h1>' +
      "<p>" + (lang === "ru" ? "Нажмите или проведите пальцем по клеткам с окном или вентилятором. Янтарные клетки вспыхивают при движении." : "Tap or drag across windows or fans. Amber cells flash on motion.") + "</p>" +
      '<div class="preview-wrap"><img id="camFrame" alt=""><div class="preview-placeholder" id="previewPh">' + (lang === "ru" ? "Камера подключается…" : "Connecting…") + '</div><div class="grid interactive" id="motionGrid">' + cells + "</div></div>" +
      '<div class="legend"><span><i class="swatch" style="background:rgba(79,131,255,0.75)"></i>' + (lang === "ru" ? "Не следить" : "Ignored") + '</span><span><i class="swatch" style="background:rgba(255,190,60,0.85)"></i>' + (lang === "ru" ? "Движение сейчас" : "Motion now") + "</span></div>" +
      '<p class="muted">' + (lang === "ru" ? "Закрыто клеток: " : "Masked cells: ") + "<b>" + count + "</b> / 144</p>" +
      '<button class="btn" onclick="NokcamUI.saveZones()">' + t("save") + '</button>' +
      '<button class="btn secondary" onclick="NokcamUI.closeZones()">' + t("cancel") + "</button></div>";
  }

  // ---------- РЕНДЕР ----------
  function render() {
    applyTheme();
    refreshCore();
    var app = document.getElementById("app");
    var top = document.getElementById("topBar");
    var tabs = document.getElementById("tabs");
    var inWizard = state.step !== "main";
    var showStandby = !inWizard && !state.subScreen && state.tab === "home" &&
      state.core && state.core.guard === "armed" && Date.now() > state.controlUnlockedUntil;
    if (document.body.classList) document.body.classList.toggle("standby-active", !!showStandby);

    top.style.display = inWizard ? "flex" : "none";
    tabs.style.display = inWizard ? "none" : "flex";
    app.style.paddingTop = inWizard ? "4px" : "max(30px, env(safe-area-inset-top))";
    for (var b in STR.ru) {
      var nodes = document.querySelectorAll('[data-i18n="' + b + '"]');
      for (var i = 0; i < nodes.length; i++) nodes[i].textContent = t(b);
    }

    if (inWizard) {
      renderWizard();
      return;
    }
    // Вооружённое устройство показывает тёмный охранный экран до разблокировки владельцем.
    if (showStandby) {
      top.style.display = "none";
      tabs.style.display = "none";
      app.style.paddingTop = "0";
      app.innerHTML = renderStandby(state.core);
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
      app.innerHTML = '<div class="screen">' + renderZones() + "</div>";
      startPreview();
      return;
    }

    var tabBtns = tabs.querySelectorAll("button[data-tab]");
    for (var j = 0; j < tabBtns.length; j++) {
      tabBtns[j].className = tabBtns[j].getAttribute("data-tab") === state.tab ? "active" : "";
    }
    if (state.tab === "events") app.innerHTML = '<div class="screen">' + renderEvents(state.core || {}) + "</div>";
    else if (state.tab === "settings") { refreshStorage(); app.innerHTML = '<div class="screen">' + renderSettings(state.core || {}) + "</div>"; }
    else if (state.tab === "help") app.innerHTML = '<div class="screen">' + renderHelp() + "</div>";
    else {
      app.innerHTML = '<div class="screen">' + renderHome(state.core || {}) + "</div>";
      startPreview();
      refreshWifi();
      updateRecBadge();
    }
  }

  // ---------- СОБЫТИЯ И ОБРАБОТЧИКИ ----------
  window.onCameraPermission = function (granted) {
    if (granted) { state.cameraGranted = true; persist(); if (state.step === "permissions") render(); }
  };
  window.onReliabilityState = function (s) {
    var changed = false;
    if (s.notifications && !state.notificationsGranted) { state.notificationsGranted = true; changed = true; }
    if (s.batteryExempt && !state.batteryExempt) { state.batteryExempt = true; changed = true; }
    if (changed) { persist(); if (state.step === "permissions") render(); }
  };
  window.onPreviewFrame = function (base64, motion) {
    lastCamFrame = base64;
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
      closeSheet();
      toast(lang === "ru" ? "Охрана снята" : "Guard disarmed");
      render();
    } else if (res.result === "wrong") {
      openPinSheet(res.pause_ms > 0 ? (lang === "ru" ? "Неверный PIN. Пауза " : "Wrong PIN. Wait ") + Math.ceil(res.pause_ms / 1000) + " " + (lang === "ru" ? "с" : "s") : (lang === "ru" ? "Неверный PIN" : "Wrong PIN"));
    } else if (res.result === "wait") {
      openPinSheet((lang === "ru" ? "Подождите " : "Wait ") + Math.ceil(res.remaining_ms / 1000) + " " + (lang === "ru" ? "с" : "s"));
    }
  };

  var painting = false;
  var paintVal = "1";

  // ---------- ТЁМНЫЙ ОХРАННЫЙ ЭКРАН ----------
  function renderStandby(core) {
    var alerts = core.active_alerts || [];
    var online = core.connection_online !== false;
    var pending = core.pending_telegram_count || 0;
    var connText = !bridge ? "Режим браузера"
      : online ? (lang === "ru" ? "На связи" : "Online")
      : (lang === "ru" ? "Нет связи · пишем локально" : "Offline · recording locally");
    var alertStrip = alerts.length > 0
      ? '<div class="standby-alert">' + ic("alert") + '<span>' +
        (lang === "ru" ? "Движение · ждёт реакции (" : "Motion · awaiting response (") + alerts.length + ")</span></div>"
      : "";
    var recHtml = core.recording
      ? '<div class="standby-rec">● REC ' + fmtElapsed(Date.now() - (core.recording_since_ms || Date.now())) + "</div>"
      : "";
    return '<div class="standby-screen" onclick="NokcamUI.unlockScreen()">' +
      '<div class="standby-top"><span class="standby-place">' + esc(core.place_name || state.place) + '</span>' +
      '<span class="standby-conn ' + (online ? "ok" : "warn") + '"><i></i>' + connText + (pending > 0 ? " (" + pending + ")" : "") + "</span></div>" +
      '<div class="standby-center">' + alertStrip +
      '<div class="standby-shield">' + ic("shield") + '</div>' +
      '<div class="standby-title">' + (lang === "ru" ? "Охрана активна" : "Guard is active") + '</div>' +
      '<div class="standby-sub">' + (core.armed_since_ms ? (lang === "ru" ? "с " : "since ") + fmtTime(core.armed_since_ms) : "") + '</div>' +
      recHtml + "</div>" +
      '<div class="standby-hint">' + ic("lock", true) + "<span>" + (lang === "ru" ? "Коснитесь экрана для управления" : "Tap to unlock controls") + "</span></div>" +
      "</div>";
  }

  function openPinSheet(err) {
    openSheet('<h2>' + ic("lock", true) + " " + (lang === "ru" ? "Введите PIN владельца" : "Enter owner PIN") + '</h2>' +
      '<input type="password" id="pinSheetInput" inputmode="numeric" maxlength="4" placeholder="••••" autocomplete="off">' +
      (err ? '<p class="danger-text" style="font-size:13px;margin-top:6px">' + esc(err) + "</p>" : "") +
      '<button class="btn" onclick="NokcamUI.submitPin()">' + (state.pinSet ? t("unlock") : t("disarm")) + '</button>' +
      '<button class="btn ghost" onclick="NokcamUI.closeSheet()">' + t("cancel") + "</button>");
    var inp = document.getElementById("pinSheetInput");
    if (inp) inp.focus();
  }

  window.onUnlockResult = function (res) {
    if (res.result === "unlocked") {
      state.pinSet = false;
      state.controlUnlockedUntil = Date.now() + 120_000;
      closeSheet();
      render();
    } else if (res.result === "wrong") {
      openPinSheet(res.pause_ms > 0 ? (lang === "ru" ? "Неверный PIN. Пауза " : "Wrong PIN. Wait ") + Math.ceil(res.pause_ms / 1000) + " " + (lang === "ru" ? "с" : "s") : (lang === "ru" ? "Неверный PIN" : "Wrong PIN"));
    } else if (res.result === "wait") {
      openPinSheet((lang === "ru" ? "Подождите " : "Wait ") + Math.ceil(res.remaining_ms / 1000) + " " + (lang === "ru" ? "с" : "s"));
    }
  };

  window.NokcamUI = {
    openPairSheet: function () { state.pairTab = "host"; openPairSheet(); },
    setPairTab: function (tab) { state.pairTab = tab; openPairSheet(); },
    scanQr: function () { if (bridge && bridge.startQrScan) bridge.startQrScan(); },
    submitManualPair: function () {
      var ip = document.getElementById("pairIp");
      var code = document.getElementById("pairCode");
      if (!ip || !ip.value.trim() || !code || !code.value.trim()) { toast(lang === "ru" ? "Введите адрес и код" : "Enter IP and code"); return; }
      if (bridge && bridge.pairWithCode) onLanPaired(JSON.parse(bridge.pairWithCode(ip.value.trim(), code.value.trim())));
    },
    toggleCamTile: function (id) { state.expandedCam = state.expandedCam === id ? null : id; render(); },
    unlockScreen: function () {
      if (!state.pinSet) {
        state.controlUnlockedUntil = Date.now() + 120_000;
        render();
        return;
      }
      openPinSheet("");
    },
    lockScreen: function () {
      state.controlUnlockedUntil = 0;
      closeSheet();
      render();
    },
    go: go,
    closeSheet: closeSheet,
    tab: function (tab) {
      state.step = "main";
      if (tab === "home") state.onboarded = true;
      state.tab = tab; state.subScreen = null;
      persist(); render();
    },
    setLang: function (l) { lang = l; state.lang = l; persist(); render(); },
    setTheme: function (th) { state.theme = th; persist(); applyTheme(); render(); },
    enableCam: function () { if (bridge) bridge.startCamera(); else { state.cameraGranted = true; persist(); render(); } },
    enableMic: function () { if (bridge && bridge.requestMicrophonePermission) bridge.requestMicrophonePermission(); },
    startPreFlight: function () {
      if (!bridge || !bridge.runPreFlightCheck) { NokcamUI.confirmArm(); return; }
      state.armScheduled = false;
      try { state.preFlight = JSON.parse(bridge.runPreFlightCheck()); } catch (e) { state.preFlight = { checks: [] }; }
      renderPreFlight();
    },
    enableNotif: function () { if (bridge && bridge.requestNotificationPermission) bridge.requestNotificationPermission(); else { state.notificationsGranted = true; persist(); render(); } },
    enableBattery: function () { if (bridge && bridge.requestBatteryExemption) bridge.requestBatteryExemption(); else { state.batteryExempt = true; persist(); render(); } },
    pickDest: function (d) { state.dest = d; persist(); go(d === "telegram" ? "telegram" : "nowhere"); },
    openUrl: function (url) { if (bridge && bridge.openUrl) bridge.openUrl(url); else window.open(url, "_blank"); },
    saveToken: function () {
      var input = document.getElementById("tgToken");
      var val = input ? input.value.trim() : "";
      var ok = false;
      if (bridge && bridge.saveBotToken && val) ok = bridge.saveBotToken(val);
      else if (val) ok = /^\d{6,12}:[A-Za-z0-9_-]{30,}$/.test(val);
      if (!ok) {
        var err = document.getElementById("tokenError");
        if (err) { err.style.display = "block"; err.textContent = lang === "ru" ? "Ключ вставлен не полностью. Скопируйте его из @BotFather ещё раз." : "The token looks incomplete. Copy it from @BotFather again."; }
        return;
      }
      go("place");
    },
    setKind: function (k) {
      var el = document.getElementById("placeName");
      if (el && el.value.trim()) state.place = el.value.trim();
      state.placeKind = k; persist(); render();
    },
    pickPlace: function (p) {
      var el = document.getElementById("placeName");
      state.place = el && el.value.trim() ? el.value.trim() : p;
      persist();
    },
    savePlace: function () {
      var el = document.getElementById("placeName");
      state.place = el && el.value.trim() ? el.value.trim() : "Камера 1";
      persist();
      if (bridge && bridge.updateSettings) bridge.updateSettings(JSON.stringify({ place_name: state.place, place_outside: state.placeKind === "outside" }));
      go("test");
    },
    confirmArm: function () {
      closeSheet();
      state.preFlight = null;
      state.armScheduled = false;
      var pin = document.getElementById("pinInput");
      if (pin && pin.value) {
        if (!/^\d{4}$/.test(pin.value)) { toast(lang === "ru" ? "PIN должен быть из 4 цифр" : "PIN must be 4 digits"); return; }
        if (bridge && bridge.setPin) bridge.setPin(pin.value);
        state.pinSet = true;
      }
      var exitDelay = (state.core && state.core.settings && state.core.settings.exit_delay_secs != null) ? state.core.settings.exit_delay_secs : 60;
      if (bridge && bridge.requestArm) bridge.requestArm(exitDelay);
      state.step = "main"; state.tab = "home"; state.onboarded = true; persist();
      setTimeout(render, 150);
    },
    skipPin: function () {
      if (!confirm(lang === "ru" ? "Без PIN снять охрану сможет любой человек рядом с устройством. Продолжить?" : "Without a PIN anyone near the device can disarm it. Continue?")) return;
      NokcamUI.confirmArm();
    },
    armNow: function () { if (bridge && bridge.armNow) bridge.armNow(); render(); },
    setExitDelay: function (secs) { if (bridge && bridge.updateSettings) bridge.updateSettings(JSON.stringify({ exit_delay_secs: secs })); render(); },
    setEventClip: function (secs) { if (bridge && bridge.updateSettings) bridge.updateSettings(JSON.stringify({ event_clip_secs: secs })); render(); },
    cancelArm: function () { if (bridge && bridge.cancelArm) bridge.cancelArm(); render(); },
    requestDisarm: function () {
      if (state.pinSet) { state.unlockIntent = "disarm"; openPinSheet(""); }
      else if (bridge && bridge.requestDisarm) bridge.requestDisarm("");
      else { state.unlockIntent = "disarm"; openPinSheet(""); }
    },
    submitPin: function () {
      var el = document.getElementById("pinSheetInput");
      var val = el ? el.value.trim() : "";
      var intent = state.unlockIntent;
      state.unlockIntent = null;
      if (intent === "disarm") {
        if (bridge && bridge.requestDisarm) bridge.requestDisarm(val);
        else { closeSheet(); toast(lang === "ru" ? "Охрана снята" : "Disarmed"); }
      } else if (bridge && bridge.requestControlUnlock) {
        bridge.requestControlUnlock(val);
      } else {
        closeSheet();
      }
    },
    markFalse: function (id) {
      var res = bridge && bridge.markFalseAlarm ? JSON.parse(bridge.markFalseAlarm(id)) : { ok: true, old_ratio: 0.04, new_ratio: 0.045, hour: 12 };
      if (!res.ok) { toast(res.error || "Error"); return; }
      render();
      var msg = (lang === "ru" ? "Событие закрыто. В этот час учтём ложную помеху" : "Event closed. Sensitivity adjusted for this hour");
      toast(msg, lang === "ru" ? "Отменить" : "Undo", function () { NokcamUI.undoFalse(id); });
    },
    markAllFalse: function () {
      var ids = ((state.core && state.core.active_alerts) || []).map(function (a) { return a.id; });
      if (!ids.length) return;
      var n = bridge && bridge.markAllFalseAlarms ? bridge.markAllFalseAlarms() : ids.length;
      render();
      toast((lang === "ru" ? "Закрыто событий: " : "Events closed: ") + n, lang === "ru" ? "Отменить" : "Undo", function () {
        if (bridge && bridge.undoFalseAlarm) ids.forEach(function (id) { bridge.undoFalseAlarm(id); });
        toast(lang === "ru" ? "Закрытие отменено" : "Undo complete");
        render();
      });
    },
    runToastAction: function () {
      var fn = state.toastAction;
      state.toastAction = null;
      if (toastTimer) clearTimeout(toastTimer);
      if (!state.overlay) document.getElementById("overlay").innerHTML = "";
      if (fn) fn();
    },
    undoFalse: function (id) {
      if (bridge && bridge.undoFalseAlarm) bridge.undoFalseAlarm(id);
      closeSheet(); toast(lang === "ru" ? "Отметка отменена" : "Mark undone"); render();
    },
    confirmAlert: function (id) {
      if (bridge && bridge.confirmAlert) bridge.confirmAlert(id);
      toast(lang === "ru" ? "Идёт непрерывная запись" : "Continuous recording started"); render();
    },
    openSirenSheet: function () {
      var active = state.sirenActiveUntil && state.sirenActiveUntil > Date.now();
      openSheet('<h2>' + ic("alert", true) + " " + t("siren") + '</h2>' +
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
        closeSheet(); toast(lang === "ru" ? "Сирена звучит 30 сек" : "Siren on for 30 sec");
      }, 2000);
    },
    sirenHoldEnd: function () { if (this._sirenTimer) { clearTimeout(this._sirenTimer); this._sirenTimer = null; } },
    stopSiren: function () { state.sirenActiveUntil = 0; if (bridge && bridge.stopSiren) bridge.stopSiren(); closeSheet(); toast(t("stop_siren")); },
    testSiren: function () { if (bridge && bridge.testSirenQuiet) bridge.testSirenQuiet(); toast(lang === "ru" ? "Тихая проверка 3 с" : "3 s quiet test"); },
    setFilter: function (f) { state.eventFilter = f; render(); },
    openEvent: function (id) {
      var events = (state.core && state.core.recent_events) || [];
      var e = null;
      for (var i = 0; i < events.length; i++) if (events[i].id === id) e = events[i];
      if (!e) return;
      var thumb = e.snapshot && bridge && bridge.getSnapshotThumb ? bridge.getSnapshotThumb(e.snapshot) : "";
      var media = (e.videos || []).map(function (v, idx) {
        return '<button class="btn secondary" onclick="NokcamUI.shareMedia(\'' + esc(v) + '\')">' + ic("share", true) + (lang === "ru" ? "Ролик, часть " : "Clip part ") + (idx + 1) + "</button>";
      }).join("");
      openSheet('<h2>' + (lang === "ru" ? "Движение" : "Motion") + " · " + fmtTime(e.started_at_ms) + '</h2>' +
        (thumb ? '<img src="' + thumb + '" style="width:100%;border-radius:12px;margin:6px 0 10px" alt="">' : '<p class="muted">' + (lang === "ru" ? "Снимок отсутствует или удалён по кругу." : "Snapshot missing or cleaned up.") + "</p>") +
        (e.after_false_alarm ? '<p class="muted">' + (lang === "ru" ? "Новое движение после отметки «ложное»" : "New motion after a false-alarm mark") + "</p>" : "") +
        (e.status === "active" || e.status === "confirmed"
          ? '<button class="btn" onclick="NokcamUI.closeSheet();NokcamUI.markFalse(\'' + e.id + '\')">' + t("false_mark") + "</button>"
          : e.status === "false_alarm"
            ? '<button class="btn secondary" onclick="NokcamUI.undoFalse(\'' + e.id + '\')">' + t("undo") + "</button>" : "") +
        (e.snapshot ? '<button class="btn secondary" onclick="NokcamUI.shareMedia(\'' + esc(e.snapshot) + '\')">' + ic("share", true) + t("share") + "</button>" : "") +
        media +
        '<button class="btn ghost" onclick="NokcamUI.closeSheet()">' + (lang === "ru" ? "Закрыть" : "Close") + "</button>");
    },
    shareMedia: function (path) { if (bridge && bridge.shareMedia) bridge.shareMedia(path); },
    editPlaceName: function () {
      var cur = (state.core && state.core.place_name) || state.place;
      openSheet('<h2>' + (lang === "ru" ? "Название места" : "Place name") + '</h2><input type="text" id="newPlace" value="' + esc(cur) + '" maxlength="40">' +
        '<button class="btn" onclick="NokcamUI.savePlaceName()">' + t("save") + '</button><button class="btn ghost" onclick="NokcamUI.closeSheet()">' + t("cancel") + "</button>");
    },
    savePlaceName: function () {
      var el = document.getElementById("newPlace");
      var name = el && el.value.trim();
      if (!name) return;
      if (bridge && bridge.updateSettings) bridge.updateSettings(JSON.stringify({ place_name: name }));
      state.place = name; persist(); closeSheet(); toast(t("save")); render();
    },
    setSensitivity: function (v) {
      if (bridge && bridge.setSensitivity) bridge.setSensitivity(Number(v));
      toast((lang === "ru" ? "Чувствительность: " : "Sensitivity: ") + v + "%");
    },
    toggleLargeOnly: function () {
      var cur = !!(state.core && state.core.settings && state.core.settings.large_only);
      if (bridge && bridge.updateSettings) bridge.updateSettings(JSON.stringify({ large_only: !cur }));
      setTimeout(render, 120);
    },
    toggleSetting: function (key) {
      var cur = state.core && state.core.settings ? state.core.settings[key] : false;
      if (!cur && (key === "night_hearing" || key === "record_audio") && bridge && bridge.requestMicrophonePermission && !bridge.hasMicrophonePermission()) {
        bridge.requestMicrophonePermission();
      }
      var patch = {}; patch[key] = !cur;
      if (bridge && bridge.updateSettings) bridge.updateSettings(JSON.stringify(patch));
      setTimeout(render, 120);
    },
    switchCamera: function (id) {
      if (!confirm(lang === "ru" ? "Камера перезапустится на 2–3 секунды, а разметка зон сбросится. Продолжить?" : "The camera will restart for 2–3 seconds and zone masks will reset. Continue?")) { render(); return; }
      if (bridge && bridge.switchCamera) bridge.switchCamera(id);
      state.torchOn = false;
      setTimeout(render, 300);
    },
    toggleTorch: function () {
      state.torchOn = !state.torchOn;
      if (bridge && bridge.setTorch) bridge.setTorch(state.torchOn);
      render();
    },
    takeSnapshot: function () {
      var path = bridge && bridge.takeManualSnapshot ? bridge.takeManualSnapshot() : "";
      if (path) {
        openSheet('<h2>' + (lang === "ru" ? "Снимок сохранён" : "Snapshot saved") + '</h2><p class="muted">' + esc(path.split("/").pop()) + '</p>' +
          '<button class="btn" onclick="NokcamUI.shareMedia(\'' + esc(path) + '\')">' + ic("share", true) + t("share") + '</button><button class="btn ghost" onclick="NokcamUI.closeSheet()">' + (lang === "ru" ? "Закрыть" : "Close") + "</button>");
      } else {
        toast(lang === "ru" ? "Камера ещё не готова к снимку" : "Camera is not ready yet");
      }
    },
    setNightParam: function (key, val) {
      var nc = (state.core && state.core.settings && state.core.settings.night_config) || {};
      var patch = {};
      patch[key] = Math.max(1000, Number(val) * 1000);
      for (var k in nc) if (!(k in patch)) patch[k] = nc[k];
      if (bridge && bridge.updateSettings) bridge.updateSettings(JSON.stringify({ night_config: patch }));
      toast(t("save"));
    },
    exportSettings: function () { if (bridge && bridge.exportSettings) bridge.exportSettings(); },
    importSettings: function () { if (bridge && bridge.importSettings) bridge.importSettings(); },
    toggleRecordAudio: function () {
      var cur = !!(state.core && state.core.settings && state.core.settings.record_audio);
      if (!cur && !confirm(lang === "ru" ? "Запись звука в ряде стран и штатов без предупреждения людей может быть незаконна. Включить микрофон для записи?" : "Recording audio without consent may be illegal in your region. Enable microphone recording?")) return;
      if (bridge && bridge.updateSettings) bridge.updateSettings(JSON.stringify({ record_audio: !cur }));
      setTimeout(render, 120);
    },
    toggleStealth: function () {
      var cur = !!(state.core && state.core.settings && state.core.settings.stealth_mode);
      if (!cur && !confirm(lang === "ru" ? "Скрытая запись без предупреждения может быть незаконна. Постоянное уведомление Android в шторке всё равно останется, значок приложения не прячется. Включить?" : "Hidden recording may be illegal. The Android notification stays visible and the app icon is not hidden. Enable?")) return;
      if (bridge && bridge.updateSettings) bridge.updateSettings(JSON.stringify({ stealth_mode: !cur }));
      setTimeout(render, 120);
    },
    setNightTime: function (which, val) {
      var parts = val.split(":");
      if (parts.length !== 2) return;
      var mins = Number(parts[0]) * 60 + Number(parts[1]);
      var st = state.core.settings.night_schedule;
      var patch = { night_schedule: { start_min: which === "start" ? mins : st.start_min, end_min: which === "end" ? mins : st.end_min } };
      if (patch.night_schedule.start_min === patch.night_schedule.end_min) { toast(lang === "ru" ? "Начало и конец совпадают" : "Start and end match"); return; }
      if (bridge && bridge.updateSettings) bridge.updateSettings(JSON.stringify(patch));
      toast(t("save"));
    },
    setQuota: function (mb) {
      if (bridge && bridge.updateSettings) bridge.updateSettings(JSON.stringify({ quota_mb: Number(mb) }));
      toast((lang === "ru" ? "Квота: " : "Quota: ") + mb + " MB");
      setTimeout(function () { refreshStorage(); render(); }, 150);
    },
    changePin: function () {
      openSheet('<h2>' + (lang === "ru" ? "Новый PIN (4 цифры)" : "New PIN (4 digits)") + '</h2><input type="password" id="newPin" inputmode="numeric" maxlength="4">' +
        '<button class="btn" onclick="NokcamUI.saveNewPin()">' + t("save") + '</button><button class="btn ghost" onclick="NokcamUI.closeSheet()">' + t("cancel") + "</button>");
    },
    saveNewPin: function () {
      var el = document.getElementById("newPin");
      var val = el ? el.value.trim() : "";
      if (!/^\d{4}$/.test(val)) { toast(lang === "ru" ? "Введите ровно 4 цифры" : "Enter exactly 4 digits"); return; }
      if (bridge && bridge.setPin) bridge.setPin(val);
      state.pinSet = true; persist(); closeSheet(); toast("PIN " + (lang === "ru" ? "сохранён" : "saved"));
    },
    openZones: function () {
      var bits = (state.core && state.core.settings && state.core.settings.masked_cells) || [0, 0, 0];
      var map = "";
      for (var i = 0; i < 144; i++) map += ((bits[Math.floor(i / 64)] >> (i % 64)) & 1) ? "1" : "0";
      state.zoneDraft = map; state.subScreen = "zones"; render();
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
      if (count === 144) { toast(lang === "ru" ? "Нельзя закрыть все 144 клетки" : "Cannot mask all 144 cells"); return; }
      if (count >= 123 && !confirm(lang === "ru" ? "Закрыто более 85% кадра. Сохранить?" : "Over 85% of the frame is masked. Save?")) return;
      var words = [0, 0, 0];
      for (var i = 0; i < 144; i++) if (state.zoneDraft.charAt(i) === "1") words[Math.floor(i / 64)] += Math.pow(2, i % 64);
      var res = bridge && bridge.setMaskedCells ? JSON.parse(bridge.setMaskedCells(words.join(","))) : { ok: true };
      if (!res.ok) { toast(res.error || "Error"); return; }
      state.subScreen = null; state.zoneDraft = null; render(); toast(t("save"));
    },
    closeZones: function () { painting = false; state.subScreen = null; state.zoneDraft = null; render(); },
    runHealth: function () {
      if (bridge && bridge.runHealthCheck) {
        try { state.health = JSON.parse(bridge.runHealthCheck()); } catch (e) {}
      } else {
        state.health = { links: [{ kind: "camera", ok: true, detail: "Preview" }, { kind: "storage", ok: true, detail: "512 MB" }] };
      }
      render();
    },
    shareDiag: function () {
      if (bridge && bridge.shareDiagnostic) bridge.shareDiagnostic();
      else toast(lang === "ru" ? "Отчёт формируется в приложении на устройстве" : "Report is built in the device app");
    }
  };

  document.addEventListener("pointerup", function () { painting = false; });
  document.addEventListener("visibilitychange", function () {
    // При сворачивании сразу возвращаем тёмный охранный экран.
    if (document.hidden && state.controlUnlockedUntil) {
      state.controlUnlockedUntil = 0;
      closeSheet();
    }
  });
  applyTheme();
  render();
  setInterval(function () {
    if (state.step !== "main" || state.subScreen === "zones" || state.overlay) return;
    var prev = state.core ? state.core.guard + ":" + (state.core.active_alerts || []).length + ":" + !!(state.core.recording) + ":" + state.core.connection_online : "";
    refreshCore();
    var next = state.core ? state.core.guard + ":" + (state.core.active_alerts || []).length + ":" + !!(state.core.recording) + ":" + state.core.connection_online : "";
    updateRecBadge();
    if (Date.now() > state.controlUnlockedUntil && state.core && state.core.guard === "armed" && state.controlUnlockedUntil > 0) {
      state.controlUnlockedUntil = 0;
      render();
    } else if (prev !== next) {
      render();
    } else if (state.core && state.core.guard === "arming") {
      // Во время отсчёта меняем только цифру, не пересоздавая экран и картинку камеры.
      var sec = document.getElementById("countdownSec");
      if (sec) sec.textContent = Math.max(0, Math.ceil((state.core.arming_remaining_ms || 0) / 1000));
    }
  }, 1000);
})();
