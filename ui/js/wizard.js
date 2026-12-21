/* First-5-minutes setup wizard and pre-flight diagnostics. */
(function () {
  "use strict";
  var NK = window.NK, state = NK.state, bridge = NK.bridge;
  var t = NK.t, esc = NK.esc, ic = NK.ic;

  NK.FAQ = {
    ru: [
      ["Обязательно ли платить?", "Нет. Одно устройство работает бесплатно: запись и детектор движения идут на самом телефоне."],
      ["Что будет без интернета?", "Охрана продолжит писать локально, а при возврате связи пришлёт сводку пропущенных событий."],
      ["Кто видит мои записи?", "Только вы. Код открытый, записи лежат на вашем устройстве, а ключ бота хранится в защищённом хранилище Android."],
      ["Безопасно ли держать на зарядке 24/7?", "Осматривайте батарею раз в полгода: при вздутии экрана или задней крышки замените батарею."],
      ["Куда лучше направить камеру?", "Высота 1,5–2 м, без прямого попадания уличных фар в объектив. Окна и вентиляторы можно закрыть зонами «не следить»."],
      ["Как подключить второй телефон?", "На головном устройстве нажмите «Добавить» и покажите QR-код или введите 6-значный код. В разных сетях устройства соединятся через зашифрованный P2P-канал без сервера."],
      ["Как работают зоны и мультивью?", "Камеры можно распределить по зонам (например, «Основная» и «Гараж») и ставить на охрану отдельно. На широком экране сетка показывает несколько камер одновременно, а кнопка «Обновить кадры» запрашивает свежие снимки."],
      ["Как передать управление другому телефону?", "В Настройки → Камеры системы выберите преемника и подтвердите передачу PIN-кодом. Список камер и ключ Telegram-бота перенесутся автоматически, старый хаб станет обычной камерой."],
      ["Почему экран сам включился после перезагрузки?", "На Android 14+ система запрещает запуск камеры из фона. nokcam ненадолго выводит окно для подъёма охраны, показывает тёмный экран ожидания и гасит дисплей — съёмка продолжается в фоне."]
    ],
    en: [
      ["Do I have to pay?", "No. A single device is free: recording and motion detection run right on the phone."],
      ["What happens without internet?", "Guard mode keeps recording locally and sends a summary of missed events once connectivity returns."],
      ["Who can see my recordings?", "Only you. The code is open source, recordings stay on your device, and the bot token is stored in Android Keystore."],
      ["Is it safe to keep plugged in 24/7?", "Check the battery every six months: replace it if the screen or back cover starts to bulge."],
      ["Where should I point the camera?", "Mount at 1.5–2 m, away from direct streetlight glare. Windows and fans can be masked out with ignored zones."],
      ["How do I add a second phone?", "Tap Add on the hub and show the QR code or enter the 6-digit code. Across different networks, devices connect via an encrypted serverless P2P tunnel."],
      ["How do zones and multiview work?", "Assign cameras to zones (e.g. Main and Garage) and arm them separately. On wide screens the grid shows several cameras at once, and Refresh frames requests fresh snapshots."],
      ["How do I hand over control to another phone?", "In Settings → System cameras, pick a successor and confirm with your PIN. The camera list and Telegram bot token move automatically, and the old hub becomes a regular camera."],
      ["Why did the screen turn on after a reboot?", "Android 14+ blocks starting the camera from the background. nokcam briefly opens the app to resume guard mode, shows the dark standby screen and turns the display off while recording continues."]
    ]
  };
  NK.ERRORS = {
    ru: [
      ["NET", "Нет связи или слабый сигнал", "Записи сохраняются на устройстве, уведомления досылаются при появлении сети."],
      ["PERM", "Отозвано разрешение камеры", "Охрана слепая: откройте системные настройки и верните доступ к камере."],
      ["PWR", "Нет зарядки или перегрев", "Проверьте кабель и уберите устройство с прямого солнца."],
      ["MEM", "Память почти заполнена", "Старые ролики стираются по кругу, снимки событий хранятся дольше."],
      ["TG", "Бот не отвечает или заблокирован", "Проверьте ключ бота и нажмите /start в диалоге с ботом."],
      ["TIME", "Часы устройства расходятся", "Включите автоматическое время и часовой пояс в настройках Android."],
      ["CAM", "Камера не выдаёт кадры", "Приложение автоматически перезапустит камеру или переключит объектив."],
      ["LENS", "Объектив закрыт или кадр неподвижен", "Проверьте, не закрыта ли камера чехлом или плёнкой."],
      ["BOOT", "Перезагрузка с PIN-блокировкой", "Нажмите на уведомление восстановления, чтобы охрана поднялась без ввода PIN."]
    ],
    en: [
      ["NET", "No connection or weak signal", "Recordings stay on the device; notifications are sent once the network is back."],
      ["PERM", "Camera permission revoked", "Guard mode is blind: open system settings and grant camera access again."],
      ["PWR", "Not charging or overheating", "Check the cable and move the device out of direct sunlight."],
      ["MEM", "Storage almost full", "Old clips are overwritten in a loop; event snapshots are kept longer."],
      ["TG", "Bot is not responding or blocked", "Check the bot token and tap /start in the chat with your bot."],
      ["TIME", "Device clock is out of sync", "Enable automatic date, time and time zone in Android settings."],
      ["CAM", "Camera is not producing frames", "The app automatically restarts the camera or switches the lens."],
      ["LENS", "Lens covered or static frame", "Check that a case or film is not blocking the camera."],
      ["BOOT", "Reboot with PIN lock", "Tap the recovery notification so guard mode resumes without entering the PIN."]
    ]
  };

  var WIZARD_STEPS = ["welcome", "permissions", "dest", "place", "test", "summary"];
  function stepIndex(step) {
    if (step === "telegram" || step === "nowhere") return 2;
    return WIZARD_STEPS.indexOf(step);
  }

  NK.renderWizard = function () {
    var lang = state.lang;
    var idx = stepIndex(state.step);
    var back = document.getElementById("backBtn");
    var label = document.getElementById("stepLabel");
    label.textContent = idx > 0 ? (lang === "ru" ? "Шаг " : "Step ") + (idx + 1) + " / 6" : "";
    back.style.display = idx > 0 ? "inline-flex" : "none";
    back.innerHTML = ic("chevron", true) + "<span>" + t("back") + "</span>";
    back.onclick = function () {
      if (state.step === "telegram" || state.step === "nowhere") NK.go("dest");
      else if (idx > 0) NK.go(WIZARD_STEPS[idx - 1]);
    };

    var h = '<div class="progress-track"><div class="progress-fill" style="width:' + Math.round(((idx + 1) / 6) * 100) + '%"></div></div>';
    if (state.step === "welcome") {
      h = '<div class="card"><h1>' + t("welcome_title") + "</h1><p>" + t("welcome_body") + "</p>" +
        '<div class="flow-diagram"><div class="flow-step">' + ic("camera") + "<span>" + (lang === "ru" ? "Старый телефон" : "Old phone") + '</span></div><span>→</span>' +
        '<div class="flow-step">' + ic("eye") + "<span>" + (lang === "ru" ? "Движение" : "Motion") + '</span></div><span>→</span>' +
        '<div class="flow-step">' + ic("bell") + "<span>" + (lang === "ru" ? "Тревога в Telegram" : "Telegram alert") + "</span></div></div>" +
        '<button class="btn" onclick="NokcamUI.go(\'permissions\')">' + (lang === "ru" ? "Настроить камеру" : "Set up camera") + "</button>" +
        '<button class="btn secondary" onclick="NokcamUI.openJoinSheet()">' + ic("eye", true) + (lang === "ru" ? "Подключиться к системе" : "Join existing system") + "</button></div>" +
        '<div class="chips" style="justify-content:center"><button class="chip ' + (lang === "ru" ? "active" : "") + '" onclick="NokcamUI.setLang(\'ru\')">Русский</button>' +
        '<button class="chip ' + (lang === "en" ? "active" : "") + '" onclick="NokcamUI.setLang(\'en\')">English</button></div>' +
        '<div class="chips" style="justify-content:center;margin-top:8px">' +
          [["auto", lang === "ru" ? "Авто" : "Auto"], ["light", lang === "ru" ? "Светлая" : "Light"], ["dark", lang === "ru" ? "Тёмная" : "Dark"]].map(function (th) {
            return '<button class="chip ' + ((state.theme || "auto") === th[0] ? "active" : "") + '" onclick="NokcamUI.setTheme(\'' + th[0] + '\');NokcamUI.go(\'welcome\')">' + th[1] + '</button>';
          }).join("") + '</div>';
    } else if (state.step === "permissions") {
      if (bridge && bridge.hasCameraPermission && bridge.hasCameraPermission()) state.cameraGranted = true;
      if (bridge && bridge.hasNotificationPermission && bridge.hasNotificationPermission()) state.notificationsGranted = true;
      if (bridge && bridge.isBatteryExempt && bridge.isBatteryExempt()) state.batteryExempt = true;
      NK.persist();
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
        '<p class="muted" style="font-size:12.5px;margin:8px 0 2px">' + (lang === "ru" ? "Имя для бота (любое, латиница):" : "Bot username (any, latin):") + '</p>' +
        '<div style="display:flex;gap:6px;align-items:center;flex-wrap:wrap">' +
          '<code id="botNameSuggest" style="flex:1;min-width:0;overflow-wrap:anywhere;font-size:13px;padding:6px 8px;background:var(--surface-low);border-radius:8px">' + NK.suggestBotName() + "</code>" +
          '<button type="button" class="btn ghost" style="min-height:30px;font-size:12px" onclick="NK.copyBotName()">' + (lang === "ru" ? "Копировать" : "Copy") + "</button></div>" +
        '<label class="field-label">2. API Token</label>' +
        '<input type="password" id="tgToken" placeholder="123456789:AA..." autocomplete="off">' +
        '<p class="muted" style="font-size:12.5px;margin-top:8px">' + (lang === "ru"
          ? "Важно: после сохранения откройте диалог с вашим ботом в Telegram и нажмите «Запустить» (/start) — без этого бот не сможет отправлять вам тревоги. Вернётесь из Telegram — ключ подхватим из буфера сами."
          : "Important: after saving, open your bot chat in Telegram and tap Start (/start) — otherwise the bot cannot send you alerts. When you come back from Telegram we pick the token from the clipboard automatically.") + '</p>' +
        '<p id="tokenError" class="danger-text" style="display:none;font-size:13px"></p>' +
        '<button class="btn" onclick="NokcamUI.saveToken()">' + t("save") + "</button></div>";
    } else if (state.step === "nowhere") {
      h = '<div class="card"><h1>' + t("dest_no") + "</h1><p>" + (lang === "ru" ? "Тревоги никто не получит. Снимки и ролики останутся на этом устройстве — заберёте их лично." : "Nobody will receive alerts. Snapshots and clips stay on this device.") + "</p>" +
        '<button class="btn" onclick="NokcamUI.go(\'place\')">' + t("next") + "</button></div>";
    } else if (state.step === "place") {
      var presets = state.placeKind === "inside"
        ? (lang === "ru" ? ["Прихожая", "Входная дверь", "Гостиная", "Детская"] : ["Hallway", "Front door", "Living room", "Nursery"])
        : (lang === "ru" ? ["Двор", "Крыльцо", "Балкон", "Ворота"] : ["Yard", "Porch", "Balcony", "Gate"]);
      h = '<div class="card"><h1>' + t("place_title") + "</h1>" + NK.gridHtml(true) +
        '<div class="row"><span class="label">Wi-Fi</span><span class="value" id="wifiVal">' + esc(state.wifiDetail || state.wifiText || "…") + '</span></div>' +
        '<div class="chips"><button class="chip ' + (state.placeKind === "inside" ? "active" : "") + '" onclick="NokcamUI.setKind(\'inside\')">' + t("inside") + '</button>' +
        '<button class="chip ' + (state.placeKind === "outside" ? "active" : "") + '" onclick="NokcamUI.setKind(\'outside\')">' + t("outside") + '</button></div>' +
        '<div class="chips">' + presets.map(function (p) { return '<button class="chip" onclick="NokcamUI.pickPlace(\'' + p + '\')">' + p + "</button>"; }).join("") + "</div>" +
        '<label class="field-label">' + (lang === "ru" ? "Название места" : "Place name") + '</label>' +
        '<input type="text" id="placeName" value="' + esc(state.place) + '" maxlength="40">' +
        '<p class="muted" style="font-size:12.5px;margin-top:8px">' + (lang === "ru"
          ? "Если камер будет несколько в разных сетях, они соединятся напрямую P2P без сервера: у мобильных операторов с CGNAT возможны паузы при переподключении. Для критичного периметра предусмотрен свой VPS."
          : "Multiple cameras across different networks connect directly via serverless P2P: mobile CGNAT may cause brief reconnection delays. For critical perimeters you can deploy your own VPS.") + '</p>' +
        '<button class="btn" onclick="NokcamUI.savePlace()">' + t("place_done") + "</button></div>";
    } else if (state.step === "test") {
      h = '<div class="card"><h1>' + t("test_title") + "</h1>" + NK.gridHtml(true) +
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
      NK.checkClipboardToken(false);
    }
    if (state.step === "place") { NK.refreshWifi(); NK.startPreview(); }
    else if (state.step === "test") NK.startPreview();
    else if (bridge && bridge.setPreviewEnabled) bridge.setPreviewEnabled(false);
  };

  // H-08: a BotFather-friendly bot username suggestion (latin, object-based, unique suffix).
  NK.suggestBotName = function () {
    var base = (state.placeName || state.place || "home").toString().toLowerCase();
    var translit = { "а": "a", "б": "b", "в": "v", "г": "g", "д": "d", "е": "e", "ё": "e", "ж": "zh", "з": "z", "и": "i", "й": "y", "к": "k", "л": "l", "м": "m", "н": "n", "о": "o", "п": "p", "р": "r", "с": "s", "т": "t", "у": "u", "ф": "f", "х": "h", "ц": "c", "ч": "ch", "ш": "sh", "щ": "sch", "ъ": "", "ы": "y", "ь": "", "э": "e", "ю": "yu", "я": "ya" };
    var out = "";
    for (var i = 0; i < base.length && out.length < 16; i++) {
      var ch = base.charAt(i);
      out += translit[ch] !== undefined ? translit[ch] : (/[a-z0-9]/.test(ch) ? ch : "");
    }
    if (!out) out = "home";
    var suffix = String(Math.floor(1000 + Math.random() * 9000));
    return "nokcam_" + out + "_" + suffix + "_bot";
  };
  NK.copyBotName = function () {
    var el = document.getElementById("botNameSuggest");
    if (!el) return;
    var done = false;
    try {
      var ta = document.createElement("textarea");
      ta.value = el.textContent;
      ta.style.position = "fixed"; ta.style.opacity = "0";
      document.body.appendChild(ta);
      ta.select();
      done = document.execCommand && document.execCommand("copy");
      document.body.removeChild(ta);
    } catch (e) {}
    NK.toast(done
      ? (state.lang === "ru" ? "Имя скопировано — вставьте его BotFather" : "Name copied — paste it to BotFather")
      : (state.lang === "ru" ? "Скопируйте вручную: " + el.textContent : "Copy manually: " + el.textContent));
  };

  // H-08: pick up the bot token from the clipboard when the user returns from BotFather.
  // Runs once at render and then on every return to the foreground while the step is open.
  NK.checkClipboardToken = function (auto) {
    if (!bridge || !bridge.readClipboardToken) return;
    try {
      var clipToken = bridge.readClipboardToken();
      if (!clipToken) return;
      var tgInput = document.getElementById("tgToken");
      if (!tgInput || tgInput.value === clipToken) return;
      tgInput.value = clipToken;
      if (auto && NokcamUI.saveToken) { NokcamUI.saveToken(); return; }
      var errEl = document.getElementById("tokenError");
      if (errEl) { errEl.style.display = "block"; errEl.className = "ok-text"; errEl.style.fontSize = "13px"; errEl.textContent = state.lang === "ru" ? "✓ Ключ найден в буфере обмена — нажмите «Сохранить»" : "✓ Token found in clipboard — tap Save"; }
    } catch (e) {}
  };
  if (!window.__nkClipWatch) {
    window.__nkClipWatch = true;
    document.addEventListener("visibilitychange", function () {
      if (!document.hidden && state.step === "telegram") NK.checkClipboardToken(true);
    });
    window.addEventListener("focus", function () {
      if (state.step === "telegram") NK.checkClipboardToken(true);
    });
  }

  NK.renderPreFlight = function () {
    var lang = state.lang;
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
      return '<div class="row preflight-row"><div class="flex-gap-10" style="align-items:flex-start">' + icon +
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
    NK.openSheet('<h2>' + ic("shield", true) + " " + (lang === "ru" ? "Проверка перед охраной" : "Pre-arm check") + '</h2>' +
      '<div class="preflight-list">' + rows + "</div>" + actions);
  };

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
      ? (state.lang === "ru" ? "Бот @" + res.username + " отвечает" : "Bot @" + res.username + " is reachable")
      : res.code === "TG-02" ? (state.lang === "ru" ? "Бот заблокирован в Telegram — разблокируйте диалог с ботом" : "Bot is blocked in Telegram")
      : res.code === "TG-03" ? (state.lang === "ru" ? "Ключ бота отозван или неверен — подключите заново" : "Bot token is invalid or revoked")
      : (state.lang === "ru" ? "Нет связи с Telegram — тревоги сохранятся и дойдут позже" : "Telegram unreachable — alerts will be queued");
    NK.renderPreFlight();
  };
})();
