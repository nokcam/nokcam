/* Мультиобъектность 0.1: профиль владельца, объекты, нераспределённые устройства и вход по QR. */
(function () {
  "use strict";
  var NK = window.NK, state = NK.state, bridge = NK.bridge;
  var esc = NK.esc, ic = NK.ic;
  window.NokcamUI = window.NokcamUI || {};

  function tr(ru, en) { return state.lang === "ru" ? ru : en; }

  function loadProfile() {
    try { return JSON.parse(bridge.getProfileState()); } catch (e) { return { initialized: false, sites: [], unassigned: [] }; }
  }

  function openSitesSheet() {
    var p = loadProfile();
    state.profileCache = p;
    var sites = p.sites || [];
    var unassigned = p.unassigned || [];
    var siteRows = sites.map(function (s) {
      var cams = (s.peers || []).map(function (c) {
        return '<div class="row" style="padding:4px 8px;font-size:13px">' +
          '<span>' + (c.online ? "🟢 " : "⚫ ") + esc(c.name) + ' <span class="muted">· ' + esc(c.zone || "") + '</span></span>' +
          (sites.length > 1 ? '<button class="btn sm ghost" style="min-height:28px;padding:4px 8px" onclick="event.stopPropagation();NokcamUI.openMoveCameraSheet(\'' + esc(c.id) + '\',\'' + esc(s.id) + '\',\'' + esc(c.name) + '\')">' + tr("Перенести", "Move") + '</button>' : "") +
          '</div>';
      }).join("");
      return '<div class="row" style="flex-direction:column;align-items:stretch;margin-bottom:6px;' + (s.active ? "background:var(--surface-container);border-radius:10px;padding:8px 10px" : "") + '">' +
        '<div style="display:flex;justify-content:space-between;align-items:center;gap:8px">' +
        '<span class="label">' + esc(s.name) +
          '<span class="sub">' + esc(s.place_name || "") + ' · ' + (tr("камер: ", "cameras: ") + s.peer_count) +
          (s.guard_armed ? " · 🛡" : "") + '</span></span>' +
        '<div class="chips" style="margin:0">' +
          (s.is_current
            ? '<span class="ok-text" style="font-size:12px">' + tr("Текущий", "Current") + '</span>'
            : '<button class="btn sm secondary" onclick="NokcamUI.switchSite(\'' + esc(s.id) + '\')">' + tr("Открыть", "Open") + '</button>') +
          '<button class="btn sm ghost" style="min-height:32px" onclick="NokcamUI.editSiteName(\'' + esc(s.id) + '\',\'' + esc(s.name) + '\')">' + ic("edit", true) + '</button>' +
        '</div></div>' + cams + '</div>';
    }).join("");

    var unRows = unassigned.map(function (d) {
      var sug = d.suggested_site_name
        ? '<span class="ok-text" style="font-size:12px">📶 ' + tr("Та же сеть, что у «", "Same network as «") + esc(d.suggested_site_name) + '»</span>'
        : '<span class="muted" style="font-size:12px">📡 ' + tr("Сеть не совпадает — выберите объект вручную", "Different network — pick a site manually") + '</span>';
      return '<div class="row" style="align-items:flex-start">' +
        '<span class="label">' + esc(d.name || "Camera") + '<span class="sub">' + esc(d.device_id) + '<br>' + sug + '</span></span>' +
        '<div class="chips" style="margin:0">' +
          '<button class="btn sm" onclick="NokcamUI.assignSheet(\'' + esc(d.device_id) + '\',\'' + esc(d.name || "") + '\',\'' + esc(d.suggested_site_id || "") + '\')">' + tr("Назначить", "Assign") + '</button>' +
          '<button class="btn sm ghost" style="min-height:32px" onclick="NokcamUI.removeUnassigned(\'' + esc(d.device_id) + '\')">' + ic("x", true) + '</button>' +
        '</div></div>';
    }).join("");

    NK.openSheet(
      '<h2>' + ic("home", true) + ' ' + tr("Объекты и устройства", "Sites & devices") + '</h2>' +
      '<p class="muted">' + tr("Один профиль может управлять несколькими точками (квартира, дача, магазин). Геолокация не используется.", "One profile can manage multiple locations (home, dacha, shop). No geolocation used.") + '</p>' +
      siteRows +
      '<button class="btn secondary" onclick="NokcamUI.addSiteSheet()">' + ic("plus", true) + tr("Новый объект", "New site") + '</button>' +
      '<h3 style="margin:16px 0 6px">' + tr("Нераспределённые устройства", "Unassigned devices") + ' (' + unassigned.length + ')</h3>' +
      (unassigned.length ? unRows : '<p class="muted" style="font-size:13px">' + tr("Пусто. При входе по QR профиля камера попадёт сюда, пока вы не назначите её в объект.", "Empty. Cameras joining via profile QR land here until assigned to a site.") + '</p>') +
      '<button class="btn ghost" onclick="NokcamUI.closeSheet()">' + tr("Закрыть", "Close") + '</button>'
    );
  }

  NK.openSitesSheet = openSitesSheet;

  NK.openAssignSheet = function (deviceId, name, suggestedSiteId) {
    var p = state.profileCache || loadProfile();
    var sites = p.sites || [];
    if (!sites.length) {
      NK.toast(tr("Сначала создайте объект", "Create a site first"));
      NK.openAddSiteSheet();
      return;
    }
    var opts = sites.map(function (s) {
      return '<option value="' + esc(s.id) + '"' + (s.id === suggestedSiteId ? " selected" : "") + '>' + esc(s.name) + '</option>';
    }).join("");
    NK.openSheet(
      '<h2>' + tr("Назначить устройство", "Assign device") + '</h2>' +
      '<label class="field-label">' + tr("Объект", "Site") + '</label>' +
      '<select id="assignSite" style="width:100%;padding:10px;border-radius:8px;background:var(--surface-container);color:var(--on-surface)">' + opts + '</select>' +
      '<label class="field-label">' + tr("Название камеры", "Camera name") + '</label>' +
      '<input type="text" id="assignName" value="' + esc(name) + '" maxlength="40">' +
      '<label class="field-label">' + tr("Зона / группа", "Zone / group") + '</label>' +
      '<input type="text" id="assignZone" value="' + tr("Основная", "Main") + '" maxlength="40">' +
      '<button class="btn" onclick="NokcamUI.confirmAssign(\'' + esc(deviceId) + '\')">' + tr("Назначить", "Assign") + '</button>' +
      '<button class="btn ghost" onclick="NokcamUI.openSitesSheet()">' + tr("Назад", "Back") + '</button>'
    );
  };

  NK.openAddSiteSheet = function () {
    NK.openSheet(
      '<h2>' + tr("Новый объект", "New site") + '</h2>' +
      '<p class="muted">' + tr("Например: «Дача», «Магазин», «Гараж». Устройства на 4G можно распределять между объектами вручную.", "E.g. Dacha, Shop, Garage. 4G cameras can be assigned manually.") + '</p>' +
      '<label class="field-label">' + tr("Название объекта", "Site name") + '</label>' +
      '<input type="text" id="newSiteName" maxlength="40" placeholder="' + tr("Дача", "Dacha") + '">' +
      '<button class="btn" onclick="NokcamUI.createSite()">' + tr("Создать", "Create") + '</button>' +
      '<button class="btn ghost" onclick="NokcamUI.openSitesSheet()">' + tr("Назад", "Back") + '</button>'
    );
  };

  NK.openProfileSheet = function () {
    var p = loadProfile();
    var qr = null;
    try { qr = JSON.parse(bridge.createProfileQr()); } catch (e) {}
    NK.openSheet(
      '<h2>' + ic("eye", true) + ' ' + tr("Профиль владельца", "Owner profile") + '</h2>' +
      '<label class="field-label">' + tr("Ваше имя", "Your name") + '</label>' +
      '<input type="text" id="profName" value="' + esc(p.display_name || "") + '" maxlength="40">' +
      '<label class="field-label">Email</label>' +
      '<input type="email" id="profEmail" value="' + esc(p.email || "") + '" maxlength="80" placeholder="owner@example.com">' +
      '<button class="btn sm secondary" onclick="NokcamUI.saveOwnerProfile()">' + tr("Сохранить профиль", "Save profile") + '</button>' +
      '<h3 style="margin:16px 0 6px">' + tr("Вход на новом устройстве по QR", "Sign in on a new device via QR") + '</h3>' +
      '<p class="muted" style="font-size:13px">' + tr("Код действует 15 минут. Отсканируйте его в приложении nokcam на втором телефоне — новое устройство станет пультом или попадёт в нераспределённые.", "Valid for 15 minutes. Scan in nokcam on another phone — the device joins as a console or unassigned camera.") + '</p>' +
      (qr && qr.ok ? '<img class="qr-img" src="' + qr.png + '" alt="QR"><div class="pair-code">' + esc(qr.code) + '</div>'
        : '<p class="danger-text">' + tr("Не удалось создать QR-код", "Could not create QR code") + '</p>') +
      '<button class="btn ghost" onclick="NokcamUI.closeSheet()">' + tr("Закрыть", "Close") + '</button>'
    );
  };

  window.NokcamUI.openSitesSheet = openSitesSheet;
  window.NokcamUI.openProfileSheet = NK.openProfileSheet;
  window.NokcamUI.addSiteSheet = NK.openAddSiteSheet;
  window.NokcamUI.assignSheet = NK.openAssignSheet;
  window.NokcamUI.switchSite = function (siteId) {
    if (bridge.setActiveSite(siteId)) {
      NK.closeSheet();
      NK.toast(tr("Активный объект переключён", "Active site switched"));
      NK.render();
    }
  };
  window.NokcamUI.openMoveCameraSheet = function (deviceId, fromSiteId, camName) {
    var p = state.profileCache || loadProfile();
    var opts = (p.sites || []).filter(function (s) { return s.id !== fromSiteId; }).map(function (s) {
      return '<option value="' + esc(s.id) + '">' + esc(s.name) + '</option>';
    }).join("");
    NK.openSheet(
      '<h2>' + tr("Перенести камеру", "Move camera") + '</h2>' +
      '<p class="muted">' + esc(camName) + '</p>' +
      '<label class="field-label">' + tr("Новый объект", "Target site") + '</label>' +
      '<select id="moveTargetSite" style="width:100%;padding:10px;border-radius:8px;background:var(--surface-container);color:var(--on-surface)">' + opts + '</select>' +
      '<label class="field-label">' + tr("Зона", "Zone") + '</label><input type="text" id="moveZone" value="' + tr("Основная", "Main") + '">' +
      '<button class="btn" onclick="NokcamUI.confirmMoveCamera(\'' + esc(deviceId) + '\',\'' + esc(fromSiteId) + '\')">' + tr("Перенести", "Move") + '</button>' +
      '<button class="btn ghost" onclick="NokcamUI.openSitesSheet()">' + tr("Отмена", "Cancel") + '</button>'
    );
  };
  window.NokcamUI.confirmMoveCamera = function (deviceId, fromSiteId) {
    var toSite = document.getElementById("moveTargetSite").value;
    var zone = document.getElementById("moveZone").value.trim() || tr("Основная", "Main");
    var name = (state.profileCache.sites.filter(function (s) { return s.id === fromSiteId; })[0].peers || [])
      .filter(function (c) { return c.id === deviceId; })[0];
    NK.toast(tr("Переношу камеру…", "Moving camera…"));
    setTimeout(function () {
      var res = JSON.parse(bridge.transferCameraToSite(deviceId, fromSiteId, toSite, name ? name.name : "Camera", zone));
      if (res.ok) { NK.toast(tr("Камера перенесена", "Camera moved")); NokcamUI.openSitesSheet(); }
      else { NK.toast(res.error || "Error"); NokcamUI.openSitesSheet(); }
    }, 50);
  };
  window.NokcamUI.editSiteName = function (siteId, oldName) {
    NK.openSheet(
      '<h2>' + tr("Переименовать объект", "Rename site") + '</h2>' +
      '<input type="text" id="editSiteName" value="' + esc(oldName) + '" maxlength="40">' +
      '<button class="btn" onclick="NokcamUI.saveSiteName(\'' + esc(siteId) + '\')">' + tr("Сохранить", "Save") + '</button>' +
      '<button class="btn ghost" onclick="NokcamUI.openSitesSheet()">' + tr("Отмена", "Cancel") + '</button>'
    );
  };
  window.NokcamUI.saveSiteName = function (siteId) {
    var el = document.getElementById("editSiteName");
    var name = el ? el.value.trim() : "";
    if (!name) return;
    if (bridge.renameSite(siteId, name)) NK.openSitesSheet();
  };
  window.NokcamUI.createSite = function () {
    var el = document.getElementById("newSiteName");
    var name = el ? el.value.trim() : "";
    if (!name) { NK.toast(tr("Введите название объекта", "Enter site name")); return; }
    var res = JSON.parse(bridge.createSite(name));
    if (res.ok) {
      var s = res.site;
      NK.openSitesSheet();
      NK.toast(tr("Объект создан. Добавьте в него устройства.", "Site created. Add devices to it."));
      if (s && s.id) bridge.setActiveSite(s.id);
    } else {
      NK.toast(res.error || tr("Ошибка создания", "Create failed"));
    }
  };
  window.NokcamUI.confirmAssign = function (deviceId) {
    var siteId = document.getElementById("assignSite").value;
    var name = document.getElementById("assignName").value.trim();
    var zone = document.getElementById("assignZone").value.trim();
    var res = JSON.parse(bridge.assignUnassigned(deviceId, siteId, name, zone));
    if (res.ok) {
      NK.toast(tr("Устройство назначено", "Device assigned"));
      NK.openSitesSheet();
    } else {
      NK.toast(res.error || tr("Ошибка назначения", "Assign failed"));
    }
  };
  window.NokcamUI.removeUnassigned = function (deviceId) {
    if (bridge.removeUnassigned(deviceId)) NK.openSitesSheet();
  };
  window.NokcamUI.saveOwnerProfile = function () {
    var name = document.getElementById("profName").value.trim();
    var email = document.getElementById("profEmail").value.trim();
    if (bridge.saveOwnerProfile(name, email)) {
      NK.toast(tr("Профиль сохранён", "Profile saved"));
      NK.openProfileSheet();
    } else {
      NK.toast(tr("Проверьте формат email", "Check email format"));
    }
  };
  window.NokcamUI.joinProfileQr = function () {
    if (bridge.startQrScan) bridge.startQrScan();
  };
  window.NokcamUI.submitProfileToken = function () {
    var el = document.getElementById("profileTokenInput");
    var token = el ? el.value.trim() : "";
    if (!token) return;
    var poolEl = document.getElementById("profileJoinPool");
    var pool = poolEl ? poolEl.value : "unassigned";
    var res = JSON.parse(bridge.joinProfileToken(token, pool));
    if (res.ok) window.onLanPaired(res);
    else NK.toast(res.error || tr("Не удалось войти по токену", "Login failed"));
  };
})();
