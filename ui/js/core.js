/* Shared state, translations, and DOM helpers for nokcam (ES5 for older WebView). */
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
      start_new: "Начать новую систему", back: "Назад", next: "Продолжить", cancel: "Отмена", close: "Закрыть", save: "Сохранить",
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
      start_new: "Start a new system", back: "Back", next: "Continue", cancel: "Cancel", close: "Close", save: "Save",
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

  var state = {
    step: saved.step || "welcome",
    tab: saved.tab || "home",
    subScreen: null,
    cameraGranted: !!saved.cameraGranted,
    notificationsGranted: !!saved.notificationsGranted,
    batteryExempt: !!saved.batteryExempt,
    dest: saved.dest || null,
    placeKind: saved.placeKind || "inside",
    place: saved.place || (saved.lang === "en" ? "Camera 1" : "Камера 1"),
    motionOk: false,
    settings: saved.settings || { nightFrom: "22:00", nightTo: "07:00", quotaMb: 512 },
    theme: saved.theme || "auto",
    palette: saved.palette || "forest",
    lang: saved.lang || ((navigator.language || "ru").slice(0, 2) === "en" ? "en" : "ru"),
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
    controlUnlockedUntil: 0,
    zoomRatio: 1.0
  };

  if (bridge && bridge.getHomeState) {
    try {
      var bootCore = JSON.parse(bridge.getHomeState());
      if (bootCore && bootCore.initialized && bootCore.guard && bootCore.guard !== "off") {
        state.step = "main";
        state.onboarded = true;
      }
      if (bootCore && typeof bootCore.pin_set === "boolean") state.pinSet = bootCore.pin_set;
    } catch (e) {}
  }
  if (state.onboarded && state.step === "welcome") state.step = "main";

  function persist() {
    var copy = {};
    for (var k in state) {
      if (k !== "core" && k !== "storage" && k !== "health" && k !== "overlay" && k !== "zoneDraft" && k !== "preFlight") copy[k] = state[k];
    }
    try { localStorage.setItem("nokcam_wizard", JSON.stringify(copy)); } catch (e) {}
  }

  function t(key) { var lang = state.lang; return (STR[lang] && STR[lang][key]) || STR.ru[key] || key; }
  function esc(s) {
    return String(s == null ? "" : s).replace(/[&<>"']/g, function (c) {
      return { "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" }[c];
    });
  }
  function ic(name, sm) { return '<svg class="ic' + (sm ? " ic-sm" : "") + '"><use href="#i-' + name + '"/></svg>'; }
  function go(step) { state.step = step; persist(); NK.render(); }
  function toggleHtml(on, handler) { return '<button class="toggle' + (on ? " on" : "") + '" role="switch" aria-checked="' + !!on + '" onclick="' + handler + '"></button>'; }

  function applyTheme() {
    var dark = state.theme === "dark" || (state.theme === "auto" && window.matchMedia && window.matchMedia("(prefers-color-scheme: dark)").matches);
    document.documentElement.setAttribute("data-theme", dark ? "dark" : "light");
    document.documentElement.setAttribute("data-palette", state.palette || "forest");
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
    var sheet = document.querySelector("#overlay .sheet");
    if (sheet) sheet.scrollTop = 0;
  }
  function closeSheet() {
    state.overlay = null;
    document.getElementById("overlay").innerHTML = "";
    if (typeof state.onSheetClosed === "function") {
      var fn = state.onSheetClosed;
      state.onSheetClosed = null;
      fn();
    }
  }

  /** Short haptic feedback on key actions (if supported by the WebView). */
  function haptic(ms) {
    try {
      if (typeof navigator !== "undefined" && navigator.vibrate) navigator.vibrate(ms || 10);
    } catch (e) {}
  }

  var pendingConfirm = null;
  /** Custom confirmation in a bottom sheet instead of system confirm() (ES5, Android 7+). */
  function confirmAction(opts) {
    pendingConfirm = opts.onOk;
    openSheet(
      '<h2>' + esc(opts.title) + '</h2>' +
      (opts.body ? '<p class="muted">' + esc(opts.body) + '</p>' : "") +
      '<button class="btn ' + (opts.danger ? "danger" : "") + '" onclick="NokcamUI.acceptConfirm()">' + esc(opts.confirmLabel || t("save")) + '</button>' +
      '<button class="btn ghost" onclick="NokcamUI.closeSheet()">' + t("cancel") + '</button>'
    );
  }
  function acceptConfirm() {
    var fn = pendingConfirm;
    pendingConfirm = null;
    closeSheet();
    if (typeof fn === "function") fn();
  }

  function refreshCore() {
    if (!bridge || !bridge.getHomeState) return;
    try {
      var c = JSON.parse(bridge.getHomeState());
      if (c && c.initialized) {
        state.core = c;
        if (typeof c.pin_set === "boolean") state.pinSet = c.pin_set;
      }
    } catch (e) {}
  }
  function refreshStorage() {
    if (!bridge || !bridge.getStorageInfo) return;
    try { state.storage = JSON.parse(bridge.getStorageInfo()); } catch (e) {}
  }
  function refreshWifi() {
    if (!bridge || !bridge.wifiDbm) return;
    var dbm = -1;
    try { dbm = bridge.wifiDbm(); } catch (e) {}
    if (dbm === -999) {
      state.wifiText = state.lang === "ru" ? "Wi-Fi выключен" : "Wi-Fi off";
      state.wifiDetail = state.wifiText;
      var elOff = document.getElementById("wifiVal");
      if (elOff) elOff.textContent = state.wifiText;
      return;
    }
    // Without location permission Android 10+ returns a placeholder instead of RSSI — show the connection status honestly.
    if (!dbm || dbm >= 0 || dbm < -100) {
      state.wifiText = state.lang === "ru" ? "Wi-Fi активен" : "Wi-Fi connected";
      state.wifiDetail = state.wifiText;
      var elFallback = document.getElementById("wifiVal");
      if (elFallback) elFallback.textContent = state.wifiText;
      return;
    }
    var q = state.lang === "ru"
      ? (dbm >= -60 ? "отлично" : dbm >= -70 ? "хорошо" : dbm >= -80 ? "слабо" : "плохо")
      : (dbm >= -60 ? "excellent" : dbm >= -70 ? "good" : dbm >= -80 ? "weak" : "poor");
    state.wifiText = (state.lang === "ru" ? "Сигнал: " : "Signal: ") + q;
    state.wifiDetail = dbm + (state.lang === "ru" ? " дБм · " : " dBm · ") + q;
    var el = document.getElementById("wifiVal");
    if (el) el.textContent = state.wifiText;
  }
  function startPreview() {
    if (bridge && bridge.setPreviewEnabled) bridge.setPreviewEnabled(true);
    if (bridge && bridge.startCamera) bridge.startCamera();
  }
  function fmtTime(ms) {
    return new Date(ms).toLocaleString(state.lang === "ru" ? "ru-RU" : "en-US", { day: "numeric", month: "short", hour: "2-digit", minute: "2-digit" });
  }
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
      var tEl = document.getElementById("recTime");
      if (tEl) tEl.textContent = fmtElapsed(Date.now() - c.recording_since_ms);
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
    var frame = showHits
      ? '<img id="camFrame"' + src + ' alt=""><div class="preview-placeholder" id="previewPh"' + phStyle + '>' + (state.lang === "ru" ? "Камера подключается…" : "Connecting to camera…") + '</div>'
      : '<iframe id="homePreviewFrame" class="preview-mjpeg" src="http://127.0.0.1:47833/preview" title="preview"></iframe>';
    return '<div class="preview-wrap"' + (showHits ? "" : ' id="localPreviewWrap"') + '><div class="rec-badge" id="recBadge" style="display:none">● REC <span id="recTime">00:00</span></div>' + frame + '<button class="preview-flip-btn" onclick="NokcamUI.toggleCamera()" title="' + (state.lang === "ru" ? "Сменить камеру" : "Switch camera") + '">' + ic("switch-camera", true) + '</button>' + (showHits ? "" : zoomHtml()) + '<div class="grid" id="motionGrid" data-hits="' + (showHits ? "1" : "0") + '">' + cells + "</div></div>";
  }

  function zoomHtml() {
    var z = state.zoomRatio || 1.0;
    return '<div class="zoom-bar" onclick="event.stopPropagation()">' +
      '<button type="button" onclick="NokcamUI.zoomStep(-1)" aria-label="−">−</button>' +
      '<span id="zoomVal">' + z.toFixed(1) + '×</span>' +
      '<button type="button" onclick="NokcamUI.zoomStep(1)" aria-label="+">+</button></div>';
  }

  // Two-finger pinch on the preview — smooth digital zoom without extra buttons.
  var pinchStartDist = 0, pinchStartZoom = 1.0;
  document.addEventListener("touchstart", function (ev) {
    if (!ev.target || !ev.target.closest) return;
    if (!ev.target.closest("#localPreviewWrap")) return;
    if (ev.touches && ev.touches.length === 2 && bridge && bridge.getZoomState) {
      try {
        var info = JSON.parse(bridge.getZoomState());
        if (info && info.ok) pinchStartZoom = info.ratio || 1.0;
      } catch (e) {}
      var dx = ev.touches[0].clientX - ev.touches[1].clientX;
      var dy = ev.touches[0].clientY - ev.touches[1].clientY;
      pinchStartDist = Math.sqrt(dx * dx + dy * dy);
    }
  }, false);
  document.addEventListener("touchmove", function (ev) {
    if (!pinchStartDist || !ev.touches || ev.touches.length !== 2) return;
    if (!ev.target || !ev.target.closest || !ev.target.closest("#localPreviewWrap")) return;
    var dx = ev.touches[0].clientX - ev.touches[1].clientX;
    var dy = ev.touches[0].clientY - ev.touches[1].clientY;
    var dist = Math.sqrt(dx * dx + dy * dy);
    var next = Math.round(pinchStartZoom * (dist / pinchStartDist) * 10) / 10;
    if (bridge && bridge.setZoom) {
      try {
        var res = JSON.parse(bridge.setZoom(next));
        if (res && res.ok) {
          state.zoomRatio = res.ratio;
          var lbl = document.getElementById("zoomVal");
          if (lbl) lbl.textContent = Number(res.ratio).toFixed(1) + "×";
        }
      } catch (e) {}
    }
  }, false);
  document.addEventListener("touchend", function () { pinchStartDist = 0; }, false);

  window.NK = {
    bridge: bridge, saved: saved, state: state, STR: STR,
    t: t, persist: persist, esc: esc, ic: ic, go: go, toggleHtml: toggleHtml,
    applyTheme: applyTheme, toast: toast, openSheet: openSheet, closeSheet: closeSheet,
    confirmAction: confirmAction, acceptConfirm: acceptConfirm, haptic: haptic,
    refreshCore: refreshCore, refreshStorage: refreshStorage, refreshWifi: refreshWifi,
    startPreview: startPreview, fmtTime: fmtTime, fmtElapsed: fmtElapsed,
    updateRecBadge: updateRecBadge, gridHtml: gridHtml,
    getLastCamFrame: function () { return lastCamFrame; },
    setLastCamFrame: function (v) { lastCamFrame = v; }
  };
})();
